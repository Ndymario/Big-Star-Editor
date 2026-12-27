//! The Music & Sound tab of the left panel, which lists what the game's two sound archives hold, and the document that
//! plays one of them. The document is reused: opening another sound takes the place of the one before.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bigstar_formats::{SOUND_TRACKS, SequenceSettings, SoundArchive, SoundEnding, SoundId, SoundPlayback, SoundTimeline, sound_seconds};
use egui::{RichText, Ui, vec2};

use crate::controls::{self, Button, Row, Width};
use crate::i18n::tr;
use crate::icons;
use crate::services::{Services, SoundOutput};
use crate::session::Session;
use crate::theme::Tokens;

/// The game's sound archives: its own, and the one of its minigames.
pub const ARCHIVES: [&str; 2] = ["sound_data.sdat", "mgvs_sound_data.sdat"];

/// Where the volume is kept between runs.
const VOLUME_KEY: &str = "sound-volume";

/// A sound of one of [`ARCHIVES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundRef {
    pub archive: usize,
    pub id: SoundId,
}

/// What was asked of a sound in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundAction {
    Open(SoundRef),
    Play(SoundRef),
}

/// The archive's own name for a sound.
fn symbol(archive: &SoundArchive, id: SoundId) -> &str {
    let name = match id {
        SoundId::Sequence(index) => archive.sequences.get(index).and_then(Option::as_ref).map(|sequence| sequence.name.as_str()),
        SoundId::Effect { set, index } => archive.effect(set, index).map(|effect| effect.name.as_str()),
    };
    name.filter(|name| !name.is_empty()).unwrap_or(tr!("sounds.unnamed"))
}

/// What people call a sound, where that is not the archive's name for it: the music levels name by number.
fn known_name(sound: SoundRef) -> Option<&'static str> {
    match sound {
        SoundRef { archive: 0, id: SoundId::Sequence(index) } => crate::properties::music_name(index),
        _ => None,
    }
}

/// A sound as the list shows it, by its number and every name it has.
fn label(archive: &SoundArchive, sound: SoundRef) -> String {
    let (SoundId::Sequence(number) | SoundId::Effect { index: number, .. }) = sound.id;
    let symbol = symbol(archive, sound.id);
    let name = known_name(sound).map_or_else(|| symbol.to_owned(), |name| format!("{name} ({symbol})"));
    controls::numbered(number as i64, &name, false)
}

fn row(ui: &mut Ui, archive: &SoundArchive, sound: SoundRef, open: Option<SoundRef>, action: &mut Option<SoundAction>) {
    let response = Row::new(label(archive, sound)).selected(open == Some(sound)).show(ui).on_hover_text(tr!("sounds.row_hint"));
    if response.double_clicked() {
        *action = Some(SoundAction::Play(sound));
    } else if response.clicked() {
        *action = Some(SoundAction::Open(sound));
    }
}

/// The list, filtered by what is typed above it. `open` is the sound the document shows.
pub fn show(ui: &mut Ui, session: &mut Session, filter: &mut String, open: Option<SoundRef>) -> Option<SoundAction> {
    session.request_sounds();
    controls::search(ui, filter, tr!("sounds.filter"), Width::Fill);
    let wanted = filter.trim().to_lowercase();
    let filtered = !wanted.is_empty();
    let mut action = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let scroll = ui.spacing().scroll;
        ui.set_max_width(ui.available_width() - scroll.bar_width - scroll.bar_outer_margin);
        for (index, (path, slot)) in ARCHIVES.iter().zip(&session.sounds).enumerate() {
            ui.add_space(4.0);
            ui.label(RichText::new(if index == 0 { tr!("sounds.main") } else { tr!("sounds.minigames") }).weak()).on_hover_text(*path);
            let archive = match &slot.archive {
                None => {
                    controls::loading(ui, tr!("sounds.loading"));
                    continue;
                }
                Some(Err(error)) => {
                    controls::error_text(ui, format!("{path}: {error}"));
                    continue;
                }
                Some(Ok(archive)) => archive,
            };
            let keep = |id: &SoundId| !filtered || label(archive, SoundRef { archive: index, id: *id }).to_lowercase().contains(&wanted);
            let (music, effects): (Vec<SoundId>, Vec<SoundId>) =
                archive.sounds().into_iter().filter(keep).partition(|id| matches!(id, SoundId::Sequence(_)));
            // A filter opens every group it finds something in, apart from what was open before it.
            let title = |name: &str, count: usize| RichText::new(format!("{name} ({count})")).strong();
            let mut rows = |ui: &mut Ui, ids: &[SoundId]| {
                ids.iter().for_each(|&id| row(ui, archive, SoundRef { archive: index, id }, open, &mut action));
            };
            if !music.is_empty() {
                let start_open = filtered || index == 0;
                controls::group(ui, ("sounds-music", index, filtered), title(tr!("sounds.music"), music.len()), start_open, |ui| rows(ui, &music));
            }
            if !effects.is_empty() {
                controls::group(ui, ("sounds-effects", index, filtered), title(tr!("sounds.effects"), effects.len()), filtered, |ui| {
                    for ids in effects.chunk_by(|a, b| matches!((a, b), (SoundId::Effect { set: a, .. }, SoundId::Effect { set: b, .. }) if a == b)) {
                        let Some(SoundId::Effect { set, .. }) = ids.first() else { continue };
                        let name = archive.sets.get(*set).and_then(Option::as_ref).map_or("", |set| set.name.as_str());
                        let name = controls::numbered(*set as i64, if name.is_empty() { tr!("sounds.unnamed") } else { name }, false);
                        controls::group(ui, ("sounds-set", index, *set, filtered), format!("{name} ({})", ids.len()), filtered, |ui| rows(ui, ids));
                    }
                });
            }
            for set in archive.sets.iter().flatten() {
                if let Some(problem) = &set.problem {
                    controls::error_text(ui, format!("{}: {problem}", set.name));
                }
            }
            let streams: Vec<String> = archive
                .streams
                .iter()
                .enumerate()
                .filter_map(|(number, stream)| Some(controls::numbered(number as i64, &stream.as_ref()?.name, false)))
                .filter(|name| !filtered || name.to_lowercase().contains(&wanted))
                .collect();
            if !streams.is_empty() {
                // shortcut: streams are listed, not played; the game has none, so only a mod's archive would need it.
                controls::group(ui, ("sounds-streams", index, filtered), title(tr!("sounds.streams"), streams.len()), filtered, |ui| {
                    ui.weak(tr!("sounds.streams_not_played"));
                    streams.iter().for_each(|name| drop(controls::one_line(ui, name.as_str(), 0.0)));
                });
            }
            if filtered && music.is_empty() && effects.is_empty() && streams.is_empty() {
                ui.weak(tr!("sounds.nothing_found"));
            }
        }
    });
    action
}

/// What the device's thread and the interface share.
struct Playing {
    playback: SoundPlayback,
    gain: f32,
}

struct SoundDoc {
    sound: SoundRef,
    archive: Arc<SoundArchive>,
    settings: Option<SequenceSettings>,
    /// The sound ready to play and how it runs, or why it cannot be read.
    playing: Result<(Arc<Mutex<Playing>>, SoundTimeline), String>,
    muted: u16,
    solo: u16,
    repeat: bool,
    /// Why nothing is heard, when the device says so.
    problem: Option<String>,
}

impl SoundDoc {
    fn new(archive: Arc<SoundArchive>, sound: SoundRef) -> Self {
        let playing = archive.song(sound.id).map_err(|error| error.message).map(|song| {
            let playback = SoundPlayback::new(Arc::new(song));
            let timeline = playback.timeline();
            (Arc::new(Mutex::new(Playing { playback, gain: 0.0 })), timeline)
        });
        Self { sound, settings: archive.settings(sound.id), archive, playing, muted: 0, solo: 0, repeat: true, problem: None }
    }

    fn name(&self) -> &str {
        known_name(self.sound).unwrap_or_else(|| symbol(&self.archive, self.sound.id))
    }

    /// Does something to the playback, if there is one.
    fn with<R>(&self, act: impl FnOnce(&mut Playing) -> R) -> Option<R> {
        let (playing, _) = self.playing.as_ref().ok()?;
        Some(act(&mut playing.lock().unwrap_or_else(|poisoned| poisoned.into_inner())))
    }

    fn apply(&self, volume: f32) {
        let silent = if self.solo == 0 { self.muted } else { !self.solo };
        self.with(|playing| {
            playing.playback.mute(silent);
            playing.playback.set_repeat(self.repeat);
            // The ear hears a doubling where a slider moves evenly.
            playing.gain = volume * volume;
        });
    }
}

/// The document that plays a sound, and the device it plays on.
#[derive(Default)]
pub struct SoundPlayer {
    doc: Option<SoundDoc>,
    /// There while something is heard; letting go of it stops the device.
    output: Option<Box<dyn SoundOutput>>,
    /// From 0 to 1; read from the services when the first sound opens.
    volume: Option<f32>,
}

impl SoundPlayer {
    pub fn open(&self) -> Option<SoundRef> {
        self.doc.as_ref().map(|doc| doc.sound)
    }

    pub fn title(&self) -> &str {
        self.doc.as_ref().map_or("…", SoundDoc::name)
    }

    pub fn close(&mut self) {
        (self.doc, self.output) = (None, None);
    }

    /// Shows a sound, and plays it when asked to or when the one before it was playing.
    pub fn act(&mut self, session: &Session, services: &dyn Services, action: SoundAction) {
        let (sound, play) = match action {
            SoundAction::Open(sound) => (sound, self.output.is_some()),
            SoundAction::Play(sound) => (sound, true),
        };
        if self.open() != Some(sound) {
            let Some(archive) = session.sound_archive(sound.archive) else { return };
            self.output = None;
            self.doc = Some(SoundDoc::new(archive.clone(), sound));
        }
        self.volume.get_or_insert_with(|| {
            services.load(VOLUME_KEY).and_then(|text| text.parse::<f32>().ok()).filter(|volume| (0.0..=1.0).contains(volume)).unwrap_or(0.5)
        });
        if play && self.output.is_none() {
            self.play(services);
        }
    }

    fn play(&mut self, services: &dyn Services) {
        let Some(doc) = &mut self.doc else { return };
        let Ok((playing, _)) = &doc.playing else { return };
        doc.apply(self.volume.unwrap_or(0.5));
        let playing = playing.clone();
        let fill = Box::new(move |frames: &mut [[f32; 2]], rate: u32| {
            let mut playing = playing.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            playing.playback.fill(frames, rate);
            let gain = playing.gain;
            frames.iter_mut().flatten().for_each(|side| *side *= gain);
        });
        match services.play_sound(fill) {
            Ok(output) => (self.output, doc.problem) = (Some(output), None),
            Err(error) => doc.problem = Some(error),
        }
    }

    /// Follows the archive, which another project or a change on disk replaces, and the end of what is playing.
    pub fn sync(&mut self, session: &Session) {
        let Some(doc) = &mut self.doc else { return };
        match session.sound_archive(doc.sound.archive) {
            None => return self.close(),
            Some(archive) if !Arc::ptr_eq(archive, &doc.archive) => {
                self.output = None;
                let SoundDoc { sound, muted, solo, repeat, .. } = *doc;
                *doc = SoundDoc { muted, solo, repeat, ..SoundDoc::new(archive.clone(), sound) };
            }
            Some(_) => {}
        }
        if let Some(error) = self.output.as_ref().and_then(|output| output.error()) {
            (self.output, doc.problem) = (None, Some(error));
        }
        if self.output.is_some() && doc.with(|playing| playing.playback.finished()) == Some(true) {
            self.output = None;
            doc.with(|playing| playing.playback.seek(0));
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, session: &mut Session, services: &dyn Services) {
        let Some(doc) = &mut self.doc else { return };
        let mut play = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(doc.name()).strong().size(16.0));
                if known_name(doc.sound).is_some() {
                    ui.weak(symbol(&doc.archive, doc.sound.id));
                }
            });
            match &doc.playing {
                Ok((_, timeline)) => {
                    let timeline = *timeline;
                    let volume = self.volume.get_or_insert(0.5);
                    transport(ui, doc, timeline, &mut self.output, volume, &mut play, session, services);
                    if let Some(problem) = &doc.problem {
                        controls::error_text(ui, problem);
                    }
                    ui.add_space(8.0);
                    let playing = self.output.is_some();
                    // Side by side where there is room: a song can use all sixteen tracks, and would push the rest down.
                    if ui.available_width() > 700.0 {
                        ui.columns_const(|[left, right]| {
                            tracks(left, doc, timeline, playing);
                            facts(right, doc);
                        });
                    } else {
                        tracks(ui, doc, timeline, playing);
                        ui.add_space(8.0);
                        facts(ui, doc);
                    }
                    doc.apply(*volume);
                }
                Err(error) => {
                    controls::error_text(ui, error);
                    ui.add_space(8.0);
                    facts(ui, doc);
                }
            }
        });
        if play {
            self.play(services);
        }
        if self.output.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
    }
}

/// Minutes, seconds and tenths: a sound effect can be shorter than a second.
fn time(steps: u64) -> String {
    let tenths = (sound_seconds(steps) * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

#[expect(clippy::too_many_arguments, reason = "one row of controls over the whole player")]
fn transport(
    ui: &mut Ui,
    doc: &mut SoundDoc,
    timeline: SoundTimeline,
    output: &mut Option<Box<dyn SoundOutput>>,
    volume: &mut f32,
    play: &mut bool,
    session: &mut Session,
    services: &dyn Services,
) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if output.is_some() {
            if Button::new(tr!("sounds.pause")).with_icon(icons::PAUSE).primary().show(ui).clicked() {
                *output = None;
            }
        } else if Button::new(tr!("sounds.play")).with_icon(icons::PLAY).primary().show(ui).clicked() {
            *play = true;
        }
        if Button::new(tr!("sounds.stop")).with_icon(icons::STOP).show(ui).clicked() {
            *output = None;
            doc.with(|playing| playing.playback.seek(0));
        }
        ui.add_enabled_ui(timeline.ending != SoundEnding::Stops, |ui| {
            controls::checkbox(ui, &mut doc.repeat, tr!("sounds.loop"))
                .on_hover_text(tr!("sounds.loop_hint"))
                .on_disabled_hover_text(tr!("sounds.does_not_loop"));
        });
        if Button::new(tr!("sounds.export")).with_icon(icons::SAVE).show(ui).on_hover_text(tr!("sounds.export_hint")).clicked() {
            doc.apply(*volume);
            // Rendered from a copy, so the device is not kept waiting for it.
            if let Some(playback) = doc.with(|playing| playing.playback.clone()) {
                let name: String = symbol(&doc.archive, doc.sound.id).chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
                if let Err(error) = services.save_file(tr!("sounds.export"), &format!("{name}.wav"), "wav", &playback.wav()) {
                    session.report(error);
                }
            }
        }
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let mut at = doc.with(|playing| playing.playback.position()).unwrap_or(0) as f64;
        let width = (ui.available_width() - 150.0).clamp(80.0, 600.0);
        if controls::slider(ui, &mut at, 0.0..=timeline.length.max(1) as f64, width, tr!("sounds.position")).changed() {
            doc.with(|playing| playing.playback.seek(at as u64));
        }
        ui.monospace(format!("{} / {}", time(at as u64), time(timeline.length)));
    });
    ui.horizontal(|ui| {
        ui.label(tr!("sounds.volume"));
        let mut shown = f64::from(*volume);
        let response = controls::slider(ui, &mut shown, 0.0..=1.0, 140.0, tr!("sounds.volume"));
        *volume = shown as f32;
        // Once a drag is over rather than at each step of it: the desktop writes its settings file.
        if response.drag_stopped() || (response.changed() && !response.dragged()) {
            services.store(VOLUME_KEY, &volume.to_string());
        }
        ui.weak(format!("{:.0}%", *volume * 100.0));
    });
}

/// A line for each track the sound uses: how loud it is now, and whether it is heard.
fn tracks(ui: &mut Ui, doc: &mut SoundDoc, timeline: SoundTimeline, playing: bool) {
    let levels = doc.with(|playing| playing.playback.levels()).filter(|_| playing).unwrap_or([0.0; SOUND_TRACKS]);
    let (muted, solo) = (&mut doc.muted, &mut doc.solo);
    controls::section(ui, tr!("sounds.tracks"), |ui| {
        egui::Grid::new("sound-tracks").num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
            for (track, level) in levels.iter().enumerate().filter(|(track, _)| timeline.tracks & (1 << track) != 0) {
                let bit = 1u16 << track;
                let heard = if *solo == 0 { *muted & bit == 0 } else { *solo & bit != 0 };
                let name = tr!("sounds.track", number = track + 1);
                ui.add_enabled_ui(heard, |ui| ui.label(&name));
                let (mute, only) = (tr!("sounds.mute_track", number = track + 1), tr!("sounds.solo_track", number = track + 1));
                if Button::new(tr!("sounds.mute")).small().name(&mute).selected(*muted & bit != 0).show(ui).clicked() {
                    *muted ^= bit;
                }
                if Button::new(tr!("sounds.solo")).small().name(&only).selected(*solo & bit != 0).show(ui).clicked() {
                    *solo ^= bit;
                }
                let t = Tokens::get(ui.ctx());
                let (rect, _) = ui.allocate_exact_size(vec2(160.0, 6.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 3.0, t.border);
                let mut bar = rect;
                bar.set_width(rect.width() * level.sqrt().min(1.0));
                ui.painter().rect_filled(bar, 3.0, t.primary);
                ui.end_row();
            }
        });
    });
}

/// What the archive says about the sound.
fn facts(ui: &mut Ui, doc: &SoundDoc) {
    let archive = &doc.archive;
    let named = |number: usize, name: Option<&str>| controls::numbered(number as i64, name.unwrap_or(tr!("sounds.missing")), false);
    let mut lines: Vec<(&str, String)> = Vec::new();
    lines.push((tr!("sounds.fact.archive"), ARCHIVES.get(doc.sound.archive).copied().unwrap_or_default().to_owned()));
    match doc.sound.id {
        SoundId::Sequence(index) => lines.push((tr!("sounds.fact.number"), index.to_string())),
        SoundId::Effect { set, index } => {
            let name = archive.sets.get(set).and_then(Option::as_ref).map(|set| set.name.as_str());
            lines.push((tr!("sounds.fact.set"), named(set, name)));
            lines.push((tr!("sounds.fact.number"), index.to_string()));
        }
    }
    if let Ok((_, timeline)) = &doc.playing {
        lines.push((
            tr!("sounds.fact.length"),
            match timeline.ending {
                SoundEnding::Stops => time(timeline.length),
                SoundEnding::Repeats(start) => tr!("sounds.fact.loops", length = time(timeline.length), start = time(start)),
                SoundEnding::Endless => tr!("sounds.fact.endless").to_owned(),
            },
        ));
    }
    if let Some(settings) = doc.settings {
        let bank = archive.banks.get(usize::from(settings.bank)).and_then(Option::as_ref);
        lines.push((tr!("sounds.fact.bank"), named(usize::from(settings.bank), bank.map(|bank| bank.name.as_str()))));
        let waves = bank.map(|bank| bank.wave_archives).unwrap_or_default().into_iter().flatten();
        let waves: Vec<String> = waves
            .map(|index| {
                let index = usize::from(index);
                named(index, archive.wave_archives.get(index).and_then(Option::as_ref).map(|waves| waves.name.as_str()))
            })
            .collect();
        lines.push((tr!("sounds.fact.wave_archives"), if waves.is_empty() { tr!("sounds.none").to_owned() } else { waves.join("\n") }));
        lines.push((tr!("sounds.fact.volume"), format!("{} / 127", settings.volume)));
        let player = usize::from(settings.player);
        let name = archive.players.get(player).and_then(Option::as_ref).map(|player| player.name.as_str());
        lines.push((tr!("sounds.fact.player"), named(player, name)));
        lines.push((tr!("sounds.fact.channel_priority"), settings.channel_priority.to_string()));
        lines.push((tr!("sounds.fact.player_priority"), settings.player_priority.to_string()));
    }
    controls::section(ui, tr!("sounds.facts"), |ui| {
        egui::Grid::new("sound-facts").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            for (name, value) in lines {
                ui.weak(name);
                ui.label(value);
                ui.end_row();
            }
        });
    });
}
