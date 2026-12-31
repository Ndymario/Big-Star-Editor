//! The Music & Sound tab of the left panel, which lists what the game's two sound archives hold, and the document that
//! plays one of them. The document is reused: opening another sound takes the place of the one before.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bigstar_formats::{
    Bank, SOUND_TRACKS, SequenceSettings, SoundArchive, SoundEnding, SoundId, SoundPlayback, SoundTimeline, TrackInstrument, WaveInfo, parse_sample,
    sound_seconds, wave_infos, wave_rate,
};
use egui::{RichText, Ui, vec2};

use crate::controls::{self, Button, Row, Width};
use crate::history::Undoable;
use crate::i18n::tr;
use crate::icons;
use crate::services::{Services, SoundOutput};
use crate::session::Session;
use crate::sound_edits::{ArchiveDoc, Import, ImportChoice, MemoryReport, bytes, encoding_name};
use crate::sound_midi::{MidiImport, export_midi, instrument_choices, read_bank};
use crate::sound_notes::{NoteAction, NoteEditor};
use crate::theme::Tokens;

/// The game's sound archives: its own, and the one of its minigames.
pub const ARCHIVES: [&str; 2] = ["sound_data.sdat", "mgvs_sound_data.sdat"];

/// Where the volume is kept between runs.
pub(crate) const VOLUME_KEY: &str = "sound-volume";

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

/// The archive's own name for a sound. A sample has none but its archive's.
fn symbol(archive: &SoundArchive, id: SoundId) -> String {
    let name = match id {
        SoundId::Sequence(index) => archive.sequences.get(index).and_then(Option::as_ref).map(|sequence| sequence.name.clone()),
        SoundId::Effect { set, index } => archive.effect(set, index).map(|effect| effect.name.clone()),
        SoundId::Sample { archive: waves, index } => {
            archive.wave_archives.get(waves).and_then(Option::as_ref).map(|waves| tr!("sounds.sample_of", number = index, archive = waves.name))
        }
    };
    name.filter(|name| !name.is_empty()).unwrap_or_else(|| tr!("sounds.unnamed").to_owned())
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
    let (SoundId::Sequence(number) | SoundId::Effect { index: number, .. } | SoundId::Sample { index: number, .. }) = sound.id;
    let symbol = symbol(archive, sound.id);
    let name = known_name(sound).map_or_else(|| symbol.clone(), |name| format!("{name} ({symbol})"));
    controls::numbered(number as i64, &name, false)
}

/// A sample in a list, which has only what its header says to tell it by.
fn sample_label(index: usize, info: &WaveInfo) -> String {
    let rate = wave_rate(info.timer);
    let looped = if info.loop_start.is_some() { tr!("sounds.sample_loops") } else { "" };
    controls::numbered(index as i64, &format!("{:.2} s{looped}, {rate:.0} Hz, {}", info.samples as f64 / rate, encoding_name(info.encoding)), false)
}

fn row(ui: &mut Ui, label: String, sound: SoundRef, open: Option<SoundRef>, action: &mut Option<SoundAction>) {
    let response = Row::new(label).selected(open == Some(sound)).show(ui).on_hover_text(tr!("sounds.row_hint"));
    if response.double_clicked() {
        *action = Some(SoundAction::Play(sound));
    } else if response.clicked() {
        *action = Some(SoundAction::Open(sound));
    }
}

/// The list, filtered by what is typed above it.
pub fn show(ui: &mut Ui, session: &mut Session, filter: &mut String, player: &SoundPlayer) -> Option<SoundAction> {
    let open = player.open();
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
            if let Some(Err(error)) = &slot.archive {
                controls::error_text(ui, format!("{path}: {error}"));
            }
            let Some(archive) = player.archive(index) else {
                if !matches!(slot.archive, Some(Err(_))) {
                    controls::loading(ui, tr!("sounds.loading"));
                }
                continue;
            };
            let keep = |id: &SoundId| !filtered || label(archive, SoundRef { archive: index, id: *id }).to_lowercase().contains(&wanted);
            let (music, effects): (Vec<SoundId>, Vec<SoundId>) =
                archive.sounds().into_iter().filter(keep).partition(|id| matches!(id, SoundId::Sequence(_)));
            // A filter opens every group it finds something in, apart from what was open before it.
            let title = |name: &str, count: usize| RichText::new(format!("{name} ({count})")).strong();
            let mut rows = |ui: &mut Ui, ids: &[SoundId]| {
                for &id in ids {
                    let sound = SoundRef { archive: index, id };
                    row(ui, label(archive, sound), sound, open, &mut action);
                }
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
            let samples: Vec<(usize, String)> = archive
                .wave_archives
                .iter()
                .enumerate()
                .filter_map(|(number, waves)| Some((number, controls::numbered(number as i64, &waves.as_ref()?.name, false))))
                .filter(|(_, name)| !filtered || name.to_lowercase().contains(&wanted))
                .collect();
            if !samples.is_empty() {
                controls::group(ui, ("sounds-samples", index, filtered), title(tr!("sounds.samples"), samples.len()), filtered, |ui| {
                    for (waves, name) in &samples {
                        controls::group(ui, ("sounds-waves", index, *waves), name.as_str(), false, |ui| {
                            let infos = match archive.wave_archive(*waves).and_then(wave_infos) {
                                Ok(infos) => infos,
                                Err(error) => return drop(controls::error_text(ui, error.message)),
                            };
                            for (number, info) in infos.iter().enumerate() {
                                let sound = SoundRef { archive: index, id: SoundId::Sample { archive: *waves, index: number } };
                                row(ui, sample_label(number, info), sound, open, &mut action);
                            }
                        });
                    }
                });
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
            if filtered && music.is_empty() && effects.is_empty() && samples.is_empty() && streams.is_empty() {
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
    /// Of a sample: what its header says, and what plays it, a line each.
    sample: Option<(WaveInfo, Vec<String>)>,
    /// The sound ready to play and how it runs, or why it cannot be read.
    playing: Result<(Arc<Mutex<Playing>>, SoundTimeline), String>,
    muted: u16,
    solo: u16,
    repeat: bool,
    notes: NoteEditor,
    /// The bank it plays from, and what its instruments are.
    bank: Option<(Bank, Vec<(u32, String)>)>,
    /// What the MIDI file just written leaves out.
    left_out: Option<String>,
    /// Why nothing is heard, when the device says so.
    problem: Option<String>,
}

impl SoundDoc {
    fn new(archive: Arc<SoundArchive>, sound: SoundRef) -> Self {
        let settings = archive.settings(sound.id);
        let mut doc = Self {
            sound,
            settings,
            archive: archive.clone(),
            sample: None,
            playing: Err(String::new()),
            muted: 0,
            solo: 0,
            repeat: true,
            notes: NoteEditor::default(),
            bank: None,
            left_out: None,
            problem: None,
        };
        doc.load(archive);
        doc
    }

    /// Takes the sound from an archive, which may have been edited since: what is playing goes on from where it was.
    fn load(&mut self, archive: Arc<SoundArchive>) {
        let song = archive.song(self.sound.id).map_err(|error| error.message);
        self.settings = archive.settings(self.sound.id);
        self.sample = match self.sound.id {
            SoundId::Sample { archive: waves, index } => archive.wave_archive(waves).and_then(wave_infos).ok().and_then(|infos| {
                let users = archive.sample_users(waves).into_iter().filter(|(sample, ..)| *sample == index);
                let bank = |number: usize| archive.banks.get(number).and_then(Option::as_ref).map_or("", |bank| bank.name.as_str());
                let users = users.map(|(_, number, program)| tr!("sounds.instrument_of", number = program, bank = bank(number)));
                Some((*infos.get(index)?, users.collect()))
            }),
            _ => None,
        };
        if let (Ok(song), None) = (&song, &self.sample) {
            self.notes.load(song.clone(), archive.notes_shared_with(self.sound.id));
        }
        self.bank = self.settings.and_then(|settings| {
            let bank = read_bank(&archive, settings.bank).ok()?;
            let choices = instrument_choices(&archive, settings.bank, &bank);
            Some((bank, choices))
        });
        self.archive = archive;
        self.playing = song.map(|song| {
            let mut playback = SoundPlayback::new(Arc::new(song));
            let timeline = playback.timeline();
            if let Ok((shared, _)) = &self.playing {
                let mut playing = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                playback.set_repeat(self.repeat);
                playback.mute(self.silent());
                playback.seek(playing.playback.position());
                playing.playback = playback;
                return (shared.clone(), timeline);
            }
            (Arc::new(Mutex::new(Playing { playback, gain: 0.0 })), timeline)
        });
    }

    /// The tracks that are not to be heard, a bit each.
    fn silent(&self) -> u16 {
        if self.solo == 0 { self.muted } else { !self.solo }
    }

    fn name(&self) -> String {
        known_name(self.sound).map_or_else(|| symbol(&self.archive, self.sound.id), str::to_owned)
    }

    /// Does something to the playback, if there is one.
    fn with<R>(&self, act: impl FnOnce(&mut Playing) -> R) -> Option<R> {
        let (playing, _) = self.playing.as_ref().ok()?;
        Some(act(&mut playing.lock().unwrap_or_else(|poisoned| poisoned.into_inner())))
    }

    fn apply(&self, volume: f32) {
        let silent = self.silent();
        self.with(|playing| {
            playing.playback.mute(silent);
            playing.playback.set_repeat(self.repeat);
            // The ear hears a doubling where a slider moves evenly.
            playing.gain = volume * volume;
        });
    }
}

/// A file on its way into an archive.
enum Incoming {
    Sample(Import),
    Midi(MidiImport),
}

impl Incoming {
    fn archive(&mut self, edited: &ArchiveDoc) -> Option<&Arc<SoundArchive>> {
        match self {
            Self::Sample(import) => import.archive(edited),
            Self::Midi(import) => import.archive(edited),
        }
    }

    fn apply(self, edited: &mut ArchiveDoc) {
        match self {
            Self::Sample(import) => import.apply(edited),
            Self::Midi(import) => import.apply(edited),
        }
    }
}

/// The document that plays and edits a sound, the archives it edits, and the device it plays on.
#[derive(Default)]
pub struct SoundPlayer {
    doc: Option<SoundDoc>,
    /// Of [`ARCHIVES`], with what is edited in them.
    archives: [Option<ArchiveDoc>; ARCHIVES.len()],
    /// A file about to take the place of the sound `doc` shows, which is heard from it meanwhile.
    import: Option<Incoming>,
    /// Why a file could not, or an edit could not be made.
    refused: Option<String>,
    /// Waiting for a browser's file picker.
    awaiting_file: bool,
    memory: Option<MemoryReport>,
    /// The person closed the tab with edits not saved, and is to be asked.
    pub asking_close: bool,
    /// There while something is heard; letting go of it stops the device.
    output: Option<Box<dyn SoundOutput>>,
    /// From 0 to 1; read from the services when the first sound opens.
    volume: Option<f32>,
}

impl SoundPlayer {
    pub fn open(&self) -> Option<SoundRef> {
        self.doc.as_ref().map(|doc| doc.sound)
    }

    pub fn title(&self) -> String {
        self.doc.as_ref().map_or_else(|| "…".to_owned(), SoundDoc::name)
    }

    /// An archive with its unsaved edits.
    pub fn archive(&self, index: usize) -> Option<&Arc<SoundArchive>> {
        Some(&self.archives.get(index)?.as_ref()?.current)
    }

    /// Whether either archive has edits that were not saved. The two are saved, closed and asked about as one.
    pub fn dirty(&self) -> bool {
        self.archives.iter().flatten().any(ArchiveDoc::dirty)
    }

    /// The archive of the sound shown, which undo and redo work on.
    pub fn editor(&mut self) -> Option<&mut dyn Undoable> {
        let index = self.open()?.archive;
        self.archives.get_mut(index)?.as_mut().map(|archive| archive as &mut dyn Undoable)
    }

    pub fn save(&mut self, session: &mut Session) {
        for (index, archive) in self.archives.iter_mut().enumerate() {
            if let Some(archive) = archive {
                archive.end_edit();
                archive.save(session, index);
            }
        }
    }

    /// Whether something of it is heard now.
    pub fn playing(&self) -> bool {
        self.output.is_some()
    }

    /// Stops what is heard, as its own button does: the world map is about to play its music.
    pub fn stop(&mut self) {
        self.output = None;
    }

    pub fn close(&mut self) {
        self.stop();
        (self.doc, self.import, self.refused, self.memory) = (None, None, None, None);
        (self.asking_close, self.awaiting_file) = (false, false);
    }

    /// Closes the document and lets go of what was not saved.
    pub fn discard(&mut self) {
        self.archives.iter_mut().flatten().filter(|archive| archive.dirty()).for_each(ArchiveDoc::discard);
        self.close();
    }

    /// Shows a sound, and plays it when asked to or when the one before it was playing.
    pub fn act(&mut self, services: &dyn Services, action: SoundAction) {
        let (sound, play) = match action {
            SoundAction::Open(sound) => (sound, self.playing()),
            SoundAction::Play(sound) => (sound, true),
        };
        if self.open() != Some(sound) {
            let Some(archive) = self.archive(sound.archive).cloned() else { return };
            (self.output, self.import, self.refused, self.awaiting_file) = (None, None, None, false);
            self.doc = Some(SoundDoc::new(archive, sound));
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

    /// Follows the archives, which another project or a change on disk replaces, their edits, and the end of what is
    /// playing.
    pub fn sync(&mut self, session: &mut Session) {
        for (index, done) in std::mem::take(&mut session.sounds_saved) {
            if let Some(Some(archive)) = self.archives.get_mut(index) {
                archive.save_answered(done);
            }
        }
        let mut told = None;
        for (index, archive) in self.archives.iter_mut().enumerate() {
            match (session.sound_archive(index), &mut *archive) {
                (Some(disk), Some(archive)) => told = archive.follow(disk).or(told),
                (Some(disk), None) => *archive = Some(ArchiveDoc::new(disk.clone())),
                // One that could not be read again keeps what was not saved of it; a project that closed takes it along.
                (None, Some(edited)) if edited.dirty() && session.sounds.get(index).is_some_and(|slot| slot.archive.is_some()) => {}
                (None, _) => *archive = None,
            }
        }
        if let Some(told) = told {
            session.report(told);
        }
        let Some(doc) = &mut self.doc else { return };
        let Some(Some(edited)) = self.archives.get(doc.sound.archive) else { return self.close() };
        let shown = self.import.as_mut().and_then(|import| import.archive(edited)).unwrap_or(&edited.current);
        if !Arc::ptr_eq(shown, &doc.archive) {
            doc.load(shown.clone());
            if doc.playing.is_err() {
                self.output = None;
            }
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
        let index = doc.sound.archive;
        let Some(Some(edited)) = self.archives.get_mut(index) else { return };
        if self.awaiting_file
            && let Some(picked) = services.take_picked_file()
        {
            self.awaiting_file = false;
            take_file(edited, doc.sound.id, picked, &mut self.import, &mut self.refused);
        }
        let measured = doc.sample.is_some() || edited.edited() || self.import.is_some();
        if measured {
            session.request_level_sounds();
            self.memory = Some(MemoryReport::of(self.memory.take(), index, &doc.archive, session.level_sounds.as_ref()));
        }
        let memory = self.memory.as_ref().filter(|_| measured);
        let (mut settings, mut replace, mut decision) = (None, false, None);
        let (mut play, mut noted) = (false, None);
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
                    replace = transport(ui, doc, timeline, &mut self.output, volume, &mut play, session, services);
                    if let Some(problem) = &doc.problem {
                        controls::error_text(ui, problem);
                    }
                    if let Some(left_out) = &doc.left_out {
                        controls::warning_text(ui, left_out);
                    }
                    // By the button that asked for it: below the tracks and the facts it would open out of sight.
                    if let Some(Incoming::Midi(import)) = &mut self.import {
                        ui.add_space(8.0);
                        decision = import.ui(ui, edited, timeline);
                    }
                    ui.add_space(8.0);
                    let playing = self.output.is_some();
                    // A file being tried is not the sound that would be edited.
                    let editable = doc.sample.is_none() && self.import.is_none();
                    if editable {
                        let looped = doc.notes.looped();
                        let at = doc.with(|playing| playing.playback.tick(looped)).unwrap_or(0);
                        let (asked, seek) = doc.notes.ui(ui, at, playing);
                        noted = asked;
                        if let Some(tick) = seek {
                            doc.with(|playing| playing.playback.seek_tick(tick));
                        }
                        ui.add_space(8.0);
                    }
                    if doc.sample.is_some() {
                        replace = facts(ui, doc, &mut settings);
                    // Side by side where there is room: a song can use all sixteen tracks, and would push the rest down.
                    } else if ui.available_width() > 1000.0 {
                        ui.columns_const(|[left, right]| {
                            noted = tracks(left, doc, timeline, playing, editable).or(noted.take());
                            facts(right, doc, &mut settings);
                        });
                    } else {
                        noted = tracks(ui, doc, timeline, playing, editable).or(noted.take());
                        ui.add_space(8.0);
                        facts(ui, doc, &mut settings);
                    }
                    doc.apply(*volume);
                }
                Err(error) => {
                    controls::error_text(ui, error);
                    ui.add_space(8.0);
                    replace = facts(ui, doc, &mut settings);
                }
            }
            if let Some(refused) = &self.refused {
                ui.add_space(8.0);
                controls::error_text(ui, refused);
            }
            if let Some(Incoming::Sample(import)) = &mut self.import {
                ui.add_space(8.0);
                decision = import.ui(ui, edited);
            }
            if let Some(memory) = memory {
                ui.add_space(8.0);
                memory.ui(ui, index);
            }
        });
        if let Some(asked) = noted {
            doc.notes.apply(edited, doc.sound.id, asked);
        }
        if let Some(settings) = settings {
            self.refused = edited.set_settings(doc.sound.id, settings).err();
        }
        // A drag, or typing in a box, is one step, however many values it goes through.
        if ui.ctx().dragged_id().is_none() && ui.memory(|memory| memory.focused().is_none()) {
            edited.end_edit();
        }
        match decision {
            Some(ImportChoice::Apply) => {
                if let Some(import) = self.import.take() {
                    import.apply(edited);
                }
            }
            Some(ImportChoice::Cancel) => self.import = None,
            None => {}
        }
        if replace {
            let (title, kinds): (_, &[&str]) =
                if doc.sample.is_some() { (tr!("sounds.replace.pick"), &["wav"]) } else { (tr!("sounds.midi.pick"), &["mid", "midi", "rmi"]) };
            match services.open_file(title, kinds) {
                Some(picked) => take_file(edited, doc.sound.id, picked, &mut self.import, &mut self.refused),
                None => self.awaiting_file = services.pick_file_later(kinds),
            }
        }
        if play {
            self.play(services);
        }
        if self.output.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
    }
}

/// Offers a file the person chose in the place of the sound shown.
fn take_file(
    edited: &ArchiveDoc,
    id: SoundId,
    picked: Result<(String, Vec<u8>), String>,
    import: &mut Option<Incoming>,
    refused: &mut Option<String>,
) {
    let made = picked.and_then(|(name, bytes)| {
        let import = match id {
            SoundId::Sample { archive, index } => Import::new(edited, archive, index, name.clone(), &bytes).map(Incoming::Sample),
            _ => MidiImport::new(edited, id, name.clone(), &bytes).map(Incoming::Midi),
        };
        import.map_err(|problem| tr!("sounds.replace.refused", name, problem))
    });
    match made {
        Ok(made) => (*import, *refused) = (Some(made), None),
        Err(problem) => *refused = Some(problem),
    }
}

/// A name for a file, of a sound's own.
pub fn file_name(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect()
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
) -> bool {
    let mut replace = false;
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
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
        if Button::new(tr!("sounds.export"))
            .with_icon(icons::SAVE)
            .show(ui)
            .on_hover_text(if doc.sample.is_some() { tr!("sounds.export_sample_hint") } else { tr!("sounds.export_hint") })
            .clicked()
        {
            doc.apply(*volume);
            let wav = match doc.sound.id {
                SoundId::Sample { archive, index } => {
                    doc.archive.wave_archive(archive).and_then(|file| parse_sample(file, index)).ok().map(|wave| wave.wav())
                }
                // Rendered from a copy, so the device is not kept waiting for it.
                _ => doc.with(|playing| playing.playback.clone()).map(|playback| playback.wav()),
            };
            if let Some(wav) = wav {
                let name = file_name(&symbol(&doc.archive, doc.sound.id));
                if let Err(error) = services.save_file(tr!("sounds.export"), &format!("{name}.wav"), "wav", &wav) {
                    session.report(error);
                }
            }
        }
        if doc.sample.is_none() {
            let export = Button::new(tr!("sounds.midi.export")).with_icon(icons::SAVE).show(ui).on_hover_text(tr!("sounds.midi.export_hint"));
            if export.clicked() {
                match export_midi(&doc.archive, doc.sound.id, &symbol(&doc.archive, doc.sound.id), services) {
                    Ok(left_out) => doc.left_out = left_out,
                    Err(error) => session.report(error),
                }
            }
            replace = Button::new(tr!("sounds.midi.button")).with_icon(icons::FOLDER).show(ui).on_hover_text(tr!("sounds.midi.hint")).clicked();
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
    replace
}

/// A line for each track the sound uses: how loud it is now, whether it is heard, and what plays it. The answer is the
/// instrument chosen for one.
fn tracks(ui: &mut Ui, doc: &mut SoundDoc, timeline: SoundTimeline, playing: bool, editable: bool) -> Option<NoteAction> {
    let mut action = None;
    // One that a new instrument has silenced is still there to be given another.
    let used = doc.notes.instruments().iter().fold(timeline.tracks, |used, instrument| used | 1 << instrument.track);
    let levels = doc.with(|playing| playing.playback.levels()).filter(|_| playing).unwrap_or([0.0; SOUND_TRACKS]);
    let (muted, solo) = (&mut doc.muted, &mut doc.solo);
    controls::section(ui, tr!("sounds.tracks"), |ui| {
        let t = Tokens::get(ui.ctx());
        // Under the rest of its row where there is no room beside it.
        let narrow = ui.available_width() < 430.0;
        for (track, level) in levels.iter().enumerate().filter(|(track, _)| used & (1 << track) != 0) {
            let mut instruments = |ui: &mut Ui| {
                // A file being tried has pickers of its own.
                let Some(bank) = doc.bank.as_ref().filter(|_| editable) else { return };
                for (at, instrument) in doc.notes.instruments().iter().filter(|instrument| instrument.track == track).enumerate() {
                    if let Some(to) = instrument_row(ui, bank, instrument, at) {
                        action = Some(doc.notes.choosing(track, instrument.number, to));
                    }
                }
            };
            ui.horizontal(|ui| {
                let bit = 1u16 << track;
                let heard = if *solo == 0 { *muted & bit == 0 } else { *solo & bit != 0 };
                ui.allocate_ui_with_layout(vec2(56.0, ui.spacing().interact_size.y), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(56.0);
                    ui.add_enabled_ui(heard, |ui| ui.label(tr!("sounds.track", number = track + 1)));
                });
                let (mute, only) = (tr!("sounds.mute_track", number = track + 1), tr!("sounds.solo_track", number = track + 1));
                if Button::new(tr!("sounds.mute")).small().name(&mute).selected(*muted & bit != 0).show(ui).clicked() {
                    *muted ^= bit;
                }
                if Button::new(tr!("sounds.solo")).small().name(&only).selected(*solo & bit != 0).show(ui).clicked() {
                    *solo ^= bit;
                }
                let (rect, _) = ui.allocate_exact_size(vec2(60.0, 6.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 3.0, t.border);
                let mut bar = rect;
                bar.set_width(rect.width() * level.sqrt().min(1.0));
                ui.painter().rect_filled(bar, 3.0, t.primary);
                if !narrow {
                    ui.vertical(&mut instruments);
                }
            });
            if narrow {
                ui.indent(("sound-track", track), &mut instruments);
            }
        }
    });
    action
}

/// One of the instruments a track plays; the answer is the one chosen in its place.
fn instrument_row(ui: &mut Ui, (bank, choices): &(Bank, Vec<(u32, String)>), instrument: &TrackInstrument, at: usize) -> Option<u32> {
    let width = ui.available_width().clamp(120.0, 260.0);
    let picker = controls::filtered_choice(("sound-instrument", instrument.track, at), choices, tr!("sounds.midi.filter")).width(width);
    let shown = ui.add_enabled_ui(!instrument.fixed, |ui| picker.show(ui, Some(instrument.number.into())));
    let picked = shown.inner;
    let notes: usize = instrument.keys.values().sum();
    let plays = tr!("sounds.midi.notes", count = notes);
    shown.response.on_hover_text(if instrument.fixed { format!("{plays}\n{}", tr!("sounds.instrument.fixed")) } else { plays });
    let voiced = |key: u8| usize::try_from(instrument.number).is_ok_and(|number| bank.voice(number, key).is_some());
    let silent: usize = instrument.keys.iter().filter(|(key, _)| !voiced(**key)).map(|(_, count)| count).sum();
    if !choices.iter().any(|(number, _)| *number == instrument.number) {
        controls::warning_text(ui, tr!("sounds.midi.missing"));
    } else if silent > 0 {
        controls::warning_text(ui, tr!("sounds.midi.some_silent", count = silent));
    }
    if !instrument.shared.is_empty() {
        let list: Vec<String> = instrument.shared.iter().map(|track| (track + 1).to_string()).collect();
        ui.weak(tr!("sounds.instrument.shared", list = list.join(", "))).on_hover_text(tr!("sounds.instrument.shared_hint"));
    }
    picked
}

/// What the archive says about the sound, and the settings that can be changed. A change goes in `changed`; the answer
/// is whether a file was asked for in a sample's place.
fn facts(ui: &mut Ui, doc: &SoundDoc, changed: &mut Option<SequenceSettings>) -> bool {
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
        SoundId::Sample { archive: waves, index } => {
            let name = archive.wave_archives.get(waves).and_then(Option::as_ref).map(|waves| waves.name.as_str());
            lines.push((tr!("sounds.fact.wave_archive"), named(waves, name)));
            lines.push((tr!("sounds.fact.number"), index.to_string()));
        }
    }
    if let Some((info, users)) = &doc.sample {
        let rate = wave_rate(info.timer);
        let seconds = |samples: usize| format!("{:.2} s", samples as f64 / rate);
        lines.push((tr!("sounds.fact.encoding"), encoding_name(info.encoding).to_owned()));
        lines.push((tr!("sounds.fact.rate"), format!("{rate:.0} Hz")));
        let length = seconds(info.samples);
        let length = info.loop_start.map_or(length.clone(), |start| tr!("sounds.fact.loops", length, start = seconds(start)));
        lines.push((tr!("sounds.fact.length"), length));
        lines.push((tr!("sounds.fact.size"), bytes(info.bytes)));
        lines.push((tr!("sounds.fact.used_by"), if users.is_empty() { tr!("sounds.no_instrument").to_owned() } else { users.join("\n") }));
    } else if let Ok((_, timeline)) = &doc.playing {
        lines.push((
            tr!("sounds.fact.length"),
            match timeline.ending {
                SoundEnding::Stops => time(timeline.length),
                SoundEnding::Repeats(start) => tr!("sounds.fact.loops", length = time(timeline.length), start = time(start)),
                SoundEnding::Endless => tr!("sounds.fact.endless").to_owned(),
            },
        ));
    }
    let mut replace = false;
    controls::section(ui, tr!("sounds.facts"), |ui| {
        egui::Grid::new("sound-facts").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            for (name, value) in lines {
                ui.weak(name);
                ui.label(value);
                ui.end_row();
            }
            if let Some(settings) = doc.settings {
                *changed = settings_rows(ui, archive, settings);
            }
        });
        if let Some((_, users)) = &doc.sample {
            if users.len() > 1 {
                ui.weak(tr!("sounds.shared"));
            }
            replace = Button::new(tr!("sounds.replace.button")).with_icon(icons::FOLDER).show(ui).on_hover_text(tr!("sounds.replace.hint")).clicked();
        }
    });
    replace
}

/// A song's or an effect's settings, each to change; what they become, when they do.
fn settings_rows(ui: &mut Ui, archive: &SoundArchive, was: SequenceSettings) -> Option<SequenceSettings> {
    fn choices<T>(entries: &[Option<T>], name: impl Fn(&T) -> &str) -> Vec<(u32, &str)> {
        entries.iter().enumerate().filter_map(|(number, entry)| Some((number as u32, name(entry.as_ref()?)))).collect()
    }
    /// Of the two drop-downs, whose names are long.
    const WIDTH: f32 = 220.0;
    let mut settings = was;
    ui.weak(tr!("sounds.fact.bank"));
    let banks = choices(&archive.banks, |bank| &bank.name);
    if let Some(bank) = controls::filtered_choice("sound-bank", &banks, tr!("sounds.filter_banks")).width(WIDTH).show(ui, Some(was.bank.into())) {
        settings.bank = bank as u16;
    }
    ui.end_row();
    ui.weak(tr!("sounds.fact.wave_archives"));
    let bank = archive.banks.get(usize::from(was.bank)).and_then(Option::as_ref);
    let waves = bank.map(|bank| bank.wave_archives).unwrap_or_default().into_iter().flatten().map(usize::from);
    let waves: Vec<String> = waves
        .map(|index| {
            let name = archive.wave_archives.get(index).and_then(Option::as_ref).map_or(tr!("sounds.missing"), |waves| waves.name.as_str());
            controls::numbered(index as i64, name, false)
        })
        .collect();
    ui.label(if waves.is_empty() { tr!("sounds.none").to_owned() } else { waves.join("\n") });
    ui.end_row();
    let level = |ui: &mut Ui, name: &str, hint: &str, value: &mut u8| {
        ui.weak(name).on_hover_text(hint);
        let mut shown = *value;
        // A value a mod set past the range is shown, not changed by being looked at.
        ui.add(controls::number(&mut shown).range(0..=127).clamp_existing_to_range(false)).on_hover_text(hint);
        *value = shown;
        ui.end_row();
    };
    level(ui, tr!("sounds.fact.volume"), tr!("sounds.volume_hint"), &mut settings.volume);
    level(ui, tr!("sounds.fact.channel_priority"), tr!("sounds.channel_priority_hint"), &mut settings.channel_priority);
    level(ui, tr!("sounds.fact.player_priority"), tr!("sounds.player_priority_hint"), &mut settings.player_priority);
    ui.weak(tr!("sounds.fact.player"));
    let players = choices(&archive.players, |player| &player.name);
    if let Some(player) =
        controls::filtered_choice("sound-player", &players, tr!("sounds.filter_players")).width(WIDTH).show(ui, Some(was.player.into()))
    {
        settings.player = player as u8;
    }
    ui.end_row();
    (settings != was).then_some(settings)
}
