//! Changes to the notes of a song in the commands it already has.
//!
//! A sequence is commands with loops, calls and jumps between them, and what it plays is only known by following it. So
//! an edit names the command that plays a note, or a time, which leads to the command that lets that time pass. Those
//! are written anew, everything else keeps its bytes, and what points past them is moved along.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use bigstar_core::{Error, ErrorCode, Result};

use crate::MidiChoice;
use crate::midi::number;
use crate::sequence_midi::{BAH, PROGRAM};
use crate::synth::{Cue, Passing, Trace, Traced, trace};
use crate::{SOUND_TRACKS, Song, SoundArchive, SoundEdits, SoundId, parse_bank, parse_midi_song};

/// A note as it is heard, its times in ticks of [`crate::SEQUENCE_BEAT`] to a beat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceNote {
    /// The command that plays it. One in a passage that is repeated plays several, which an edit changes together.
    pub command: usize,
    pub track: usize,
    pub start: u32,
    pub length: u32,
    pub key: u8,
    pub velocity: u8,
    /// Its length is not a number of its own: it is tied, left to chance, or lasts as long as its sample. It stays as it
    /// is.
    pub fixed: bool,
}

/// A moment that enemies dance at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BahPoint {
    pub command: usize,
    pub track: usize,
    pub tick: u32,
}

/// An instrument that a track plays, by its number in the song's bank. One that changes over has several of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackInstrument {
    pub track: usize,
    pub number: u32,
    /// How many notes it plays of each key.
    pub keys: BTreeMap<u8, usize>,
    /// It is left to chance or to the game, and stays as it is.
    pub fixed: bool,
    /// The other tracks that are told to play it by the same commands, and change with it.
    pub shared: BTreeSet<usize>,
    chosen: BTreeSet<usize>,
}

/// What a song plays, once through.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SequenceNotes {
    pub notes: Vec<SequenceNote>,
    pub bahs: Vec<BahPoint>,
    /// By track, each in the order it is first heard.
    pub instruments: Vec<TrackInstrument>,
    pub looped: Option<(u32, u32)>,
    pub end: u32,
    /// The tracks there are, a bit each. A note goes only on one of these.
    pub tracks: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceEdit {
    /// Takes away what a command plays, or the bah point it is.
    Remove {
        command: usize,
    },
    /// `keys` is how much higher.
    Change {
        command: usize,
        keys: i32,
        velocity: u8,
        length: u32,
    },
    Add {
        track: usize,
        start: u32,
        length: u32,
        key: u8,
        velocity: u8,
    },
    AddBah {
        track: usize,
        tick: u32,
    },
    /// Has a track play one instrument wherever it plays another, and the tracks it shares the commands for that with.
    Instrument {
        track: usize,
        from: u32,
        to: u32,
    },
}

fn refuse(why: &str) -> Error {
    Error::new(ErrorCode::Unsupported, why)
}

/// A command that is reached, and what it leads to.
struct Command {
    bytes: Range<usize>,
    /// Where in it an offset is, and to where.
    target: Option<(usize, usize)>,
    /// Its last number is drawn, or read from a variable, or it is done only on a condition.
    prefixed: bool,
}

/// Every command that can be reached from `roots`, by where it starts.
fn commands(data: &[u8], roots: &[usize]) -> Result<BTreeMap<usize, Command>> {
    let short = || refuse("the sequence goes on past its end");
    let mut found: BTreeMap<usize, Command> = BTreeMap::new();
    let mut left = roots.to_vec();
    while let Some(start) = left.pop() {
        if found.contains_key(&start) {
            continue;
        }
        let byte = |at: usize| data.get(at).copied().ok_or_else(short);
        let (mut at, mut drawn, mut conditional) = (start, None, false);
        let command = loop {
            let command = byte(at)?;
            at += 1;
            match command {
                0xa0 => drawn = Some(4),
                0xa1 => drawn = Some(1),
                0xa2 => conditional = true,
                _ => break command,
            }
        };
        let varied = |at: usize| -> Result<usize> {
            for length in 1..=4 {
                if byte(at + length - 1)? < 0x80 || length == 4 {
                    return Ok(length);
                }
            }
            Ok(4)
        };
        let mut target = None;
        at += match command {
            0..0x80 => 1 + drawn.map_or_else(|| varied(at + 1), Ok)?,
            0x80..0x90 => drawn.map_or_else(|| varied(at), Ok)?,
            0x93..=0x95 => {
                let offset = at + usize::from(command == 0x93);
                let bytes = [byte(offset)?, byte(offset + 1)?, byte(offset + 2)?, 0];
                target = Some((offset - start, u32::from_le_bytes(bytes) as usize));
                offset + 3 - at
            }
            0xb0..0xc0 => 1 + drawn.unwrap_or(2),
            0xc0..0xe0 => drawn.unwrap_or(1),
            0xe0..0xf0 => drawn.unwrap_or(2),
            0xfe => 2,
            _ => 0,
        };
        if at > data.len() {
            return Err(short());
        }
        left.extend(target.map(|(_, target)| target));
        if conditional || !matches!(command, 0x94 | 0xfd | 0xff) {
            left.push(at);
        }
        found.insert(start, Command { bytes: start..at, target, prefixed: conditional || drawn.is_some() });
    }
    let mut end = 0;
    for command in found.values() {
        if command.bytes.start < end {
            return Err(refuse("commands of the sequence share their bytes"));
        }
        end = command.bytes.end;
    }
    Ok(found)
}

/// Writes `data` again with some commands replaced, and says where each command has gone.
fn assemble(data: &[u8], commands: &BTreeMap<usize, Command>, new: &HashMap<usize, Vec<u8>>) -> (Vec<u8>, BTreeMap<usize, usize>) {
    let (mut out, mut moved, mut at) = (Vec::with_capacity(data.len()), BTreeMap::new(), 0);
    let mut targets = Vec::new();
    for (start, command) in commands {
        // What nothing leads to is kept.
        out.extend(data.get(at..*start).unwrap_or_default());
        moved.insert(*start, out.len());
        if let Some(bytes) = new.get(start) {
            out.extend(bytes);
        } else {
            targets.extend(command.target.map(|(offset, target)| (out.len() + offset, target)));
            out.extend(data.get(command.bytes.clone()).unwrap_or_default());
        }
        at = command.bytes.end;
    }
    // But for the zeroes that fill up a file, which are counted out anew.
    let rest = data.get(at..).unwrap_or_default();
    if rest.iter().any(|byte| *byte != 0) {
        out.extend(rest);
    }
    out.resize(out.len().next_multiple_of(4), 0);
    for (place, target) in targets {
        if let (Some(slot), Some(target)) = (out.get_mut(place..place + 3), moved.get(&target)) {
            slot.copy_from_slice((*target as u32).to_le_bytes().get(..3).unwrap_or_default());
        }
    }
    (out, moved)
}

/// What is to become of one command.
#[derive(Default)]
struct Change {
    removed: bool,
    /// Keys higher, velocity and length.
    note: Option<(i32, u8, u32)>,
    /// What comes in while the command lets time pass: so far into it, and for how long.
    added: Vec<(u32, u32, Vec<u8>)>,
}

fn rest(bytes: &mut Vec<u8>, ticks: u32) {
    if ticks > 0 {
        bytes.push(0x80);
        bytes.extend(number(ticks));
    }
}

/// A note's command and track, the instrument that plays it, and the command that chose that, if one did.
struct Played {
    at: usize,
    track: usize,
    key: u8,
    number: u32,
    chosen: Option<usize>,
}

fn played(trace: &Trace) -> Vec<Played> {
    let mut now = [(0, None); SOUND_TRACKS];
    let mut played = Vec::new();
    for &Traced { track, cue, at, .. } in &trace.cues {
        let Some(now) = now.get_mut(track) else { continue };
        match cue {
            Cue::Set { command: PROGRAM, value } => *now = (value.max(0) as u32, Some(at)),
            Cue::Note { key, .. } => played.push(Played { at, track, key, number: now.0, chosen: now.1 }),
            _ => {}
        }
    }
    played
}

impl Song {
    fn commands(&self) -> Result<BTreeMap<usize, Command>> {
        commands(&self.data, &[self.start])
    }

    /// What the song plays, to be shown and edited.
    pub fn notes(self) -> SequenceNotes {
        let song = Arc::new(self);
        let commands = song.commands().unwrap_or_default();
        let trace = trace(song);
        let unmeasured: BTreeSet<usize> = trace.unmeasured.iter().copied().collect();
        let fixed = |command: usize| unmeasured.contains(&command) || commands.get(&command).is_none_or(|command| command.prefixed);
        let mut view = SequenceNotes { end: trace.end as u32, ..Default::default() };
        view.looped = trace.loops.iter().flatten().next().map(|(start, end)| (*start as u32, *end as u32));
        for traced in &trace.cues {
            let (command, track, tick) = (traced.at, traced.track, traced.tick as u32);
            match traced.cue {
                Cue::Note { key, velocity, length } => {
                    view.notes.push(SequenceNote { command, track, start: tick, length, key, velocity, fixed: fixed(command) });
                }
                Cue::Variable { variable: BAH, value: 1.. } => view.bahs.push(BahPoint { command, track, tick }),
                _ => {}
            }
        }
        for Played { track, key, number, chosen, .. } in played(&trace) {
            let at = view.instruments.iter().position(|other| (other.track, other.number) == (track, number)).unwrap_or_else(|| {
                view.instruments.push(TrackInstrument {
                    track,
                    number,
                    keys: BTreeMap::new(),
                    fixed: false,
                    shared: BTreeSet::new(),
                    chosen: BTreeSet::new(),
                });
                view.instruments.len() - 1
            });
            if let Some(instrument) = view.instruments.get_mut(at) {
                *instrument.keys.entry(key).or_default() += 1;
                instrument.chosen.extend(chosen);
                instrument.fixed |= chosen.is_some_and(|chosen| commands.get(&chosen).is_none_or(|command| command.prefixed));
            }
        }
        view.instruments.sort_by_key(|instrument| instrument.track);
        let all: Vec<(usize, BTreeSet<usize>)> = view.instruments.iter().map(|one| (one.track, one.chosen.clone())).collect();
        for one in &mut view.instruments {
            let shares = all.iter().filter(|(track, chosen)| *track != one.track && !chosen.is_disjoint(&one.chosen));
            one.shared = shares.map(|(track, _)| *track).collect();
        }
        view.tracks = trace.passing.iter().fold(0, |tracks, passing| tracks | 1 << passing.track);
        view
    }

    // shortcut: a note as long as its sample is waited for until its track is quiet, so a longer note before it holds the
    // track up. Only a few effects have both; measure the track anew if songs ever do.
    /// The song's commands with `edits` made to them, all to the song as it is now, and where each command has gone.
    pub(crate) fn with_edits(self, edits: &[SequenceEdit], roots: &[usize]) -> Result<(Vec<u8>, BTreeMap<usize, usize>)> {
        let song = Arc::new(self);
        let commands = commands(&song.data, roots)?;
        let trace = trace(song.clone());
        let mut changes: BTreeMap<usize, Change> = BTreeMap::new();
        let own = |command: usize| match commands.get(&command) {
            Some(Command { prefixed: false, .. }) => Ok(()),
            _ => Err(refuse("what this command does is left to chance or to the game, so it cannot be edited")),
        };
        let mut new = HashMap::new();
        let mut wanted = None;
        for edit in edits {
            match *edit {
                SequenceEdit::Remove { command } => {
                    own(command)?;
                    if !matches!(song.data.get(command), Some(0..0x80 | 0xb0)) {
                        return Err(refuse("only notes and bah points can be taken away"));
                    }
                    changes.entry(command).or_default().removed = true;
                }
                SequenceEdit::Change { command, keys, velocity, length } => {
                    own(command)?;
                    changes.entry(command).or_default().note = Some((keys, velocity.clamp(1, 127), length.clamp(1, 0x0fff_ffff)));
                }
                SequenceEdit::Add { track, start, length, key, velocity } => {
                    let passing = place(&trace, track, start)?;
                    own(passing.at)?;
                    let key = u8::try_from(i32::from(key) - passing.transpose).ok().filter(|key| *key < 128);
                    let key = key.ok_or_else(|| refuse("the track is transposed too far for that key"))?;
                    let length = length.clamp(1, 0x0fff_ffff);
                    let note = [&[key, velocity.clamp(1, 127)][..], &number(length)].concat();
                    changes.entry(passing.at).or_default().added.push((start - passing.tick as u32, length, note));
                }
                SequenceEdit::AddBah { track, tick } => {
                    let passing = place(&trace, track, tick)?;
                    own(passing.at)?;
                    changes.entry(passing.at).or_default().added.push((tick - passing.tick as u32, 0, vec![0xb0, BAH, 1, 0]));
                }
                SequenceEdit::Instrument { track, from, to } => {
                    let choose = [&[PROGRAM][..], &number(to)].concat();
                    let mut notes = played(&trace);
                    let theirs = |note: &Played| (note.track, note.number) == (track, from);
                    let chosen: BTreeSet<Option<usize>> = notes.iter().filter(|note| theirs(note)).map(|note| note.chosen).collect();
                    for command in chosen.iter().flatten() {
                        own(*command)?;
                        new.insert(*command, choose.clone());
                    }
                    // One that nothing chose is chosen before its first note.
                    if let Some(first) = notes.iter().find(|note| theirs(note) && note.chosen.is_none()) {
                        let bytes = commands.get(&first.at).and_then(|command| song.data.get(command.bytes.clone()));
                        new.insert(first.at, [&choose[..], bytes.unwrap_or_default()].concat());
                    }
                    // Another track that comes by the same commands goes along.
                    let along = |note: &Played| theirs(note) || (note.chosen.is_some() && chosen.contains(&note.chosen));
                    notes.iter_mut().filter(|note| along(note)).for_each(|note| note.number = to);
                    wanted = Some(notes);
                }
            }
        }
        for (command, change) in changes {
            let bytes = commands.get(&command).and_then(|command| song.data.get(command.bytes.clone())).unwrap_or_default();
            new.insert(command, rewrite(&trace, command, bytes, change)?);
        }
        let made = assemble(&song.data, &commands, &new);
        if let Some(wanted) = wanted {
            let start = made.1.get(&song.start).copied().unwrap_or(song.start);
            let got = played(&crate::synth::trace(Arc::new(Song { data: made.0.clone(), start, ..Song::clone(&song) })));
            // By track, as notes that last as long as their sample can come at other times now.
            let of = |notes: &[Played], track| notes.iter().filter(|note| note.track == track).map(|note| note.number).collect::<Vec<_>>();
            if (0..SOUND_TRACKS).any(|track| of(&wanted, track).iter().zip(of(&got, track)).any(|(wanted, got)| *wanted != got)) {
                return Err(refuse("the same passage is played with another instrument too; write the song out first"));
            }
        }
        Ok(made)
    }
}

impl SoundArchive {
    /// The other sounds that some of this one's commands belong to as well, and that an edit of its notes changes too.
    pub fn notes_shared_with(&self, id: SoundId) -> Vec<String> {
        let SoundId::Effect { set, index } = id else {
            let songs = self.songs_with(id);
            return songs.iter().filter_map(|index| Some(self.sequences.get(*index)?.as_ref()?.name.clone())).collect();
        };
        let Some(effects) = self.sets.get(set).and_then(Option::as_ref).map(|set| &set.effects) else { return Vec::new() };
        let Ok(song) = self.song(id) else { return Vec::new() };
        let own: BTreeSet<usize> = song.commands().unwrap_or_default().into_keys().collect();
        let others = effects.iter().enumerate().filter(|(other, _)| *other != index).filter_map(|(_, effect)| effect.as_ref());
        let shares = |start: usize| commands(&song.data, &[start]).is_ok_and(|theirs| theirs.keys().any(|at| own.contains(at)));
        others.filter(|effect| shares(effect.offset as usize)).map(|effect| effect.name.clone()).collect()
    }
}

impl SoundEdits {
    /// Writes a sound out as it is heard: every note once, with no calls, conditions or chance.
    pub fn write_out(&mut self, original: &SoundArchive, id: SoundId, current: &SoundArchive) -> Result<()> {
        let song = parse_midi_song(&current.song(id)?.midi("").bytes).map_err(|_| refuse("it has no notes"))?;
        let bank = current.settings(id).and_then(|settings| current.banks.get(usize::from(settings.bank))?.as_ref());
        let bank = parse_bank(current.file(bank.ok_or_else(|| refuse("it has no bank"))?.file)?)?;
        let choice = MidiChoice { instruments: song.instruments(&bank), looped: song.looped };
        self.replace_sequence(original, id, |at| song.encode(&choice, at))
    }
}

/// The command that lets a time pass on a track.
fn place(trace: &Trace, track: usize, tick: u32) -> Result<Passing> {
    let tick = u64::from(tick);
    let mut there = trace.passing.iter().filter(|passing| passing.track == track && passing.tick <= tick);
    let found = there.rfind(|passing| passing.length.is_none_or(|length| tick < passing.tick + u64::from(length))).copied();
    match found {
        None => Err(refuse("the track has nothing at that time")),
        Some(Passing { tie: true, .. }) => Err(refuse("the notes there are tied together, so none can go between them")),
        Some(passing) => Ok(passing),
    }
}

fn rewrite(trace: &Trace, command: usize, bytes: &[u8], mut change: Change) -> Result<Vec<u8>> {
    let mut times = trace.passing.iter().filter(|passing| passing.at == command);
    let passing = times.next();
    // The same command, reached another way, may do otherwise.
    if times.any(|other| passing.is_some_and(|first| (first.note_wait, first.tie, first.length) != (other.note_wait, other.tie, other.length))) {
        return Err(refuse("this passage is played in more than one way, so it cannot be edited"));
    }
    let mut note = None;
    if let [key @ 0..0x80, velocity, length @ ..] = bytes {
        let length = length.iter().fold(0, |value, byte| value << 7 | u32::from(byte & 0x7f));
        if (change.note.is_some() || !change.added.is_empty() || change.removed) && (length == 0 || trace.unmeasured.contains(&command)) {
            return Err(refuse("this note is tied or lasts as long as its sample, so it cannot be edited"));
        }
        let (keys, velocity, length) = change.note.unwrap_or((0, *velocity, length));
        let key = u8::try_from(i32::from(*key) + keys).ok().filter(|key| *key < 128).ok_or_else(|| refuse("there is no such key"))?;
        note = (!change.removed).then(|| [&[key, velocity][..], &number(length)].concat());
    } else if change.note.is_some() {
        return Err(refuse("that is not a note"));
    }
    let Some(passing) = passing else { return Ok(note.unwrap_or_default()) };
    if note.is_some() && change.note.is_none_or(|(.., length)| Some(length) == passing.length) && change.added.is_empty() {
        return Ok(note.unwrap_or_default());
    }
    if change.removed && change.added.is_empty() {
        let mut out = Vec::new();
        rest(&mut out, passing.length.unwrap_or(0));
        return Ok(out);
    }
    // Written out as notes that are not waited for, and rests between them.
    let mut out = if passing.note_wait { vec![0xc7, 0] } else { Vec::new() };
    out.extend(note.unwrap_or_default());
    change.added.sort_by_key(|(at, ..)| *at);
    let (mut now, mut until) = (0, 0);
    for (at, length, added) in change.added {
        rest(&mut out, at - now);
        out.extend(added);
        (now, until) = (at, until.max(at + length));
    }
    // A track that ends lets go of its notes, so they are waited for.
    rest(&mut out, passing.length.unwrap_or(until).saturating_sub(now));
    if passing.note_wait {
        out.extend([0xc7, 1]);
    }
    if passing.length.is_none() {
        out.push(0xff);
    }
    Ok(out)
}
