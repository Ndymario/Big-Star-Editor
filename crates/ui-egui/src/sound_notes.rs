//! The notes of a song or a sound effect, a track at a time, and its bah points: a piano roll that says what is to
//! become of them. The edit itself is made in the commands the song has, see `bigstar_formats::SequenceEdit`.

use std::collections::BTreeSet;

use bigstar_formats::{SEQUENCE_BEAT, SOUND_TRACKS, SequenceEdit, SequenceNote, SequenceNotes, Song, SoundId, TrackInstrument};
use egui::{Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::controls::{self, Button, Choice as _};
use crate::i18n::tr;
use crate::icons;
use crate::sound_edits::ArchiveDoc;
use crate::sound_midi::losses;
use crate::theme::Tokens;

const ROW: f32 = 10.0;
const HEIGHT: f32 = 300.0;
/// The names of the keys at the left, and the beats and the bah points at the top, which stay in sight.
const KEYS: f32 = 40.0;
const RULER: f32 = 18.0;
const BAHS: f32 = 18.0;
const HEADER: f32 = RULER + BAHS;
/// How near a note's end the pointer takes hold of it.
const GRIP: f32 = 5.0;
/// Points a tick.
const ZOOMS: [f32; 7] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
/// In ticks.
const SNAPS: [u32; 7] = [48, 24, 16, 12, 8, 6, 1];

/// Something to be done to the song, as one step to undo.
#[derive(Debug)]
pub enum NoteAction {
    Edit {
        edits: Vec<SequenceEdit>,
        step: &'static str,
        /// Where what is selected is afterwards: tracks, ticks and keys, and no key for a bah point.
        selected: Vec<(usize, u32, Option<u8>)>,
        /// The notes and bah points move, so there are to be as many as before.
        moves: bool,
    },
    WriteOut,
}

/// What the pointer is doing, from where it was pressed: a tick and a key.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    Move,
    /// The end of the note of this length.
    Resize(u32),
    Select,
    Bah,
    Seek,
}

pub struct NoteEditor {
    view: SequenceNotes,
    /// The other sounds an edit changes.
    shared: Vec<String>,
    /// What writing it out loses, and whether there is a reason to.
    losses: Option<String>,
    plain: bool,
    track: usize,
    /// The commands of the notes and bah points that are selected.
    selected: BTreeSet<usize>,
    /// Where they will be once the song has been loaded again.
    selecting: Option<Vec<(usize, u32, Option<u8>)>>,
    zoom: usize,
    snap: u32,
    /// The length and velocity of the next note.
    length: u32,
    velocity: u8,
    drag: Option<(Drag, Pos2)>,
    /// What is typed or dragged in the boxes for the notes selected, until it is let go of.
    velocity_box: Option<u8>,
    length_box: Option<u32>,
    offset: Vec2,
    scroll_to: Option<Vec2>,
    problem: Option<String>,
}

impl Default for NoteEditor {
    fn default() -> Self {
        Self {
            view: SequenceNotes::default(),
            shared: Vec::new(),
            losses: None,
            plain: true,
            track: usize::MAX,
            selected: BTreeSet::new(),
            selecting: None,
            zoom: 3,
            snap: 12,
            length: 24,
            velocity: 100,
            drag: None,
            velocity_box: None,
            length_box: None,
            offset: Vec2::ZERO,
            scroll_to: None,
            problem: None,
        }
    }
}

fn beats(ticks: u32) -> String {
    let beats = f64::from(ticks) / f64::from(SEQUENCE_BEAT) + 1.0;
    format!("{:.2}", beats).trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn key_name(key: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES.get(usize::from(key % 12)).copied().unwrap_or_default(), i32::from(key / 12) - 1)
}

fn moved(value: u32, by: i64) -> u32 {
    (i64::from(value) + by).clamp(0, i64::from(u32::MAX)) as u32
}

fn moved_key(key: u8, by: i32) -> u8 {
    (i32::from(key) + by).clamp(0, 127) as u8
}

impl NoteEditor {
    pub fn load(&mut self, song: Song, shared: Vec<String>) {
        self.losses = losses(&song.clone().midi("").losses);
        self.view = song.notes();
        self.shared = shared;
        let mut commands = BTreeSet::new();
        self.plain = self.view.notes.iter().all(|note| !note.fixed && commands.insert(note.command))
            && self.view.instruments.iter().all(|instrument| !instrument.fixed && instrument.shared.is_empty());
        self.drag = None;
        let selecting = self.selecting.take().unwrap_or_default();
        let notes = self.view.notes.iter().map(|note| (note.command, (note.track, note.start, Some(note.key))));
        let bahs = self.view.bahs.iter().map(|bah| (bah.command, (bah.track, bah.tick, None)));
        self.selected = notes.chain(bahs).filter(|(_, at)| selecting.contains(at)).map(|(command, _)| command).collect();
        if self.view.notes.iter().all(|note| note.track != self.track) && self.view.tracks.checked_shr(self.track as u32).unwrap_or(0) & 1 == 0 {
            self.show_track(self.view.notes.iter().map(|note| note.track).min().unwrap_or(0));
        }
    }

    pub fn instruments(&self) -> &[TrackInstrument] {
        &self.view.instruments
    }

    /// Has a track play another instrument, with the notes that are selected staying so.
    pub fn choosing(&self, track: usize, from: u32, to: u32) -> NoteAction {
        let notes = self.chosen().map(|note| (note.track, note.start, Some(note.key)));
        let selected = notes.chain(self.chosen_bahs().map(|bah| (bah.track, bah.tick, None))).collect();
        let edits = vec![SequenceEdit::Instrument { track, from, to }];
        NoteAction::Edit { edits, step: tr!("sounds.notes.step.instrument"), selected, moves: false }
    }

    pub fn looped(&self) -> Option<(u32, u32)> {
        self.view.looped
    }

    fn show_track(&mut self, track: usize) {
        self.track = track;
        self.selected.clear();
        let keys: Vec<f32> = self.notes().map(|note| f32::from(note.key)).collect();
        let middle = if keys.is_empty() { 60.0 } else { keys.iter().sum::<f32>() / keys.len() as f32 };
        self.scroll_to = Some(vec2(self.offset.x, ((127.0 - middle) * ROW + HEADER - HEIGHT / 2.0).max(0.0)));
    }

    fn notes(&self) -> impl Iterator<Item = &SequenceNote> {
        self.view.notes.iter().filter(|note| note.track == self.track)
    }

    fn chosen(&self) -> impl Iterator<Item = &SequenceNote> {
        // One in a passage that is repeated is there several times, and edited by its first.
        let mut seen = BTreeSet::new();
        self.view.notes.iter().filter(move |note| self.selected.contains(&note.command) && seen.insert(note.command))
    }

    /// Makes an edit, or says why not.
    pub fn apply(&mut self, edited: &mut ArchiveDoc, id: SoundId, action: NoteAction) {
        let current = edited.current.clone();
        let result = match action {
            NoteAction::WriteOut => {
                edited.with_change(|edits, base| edits.write_out(base, id, &current)).map(|made| (made, tr!("sounds.notes.step.write_out"), None))
            }
            NoteAction::Edit { edits: asked, step, selected, moves } => {
                edited.with_change(|edits, base| edits.edit_sequence(base, id, current.song(id)?, &asked)).and_then(|made| {
                    let counts = |view: &SequenceNotes| (view.notes.len(), view.bahs.len());
                    let view = made.1.song(id).map_err(|error| error.message)?.notes();
                    if moves && counts(&view) != counts(&self.view) {
                        self.problem = Some(tr!("sounds.notes.moves_out").to_owned());
                        return Err(String::new());
                    }
                    Ok((made, step, Some(selected)))
                })
            }
        };
        match result {
            Ok((made, step, selected)) => {
                (self.selecting, self.problem) = (selected, None);
                edited.take(step, made);
            }
            Err(reason) if reason.is_empty() => {}
            Err(reason) => self.problem = Some(tr!("sounds.notes.refused", reason)),
        }
    }

    /// Moves what is selected.
    fn moving(&self, ticks: i64, keys: i32) -> Option<NoteAction> {
        let first = self.chosen().map(|note| note.start).chain(self.chosen_bahs().map(|bah| bah.tick)).min()?;
        let ticks = ticks.max(-i64::from(first));
        let (lowest, highest) = (self.chosen().map(|note| note.key).min().unwrap_or(0), self.chosen().map(|note| note.key).max().unwrap_or(127));
        let keys = keys.clamp(-i32::from(lowest), 127 - i32::from(highest).min(127));
        let (mut edits, mut selected) = (Vec::new(), Vec::new());
        for note in self.chosen() {
            let SequenceNote { command, track, length, velocity, .. } = *note;
            let (start, key) = (moved(note.start, ticks), moved_key(note.key, keys));
            if ticks == 0 {
                edits.push(SequenceEdit::Change { command, keys, velocity, length });
            } else {
                edits.extend([SequenceEdit::Remove { command }, SequenceEdit::Add { track, start, length, key, velocity }]);
            }
            selected.push((track, start, Some(key)));
        }
        for bah in self.chosen_bahs() {
            let tick = moved(bah.tick, ticks);
            edits.extend([SequenceEdit::Remove { command: bah.command }, SequenceEdit::AddBah { track: bah.track, tick }]);
            selected.push((bah.track, tick, None));
        }
        (ticks != 0 || (keys != 0 && self.chosen().next().is_some())).then_some(NoteAction::Edit {
            edits,
            step: tr!("sounds.notes.step.move"),
            selected,
            moves: true,
        })
    }

    fn chosen_bahs(&self) -> impl Iterator<Item = &bigstar_formats::BahPoint> {
        let mut seen = BTreeSet::new();
        self.view.bahs.iter().filter(move |bah| self.selected.contains(&bah.command) && seen.insert(bah.command))
    }

    fn changing(&self, step: &'static str, change: impl Fn(&SequenceNote) -> (u8, u32)) -> Option<NoteAction> {
        let edits: Vec<_> = self
            .chosen()
            .filter(|note| change(note) != (note.velocity, note.length))
            .map(|note| {
                let (velocity, length) = change(note);
                SequenceEdit::Change { command: note.command, keys: 0, velocity, length }
            })
            .collect();
        let selected = self.chosen().map(|note| (note.track, note.start, Some(note.key))).collect();
        (!edits.is_empty()).then_some(NoteAction::Edit { edits, step, selected, moves: true })
    }

    fn deleting(&self) -> Option<NoteAction> {
        let edits: Vec<_> = self.selected.iter().map(|command| SequenceEdit::Remove { command: *command }).collect();
        (!edits.is_empty()).then_some(NoteAction::Edit { edits, step: tr!("sounds.notes.step.delete"), selected: Vec::new(), moves: false })
    }

    fn adding_bah(&self, tick: u32) -> NoteAction {
        // On the track the song has them on already, else the first there is.
        let track = self.view.bahs.first().map(|bah| bah.track);
        let track = track.unwrap_or((self.view.tracks.trailing_zeros() as usize).min(SOUND_TRACKS - 1));
        NoteAction::Edit {
            edits: vec![SequenceEdit::AddBah { track, tick }],
            step: tr!("sounds.notes.step.add_bah"),
            selected: vec![(track, tick, None)],
            moves: false,
        }
    }

    fn snapped(&self, tick: f32) -> u32 {
        (tick.max(0.0) / self.snap as f32).round() as u32 * self.snap
    }

    /// Shows the notes, with the playback at tick `at`. The answer is what to do to them, and where to play from.
    pub fn ui(&mut self, ui: &mut Ui, at: u32, playing: bool) -> (Option<NoteAction>, Option<u32>) {
        controls::section(ui, tr!("sounds.notes.title"), |ui| {
            let mut action = self.bar(ui, at);
            let (asked, seek) = self.canvas(ui, at, playing);
            action = asked.or(action);
            if let Some(problem) = &self.problem {
                controls::error_text(ui, problem);
            }
            let times = self.selected.iter().map(|command| {
                let notes = self.view.notes.iter().filter(|note| note.command == *command).count();
                notes.max(self.view.bahs.iter().filter(|bah| bah.command == *command).count())
            });
            if let Some(count @ 2..) = times.max() {
                controls::warning_text(ui, tr!("sounds.notes.repeated", count));
            }
            if !self.shared.is_empty() {
                controls::warning_text(ui, tr!("sounds.notes.shared", list = self.shared.join(", ")));
            }
            if !self.plain {
                ui.weak(tr!("sounds.notes.written_plain"));
                let hint = match &self.losses {
                    Some(lost) => format!("{}\n\n{}\n{lost}", tr!("sounds.notes.write_out_hint"), tr!("sounds.notes.write_out_loses")),
                    None => tr!("sounds.notes.write_out_hint").to_owned(),
                };
                if Button::new(tr!("sounds.notes.write_out")).show(ui).on_hover_text(hint).clicked() {
                    action = Some(NoteAction::WriteOut);
                }
            }
            if self.notes().any(|note| note.fixed) {
                ui.weak(tr!("sounds.notes.fixed"));
            }
            if let Some((start, end)) = self.view.looped {
                ui.weak(tr!("sounds.notes.loop", start = beats(start), end = beats(end)));
            }
            ui.weak(tr!("sounds.notes.help"));
            (action, seek)
        })
    }

    fn bar(&mut self, ui: &mut Ui, at: u32) -> Option<NoteAction> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let name = |track: usize| tr!("sounds.track", number = track + 1);
            let mut track = self.track;
            controls::drop_down("sound-notes-track").selected_text(name(track)).width(90.0).show_ui(ui, |ui| {
                for other in (0..SOUND_TRACKS).filter(|other| self.view.tracks >> other & 1 != 0) {
                    ui.choice_value(&mut track, other, name(other));
                }
            });
            if track != self.track {
                self.show_track(track);
            }
            ui.label(tr!("sounds.notes.snap"));
            let name = |snap: u32| match SEQUENCE_BEAT / snap {
                1 => tr!("sounds.notes.beat").to_owned(),
                SEQUENCE_BEAT => tr!("sounds.notes.snap_off").to_owned(),
                part => tr!("sounds.notes.beat_part", part),
            };
            controls::drop_down("sound-notes-snap").selected_text(name(self.snap)).width(90.0).show_ui(ui, |ui| {
                for snap in SNAPS {
                    ui.choice_value(&mut self.snap, snap, name(snap));
                }
            });
            if controls::icon_button(ui, icons::ZOOM_OUT, tr!("zoom_canvas.zoom_out")).clicked() {
                self.zoom_to(self.zoom.saturating_sub(1), 0.0);
            }
            if controls::icon_button(ui, icons::ZOOM_IN, tr!("zoom_canvas.zoom_in")).clicked() {
                self.zoom_to(self.zoom + 1, 0.0);
            }
            if Button::new(tr!("sounds.notes.add_bah")).show(ui).on_hover_text(tr!("sounds.notes.add_bah_hint")).clicked() {
                action = Some(self.adding_bah(self.snapped(at as f32)));
            }
            let first = self.chosen().next().copied();
            if let Some(first) = first {
                ui.label(tr!("sounds.notes.velocity"));
                let mut velocity = self.velocity_box.unwrap_or(first.velocity);
                let response = ui.add(controls::number(&mut velocity).range(1..=127));
                if response.changed() {
                    self.velocity_box = Some(velocity);
                }
                if !response.dragged() && !response.has_focus() && self.velocity_box.take().is_some() {
                    self.velocity = velocity;
                    action = self.changing(tr!("sounds.notes.step.velocity"), |note| (velocity, note.length));
                }
                ui.label(tr!("sounds.notes.length"));
                let mut length = self.length_box.unwrap_or(first.length);
                let response = ui.add(controls::number(&mut length).range(1..=100_000));
                if response.changed() {
                    self.length_box = Some(length);
                }
                if !response.dragged() && !response.has_focus() && self.length_box.take().is_some() {
                    self.length = length;
                    action = self.changing(tr!("sounds.notes.step.length"), |note| (note.velocity, length));
                }
            } else {
                (self.velocity_box, self.length_box) = (None, None);
            }
            if Button::new(tr!("sounds.notes.delete")).enabled(!self.selected.is_empty()).show(ui).clicked() {
                action = self.deleting();
            }
        });
        action
    }

    /// Zooms with what is `across` points into the view staying where it is.
    fn zoom_to(&mut self, zoom: usize, across: f32) {
        let zoom = zoom.min(ZOOMS.len() - 1);
        let tick = (self.offset.x + across) / self.scale();
        self.zoom = zoom;
        self.scroll_to = Some(vec2((tick * self.scale() - across).max(0.0), self.offset.y));
    }

    fn scale(&self) -> f32 {
        ZOOMS.get(self.zoom).copied().unwrap_or(1.0)
    }

    fn canvas(&mut self, ui: &mut Ui, at: u32, playing: bool) -> (Option<NoteAction>, Option<u32>) {
        let scale = self.scale();
        // Room after the end to go on in.
        let size = vec2(KEYS + (self.view.end + 8 * SEQUENCE_BEAT) as f32 * scale, HEADER + 128.0 * ROW);
        let mut area = egui::ScrollArea::both().id_salt("sound-notes").auto_shrink([false, false]).max_height(HEIGHT).min_scrolled_height(HEIGHT);
        let width = ui.available_width() - KEYS;
        let playhead = at as f32 * scale - self.offset.x;
        if playing && self.drag.is_none() && self.scroll_to.is_none() && !(0.0..width).contains(&playhead) {
            self.scroll_to = Some(vec2(at as f32 * scale, self.offset.y));
        }
        if let Some(offset) = self.scroll_to.take() {
            area = area.scroll_offset(offset);
        }
        let (mut action, mut seek, mut zoom) = (None, None, None);
        let output = area.show(ui, |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, tr!("sounds.notes.canvas")));
            let clip = ui.clip_rect();
            let place = Place { origin: rect.min + vec2(KEYS, HEADER), top: clip.top().max(rect.top()), scale };
            (action, seek) = self.pointer(ui, &response, &place);
            if response.hovered() {
                let factor = ui.input(|i| i.zoom_delta());
                if (factor - 1.0).abs() > 0.01
                    && let Some(pointer) = response.hover_pos()
                {
                    zoom = Some((if factor > 1.0 { self.zoom + 1 } else { self.zoom.saturating_sub(1) }, pointer.x - clip.left() - KEYS));
                }
                if !ui.ctx().egui_wants_keyboard_input() {
                    action = self.keys(ui).or(action.take());
                }
            }
            self.paint(ui, rect, clip, &place, response.interact_pointer_pos(), at);
        });
        self.offset = output.state.offset;
        if let Some((zoom, across)) = zoom {
            self.zoom_to(zoom, across);
        }
        (action, seek)
    }

    fn keys(&mut self, ui: &Ui) -> Option<NoteAction> {
        if self.selected.is_empty() {
            return None;
        }
        // Taken, so that the page does not scroll as well.
        let pressed = |key: Key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        let snap = i64::from(self.snap);
        if pressed(Key::Delete) || pressed(Key::Backspace) {
            return self.deleting();
        }
        if pressed(Key::Escape) {
            self.selected.clear();
        }
        let moves = [(Key::ArrowLeft, -snap, 0), (Key::ArrowRight, snap, 0), (Key::ArrowUp, 0, 1), (Key::ArrowDown, 0, -1)];
        moves.into_iter().find(|(key, ..)| pressed(*key)).and_then(|(_, ticks, keys)| self.moving(ticks, keys))
    }

    /// How far a drag has gone, in ticks that keep to the snap, and in keys.
    fn dragged(&self, from: Pos2, to: Pos2) -> (i64, i32) {
        let snap = self.snap as f32;
        (((to.x - from.x) / snap).round() as i64 * i64::from(self.snap), (to.y.floor() - from.y.floor()) as i32)
    }

    fn pointer(&mut self, ui: &Ui, response: &egui::Response, place: &Place) -> (Option<NoteAction>, Option<u32>) {
        let Some(pointer) = response.interact_pointer_pos().or(response.hover_pos()) else { return (None, None) };
        let here = place.at(pointer);
        let add = ui.input(|i| i.modifiers.shift || i.modifiers.command);
        let note = self.note_at(pointer, place);
        let (ruler, bahs) = (pointer.y < place.top + RULER, pointer.y < place.top + HEADER);
        let bah = self.view.bahs.iter().find(|bah| (place.x(bah.tick) - pointer.x).abs() <= 6.0).map(|bah| bah.command);
        let end = note.is_some_and(|note| pointer.x > place.x(note.start + note.length) - GRIP);
        if response.hovered() && !bahs && note.is_some() {
            ui.set_cursor_icon(if end { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::Grab });
        }
        // A quick click can be over within the frame, with the button up again.
        let pressed = response.contains_pointer() && ui.input(|i| i.pointer.primary_pressed());
        if pressed {
            self.problem = None;
            let hit = if ruler {
                None
            } else if bahs {
                bah
            } else {
                note.map(|note| note.command)
            };
            match hit {
                Some(command) if add => {
                    if !self.selected.remove(&command) {
                        self.selected.insert(command);
                    }
                }
                Some(command) if !self.selected.contains(&command) => self.selected = [command].into(),
                None if !add && !ruler => self.selected.clear(),
                _ => {}
            }
            let drag = match (ruler, bahs, note) {
                (true, ..) => Drag::Seek,
                (_, true, _) => Drag::Bah,
                (.., Some(note)) if end => Drag::Resize(note.length),
                (.., Some(_)) => Drag::Move,
                _ => Drag::Select,
            };
            self.drag = Some((drag, here));
        }
        if response.double_clicked() && !ruler {
            self.drag = None;
            if bahs {
                return (bah.is_none().then(|| self.adding_bah(self.snapped(here.x))), None);
            }
            if note.is_some() {
                return (None, None);
            }
            // Where the pointer is within the snap, rather than the nearest line, so that the note is under it.
            let (track, start, key) = (self.track, here.x.max(0.0) as u32 / self.snap * self.snap, here.y as u8);
            let add = SequenceEdit::Add { track, start, length: self.length, key, velocity: self.velocity };
            let step = tr!("sounds.notes.step.add");
            return (Some(NoteAction::Edit { edits: vec![add], step, selected: vec![(track, start, Some(key))], moves: false }), None);
        }
        let Some((drag, from)) = self.drag else { return (None, None) };
        if drag == Drag::Seek {
            if !response.is_pointer_button_down_on() {
                self.drag = None;
            }
            return (None, (pressed || response.is_pointer_button_down_on()).then_some(here.x.max(0.0) as u32));
        }
        if response.is_pointer_button_down_on() {
            return (None, None);
        }
        self.drag = None;
        // A hand that shakes in a click moves nothing.
        if !response.drag_stopped() {
            return (None, None);
        }
        let (ticks, keys) = self.dragged(from, here);
        let action = match drag {
            Drag::Move => self.moving(ticks, keys),
            Drag::Bah => self.moving(ticks, 0),
            Drag::Resize(length) => {
                self.length = moved(length, ticks).max(1);
                self.changing(tr!("sounds.notes.step.length"), |note| (note.velocity, moved(note.length, ticks).max(1)))
            }
            Drag::Select => {
                let (left, right) = (from.x.min(here.x), from.x.max(here.x));
                let (low, high) = (from.y.min(here.y).floor(), from.y.max(here.y).floor());
                let within = |note: &&SequenceNote| {
                    let key = f32::from(note.key);
                    !note.fixed && (low..=high).contains(&key) && (note.start as f32) < right && (note.start + note.length) as f32 > left
                };
                let found: Vec<usize> = self.notes().filter(within).map(|note| note.command).collect();
                self.selected.extend(found);
                None
            }
            Drag::Seek => None,
        };
        (action, None)
    }

    fn note_at(&self, pointer: Pos2, place: &Place) -> Option<SequenceNote> {
        self.notes().filter(|note| !note.fixed && place.note(note).contains(pointer)).last().copied()
    }

    fn paint(&self, ui: &Ui, rect: Rect, clip: Rect, place: &Place, pointer: Option<Pos2>, at: u32) {
        let t = Tokens::get(ui.ctx());
        let painter = ui.painter();
        painter.rect_filled(rect.intersect(clip), 0.0, t.well);
        let across = |tick: u32| place.x(tick);
        for key in 0..128u8 {
            let top = place.y(key);
            if matches!(key % 12, 1 | 3 | 6 | 8 | 10) {
                painter.rect_filled(Rect::from_x_y_ranges(clip.x_range(), top..=top + ROW), 0.0, t.surface);
            }
            if key % 12 == 0 {
                painter.hline(clip.x_range(), top + ROW, Stroke::new(1.0, t.border));
            }
        }
        // The lines in sight, no closer than can be told apart.
        let mut step = self.snap;
        while step as f32 * place.scale < 8.0 {
            step = if step < SEQUENCE_BEAT { SEQUENCE_BEAT } else { step * 2 };
        }
        let first = (place.at(clip.min).x.max(0.0) as u32) / step * step;
        let last = place.at(clip.max).x.max(0.0) as u32;
        let bar = 4 * SEQUENCE_BEAT;
        for tick in (first..=last).step_by(step as usize) {
            let color = if tick % SEQUENCE_BEAT == 0 { t.border_strong } else { t.border };
            painter.vline(across(tick), clip.y_range(), Stroke::new(if tick % bar == 0 { 1.5 } else { 0.5 }, color));
        }
        for note in self.view.notes.iter().filter(|note| note.track != self.track) {
            painter.rect_filled(place.note(note), 1.0, t.border_strong.gamma_multiply(0.5));
        }
        let drag = self.drag.zip(pointer).map(|((drag, from), pointer)| (drag, from, place.at(pointer)));
        let (ticks, keys) = drag.map_or((0, 0), |(_, from, to)| self.dragged(from, to));
        let drag_kind = drag.map(|(drag, ..)| drag);
        for note in self.notes() {
            let (mut shown, selected) = (*note, self.selected.contains(&note.command));
            match drag_kind.filter(|_| selected) {
                Some(Drag::Move) => (shown.start, shown.key) = (moved(note.start, ticks), moved_key(note.key, keys)),
                Some(Drag::Resize(_)) => shown.length = moved(note.length, ticks).max(1),
                _ => {}
            }
            let body = place.note(&shown);
            if !body.intersects(clip) {
                continue;
            }
            // The louder, the stronger.
            let fill = t.primary.gamma_multiply(0.35 + 0.65 * f32::from(note.velocity) / 127.0);
            painter.rect_filled(body, 2.0, if note.fixed { t.border_strong } else { fill });
            if note.fixed {
                let within = painter.with_clip_rect(body.intersect(clip));
                let mut x = body.left() - ROW;
                while x < body.right().min(clip.right()) {
                    within.line_segment([pos2(x, body.bottom()), pos2(x + ROW, body.top())], Stroke::new(1.0, t.muted));
                    x += 5.0;
                }
            }
            let edge = if selected { Stroke::new(2.0, t.foreground) } else { Stroke::new(1.0, t.border_strong) };
            painter.rect_stroke(body, 2.0, edge, StrokeKind::Inside);
        }
        if let Some((Drag::Select, from, to)) = drag {
            let corner = |at: Pos2| pos2(place.origin.x + at.x * place.scale, place.origin.y + (128.0 - at.y) * ROW);
            let over = Rect::from_two_pos(corner(from), corner(to));
            painter.rect(over, 0.0, t.primary.gamma_multiply(0.15), Stroke::new(1.0, t.primary), StrokeKind::Inside);
        }

        // What stays in sight over the rest: the beats, the loop and the bah points, then the keys.
        let head = Rect::from_min_max(pos2(clip.left(), place.top), pos2(clip.right(), place.top + HEADER));
        painter.rect_filled(head, 0.0, t.surface_raised);
        if let Some((start, end)) = self.view.looped {
            let looped = Rect::from_x_y_ranges(across(start)..=across(end), place.top..=place.top + RULER);
            painter.rect_filled(looped, 0.0, t.primary_subtle);
            for tick in [start, end] {
                painter.vline(across(tick), clip.y_range(), Stroke::new(2.0, t.success));
            }
        }
        let small = FontId::proportional(10.0);
        let mut apart = SEQUENCE_BEAT;
        while (apart as f32) * place.scale < 34.0 {
            apart *= if apart < bar { 4 } else { 2 };
        }
        for tick in (first / apart * apart..=last).step_by(apart as usize) {
            painter.text(pos2(across(tick) + 3.0, place.top + RULER / 2.0), Align2::LEFT_CENTER, beats(tick), small.clone(), t.muted);
        }
        painter.hline(clip.x_range(), head.bottom(), Stroke::new(1.0, t.border_strong));
        for bah in &self.view.bahs {
            let selected = self.selected.contains(&bah.command);
            let shift = if selected && matches!(drag_kind, Some(Drag::Bah | Drag::Move)) { ticks } else { 0 };
            let middle = pos2(across(moved(bah.tick, shift)), place.top + RULER + BAHS / 2.0);
            let points = [vec2(0.0, -6.0), vec2(5.0, 0.0), vec2(0.0, 6.0), vec2(-5.0, 0.0)].map(|to| middle + to).to_vec();
            let edge = if selected { Stroke::new(2.0, t.foreground) } else { Stroke::new(1.0, t.border_strong) };
            painter.add(egui::Shape::convex_polygon(points, t.warning, edge));
            painter.vline(middle.x, head.bottom()..=clip.bottom(), Stroke::new(1.0, t.warning.gamma_multiply(0.4)));
        }
        painter.vline(across(at), clip.y_range(), Stroke::new(2.0, t.danger));
        let side = Rect::from_min_max(pos2(clip.left(), head.bottom()), pos2(clip.left() + KEYS, clip.bottom()));
        let keys = painter.with_clip_rect(side.intersect(clip));
        keys.rect_filled(side, 0.0, t.surface_raised);
        for key in 0..128u8 {
            let row = Rect::from_x_y_ranges(side.x_range(), place.y(key)..=place.y(key) + ROW);
            let black = matches!(key % 12, 1 | 3 | 6 | 8 | 10);
            keys.rect_filled(row.shrink(0.5), 0.0, if black { Color32::from_gray(50) } else { Color32::from_gray(235) });
            if key % 12 == 0 {
                keys.text(
                    row.right_center() - vec2(3.0, 0.0),
                    Align2::RIGHT_CENTER,
                    key_name(key),
                    FontId::proportional(9.0),
                    Color32::from_gray(30),
                );
            }
        }
        painter.rect_filled(Rect::from_min_size(head.min, vec2(KEYS, HEADER)), 0.0, t.surface_raised);
        painter.text(
            pos2(head.left() + 4.0, place.top + RULER + BAHS / 2.0),
            Align2::LEFT_CENTER,
            tr!("sounds.notes.bah"),
            FontId::proportional(11.0),
            t.foreground,
        );
    }
}

/// Where ticks and keys are on screen.
struct Place {
    /// Of the first tick, and the top of the highest key.
    origin: Pos2,
    /// Of what stays in sight above the notes.
    top: f32,
    scale: f32,
}

impl Place {
    fn x(&self, tick: u32) -> f32 {
        self.origin.x + tick as f32 * self.scale
    }

    fn y(&self, key: u8) -> f32 {
        self.origin.y + (127.0 - f32::from(key)) * ROW
    }

    fn note(&self, note: &SequenceNote) -> Rect {
        Rect::from_min_size(pos2(self.x(note.start), self.y(note.key)), vec2((note.length as f32 * self.scale).max(3.0), ROW))
    }

    /// The tick and the key under a place, and how far into them.
    fn at(&self, pos: Pos2) -> Pos2 {
        pos2((pos.x - self.origin.x) / self.scale, (128.0 - (pos.y - self.origin.y) / ROW).clamp(0.0, 127.99))
    }
}
