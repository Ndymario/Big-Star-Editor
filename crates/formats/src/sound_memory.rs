//! How full the game's sound memory gets. The game keeps everything it plays in one block, which it fills in a fixed order
//! when a level starts; what does not fit is not loaded, and not heard. The order and the sizes are of the USA game, and
//! for 24 of its levels were compared, to the byte, with the memory of the game running in an emulator.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Instrument, NsmbLevelCourse, SoundArchive, SoundId, Voice, VoiceKind, parse_bank, wave_infos};

/// The memory of `sound_data.sdat` and of `mgvs_sound_data.sdat`.
pub const SOUND_MEMORY: [usize; 2] = [0xc0000, 0x10_0000];
/// Where levels with some backgrounds, the bosses' among them, load their music, one song at a time.
const SONG_MEMORY: usize = 0x1d8bc;
const SONG_MEMORY_BACKGROUNDS: [u16; 12] = [0x1, 0x27, 0x29, 0x2d, 0x2f, 0x31, 0x37, 0x3a, 0x3d, 0x3e, 0x3f, 0x41];
/// Songs every other level keeps: its end, the course clear of a boss, a death, the starman, Mega Mario and hurrying up.
const LEVEL_SONGS: [usize; 6] = [4, 28, 5, 2, 3, 18];
/// Always there.
const FIRST_GROUP: usize = 4;
const LEVEL_GROUP: u16 = 7;
/// The voices of Mario, then Luigi: those every group has, and those these three groups go without.
const VOICE_GROUPS: [(usize, usize); 2] = [(51, 47), (52, 48)];
const WITHOUT_VOICES: [usize; 9] = [0, 5, 6, 36, 46, 47, 48, 51, 52];
const WITHOUT_MORE_VOICES: [usize; 3] = [18, 33, 53];

/// What an area asks the game to load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AreaSounds {
    /// The sound group its settings name.
    pub group: u16,
    pub background: u16,
    pub song: Option<u8>,
}

impl AreaSounds {
    /// What an area can ask for: one for each song its views have.
    pub fn of(course: &NsmbLevelCourse) -> BTreeSet<Self> {
        let area = Self { group: course.header.sound_group, background: course.backgrounds.first().map_or(0, |layer| layer.screen_id), song: None };
        let songs: BTreeSet<Self> = course.views.iter().map(|view| Self { song: Some(view.bgm_id), ..area }).collect();
        if songs.is_empty() { BTreeSet::from([area]) } else { songs }
    }
}

/// Memory asked for, of the memory there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundMemory {
    pub used: usize,
    pub room: usize,
}

impl SoundMemory {
    pub fn fits(self) -> bool {
        self.used <= self.room
    }
}

/// What the driver keeps at the start of its memory, with what lining the first block up to 32 bytes leaves unused.
const HEAD: usize = 88;
/// The same of the memory for songs.
const SONG_HEAD: usize = 128;
/// Between what is loaded at one time and what is loaded next, so the later can be let go of on its own.
const SECTION: usize = 64;

/// A block of memory as the game's sound driver hands it out: 32 bytes of its own before each, and whole 32s.
fn block(size: usize) -> usize {
    32 + size.next_multiple_of(32)
}

/// What is loaded so far.
struct Loaded<'a> {
    archive: &'a SoundArchive,
    files: BTreeSet<u32>,
    samples: BTreeSet<(u32, usize)>,
    used: usize,
}

impl<'a> Loaded<'a> {
    fn new(archive: &'a SoundArchive, used: usize) -> Self {
        Self { archive, files: BTreeSet::new(), samples: BTreeSet::new(), used }
    }

    /// Loads a file that is not there yet. The driver asks for 32 bytes more than a file has.
    fn file(&mut self, file: u32, size: impl FnOnce(&[u8]) -> usize) {
        if self.files.insert(file) {
            self.used += block(self.archive.file(file).map_or(0, size) + 32);
        }
    }

    /// `what` says which of a sound's parts to load, a bit each: 1 its sequence, 2 its bank, 4 its samples.
    fn wave_archive(&mut self, index: usize, what: u8) {
        let Some(info) = self.archive.wave_archives.get(index).and_then(Option::as_ref).filter(|_| what & 4 != 0) else { return };
        if info.flags & 1 == 0 {
            self.file(info.file, <[u8]>::len);
        } else {
            // Loaded by the sample: first only a table of them.
            self.file(info.file, |file| 60 + wave_infos(file).map_or(0, |waves| waves.len()) * 8);
        }
    }

    fn bank(&mut self, index: usize, what: u8) {
        let Some(info) = self.archive.banks.get(index).and_then(Option::as_ref) else { return };
        if what & 2 != 0 {
            self.file(info.file, <[u8]>::len);
        }
        for (slot, waves) in info.wave_archives.iter().enumerate() {
            let Some(index) = waves.map(usize::from) else { continue };
            self.wave_archive(index, what);
            if let Some(waves) = self.archive.wave_archives.get(index).and_then(Option::as_ref)
                && waves.flags & 1 != 0
                && what & 4 != 0
            {
                self.bank_samples(info.file, slot, waves.file);
            }
        }
    }

    fn bank_samples(&mut self, bank: u32, slot: usize, waves: u32) {
        let (Ok(bank), Ok(infos)) = (self.archive.file(bank).and_then(parse_bank), self.archive.file(waves).and_then(wave_infos)) else { return };
        let mut load = |voice: &Voice| {
            let wave = usize::from(voice.wave);
            if voice.kind == VoiceKind::Pcm && usize::from(voice.archive) == slot && self.samples.insert((waves, wave)) {
                self.used += block(infos.get(wave).map_or(0, |info| info.bytes) + 32);
            }
        };
        for instrument in &bank.instruments {
            match instrument {
                Instrument::Empty => {}
                Instrument::Single(voice) => load(voice),
                Instrument::Drums { voices, .. } => voices.iter().for_each(&mut load),
                Instrument::Split(voices) => voices.iter().for_each(|(_, voice)| load(voice)),
            }
        }
    }

    fn song(&mut self, index: usize, what: u8) {
        let Some(song) = self.archive.sequences.get(index).and_then(Option::as_ref) else { return };
        self.bank(usize::from(song.settings.bank), what);
        if what & 1 != 0 {
            self.file(song.file, <[u8]>::len);
        }
    }

    fn group(&mut self, index: usize) {
        let Some(group) = self.archive.groups.get(index).and_then(Option::as_ref) else { return };
        for item in &group.items {
            let index = item.index as usize;
            match item.kind {
                0 => self.song(index, item.load),
                1 => self.bank(index, item.load),
                2 => self.wave_archive(index, item.load),
                3 if item.load & 8 != 0 => {
                    if let Some(set) = self.archive.sets.get(index).and_then(Option::as_ref) {
                        self.file(set.file, <[u8]>::len);
                    }
                }
                _ => {}
            }
        }
    }
}

impl SoundArchive {
    /// What the driver itself takes: its lists, and the archive's tables, with their names when it `names` them.
    fn tables(&self, names: bool) -> usize {
        let size = |header: usize| self.bytes.get(header..header + 4).and_then(|b| b.try_into().ok()).map_or(0, |b| u32::from_le_bytes(b) as usize);
        HEAD + block(size(0x1c)) + block(size(0x24)) + if names { block(size(0x14)) } else { 0 }
    }

    /// The sound memory an area takes in the main game's archive, as Mario or Luigi, whichever is more; and what its song
    /// takes of the memory for songs, where the area has that.
    ///
    /// shortcut: Mario vs. Luigi loads in another order, which is not worked out, so its levels come out as too full.
    pub fn area_memory(&self, area: AreaSounds) -> (SoundMemory, Option<SoundMemory>) {
        let group = match area.group {
            0 => LEVEL_GROUP,
            57.. => 0,
            group => group,
        };
        let song = area.song.map(usize::from);
        let own = SONG_MEMORY_BACKGROUNDS.contains(&area.background);
        let used = VOICE_GROUPS.map(|(voice, more)| {
            let mut loaded = Loaded::new(self, self.tables(true));
            loaded.group(FIRST_GROUP);
            if own {
                loaded.used += block(SONG_MEMORY) + SECTION;
            } else {
                for song in LEVEL_SONGS.into_iter().chain(song) {
                    loaded.song(song, u8::MAX);
                    loaded.used += SECTION;
                }
            }
            loaded.used += SECTION;
            let group = usize::from(group);
            if !WITHOUT_VOICES.contains(&group) {
                loaded.group(voice);
                if !WITHOUT_MORE_VOICES.contains(&group) {
                    loaded.group(more);
                }
            }
            loaded.group(group);
            loaded.used
        });
        let song = song.filter(|_| own).map(|song| {
            let mut loaded = Loaded::new(self, SONG_HEAD);
            loaded.song(song, 7);
            SoundMemory { used: loaded.used, room: SONG_MEMORY }
        });
        (SoundMemory { used: used.into_iter().max().unwrap_or(0), room: SOUND_MEMORY[0] }, song)
    }

    /// What a song or an effect takes with its instruments, their samples and, of an effect, the set it is in: all of it,
    /// though others may have loaded some already.
    pub fn loaded_size(&self, id: SoundId) -> usize {
        let mut loaded = Loaded::new(self, 0);
        match id {
            SoundId::Sequence(index) => loaded.song(index, 7),
            SoundId::Effect { set, .. } => {
                loaded.bank(self.settings(id).map_or(usize::MAX, |settings| settings.bank.into()), 6);
                if let Some(set) = self.sets.get(set).and_then(Option::as_ref) {
                    loaded.file(set.file, <[u8]>::len);
                }
            }
            SoundId::Sample { .. } => {}
        }
        loaded.used
    }

    /// The sound memory a song takes away from the levels, as on the world map. This and the minigames' were not
    /// compared with the running game.
    pub fn song_memory(&self, song: usize) -> SoundMemory {
        let mut loaded = Loaded::new(self, self.tables(true));
        loaded.group(FIRST_GROUP);
        loaded.song(song, u8::MAX);
        loaded.group(0);
        loaded.used += 2 * SECTION;
        SoundMemory { used: loaded.used, room: SOUND_MEMORY[0] }
    }

    /// The sound memory the minigames' archive takes with each of its groups, which are loaded one at a time over the
    /// first: a group's number and what it comes to.
    pub fn minigame_memory(&self) -> Vec<(usize, SoundMemory)> {
        let groups = self.groups.iter().enumerate().skip(1).filter(|(_, group)| group.is_some());
        groups
            .map(|(group, _)| {
                let mut loaded = Loaded::new(self, self.tables(false));
                loaded.group(0);
                loaded.group(group);
                loaded.used += SECTION;
                (group, SoundMemory { used: loaded.used, room: SOUND_MEMORY[1] })
            })
            .collect()
    }
}
