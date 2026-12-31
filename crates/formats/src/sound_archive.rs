//! The game's sound archives (SDAT) and what is in them: sequences (SSEQ), sets of sound effects (SSAR), instrument
//! banks (SBNK) and samples (SWAR). The files stay as they are in `bytes`; `sound_edit.rs` changes them there.
//!
//! The layouts are those of Nitro Studio 2's `docs/specs`; see docs/licenses.md.

use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use bigstar_core::{Error, ErrorCode, LittleEndianReader, Result};

/// The names an archive gives its entries, when it has any (`SYMB`), are Nintendo's own.
#[derive(Debug, Clone, Default)]
pub struct SoundArchive {
    pub bytes: Vec<u8>,
    /// Where each file is in `bytes`.
    pub files: Vec<Range<usize>>,
    /// Songs, by sequence number; `None` is a number nothing uses.
    pub sequences: Vec<Option<Sequence>>,
    pub sets: Vec<Option<SequenceSet>>,
    pub banks: Vec<Option<BankInfo>>,
    pub wave_archives: Vec<Option<WaveArchiveInfo>>,
    pub players: Vec<Option<SoundPlayer>>,
    pub groups: Vec<Option<SoundGroup>>,
    pub streams: Vec<Option<StreamInfo>>,
}

/// How a sequence is played, the same for a song and a sound effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceSettings {
    pub bank: u16,
    pub volume: u8,
    pub channel_priority: u8,
    pub player_priority: u8,
    pub player: u8,
}

#[derive(Debug, Clone)]
pub struct Sequence {
    pub name: String,
    pub file: u32,
    pub settings: SequenceSettings,
}

/// A set of sound effects in one file (SSAR).
#[derive(Debug, Clone)]
pub struct SequenceSet {
    pub name: String,
    pub file: u32,
    pub effects: Vec<Option<SoundEffect>>,
    /// Why the set's file could not be read, which leaves it empty.
    pub problem: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SoundEffect {
    pub name: String,
    /// Where it starts in the set's sequence data.
    pub offset: u32,
    pub settings: SequenceSettings,
}

#[derive(Debug, Clone)]
pub struct BankInfo {
    pub name: String,
    pub file: u32,
    pub wave_archives: [Option<u16>; 4],
}

#[derive(Debug, Clone)]
pub struct WaveArchiveInfo {
    pub name: String,
    pub file: u32,
    /// Bit 0: its samples are loaded one at a time.
    pub flags: u8,
}

#[derive(Debug, Clone)]
pub struct SoundPlayer {
    pub name: String,
    pub sequences: u16,
    /// The hardware channels it may use, a bit each; 0 is all of them.
    pub channels: u16,
    pub heap: u32,
}

/// What the game loads together: a level's sound group is one of these.
#[derive(Debug, Clone)]
pub struct SoundGroup {
    pub name: String,
    pub items: Vec<SoundGroupItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundGroupItem {
    pub kind: u8,
    pub load: u8,
    pub reserved: u16,
    pub index: u32,
}

#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub name: String,
    pub file: u32,
    pub volume: u8,
    pub priority: u8,
    pub player: u8,
}

/// Something in an archive that can be played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SoundId {
    Sequence(usize),
    Effect {
        set: usize,
        index: usize,
    },
    /// A sample on its own, of a wave archive.
    Sample {
        archive: usize,
        index: usize,
    },
}

/// A sequence with the instruments and samples it plays, ready for [`crate::SoundPlayback`].
#[derive(Debug, Clone)]
pub struct Song {
    pub settings: SequenceSettings,
    pub(crate) data: Vec<u8>,
    pub(crate) start: usize,
    pub(crate) bank: Bank,
    pub(crate) waves: [Vec<Arc<Wave>>; 4],
    pub(crate) channels: u16,
}

#[derive(Debug, Clone, Default)]
pub struct Bank {
    pub instruments: Vec<Instrument>,
}

#[derive(Debug, Clone)]
pub enum Instrument {
    Empty,
    Single(Voice),
    /// One voice a key, from `low` up.
    Drums {
        low: u8,
        voices: Vec<Voice>,
    },
    /// Voices with the last key each one plays.
    Split(Vec<(u8, Voice)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceKind {
    Pcm,
    Psg,
    Noise,
    Silent,
}

#[derive(Debug, Clone, Copy)]
pub struct Voice {
    pub kind: VoiceKind,
    /// The sample, or the duty of a square wave.
    pub wave: u16,
    /// Which of the bank's four wave archives the sample is in.
    pub archive: u16,
    pub base_key: u8,
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
    pub pan: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveEncoding {
    Pcm8,
    Pcm16,
    Adpcm,
}

impl WaveEncoding {
    pub const ALL: [Self; 3] = [Self::Pcm8, Self::Pcm16, Self::Adpcm];

    /// Samples in 32 bits, the unit the hardware counts lengths and loops in.
    pub fn word(self) -> usize {
        match self {
            Self::Pcm8 => 4,
            Self::Pcm16 => 2,
            Self::Adpcm => 8,
        }
    }
}

/// What a wave archive says about a sample, without decoding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveInfo {
    pub encoding: WaveEncoding,
    pub timer: u16,
    pub samples: usize,
    pub loop_start: Option<usize>,
    /// What it takes up, its header included.
    pub bytes: usize,
}

/// A sample, decoded.
#[derive(Debug, Clone)]
pub struct Wave {
    /// Clock cycles a sample lasts, at [`crate::SOUND_CLOCK`].
    pub timer: u16,
    /// Where it loops back to at its end.
    pub loop_start: Option<usize>,
    pub samples: Vec<i16>,
}

pub(crate) fn parse_error(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::ParseError, message)
}

pub(crate) fn missing(what: &str, index: usize) -> Error {
    Error::new(ErrorCode::NotFound, format!("{what} {index} is not in the sound archive"))
}

/// The table at `at`: a count, then that many offsets. Stops at the first one past the end of the data.
pub(crate) fn offsets(r: &LittleEndianReader, at: usize) -> Result<Vec<u32>> {
    (0..r.u32(at)? as usize).map(|i| r.u32(at + 4 + i * 4)).collect()
}

fn text(data: &[u8], at: usize) -> String {
    let tail = data.get(at..).unwrap_or_default();
    let end = tail.iter().take(NAME_LIMIT).position(|b| *b == 0).unwrap_or(tail.len().min(NAME_LIMIT));
    String::from_utf8_lossy(tail.get(..end).unwrap_or_default()).into_owned()
}

/// Far past what any archive holds: entries can share bytes, so a damaged one could ask for more than fits in memory.
const ENTRY_LIMIT: usize = 1 << 18;
const NAME_LIMIT: usize = 255;
const SAMPLE_LIMIT: usize = 1 << 26;
/// A program number has 15 bits.
const INSTRUMENT_LIMIT: usize = 1 << 15;

fn too_much() -> Error {
    parse_error("the sound archive says it holds more than it can")
}

/// The order `INFO` and `SYMB` list their tables in.
const SEQUENCES: usize = 0;
const SETS: usize = 1;
const BANKS: usize = 2;
const WAVE_ARCHIVES: usize = 3;
const PLAYERS: usize = 4;
const GROUPS: usize = 5;
const STREAMS: usize = 7;

struct Blocks<'a> {
    r: LittleEndianReader<'a>,
    data: &'a [u8],
    info: usize,
    names: Option<usize>,
    /// Entries that may still be read.
    budget: Cell<usize>,
}

impl Blocks<'_> {
    fn spend(&self, entries: usize) -> Result<usize> {
        self.budget.set(self.budget.get().checked_sub(entries).ok_or_else(too_much)?);
        Ok(entries)
    }

    /// One table's entries, each made by `read` from where it is and its name. Names are for people, so a damaged or
    /// absent name table leaves them empty.
    fn table<T>(&self, table: usize, read: impl Fn(&LittleEndianReader, usize, usize, String) -> Result<T>) -> Result<Vec<Option<T>>> {
        let at = self.r.u32(self.info + 8 + table * 4)? as usize;
        self.spend(self.r.u32(self.info + at)? as usize)?;
        let mut entries = Vec::new();
        for (index, offset) in offsets(&self.r, self.info + at)?.into_iter().enumerate() {
            entries.push(match offset {
                0 => None,
                offset => Some(read(&self.r, self.info + offset as usize, index, self.name(table, index).unwrap_or_default())?),
            });
        }
        Ok(entries)
    }

    fn names_at(&self, table: usize) -> Option<usize> {
        let names = self.names?;
        self.r.u32(names + 8 + table * 4).ok().filter(|at| *at != 0).map(|at| names + at as usize)
    }

    fn text_at(&self, table: usize, index: usize) -> Option<String> {
        if index >= self.r.u32(table).ok()? as usize {
            return None;
        }
        let at = self.r.u32(table + 4 + index * 4).ok().filter(|at| *at != 0)?;
        Some(text(self.data, self.names? + at as usize))
    }

    fn name(&self, table: usize, index: usize) -> Option<String> {
        if table != SETS {
            return self.text_at(self.names_at(table)?, index);
        }
        let at = self.set_names(index)?;
        let name = self.r.u32(at).ok().filter(|at| *at != 0)?;
        Some(text(self.data, self.names? + name as usize))
    }

    /// A set's entry in the names: its own name, then the table of its effects'.
    fn set_names(&self, set: usize) -> Option<usize> {
        let at = self.names_at(SETS)?;
        (set < self.r.u32(at).ok()? as usize).then_some(at + 4 + set * 8)
    }

    fn effect_name(&self, set: usize, index: usize) -> Option<String> {
        let effects = self.r.u32(self.set_names(set)? + 4).ok().filter(|at| *at != 0)?;
        self.text_at(self.names? + effects as usize, index)
    }
}

fn settings(r: &LittleEndianReader, at: usize) -> Result<SequenceSettings> {
    Ok(SequenceSettings {
        bank: r.u16(at)?,
        volume: r.u8(at + 2)?,
        channel_priority: r.u8(at + 3)?,
        player_priority: r.u8(at + 4)?,
        player: r.u8(at + 5)?,
    })
}

pub fn is_sound_archive(data: &[u8]) -> bool {
    data.starts_with(b"SDAT")
}

pub fn parse_sound_archive(data: Vec<u8>) -> Result<SoundArchive> {
    if !is_sound_archive(&data) {
        return Err(parse_error("this is not a sound archive"));
    }
    let r = LittleEndianReader::new(&data);
    let block = |index: usize, magic: &[u8; 4]| -> Result<Option<usize>> {
        let at = r.u32(16 + index * 8)? as usize;
        if at == 0 {
            return Ok(None);
        }
        if data.get(at..at + 4) != Some(magic.as_slice()) {
            return Err(parse_error(format!("the sound archive's {} block is not where it says", String::from_utf8_lossy(magic))));
        }
        Ok(Some(at))
    };
    let names = block(0, b"SYMB").unwrap_or_default();
    let info = block(1, b"INFO")?.ok_or_else(|| parse_error("the sound archive has no INFO block"))?;
    let fat = block(2, b"FAT ")?.ok_or_else(|| parse_error("the sound archive has no FAT block"))?;
    let mut files = Vec::new();
    for index in 0..r.u32(fat + 8)? as usize {
        let start = r.u32(fat + 12 + index * 16)? as usize;
        let end = start.saturating_add(r.u32(fat + 16 + index * 16)? as usize);
        if end > data.len() {
            return Err(Error::new(ErrorCode::OutOfBounds, format!("file {index} lies outside the sound archive")));
        }
        files.push(start..end);
    }

    let blocks = Blocks { r: LittleEndianReader::new(&data), data: &data, info, names, budget: Cell::new(ENTRY_LIMIT) };
    let sequences = blocks.table(SEQUENCES, |r, at, _, name| Ok(Sequence { name, file: r.u32(at)?, settings: settings(r, at + 4)? }))?;
    let sets = blocks.table(SETS, |r, at, index, name| {
        let file = r.u32(at)?;
        let bytes = files.get(file as usize).and_then(|range| data.get(range.clone())).unwrap_or_default();
        let (effects, problem) = match parse_set(bytes, &blocks, |effect| blocks.effect_name(index, effect).unwrap_or_default()) {
            Ok(effects) => (effects, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        Ok(SequenceSet { name, file, effects, problem })
    })?;
    let banks = blocks.table(BANKS, |r, at, _, name| {
        let archive = |slot: usize| r.u16(at + 4 + slot * 2).map(|index| (index != u16::MAX).then_some(index));
        Ok(BankInfo { name, file: r.u32(at)?, wave_archives: [archive(0)?, archive(1)?, archive(2)?, archive(3)?] })
    })?;
    let wave_archives = blocks.table(WAVE_ARCHIVES, |r, at, _, name| {
        let word = r.u32(at)?;
        Ok(WaveArchiveInfo { name, file: word & 0xff_ffff, flags: (word >> 24) as u8 })
    })?;
    let players =
        blocks.table(PLAYERS, |r, at, _, name| Ok(SoundPlayer { name, sequences: r.u16(at)?, channels: r.u16(at + 2)?, heap: r.u32(at + 4)? }))?;
    let groups = blocks.table(GROUPS, |r, at, _, name| {
        let item = |index: usize| {
            let at = at + 4 + index * 8;
            Ok(SoundGroupItem { kind: r.u8(at)?, load: r.u8(at + 1)?, reserved: r.u16(at + 2)?, index: r.u32(at + 4)? })
        };
        Ok(SoundGroup { name, items: (0..blocks.spend(r.u32(at)? as usize)?).map(item).collect::<Result<_>>()? })
    })?;
    let streams = blocks.table(STREAMS, |r, at, _, name| {
        Ok(StreamInfo { name, file: r.u32(at)?, volume: r.u8(at + 4)?, priority: r.u8(at + 5)?, player: r.u8(at + 6)? })
    })?;
    Ok(SoundArchive { files, sequences, sets, banks, wave_archives, players, groups, streams, bytes: data })
}

/// The sequence data of an SSEQ or SSAR file, which says where it starts.
pub(crate) fn sequence_data<'a>(file: &'a [u8], magic: &[u8; 4]) -> Result<&'a [u8]> {
    if !file.starts_with(magic) {
        return Err(parse_error(format!("not a {} file", String::from_utf8_lossy(magic))));
    }
    let start = LittleEndianReader::new(file).u32(0x18)? as usize;
    file.get(start..).ok_or_else(|| Error::new(ErrorCode::OutOfBounds, "the sequence data lies outside its file"))
}

fn parse_set(file: &[u8], blocks: &Blocks, name: impl Fn(usize) -> String) -> Result<Vec<Option<SoundEffect>>> {
    sequence_data(file, b"SSAR")?;
    let r = LittleEndianReader::new(file);
    (0..blocks.spend(r.u32(0x1c)? as usize)?)
        .map(|index| {
            let at = 0x20 + index * 12;
            let offset = r.u32(at)?;
            Ok((offset != u32::MAX).then_some(SoundEffect { name: name(index), offset, settings: settings(&r, at + 4)? }))
        })
        .collect()
}

pub fn parse_bank(file: &[u8]) -> Result<Bank> {
    if !file.starts_with(b"SBNK") {
        return Err(parse_error("not an instrument bank"));
    }
    let r = LittleEndianReader::new(file);
    let voice = |kind: u8, at: usize| -> Result<Voice> {
        Ok(Voice {
            kind: match kind {
                1 => VoiceKind::Pcm,
                2 => VoiceKind::Psg,
                3 => VoiceKind::Noise,
                _ => VoiceKind::Silent,
            },
            wave: r.u16(at)?,
            archive: r.u16(at + 2)?,
            base_key: r.u8(at + 4)?,
            attack: r.u8(at + 5)?,
            decay: r.u8(at + 6)?,
            sustain: r.u8(at + 7)?,
            release: r.u8(at + 8)?,
            pan: r.u8(at + 9)?,
        })
    };
    // Inside a drum set or a split, each voice follows its own kind.
    let inner = |at: usize| voice(r.u8(at)?, at + 2);
    let instrument = |index: usize| -> Result<Instrument> {
        let entry = r.u32(0x3c + index * 4)?;
        let (kind, at) = ((entry & 0xff) as u8, (entry >> 8 & 0xffff) as usize);
        Ok(match kind {
            1..=3 => Instrument::Single(voice(kind, at)?),
            16 => {
                let (low, high) = (r.u8(at)?, r.u8(at + 1)?);
                let voices = (0..(usize::from(high) + 1).saturating_sub(usize::from(low))).map(|key| inner(at + 2 + key * 12));
                Instrument::Drums { low, voices: voices.collect::<Result<_>>()? }
            }
            17 => {
                let mut voices = Vec::new();
                for region in 0..8 {
                    match r.u8(at + region)? {
                        0 => break,
                        last => voices.push((last, inner(at + 8 + region * 12)?)),
                    }
                }
                Instrument::Split(voices)
            }
            _ => Instrument::Empty,
        })
    };
    let count = r.u32(0x38)? as usize;
    if count > INSTRUMENT_LIMIT {
        return Err(too_much());
    }
    Ok(Bank { instruments: (0..count).map(instrument).collect::<Result<_>>()? })
}

impl Bank {
    /// What `program` plays `key` with, if it makes a sound.
    pub fn voice(&self, program: usize, key: u8) -> Option<&Voice> {
        let voice = match self.instruments.get(program)? {
            Instrument::Empty => None,
            Instrument::Single(voice) => Some(voice),
            Instrument::Drums { low, voices } => voices.get(usize::from(key.checked_sub(*low)?)),
            Instrument::Split(voices) => voices.iter().find(|(last, _)| key <= *last).map(|(_, voice)| voice),
        };
        voice.filter(|voice| voice.kind != VoiceKind::Silent)
    }
}

pub fn parse_wave_archive(file: &[u8]) -> Result<Vec<Arc<Wave>>> {
    if !file.starts_with(b"SWAR") {
        return Err(parse_error("not a wave archive"));
    }
    let mut room = SAMPLE_LIMIT;
    let mut read = |at: u32| {
        let wave = parse_wave(file, at as usize)?;
        room = room.checked_sub(wave.samples.len()).ok_or_else(too_much)?;
        Ok(Arc::new(wave))
    };
    offsets(&LittleEndianReader::new(file), 0x38)?.into_iter().map(&mut read).collect()
}

/// A sample's header, and where its data is in the file.
pub(crate) fn wave_info(file: &[u8], at: usize) -> Result<(WaveInfo, Range<usize>)> {
    let r = LittleEndianReader::new(file);
    let encoding = match r.u8(at)? {
        0 => WaveEncoding::Pcm8,
        1 => WaveEncoding::Pcm16,
        2 => WaveEncoding::Adpcm,
        kind => return Err(Error::new(ErrorCode::Unsupported, format!("sample format {kind} is unknown"))),
    };
    let (looped, timer) = (r.u8(at + 1)? != 0, r.u16(at + 4)?);
    // Both in words; the length is what follows the loop's start.
    let loop_words = usize::from(r.u16(at + 6)?);
    let words = loop_words.saturating_add(r.u32(at + 8)? as usize);
    let data = at + 12..(at + 12).saturating_add(words.saturating_mul(4));
    if data.end > file.len() {
        return Err(Error::new(ErrorCode::OutOfBounds, "a sample lies outside its wave archive"));
    }
    // ADPCM begins with a word of the decoder's state.
    let samples = |words: usize| if encoding == WaveEncoding::Adpcm { words.saturating_sub(1) } else { words } * encoding.word();
    let info = WaveInfo {
        encoding,
        timer,
        samples: samples(words),
        loop_start: looped.then_some(samples(loop_words)).filter(|start| *start < samples(words)),
        bytes: data.end - at,
    };
    Ok((info, data))
}

fn parse_wave(file: &[u8], at: usize) -> Result<Wave> {
    let (info, data) = wave_info(file, at)?;
    let data = file.get(data).unwrap_or_default();
    let samples = match info.encoding {
        WaveEncoding::Pcm8 => data.iter().map(|b| i16::from(*b as i8) << 8).collect::<Vec<_>>(),
        WaveEncoding::Pcm16 => data.as_chunks().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect(),
        WaveEncoding::Adpcm => decode_adpcm(data),
    };
    Ok(Wave { timer: info.timer, loop_start: info.loop_start, samples })
}

/// The samples of a wave archive, by what their headers say.
pub fn wave_infos(file: &[u8]) -> Result<Vec<WaveInfo>> {
    offsets(&LittleEndianReader::new(file), 0x38)?.into_iter().map(|at| wave_info(file, at as usize).map(|(info, _)| info)).collect()
}

/// A single sample of a wave archive, decoded.
pub fn parse_sample(file: &[u8], index: usize) -> Result<Wave> {
    let at = offsets(&LittleEndianReader::new(file), 0x38)?.get(index).copied().ok_or_else(|| missing("sample", index))?;
    parse_wave(file, at as usize)
}

/// The sample `encode_wave` made, decoded: what it will sound like.
pub fn decode_wave(encoded: &[u8]) -> Result<Wave> {
    parse_wave(encoded, 0)
}

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190,
    209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499,
    2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350,
    22385, 24623, 27086, 29794, 32767,
];

/// A decoder's state, which every nibble moves on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Adpcm {
    pub value: i32,
    pub index: usize,
}

impl Adpcm {
    pub fn step(self) -> i32 {
        STEPS.get(self.index).copied().unwrap_or(32767)
    }

    pub fn next(self, nibble: u8) -> Self {
        let step = self.step();
        let mut change = step / 8;
        change += if nibble & 1 != 0 { step / 4 } else { 0 };
        change += if nibble & 2 != 0 { step / 2 } else { 0 };
        change += if nibble & 4 != 0 { step } else { 0 };
        let value = if nibble & 8 != 0 { (self.value - change).max(-0x7fff) } else { (self.value + change).min(0x7fff) };
        let index = if nibble & 4 != 0 { self.index + 2 * usize::from(nibble & 3) + 2 } else { self.index.saturating_sub(1) }.min(88);
        Self { value, index }
    }
}

/// IMA-ADPCM as the DS decodes it (GBATEK, "DS Sound"): a word of state, then two samples a byte, the low half first.
fn decode_adpcm(data: &[u8]) -> Vec<i16> {
    let Some(([a, b, index, _], nibbles)) = data.split_first_chunk::<4>() else { return Vec::new() };
    let mut state = Adpcm { value: i32::from(i16::from_le_bytes([*a, *b])), index: usize::from(*index & 0x7f).min(88) };
    let mut samples = Vec::with_capacity(nibbles.len() * 2);
    for nibble in nibbles.iter().flat_map(|byte| [byte & 15, byte >> 4]) {
        state = state.next(nibble);
        samples.push(state.value as i16);
    }
    samples
}

impl Song {
    /// A song of one note, which plays a sample as it was recorded until it ends or, looping, for ever.
    pub fn of_sample(wave: Wave) -> Self {
        let voice = Voice { kind: VoiceKind::Pcm, wave: 0, archive: 0, base_key: 60, attack: 127, decay: 127, sustain: 127, release: 127, pan: 64 };
        Self {
            settings: SequenceSettings { bank: 0, volume: 127, channel_priority: 64, player_priority: 64, player: 0 },
            // Middle C as loud as it goes, for 0 ticks, which is until the sample ends; then the end.
            data: vec![60, 127, 0, 0xff],
            start: 0,
            bank: Bank { instruments: vec![Instrument::Single(voice)] },
            waves: [vec![Arc::new(wave)], Vec::new(), Vec::new(), Vec::new()],
            channels: u16::MAX,
        }
    }
}

impl SoundArchive {
    pub fn file(&self, index: u32) -> Result<&[u8]> {
        self.files.get(index as usize).and_then(|range| self.bytes.get(range.clone())).ok_or_else(|| missing("file", index as usize))
    }

    pub fn effect(&self, set: usize, index: usize) -> Option<&SoundEffect> {
        self.sets.get(set)?.as_ref()?.effects.get(index)?.as_ref()
    }

    pub fn settings(&self, id: SoundId) -> Option<SequenceSettings> {
        match id {
            SoundId::Sequence(index) => self.sequences.get(index)?.as_ref().map(|sequence| sequence.settings),
            SoundId::Effect { set, index } => self.effect(set, index).map(|effect| effect.settings),
            SoundId::Sample { .. } => None,
        }
    }

    pub fn wave_archive(&self, index: usize) -> Result<&[u8]> {
        self.file(self.wave_archives.get(index).and_then(Option::as_ref).ok_or_else(|| missing("wave archive", index))?.file)
    }

    /// Every song and effect, in the archive's order.
    pub fn sounds(&self) -> Vec<SoundId> {
        let sequences = self.sequences.iter().enumerate().filter(|(_, entry)| entry.is_some()).map(|(index, _)| SoundId::Sequence(index));
        let effects = self.sets.iter().enumerate().filter_map(|(set, entry)| Some((set, entry.as_ref()?))).flat_map(|(set, entry)| {
            entry.effects.iter().enumerate().filter(|(_, effect)| effect.is_some()).map(move |(index, _)| SoundId::Effect { set, index })
        });
        sequences.chain(effects).collect()
    }

    /// Gathers a sound with its bank and the bank's samples.
    pub fn song(&self, id: SoundId) -> Result<Song> {
        let (settings, data, start) = match id {
            SoundId::Sequence(index) => {
                let sequence = self.sequences.get(index).and_then(Option::as_ref).ok_or_else(|| missing("sequence", index))?;
                (sequence.settings, sequence_data(self.file(sequence.file)?, b"SSEQ")?, 0)
            }
            SoundId::Effect { set, index } => {
                let effect = self.effect(set, index).ok_or_else(|| missing("sound effect", index))?;
                let file = self.sets.get(set).and_then(Option::as_ref).map(|set| set.file).ok_or_else(|| missing("set", set))?;
                (effect.settings, sequence_data(self.file(file)?, b"SSAR")?, effect.offset as usize)
            }
            SoundId::Sample { archive, index } => return Ok(Song::of_sample(parse_sample(self.wave_archive(archive)?, index)?)),
        };
        let bank = usize::from(settings.bank);
        let bank = self.banks.get(bank).and_then(Option::as_ref).ok_or_else(|| missing("bank", bank))?;
        let mut waves: [Vec<Arc<Wave>>; 4] = Default::default();
        for (slot, archive) in waves.iter_mut().zip(bank.wave_archives) {
            let Some(archive) = archive.map(usize::from) else { continue };
            let info = self.wave_archives.get(archive).and_then(Option::as_ref).ok_or_else(|| missing("wave archive", archive))?;
            *slot = parse_wave_archive(self.file(info.file)?)?;
        }
        let player = self.players.get(usize::from(settings.player)).and_then(Option::as_ref);
        Ok(Song {
            settings,
            data: data.to_vec(),
            start,
            bank: parse_bank(self.file(bank.file)?)?,
            waves,
            channels: player.map(|player| player.channels).filter(|channels| *channels != 0).unwrap_or(u16::MAX),
        })
    }
}
