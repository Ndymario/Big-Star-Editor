//! Songs and sound effects as MIDI files: writing one out, and a file on its way in to take a sound's place.

use std::sync::Arc;

use bigstar_formats::{
    Bank, Instrument, MidiChoice, MidiLoss, MidiProblem, MidiSong, SEQUENCE_BEAT, SoundArchive, SoundEdits, SoundEnding, SoundId, SoundPlayback,
    SoundTimeline, Voice, VoiceKind, parse_bank, parse_midi_song,
};
use egui::Ui;

use crate::controls::{self, Button};
use crate::i18n::tr;
use crate::services::Services;
use crate::sound_edits::{ArchiveDoc, ImportChoice, bytes};
use crate::sounds::file_name;

/// Has the person save a sound as a MIDI file; the answer is what that leaves out of it.
pub fn export_midi(archive: &SoundArchive, id: SoundId, name: &str, services: &dyn Services) -> Result<Option<String>, String> {
    let export = archive.song(id).map_err(|error| error.message)?.midi(name);
    services.save_file(tr!("sounds.midi.export"), &format!("{}.mid", file_name(name)), "mid", &export.bytes)?;
    Ok(losses(&export.losses).map(|lost| format!("{}\n{lost}", tr!("sounds.midi.lost"))))
}

/// What notes on their own do not say of a sound, a line each.
pub fn losses(losses: &[MidiLoss]) -> Option<String> {
    let lost = losses.iter().map(|loss| match loss {
        MidiLoss::Random => tr!("sounds.midi.lost_random").to_owned(),
        MidiLoss::Conditional => tr!("sounds.midi.lost_conditional").to_owned(),
        MidiLoss::FromGame => tr!("sounds.midi.lost_from_game").to_owned(),
        MidiLoss::Held(count) => tr!("sounds.midi.lost_held", count),
        MidiLoss::Uneven => tr!("sounds.midi.lost_uneven").to_owned(),
        MidiLoss::Endless => tr!("sounds.midi.lost_endless").to_owned(),
    });
    let lost: Vec<String> = lost.collect();
    (!lost.is_empty()).then(|| lost.join("\n"))
}

fn problem(problem: MidiProblem) -> &'static str {
    match problem {
        MidiProblem::NotMidi => tr!("sounds.midi.not_midi"),
        MidiProblem::Separate => tr!("sounds.midi.separate"),
        MidiProblem::Damaged => tr!("sounds.midi.damaged"),
        MidiProblem::Empty => tr!("sounds.midi.empty"),
        MidiProblem::TooLong => tr!("sounds.midi.too_long"),
    }
}

/// What a sound takes now: its commands, and all that is loaded for it.
#[derive(Clone, Copy, Default)]
struct Weight {
    notes: usize,
    memory: usize,
    crowded: usize,
}

impl Weight {
    fn of(archive: &SoundArchive, id: SoundId, crowded: usize) -> Self {
        let file = match id {
            SoundId::Sequence(index) => archive.sequences.get(index).and_then(Option::as_ref).map(|song| song.file),
            SoundId::Effect { set, .. } => archive.sets.get(set).and_then(Option::as_ref).map(|set| set.file),
            SoundId::Sample { .. } => None,
        };
        let notes = file.and_then(|file| archive.file(file).ok()).map_or(0, <[u8]>::len);
        Self { notes, memory: archive.loaded_size(id), crowded }
    }
}

/// A MIDI file that is to take a sound's place, and how.
pub struct MidiImport {
    file: String,
    song: MidiSong,
    id: SoundId,
    bank: u16,
    /// The bank read, to say what each instrument is.
    voices: Bank,
    instruments: Vec<u16>,
    looped: bool,
    /// The loop, in beats.
    start: f64,
    end: f64,
    was: Weight,
    /// The archive this was tried in, and what came of it.
    over: Arc<SoundArchive>,
    made: Result<(SoundEdits, Arc<SoundArchive>), String>,
}

pub fn read_bank(archive: &SoundArchive, bank: u16) -> Result<Bank, String> {
    let info = archive.banks.get(usize::from(bank)).and_then(Option::as_ref).ok_or(tr!("sounds.missing"))?;
    archive.file(info.file).and_then(parse_bank).map_err(|error| error.message)
}

/// What each instrument of a bank is, for a list to pick from.
pub fn instrument_choices(archive: &SoundArchive, bank: u16, voices: &Bank) -> Vec<(u32, String)> {
    let waves = archive.banks.get(usize::from(bank)).and_then(Option::as_ref).map(|bank| bank.wave_archives);
    let single = |voice: &Voice| match voice.kind {
        VoiceKind::Psg => tr!("sounds.midi.instrument_square").to_owned(),
        VoiceKind::Noise => tr!("sounds.midi.instrument_noise").to_owned(),
        _ => {
            let waves = waves.and_then(|waves| *waves.get(usize::from(voice.archive))?);
            match waves.and_then(|waves| archive.wave_archives.get(usize::from(waves))?.as_ref()) {
                Some(waves) => tr!("sounds.sample_of", number = voice.wave, archive = waves.name),
                None => tr!("sounds.midi.instrument").to_owned(),
            }
        }
    };
    let kinds = voices.instruments.iter().enumerate().filter_map(|(number, instrument)| {
        let kind = match instrument {
            Instrument::Empty => return None,
            Instrument::Single(voice) => single(voice),
            Instrument::Split(_) => tr!("sounds.midi.instrument_split").to_owned(),
            Instrument::Drums { low, voices } => {
                tr!("sounds.midi.instrument_drums", low, high = usize::from(*low) + voices.len().saturating_sub(1))
            }
        };
        Some((number as u32, kind))
    });
    kinds.collect()
}

impl MidiImport {
    pub fn new(doc: &ArchiveDoc, id: SoundId, file: String, bytes: &[u8]) -> Result<Self, String> {
        let song = parse_midi_song(bytes).map_err(problem)?;
        let archive = &doc.current;
        let bank = archive.settings(id).ok_or(tr!("sounds.missing"))?.bank;
        let voices = read_bank(archive, bank)?;
        let old = archive.song(id).ok().map(|song| SoundPlayback::new(Arc::new(song)).timeline());
        // The loop the file marks; else, for a sound that repeated, all of it.
        let (start, end) = song.looped.unwrap_or((0, song.end));
        let repeated = old.is_some_and(|old| old.ending != SoundEnding::Stops);
        let beats = |ticks: u32| f64::from(ticks) / f64::from(SEQUENCE_BEAT);
        let mut import = Self {
            file,
            instruments: song.instruments(&voices),
            looped: song.looped.is_some() || repeated,
            start: beats(start),
            end: beats(end),
            song,
            id,
            bank,
            voices,
            was: Weight::of(archive, id, old.map_or(0, |old| old.crowded)),
            over: archive.clone(),
            made: Err(String::new()),
        };
        import.make(doc);
        Ok(import)
    }

    fn looped(&self) -> Option<(u32, u32)> {
        let ticks = |beats: f64| (beats * f64::from(SEQUENCE_BEAT)).round() as u32;
        self.looped.then(|| (ticks(self.start), ticks(self.end)))
    }

    fn make(&mut self, doc: &ArchiveDoc) {
        self.over = doc.current.clone();
        let choice = MidiChoice { instruments: self.instruments.clone(), looped: self.looped() };
        self.made = doc.with_change(|edits, base| {
            edits.replace_sequence(base, self.id, |at| self.song.encode(&choice, at))?;
            match doc.current.settings(self.id) {
                Some(settings) if settings.bank != self.bank => {
                    edits.set_settings(base, self.id, bigstar_formats::SequenceSettings { bank: self.bank, ..settings })
                }
                _ => Ok(()),
            }
        });
    }

    /// The archive with the new notes in it, to hear them from.
    pub fn archive(&mut self, doc: &ArchiveDoc) -> Option<&Arc<SoundArchive>> {
        if !Arc::ptr_eq(&self.over, &doc.current) {
            self.make(doc);
        }
        self.made.as_ref().ok().map(|(_, archive)| archive)
    }

    pub fn apply(self, doc: &mut ArchiveDoc) {
        if let Ok(made) = self.made {
            doc.take(tr!("sounds.step.midi"), made);
        }
    }

    /// `timeline` is of the new notes, which are what plays while this is open.
    pub fn ui(&mut self, ui: &mut Ui, doc: &ArchiveDoc, timeline: SoundTimeline) -> Option<ImportChoice> {
        let mut choice = None;
        controls::section(ui, tr!("sounds.midi.title"), |ui| {
            let beats = f64::from(self.song.end) / f64::from(SEQUENCE_BEAT);
            ui.label(&self.file);
            ui.weak(tr!("sounds.midi.file", format = self.song.format, notes = self.song.notes, beats = format!("{beats:.0}")));
            let before = (self.bank, self.instruments.clone(), self.looped, self.start, self.end);
            egui::Grid::new("midi-import").num_columns(3).spacing([16.0, 6.0]).show(ui, |ui| self.rows(ui, doc, beats, timeline));
            if before != (self.bank, self.instruments.clone(), self.looped, self.start, self.end) {
                self.make(doc);
            }
            self.notices(ui, doc, timeline);
            match &self.made {
                Ok(_) => drop(ui.weak(tr!("sounds.midi.hear"))),
                Err(error) => drop(controls::error_text(ui, error)),
            }
            ui.horizontal(|ui| {
                if Button::new(tr!("sounds.replace.apply")).primary().enabled(self.made.is_ok()).show(ui).clicked() {
                    choice = Some(ImportChoice::Apply);
                }
                if Button::new(tr!("common.cancel")).show(ui).clicked() {
                    choice = Some(ImportChoice::Cancel);
                }
            });
        });
        choice
    }

    fn rows(&mut self, ui: &mut Ui, doc: &ArchiveDoc, beats: f64, timeline: SoundTimeline) {
        const WIDTH: f32 = 240.0;
        ui.weak(tr!("sounds.fact.bank"));
        let banks: Vec<(u32, &str)> =
            doc.current.banks.iter().enumerate().filter_map(|(number, bank)| Some((number as u32, bank.as_ref()?.name.as_str()))).collect();
        if let Some(bank) = controls::filtered_choice("midi-bank", &banks, tr!("sounds.filter_banks")).width(WIDTH).show(ui, Some(self.bank.into()))
            && let Ok(voices) = read_bank(&doc.current, bank as u16)
        {
            (self.bank, self.instruments, self.voices) = (bank as u16, self.song.instruments(&voices), voices);
        }
        ui.end_row();
        let kinds = instrument_choices(&doc.current, self.bank, &self.voices);
        for (at, (program, instrument)) in self.song.programs.iter().zip(&mut self.instruments).enumerate() {
            if program.keys.is_empty() {
                continue;
            }
            let number = program.number;
            ui.weak(if program.drums { tr!("sounds.midi.drums", number) } else { tr!("sounds.midi.program", number) });
            let picker = controls::filtered_choice(("midi-instrument", at), &kinds, tr!("sounds.midi.filter")).width(WIDTH);
            if let Some(picked) = picker.show(ui, Some((*instrument).into())) {
                *instrument = picked as u16;
            }
            let silent = program.silent(&self.voices, *instrument);
            if !kinds.iter().any(|(number, _)| *number == u32::from(*instrument)) {
                controls::warning_text(ui, tr!("sounds.midi.missing"));
            } else if silent > 0 {
                controls::warning_text(ui, tr!("sounds.midi.some_silent", count = silent));
            } else if program.drums && matches!(self.voices.instruments.get(usize::from(*instrument)), Some(Instrument::Single(_))) {
                controls::warning_text(ui, tr!("sounds.midi.not_drums"));
            } else {
                ui.weak(tr!("sounds.midi.notes", count = program.notes()));
            }
            ui.end_row();
        }
        ui.weak(tr!("sounds.loop"));
        ui.horizontal(|ui| {
            controls::checkbox(ui, &mut self.looped, tr!("sounds.replace.loops"));
            ui.add_enabled_ui(self.looped, |ui| {
                // A loop of a beat at least: one of no length would hang the song.
                let last = beats.max(self.end);
                ui.label(tr!("sounds.midi.from"));
                ui.add(controls::number(&mut self.start).range(0.0..=(self.end - 1.0).max(0.0)).max_decimals(3).clamp_existing_to_range(false));
                ui.label(tr!("sounds.midi.to"));
                ui.add(
                    controls::number(&mut self.end)
                        .range(self.start + 1.0..=last.max(self.start + 1.0))
                        .max_decimals(3)
                        .clamp_existing_to_range(false),
                );
            });
        });
        ui.end_row();
        let Ok((_, archive)) = &self.made else { return };
        let now = Weight::of(archive, self.id, timeline.crowded);
        ui.weak(tr!("sounds.midi.size_name"));
        ui.label(tr!("sounds.midi.size", new = bytes(now.notes), old = bytes(self.was.notes)));
        ui.end_row();
        ui.weak(tr!("sounds.midi.memory"));
        ui.label(tr!("sounds.midi.memory_value", new = bytes(now.memory), old = bytes(self.was.memory)));
        ui.end_row();
        ui.weak(tr!("sounds.midi.channels"));
        let player = archive.settings(self.id).and_then(|settings| archive.players.get(usize::from(settings.player))?.as_ref());
        // A player with no channels of its own named has them all.
        let limit = player.map(|player| player.channels.count_ones()).filter(|count| *count > 0).unwrap_or(16);
        ui.label(tr!("sounds.midi.channels_value", most = self.song.most, limit));
        ui.end_row();
    }

    fn notices(&self, ui: &mut Ui, doc: &ArchiveDoc, timeline: SoundTimeline) {
        let song = &self.song;
        match timeline.crowded {
            0 => drop(ui.weak(tr!("sounds.midi.crowded_none"))),
            count => drop(controls::warning_text(ui, tr!("sounds.midi.crowded", count, old = self.was.crowded))),
        }
        if song.channels_left_out > 0 {
            controls::warning_text(ui, tr!("sounds.midi.tracks", count = song.channels_left_out));
        }
        let shared = doc.current.songs_with(self.id);
        if !shared.is_empty() {
            let name = |index: &usize| doc.current.sequences.get(*index).and_then(Option::as_ref).map_or("", |song| song.name.as_str());
            controls::warning_text(ui, tr!("sounds.midi.shared", list = shared.iter().map(name).collect::<Vec<_>>().join(", ")));
        }
        if let Some((_, end)) = self.looped()
            && let count @ 1.. = song.notes_after(end)
        {
            ui.weak(tr!("sounds.midi.cut", count));
        }
        if matches!(self.id, SoundId::Sequence(_)) {
            ui.weak(if song.bahs == 0 { tr!("sounds.midi.no_bahs").to_owned() } else { tr!("sounds.midi.bahs", count = song.bahs) });
        }
        if song.moved > 0 {
            ui.weak(tr!("sounds.midi.moved", count = song.moved));
        }
        if song.tempo_rounded {
            ui.weak(tr!("sounds.midi.tempo"));
        }
        if !song.ignored.is_empty() {
            let list: Vec<String> = song.ignored.iter().map(u8::to_string).collect();
            ui.weak(tr!("sounds.midi.ignored", list = list.join(", ")));
        }
    }
}
