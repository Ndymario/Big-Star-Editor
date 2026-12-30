//! Changes to a sound archive. What is changed is written where it lies and what follows it moves up or down, so every
//! other byte, number and name stays as it was, and an archive with nothing changed is written as it was read.

use std::collections::BTreeMap;
use std::sync::Arc;

use bigstar_core::{Error, ErrorCode, LittleEndianReader, Result};

use crate::sound_archive::{missing, offsets, wave_info};
use crate::{Instrument, SequenceEdit, SequenceSettings, Song, SoundArchive, SoundId, Voice, VoiceKind, parse_bank, parse_sound_archive};

/// What is changed in an archive, against the archive as it was read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SoundEdits {
    /// Whole files, by number.
    files: BTreeMap<u32, Arc<Vec<u8>>>,
    /// Of songs; a sound effect's are in its set's file.
    settings: BTreeMap<usize, SequenceSettings>,
}

impl SequenceSettings {
    fn bytes(self) -> [u8; 6] {
        let [low, high] = self.bank.to_le_bytes();
        [low, high, self.volume, self.channel_priority, self.player_priority, self.player]
    }
}

fn put(bytes: &mut [u8], at: usize, value: &[u8]) -> Result<()> {
    let place = bytes.get_mut(at..at.saturating_add(value.len()));
    place.ok_or_else(|| Error::new(ErrorCode::OutOfBounds, "the sound archive ends before what is written into it"))?.copy_from_slice(value);
    Ok(())
}

impl SoundEdits {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.settings.is_empty()
    }

    /// Keeps a file, unless it is what `original` has.
    fn put_file(&mut self, original: &SoundArchive, file: u32, bytes: Vec<u8>) -> Result<()> {
        if original.file(file)? == bytes {
            self.files.remove(&file);
        } else {
            self.files.insert(file, Arc::new(bytes));
        }
        Ok(())
    }

    fn file<'a>(&'a self, original: &'a SoundArchive, file: u32) -> Result<&'a [u8]> {
        self.files.get(&file).map_or_else(|| original.file(file), |bytes| Ok(bytes))
    }

    /// Changes how a song or a sound effect is played. `original` is the archive these are the edits of.
    pub fn set_settings(&mut self, original: &SoundArchive, id: SoundId, settings: SequenceSettings) -> Result<()> {
        match id {
            SoundId::Sequence(index) => {
                let was = original.settings(id).ok_or_else(|| missing("sequence", index))?;
                if was == settings {
                    self.settings.remove(&index);
                } else {
                    self.settings.insert(index, settings);
                }
                Ok(())
            }
            SoundId::Effect { set, index } => {
                original.effect(set, index).ok_or_else(|| missing("sound effect", index))?;
                let file = original.sets.get(set).and_then(Option::as_ref).ok_or_else(|| missing("set", set))?.file;
                let mut bytes = self.file(original, file)?.to_vec();
                put(&mut bytes, 0x20 + index * 12 + 4, &settings.bytes())?;
                self.put_file(original, file, bytes)
            }
            SoundId::Sample { .. } => Err(Error::new(ErrorCode::InvalidArgument, "a sample has no settings of its own")),
        }
    }

    /// Puts `sample`, as [`crate::encode_wave`] makes one, in the place of another.
    pub fn replace_sample(&mut self, original: &SoundArchive, archive: usize, index: usize, sample: &[u8]) -> Result<()> {
        let file = original.wave_archives.get(archive).and_then(Option::as_ref).ok_or_else(|| missing("wave archive", archive))?.file;
        let bytes = replace_sample(self.file(original, file)?, index, sample)?;
        self.put_file(original, file, bytes)
    }
}

impl SoundEdits {
    /// Puts what `make` writes in the place of a song's or an effect's commands. Offsets in them count from where a
    /// file's commands start, and `make` is told how far from there its own will be. Songs that share a file with this
    /// one change with it: see [`SoundArchive::songs_with`].
    pub fn replace_sequence(&mut self, original: &SoundArchive, id: SoundId, make: impl FnOnce(usize) -> Vec<u8>) -> Result<()> {
        let (file, mut bytes) = match id {
            SoundId::Sequence(index) => {
                let file = original.sequences.get(index).and_then(Option::as_ref).ok_or_else(|| missing("sequence", index))?.file;
                let mut bytes = self.file(original, file)?.get(..0x1c).ok_or_else(|| missing("sequence", index))?.to_vec();
                bytes.extend(make(0));
                (file, bytes)
            }
            SoundId::Effect { set, index } => {
                original.effect(set, index).ok_or_else(|| missing("sound effect", index))?;
                let file = original.sets.get(set).and_then(Option::as_ref).ok_or_else(|| missing("set", set))?.file;
                let mut bytes = self.file(original, file)?.to_vec();
                // shortcut: the old commands stay, since others in the set may use them; an effect replaced over and
                // over grows its set by a little each time. Worth tidying if sets ever come near the memory's end.
                bytes.resize(bytes.len().next_multiple_of(4), 0);
                let at = bytes.len().checked_sub(LittleEndianReader::new(&bytes).u32(0x18)? as usize).ok_or_else(|| missing("set", set))?;
                put(&mut bytes, 0x20 + index * 12, &(at as u32).to_le_bytes())?;
                bytes.extend(make(at));
                (file, bytes)
            }
            SoundId::Sample { .. } => return Err(Error::new(ErrorCode::InvalidArgument, "a sample has no commands")),
        };
        if bytes.len() >= 1 << 24 {
            return Err(Error::new(ErrorCode::OutOfBounds, "the sequence is longer than one can be"));
        }
        let size = bytes.len() as u32;
        put(&mut bytes, 8, &size.to_le_bytes())?;
        put(&mut bytes, 0x14, &(size - 16).to_le_bytes())?;
        self.put_file(original, file, bytes)
    }

    /// Changes notes and bah points in the commands of `song`, which is `id` as it is with these edits.
    pub fn edit_sequence(&mut self, original: &SoundArchive, id: SoundId, song: Song, edits: &[SequenceEdit]) -> Result<()> {
        let SoundId::Effect { set, .. } = id else {
            let (bytes, _) = song.with_edits(edits, &[0])?;
            return self.replace_sequence(original, id, |_| bytes);
        };
        // The effects of a set share their commands: all of them are moved, and where each starts.
        let file = original.sets.get(set).and_then(Option::as_ref).ok_or_else(|| missing("set", set))?.file;
        let mut bytes = self.file(original, file)?.to_vec();
        let mut starts = Vec::new();
        {
            let reader = LittleEndianReader::new(&bytes);
            for index in 0..reader.u32(0x1c)? as usize {
                let at = reader.u32(0x20 + index * 12)?;
                starts.extend((at != u32::MAX).then_some((index, at as usize)));
            }
        }
        let roots: Vec<usize> = starts.iter().map(|(_, at)| *at).collect();
        let (commands, moved) = song.with_edits(edits, &roots)?;
        let data = LittleEndianReader::new(&bytes).u32(0x18)? as usize;
        bytes.truncate(data);
        bytes.extend(commands);
        for (index, at) in starts {
            let at = moved.get(&at).ok_or_else(|| missing("sound effect", index))?;
            put(&mut bytes, 0x20 + index * 12, &(*at as u32).to_le_bytes())?;
        }
        let size = bytes.len() as u32;
        put(&mut bytes, 8, &size.to_le_bytes())?;
        put(&mut bytes, 0x14, &(size - 16).to_le_bytes())?;
        self.put_file(original, file, bytes)
    }
}

/// A wave archive with one sample changed: the samples again, one after another in their order.
pub(crate) fn replace_sample(file: &[u8], index: usize, sample: &[u8]) -> Result<Vec<u8>> {
    wave_info(sample, 0)?;
    let places = offsets(&LittleEndianReader::new(file), 0x38)?;
    let head = 0x3c + places.len() * 4;
    let mut bytes = file.get(..head).unwrap_or_default().to_vec();
    if index >= places.len() {
        return Err(missing("sample", index));
    }
    for (number, at) in places.into_iter().enumerate() {
        let at = at as usize;
        let here = (bytes.len() as u32).to_le_bytes();
        put(&mut bytes, 0x3c + number * 4, &here)?;
        let old = wave_info(file, at)?.0.bytes;
        bytes.extend_from_slice(if number == index { sample } else { file.get(at..at + old).unwrap_or_default() });
    }
    let size = bytes.len() as u32;
    put(&mut bytes, 8, &size.to_le_bytes())?;
    put(&mut bytes, 0x14, &(size - 16).to_le_bytes())?;
    Ok(bytes)
}

/// Puts `data` in the place of file `index` and moves what comes after it.
pub(crate) fn replace_file(bytes: &[u8], index: usize, data: &[u8]) -> Result<Vec<u8>> {
    let r = LittleEndianReader::new(bytes);
    let fat = r.u32(0x20)? as usize;
    let entry = |file: usize| fat + 12 + file * 16;
    let files: Vec<(usize, usize)> = (0..r.u32(fat + 8)? as usize)
        .map(|file| {
            let start = r.u32(entry(file))? as usize;
            Ok((start, start + r.u32(entry(file) + 4)? as usize))
        })
        .collect::<Result<_>>()?;
    let (start, end) = *files.get(index).ok_or_else(|| missing("file", index))?;
    let block = r.u32(0x28)? as usize;
    let block_end = block + r.u32(block + 4)? as usize;
    // The game's archives put every file at 32 bytes, others at 4.
    let align = if files.iter().all(|(start, _)| start % 32 == 0) { 32 } else { 4 };
    // Where this file's room ends, its padding included.
    let next = files.iter().map(|(start, _)| *start).filter(|other| *other >= end).min().unwrap_or(block_end).max(end);
    let room = end.next_multiple_of(align).min(next);
    let shared = files.iter().enumerate().any(|(file, (other, other_end))| file != index && *other < end && *other_end > start);
    // Bytes that another file has too are left to it, and this one goes to the end.
    let (at, cut) = if shared { (block_end.next_multiple_of(align), block_end) } else { (start, room) };
    let mut changed = bytes.get(..at.min(cut)).unwrap_or_default().to_vec();
    changed.resize(at, 0);
    changed.extend_from_slice(data);
    // The room ends as far past a multiple as before, so what follows stays aligned.
    let padding = (cut % align + align - changed.len() % align) % align;
    changed.resize(changed.len() + padding, 0);
    let moved = |offset: usize| -> [u8; 4] { ((offset + changed.len() - cut) as u32).to_le_bytes() };
    let mut places = Vec::new();
    for (file, (other, _)) in files.iter().enumerate() {
        if file != index && *other >= cut {
            places.push((entry(file), moved(*other)));
        }
    }
    for header in [0x10, 0x18, 0x20, 0x28] {
        let offset = r.u32(header)? as usize;
        if offset >= cut {
            places.push((header, moved(offset)));
        }
    }
    places.push((8, moved(bytes.len())));
    places.push((0x2c, moved(r.u32(0x2c)? as usize)));
    places.push((block + 4, moved(block_end - block)));
    places.push((entry(index), (at as u32).to_le_bytes()));
    places.push((entry(index) + 4, (data.len() as u32).to_le_bytes()));
    // Only blocks after the files' own move with them, and these are read before anything has.
    if fat >= cut || block >= cut {
        return Err(Error::new(ErrorCode::Unsupported, "the sound archive keeps its file table after its files"));
    }
    changed.extend_from_slice(bytes.get(cut..).unwrap_or_default());
    for (at, value) in places {
        put(&mut changed, at, &value)?;
    }
    Ok(changed)
}

impl SoundArchive {
    /// This archive with `edits` made in it.
    pub fn edited(&self, edits: &SoundEdits) -> Result<SoundArchive> {
        let mut bytes = self.bytes.clone();
        for (index, settings) in &edits.settings {
            let r = LittleEndianReader::new(&self.bytes);
            let info = r.u32(0x18)? as usize;
            let entries = offsets(&r, info + r.u32(info + 8)? as usize)?;
            let at = *entries.get(*index).filter(|at| **at != 0).ok_or_else(|| missing("sequence", *index))?;
            if entries.iter().filter(|other| **other == at).count() > 1 {
                return Err(Error::new(ErrorCode::Unsupported, format!("sequence {index} shares its settings with another in this archive")));
            }
            put(&mut bytes, info + at as usize + 4, &settings.bytes())?;
        }
        for (file, data) in &edits.files {
            bytes = replace_file(&bytes, *file as usize, data)?;
        }
        parse_sound_archive(bytes)
    }

    /// The other songs that have the same commands as this one, being the same file.
    pub fn songs_with(&self, id: SoundId) -> Vec<usize> {
        let file = |index: usize| Some(self.sequences.get(index)?.as_ref()?.file);
        let SoundId::Sequence(index) = id else { return Vec::new() };
        (0..self.sequences.len()).filter(|other| *other != index && file(*other).is_some() && file(*other) == file(index)).collect()
    }

    /// What plays each sample of a wave archive: the sample, the bank and the instrument's number in it.
    pub fn sample_users(&self, archive: usize) -> Vec<(usize, usize, usize)> {
        let mut users = Vec::new();
        for (number, info) in self.banks.iter().enumerate() {
            let Some(info) = info else { continue };
            let Ok(bank) = self.file(info.file).and_then(parse_bank) else { continue };
            let slots = info.wave_archives.map(|slot| slot.map(usize::from) == Some(archive));
            for (program, instrument) in bank.instruments.iter().enumerate() {
                let mut plays = |voice: &Voice| {
                    let user = (usize::from(voice.wave), number, program);
                    if voice.kind == VoiceKind::Pcm && slots.get(usize::from(voice.archive)) == Some(&true) && !users.contains(&user) {
                        users.push(user);
                    }
                };
                match instrument {
                    Instrument::Empty => {}
                    Instrument::Single(voice) => plays(voice),
                    Instrument::Drums { voices, .. } => voices.iter().for_each(plays),
                    Instrument::Split(voices) => voices.iter().for_each(|(_, voice)| plays(voice)),
                }
            }
        }
        users
    }
}
