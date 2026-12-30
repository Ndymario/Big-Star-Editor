//! What is edited in the sound archives: each archive's unsaved edits with their undo, a WAV file on its way in as a
//! sample, and whether the game has the memory for what comes of them.

use std::collections::VecDeque;
use std::sync::Arc;

use bigstar_formats::{
    SequenceSettings, SoundArchive, SoundEdits, SoundId, SoundMemory, WavProblem, WavSound, WaveChoice, WaveEncoding, WaveInfo, encode_wave,
    parse_wav, wave_infos, wave_rate,
};
use bigstar_protocol::LevelSounds;
use egui::Ui;

use crate::controls::{self, Button, Choice as _};
use crate::history::{History, Snapshots};
use crate::i18n::tr;
use crate::session::Session;

/// An archive with what is changed in it. Every sound opened from it shows and edits this one.
pub struct ArchiveDoc {
    /// As the project last gave it.
    disk: Arc<SoundArchive>,
    /// What the edits are made to.
    base: Arc<SoundArchive>,
    edits: SoundEdits,
    /// The base with the edits in it.
    pub current: Arc<SoundArchive>,
    saved: SoundEdits,
    /// Saves not answered yet, oldest first, and the last one that was.
    writing: VecDeque<(SoundEdits, Arc<SoundArchive>)>,
    written: Option<Arc<SoundArchive>>,
    history: History<SoundEdits>,
}

impl ArchiveDoc {
    pub fn new(disk: Arc<SoundArchive>) -> Self {
        Self {
            base: disk.clone(),
            current: disk.clone(),
            disk,
            edits: SoundEdits::default(),
            saved: SoundEdits::default(),
            writing: VecDeque::new(),
            written: None,
            history: History::default(),
        }
    }

    pub fn dirty(&self) -> bool {
        self.edits != self.saved
    }

    pub fn edited(&self) -> bool {
        !self.edits.is_empty()
    }

    /// Takes the archive as the project has it now. When something else wrote it, unsaved edits stay, made to the new
    /// one, and the answer is what to tell the person.
    pub fn follow(&mut self, disk: &Arc<SoundArchive>) -> Option<String> {
        if Arc::ptr_eq(disk, &self.disk) {
            return None;
        }
        self.disk = disk.clone();
        let mut ours = self.writing.iter().map(|(_, archive)| archive).chain(&self.written);
        if ours.any(|archive| archive.bytes == disk.bytes) {
            return None;
        }
        if self.dirty() {
            match disk.edited(&self.edits) {
                Ok(current) => {
                    // The steps to undo are of the edits alone, so they are as good on the new version.
                    let Self { edits, writing, history, .. } = std::mem::replace(self, Self::new(disk.clone()));
                    *self = Self { edits, writing, history, current: Arc::new(current), ..Self::new(disk.clone()) };
                    return Some(tr!("sounds.changed_elsewhere").to_owned());
                }
                Err(error) => {
                    *self = Self::new(disk.clone());
                    return Some(tr!("sounds.edits_lost", reason = error.message));
                }
            }
        }
        *self = Self::new(disk.clone());
        None
    }

    /// Hands the archive to be written, unless there is nothing to save.
    pub fn save(&mut self, session: &mut Session, index: usize) {
        if self.dirty() {
            self.writing.push_back((self.edits.clone(), self.current.clone()));
            session.save_sounds(index, self.current.bytes.clone());
        }
    }

    /// The oldest save was answered.
    pub fn save_answered(&mut self, done: bool) {
        if let Some((edits, archive)) = self.writing.pop_front().filter(|_| done) {
            (self.saved, self.written) = (edits, Some(archive));
        }
    }

    pub fn discard(&mut self) {
        *self = Self::new(self.disk.clone());
    }

    /// Makes an edit; nothing changes when it cannot be made.
    fn change(&mut self, change: impl FnOnce(&mut SoundEdits, &SoundArchive) -> bigstar_core::Result<()>) -> Result<(), String> {
        let (edits, archive) = self.with_change(change)?;
        (self.edits, self.current) = (edits, archive);
        Ok(())
    }

    pub fn with_change(
        &self,
        change: impl FnOnce(&mut SoundEdits, &SoundArchive) -> bigstar_core::Result<()>,
    ) -> Result<(SoundEdits, Arc<SoundArchive>), String> {
        let mut edits = self.edits.clone();
        change(&mut edits, &self.base).map_err(|error| error.message)?;
        let archive = self.base.edited(&edits).map_err(|error| error.message)?;
        Ok((edits, Arc::new(archive)))
    }

    /// Part of the undo step in progress, which ends once the control is let go of.
    pub fn set_settings(&mut self, id: SoundId, settings: SequenceSettings) -> Result<(), String> {
        self.history.begin(tr!("sounds.step.settings"), &self.edits);
        self.change(|edits, base| edits.set_settings(base, id, settings))
    }

    /// Takes what [`Self::with_change`] made, as one step to undo.
    pub fn take(&mut self, step: &'static str, (edits, archive): (SoundEdits, Arc<SoundArchive>)) {
        self.history.commit(&self.edits);
        let before = std::mem::replace(&mut self.edits, edits);
        self.current = archive;
        self.history.record(step, before, &self.edits);
    }
}

impl Snapshots for ArchiveDoc {
    type State = SoundEdits;

    fn history(&self) -> &History<SoundEdits> {
        &self.history
    }

    fn history_mut(&mut self) -> &mut History<SoundEdits> {
        &mut self.history
    }

    fn snapshot(&self) -> SoundEdits {
        self.edits.clone()
    }

    fn restore(&mut self, state: SoundEdits) {
        // Each step was made once already, so this fails only on an archive replaced since by one it does not fit.
        if let Ok(archive) = self.base.edited(&state) {
            (self.edits, self.current) = (state, Arc::new(archive));
        }
    }
}

pub fn encoding_name(encoding: WaveEncoding) -> &'static str {
    match encoding {
        WaveEncoding::Pcm8 => "PCM8",
        WaveEncoding::Pcm16 => "PCM16",
        WaveEncoding::Adpcm => "IMA-ADPCM",
    }
}

/// A count of bytes, its thousands apart.
pub fn bytes(count: usize) -> String {
    let digits = count.to_string();
    let grouped: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|chunk| std::str::from_utf8(chunk).unwrap_or_default()).collect();
    tr!("sounds.bytes", count = grouped.join(tr!("sounds.thousands")))
}

fn problem(problem: WavProblem) -> String {
    match problem {
        WavProblem::NotWav => tr!("sounds.wav.not_wav").to_owned(),
        WavProblem::Compressed(format) => tr!("sounds.wav.compressed", format),
        WavProblem::Bits(bits) => tr!("sounds.wav.bits", bits),
        WavProblem::Damaged => tr!("sounds.wav.damaged").to_owned(),
        WavProblem::Empty => tr!("sounds.wav.empty").to_owned(),
        WavProblem::Loop => tr!("sounds.wav.loop").to_owned(),
        WavProblem::LoopTooFar => tr!("sounds.wav.loop_too_far").to_owned(),
        WavProblem::TooLong => tr!("sounds.wav.too_long").to_owned(),
    }
}

/// A WAV file that is to take a sample's place, and how.
pub struct Import {
    file: String,
    sound: WavSound,
    /// The sample it replaces.
    archive: usize,
    index: usize,
    was: WaveInfo,
    encoding: WaveEncoding,
    /// Whether to play at the old sample's rate rather than the file's own.
    keep_rate: bool,
    looped: bool,
    start: usize,
    end: usize,
    /// The archive this was tried in, and what came of it.
    over: Arc<SoundArchive>,
    made: Result<(SoundEdits, Arc<SoundArchive>), String>,
}

/// What was decided about an [`Import`].
pub enum ImportChoice {
    Apply,
    Cancel,
}

impl Import {
    pub fn new(doc: &ArchiveDoc, archive: usize, index: usize, file: String, bytes: &[u8]) -> Result<Self, String> {
        let sound = parse_wav(bytes).map_err(problem)?;
        let infos = doc.current.wave_archive(archive).and_then(wave_infos).map_err(|error| error.message)?;
        let was = *infos.get(index).ok_or(tr!("sounds.missing"))?;
        // The loop the file names; else, for a sample that looped, one that starts as far in as its own did.
        let whole = sound.samples.len();
        let start = was.loop_start.map(|start| (start as f64 / was.samples.max(1) as f64 * whole as f64) as usize);
        let looped = sound.looped.or(start.map(|start| (start, whole)));
        let (start, end) = looped.unwrap_or((0, whole));
        let mut import = Self {
            file,
            // Above the old rate it would only take up more; below it there is nothing to gain by raising it.
            keep_rate: f64::from(sound.rate) > wave_rate(was.timer),
            sound,
            archive,
            index,
            was,
            encoding: was.encoding,
            looped: looped.is_some(),
            start,
            end,
            over: doc.current.clone(),
            made: Err(String::new()),
        };
        import.make(doc);
        Ok(import)
    }

    fn make(&mut self, doc: &ArchiveDoc) {
        let choice = WaveChoice {
            encoding: self.encoding,
            timer: self.keep_rate.then_some(self.was.timer),
            looped: self.looped.then_some((self.start, self.end)),
        };
        self.over = doc.current.clone();
        self.made = encode_wave(&self.sound, &choice)
            .map_err(problem)
            .and_then(|wave| doc.with_change(|edits, base| edits.replace_sample(base, self.archive, self.index, &wave)));
    }

    /// The archive with the new sample in it, to hear it from.
    pub fn archive(&mut self, doc: &ArchiveDoc) -> Option<&Arc<SoundArchive>> {
        if !Arc::ptr_eq(&self.over, &doc.current) {
            self.make(doc);
        }
        self.made.as_ref().ok().map(|(_, archive)| archive)
    }

    pub fn apply(self, doc: &mut ArchiveDoc) {
        if let Ok(made) = self.made {
            doc.take(tr!("sounds.step.sample"), made);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, doc: &ArchiveDoc) -> Option<ImportChoice> {
        let mut choice = None;
        controls::section(ui, tr!("sounds.replace.title"), |ui| {
            let WavSound { rate, channels, bits, samples, .. } = &self.sound;
            let seconds = samples.len() as f64 / f64::from(*rate);
            ui.label(&self.file);
            ui.weak(tr!("sounds.replace.file", rate, channels, bits, seconds = format!("{seconds:.2}")));
            if *channels > 1 {
                ui.weak(tr!("sounds.replace.mixed"));
            }
            let before = (self.encoding, self.keep_rate, self.looped, self.start, self.end);
            let last = samples.len();
            egui::Grid::new("sound-import").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                ui.weak(tr!("sounds.fact.encoding"));
                controls::drop_down("sound-import-encoding").selected_text(encoding_name(self.encoding)).show_ui(ui, |ui| {
                    for encoding in WaveEncoding::ALL {
                        ui.choice_value(&mut self.encoding, encoding, encoding_name(encoding));
                    }
                });
                ui.end_row();
                ui.weak(tr!("sounds.fact.rate"));
                let names = [
                    (true, tr!("sounds.replace.old_rate", rate = format!("{:.0}", wave_rate(self.was.timer)))),
                    (false, tr!("sounds.replace.own_rate", rate)),
                ];
                let shown = names.iter().find(|(keep, _)| *keep == self.keep_rate).map_or("", |(_, name)| name);
                controls::drop_down("sound-import-rate").selected_text(shown).show_ui(ui, |ui| {
                    for (keep, name) in &names {
                        ui.choice_value(&mut self.keep_rate, *keep, name);
                    }
                });
                ui.end_row();
                ui.weak(tr!("sounds.loop"));
                ui.horizontal(|ui| {
                    controls::checkbox(ui, &mut self.looped, tr!("sounds.replace.loops"));
                    ui.add_enabled_ui(self.looped, |ui| {
                        ui.label(tr!("sounds.replace.from"));
                        ui.add(controls::number(&mut self.start).range(0..=self.end.saturating_sub(1)));
                        ui.label(tr!("sounds.replace.to"));
                        ui.add(controls::number(&mut self.end).range(self.start + 1..=last));
                    });
                });
                ui.end_row();
                ui.weak(tr!("sounds.fact.size"));
                let new = self
                    .made
                    .as_ref()
                    .ok()
                    .and_then(|(_, archive)| archive.wave_archive(self.archive).and_then(wave_infos).ok()?.get(self.index).copied());
                ui.label(tr!("sounds.replace.size", new = new.map_or("—".to_owned(), |info| bytes(info.bytes)), old = bytes(self.was.bytes)));
                ui.end_row();
            });
            if self.looped && self.end < last {
                ui.weak(tr!("sounds.replace.cut"));
            }
            if before != (self.encoding, self.keep_rate, self.looped, self.start, self.end) {
                self.make(doc);
            }
            match &self.made {
                Ok(_) => drop(ui.weak(tr!("sounds.replace.hear"))),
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
}

/// How full the game's sound memory gets with an archive, worked out again when the archive or the levels change.
pub struct MemoryReport {
    archive: Arc<SoundArchive>,
    levels: Option<Arc<Vec<LevelSounds>>>,
    /// Where it is fullest, and every place with too much for it.
    fullest: Option<(String, SoundMemory)>,
    over: Vec<(String, SoundMemory)>,
}

impl MemoryReport {
    /// `index` says which of the game's archives it is: the main one is measured by the levels, the minigames' by its groups.
    pub fn of(last: Option<Self>, index: usize, archive: &Arc<SoundArchive>, levels: Option<&Arc<Vec<LevelSounds>>>) -> Self {
        if let Some(last) = last
            && Arc::ptr_eq(&last.archive, archive)
            && last.levels.as_ref().map(Arc::as_ptr) == levels.map(Arc::as_ptr)
        {
            return last;
        }
        let mut places: Vec<(String, SoundMemory)> = Vec::new();
        if index == 0 {
            let named = |song: usize| {
                tr!("sounds.memory.song", name = archive.sequences.get(song).and_then(Option::as_ref).map_or("", |song| song.name.as_str()))
            };
            places.extend(
                archive.sequences.iter().enumerate().filter(|(_, song)| song.is_some()).map(|(song, _)| (named(song), archive.song_memory(song))),
            );
            let mut known = std::collections::HashMap::new();
            for level in levels.into_iter().flat_map(|levels| levels.iter()) {
                // Mario vs. Luigi's levels, which load in an order that is not worked out: `SoundArchive::area_memory` has more.
                if level.area.rsplit('/').next().is_some_and(|name| name.starts_with('J')) {
                    continue;
                }
                for area in &level.sounds {
                    let (all, song) = *known.entry(*area).or_insert_with(|| archive.area_memory(*area));
                    places.push((level.title.clone(), all));
                    places.extend(song.filter(|song| !song.fits()).map(|song| (tr!("sounds.memory.level_song", level = level.title), song)));
                }
            }
        } else {
            let named = |group: usize| {
                tr!("sounds.memory.group", name = archive.groups.get(group).and_then(Option::as_ref).map_or("", |group| group.name.as_str()))
            };
            places.extend(archive.minigame_memory().into_iter().map(|(group, memory)| (named(group), memory)));
        }
        let mut over: Vec<(String, SoundMemory)> = places.iter().filter(|(_, memory)| !memory.fits()).cloned().collect();
        // The worst first; a level with several songs once.
        over.sort_by_key(|(_, memory)| std::cmp::Reverse(memory.used - memory.room));
        let mut seen = std::collections::HashSet::new();
        over.retain(|(name, _)| seen.insert(name.clone()));
        let fullest = places.into_iter().max_by_key(|(_, memory)| memory.used);
        Self { archive: archive.clone(), levels: levels.cloned(), fullest, over }
    }

    pub fn ui(&self, ui: &mut Ui, index: usize) {
        /// How many of the places it does not fit are named.
        const NAMED: usize = 6;
        controls::section(ui, tr!("sounds.memory.title"), |ui| {
            if index == 0 && self.levels.is_none() {
                return controls::loading(ui, tr!("sounds.memory.loading"));
            }
            if !self.over.is_empty() {
                controls::warning_text(ui, tr!("sounds.memory.over", count = self.over.len()));
                for (name, memory) in self.over.iter().take(NAMED) {
                    ui.label(tr!("sounds.memory.over_by", name, over = bytes(memory.used - memory.room), room = bytes(memory.room)));
                }
                if let Some(more) = self.over.len().checked_sub(NAMED).filter(|more| *more > 0) {
                    ui.weak(tr!("sounds.memory.more", count = more));
                }
            } else if let Some((name, memory)) = &self.fullest {
                ui.label(tr!("sounds.memory.fits", name, free = bytes(memory.room - memory.used), room = bytes(memory.room)));
            }
            ui.weak(tr!("sounds.memory.about"));
        });
    }
}
