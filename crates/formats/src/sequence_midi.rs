//! Songs and sound effects as MIDI files, and back.
//!
//! Which controller stands for which command, and the text that stands for the commands with none, are those of Gota7's
//! GotaSequenceLib and Nitro Studio 2, so that files made for the one work in the other. See docs/licenses.md.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use crate::midi::{MidiEvent, MidiFile, MidiTimed, number, parse_midi};
use crate::synth::{Cue, Traced, trace};
use crate::{Bank, Instrument, MidiProblem, SOUND_TRACKS, Song, SoundEnding, VoiceKind};

/// Ticks a beat in a sequence.
pub const SEQUENCE_BEAT: u32 = 48;
/// Ticks a beat in a file made here: ten to one of the sequence's.
const DIVISION: u32 = 480;
/// The latest a sequence is taken to go on, far past anything the DS could hold.
const LONGEST: u64 = 1 << 24;
/// Says a file was made here, whose tenth channel is a track like any other and whose volumes are all set.
const MADE_HERE: &str = "Made by Big Star Editor";
const DRUMS: u8 = 9;

const PAN: u8 = 0xc0;
const VOLUME: u8 = 0xc1;
const TRANSPOSE: u8 = 0xc3;
const BEND: u8 = 0xc4;
const BEND_RANGE: u8 = 0xc5;
const TIE: u8 = 0xc8;
const PORTAMENTO_KEY: u8 = 0xc9;
const MODULATION: u8 = 0xca;
const PORTAMENTO: u8 = 0xce;
const EXPRESSION: u8 = 0xd5;
pub(crate) const PROGRAM: u8 = 0x81;
const TEMPO: u8 = 0xe1;

/// A command, its controller and what is added to its number there, its name in Nitro Studio 2, and what it is before
/// anything sets it.
type Command = (u8, Option<(u8, i32)>, &'static str, i32);
const COMMANDS: [Command; 24] = [
    (PAN, Some((10, 0)), "pan", 64),
    (VOLUME, Some((7, 0)), "volume", 127),
    (0xc2, Some((12, 0)), "main_volume", 127),
    (TRANSPOSE, Some((13, 64)), "transpose", 0),
    (BEND, None, "pitchbend", 0),
    (BEND_RANGE, Some((20, 0)), "bendrange", 2),
    (0xc6, Some((14, 0)), "prio", 64),
    (TIE, None, "tie", 0),
    (PORTAMENTO_KEY, Some((84, 0)), "porta", 60),
    (MODULATION, Some((1, 0)), "mod_depth", 0),
    (0xcb, Some((21, 0)), "mod_speed", 16),
    (0xcc, Some((22, 0)), "mod_type", 0),
    (0xcd, Some((23, 0)), "mod_range", 1),
    (PORTAMENTO, Some((65, 0)), "porta_", 0),
    (0xcf, Some((5, 0)), "porta_time", 0),
    (0xd0, Some((85, 0)), "attack", 255),
    (0xd1, Some((86, 0)), "decay", 255),
    (0xd2, Some((87, 0)), "sustain", 255),
    (0xd3, Some((88, 0)), "release", 255),
    (EXPRESSION, Some((11, 0)), "volume2", 127),
    (0xe0, Some((26, 0)), "mod_delay", 0),
    (TEMPO, None, "tempo", 120),
    (0xe3, Some((28, 64)), "sweep_pitch", 0),
    (PROGRAM, None, "prg", 0),
];
/// The controllers for the variables 0 to 3 and 32 to 35.
const VARIABLES: [(u8, u8); 8] = [(16, 0), (17, 1), (18, 2), (19, 3), (80, 32), (81, 33), (82, 34), (83, 35)];

/// The variable a song sets for a moment to have the enemies dance: the game looks at it each frame.
pub(crate) const BAH: u8 = 2;

/// What a MIDI file cannot say of the sound it was made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiLoss {
    /// Something in it is left to chance, and is written as it fell once.
    Random,
    /// It does things on a condition, and is written as it goes when nothing outside it interferes.
    Conditional,
    /// It takes numbers the game sets while it plays.
    FromGame,
    /// So many notes last as long as their sample, and are written as long as they were heard.
    Held(usize),
    /// Its tracks repeat at different places, and only once through is written.
    Uneven,
    /// It goes on for ever without repeating.
    Endless,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiExport {
    pub bytes: Vec<u8>,
    pub losses: Vec<MidiLoss>,
}

/// The events that say a command, on the track's own channel.
fn events_for(track: usize, command: u8, value: i32) -> Vec<MidiEvent> {
    let control = |number: u8, value: i32| MidiEvent::Control { number, value: value as u8 };
    let fits = |value: i32| (0..=127).contains(&value);
    let entry = COMMANDS.iter().find(|(known, ..)| *known == command);
    match (command, entry) {
        (BEND, _) => vec![MidiEvent::Bend((value.clamp(-128, 127) * 64) as i16)],
        // The registered parameter that every program knows the range by.
        (BEND_RANGE, _) if fits(value) => {
            [(101, 0), (100, 0), (6, value), (101, 127), (100, 127)].map(|(number, value)| control(number, value)).to_vec()
        }
        (TEMPO, _) if value > 3 => vec![MidiEvent::Tempo((60_000_000 + value as u32 / 2) / value as u32)],
        (PROGRAM, _) if fits(value >> 7) => vec![control(0, value >> 7), MidiEvent::Program((value & 0x7f) as u8)],
        (PORTAMENTO, _) => vec![control(65, if value == 0 { 0 } else { 127 })],
        (TIE, _) => vec![MidiEvent::Text(format!("{track}: {}", if value == 0 { "tieoff" } else { "tieon" }))],
        // Past what these have, which is only a variable nothing has set.
        (PAN | VOLUME | 0xc2 | EXPRESSION, _) if !fits(value) => Vec::new(),
        (_, Some((_, Some((number, plus)), ..))) if fits(value + plus) => vec![control(*number, value + plus)],
        (_, Some((_, _, name, _))) => vec![MidiEvent::Text(format!("{track}: {name} {value}"))],
        _ => Vec::new(),
    }
}

impl Song {
    /// The song as a MIDI file: once through, with its loop as the markers `[` and `]`.
    pub fn midi(self, name: &str) -> MidiExport {
        let trace = trace(Arc::new(self));
        let scale = |ticks: u64| ticks * u64::from(DIVISION / SEQUENCE_BEAT);
        let used = trace.cues.iter().filter(|traced| traced.cue != Cue::End).map(|traced| traced.track + 1).max().unwrap_or(1);
        // Letting go of a key comes before anything else at its tick. The rest keeps its order.
        let mut tracks: Vec<Vec<(bool, MidiTimed)>> = vec![Vec::new(); used];
        let mut put = |to: usize, track: usize, later: bool, tick: u64, event: MidiEvent| {
            if let Some(events) = tracks.get_mut(to) {
                events.push((later, MidiTimed { tick: scale(tick), channel: track as u8, event }));
            }
        };
        put(0, 0, true, 0, MidiEvent::Name(name.to_owned()));
        put(0, 0, true, 0, MidiEvent::Text(MADE_HERE.to_owned()));
        let looped = trace.loops.iter().flatten().next().filter(|_| matches!(trace.ending, Some(SoundEnding::Repeats(_)))).copied();
        if let Some((start, _)) = looped {
            put(0, 0, true, start, MidiEvent::Text("[".to_owned()));
        }
        let (mut last, mut tied) = (trace.end, [false; SOUND_TRACKS]);
        for track in 0..used {
            let first = trace.cues.iter().filter(|traced| traced.track == track);
            let first = first
                .take_while(|traced| !matches!(traced.cue, Cue::Note { .. }))
                .any(|traced| matches!(traced.cue, Cue::Set { command: VOLUME, .. }));
            if !first && trace.cues.iter().any(|traced| traced.track == track) {
                // The DS starts at full volume, and other players do not.
                put(track, track, true, 0, MidiEvent::Control { number: 7, value: 127 });
            }
        }
        for Traced { tick, track, cue, .. } in &trace.cues {
            let (tick, track) = (*tick, *track);
            match *cue {
                Cue::Note { key, velocity, length } if velocity > 0 => {
                    put(track, track, true, tick, MidiEvent::Note { key, velocity });
                    let mut end = tick + u64::from(length);
                    // A tied note lasts a tick into the next. Of the same key, other programs would mix the two up.
                    let next = |other: &Traced| {
                        matches!(other.cue, Cue::Note { key: next, .. } if next == key) && other.track == track && other.tick + 1 == end
                    };
                    if length > 1 && tied.get(track) == Some(&true) && trace.cues.iter().any(next) {
                        end -= 1;
                    }
                    last = last.max(end);
                    put(track, track, false, end, MidiEvent::Note { key, velocity: 0 });
                }
                Cue::Set { command, value } => {
                    if command == TIE && tied.get_mut(track).is_some_and(|tied| std::mem::replace(tied, value != 0) == (value != 0)) {
                        // Said again it only lets go of what is held, which is in the notes' lengths.
                        continue;
                    }
                    for event in events_for(track, command, value) {
                        // Tempo and text belong to the whole file.
                        let to = if matches!(event, MidiEvent::Tempo(_) | MidiEvent::Text(_)) { 0 } else { track };
                        put(to, track, true, tick, event);
                    }
                }
                Cue::Variable { variable, value } => match VARIABLES.iter().find(|(_, known)| *known == variable && (0..=127).contains(&value)) {
                    Some((number, _)) => put(track, track, true, tick, MidiEvent::Control { number: *number, value: value as u8 }),
                    None => put(0, track, true, tick, MidiEvent::Text(format!("{track}: setvar {variable}, {value}"))),
                },
                Cue::Note { .. } | Cue::End => {}
            }
        }
        if let Some((_, end)) = looped {
            put(0, 0, true, end, MidiEvent::Text("]".to_owned()));
        }
        let last = scale(last);
        let tracks = tracks.into_iter().map(|mut events| {
            events.sort_by_key(|(later, event)| (event.tick, *later));
            (events.into_iter().map(|(_, event)| event).collect(), last)
        });
        let file = MidiFile { format: 1, division: DIVISION, timed: false, tracks: tracks.collect() };
        let losses = [
            (trace.random, MidiLoss::Random),
            (trace.conditional, MidiLoss::Conditional),
            (trace.from_game, MidiLoss::FromGame),
            (trace.held > 0, MidiLoss::Held(trace.held)),
            (trace.uneven, MidiLoss::Uneven),
            (trace.ending == Some(SoundEnding::Endless), MidiLoss::Endless),
        ];
        MidiExport { bytes: file.write(), losses: losses.into_iter().filter(|(there, _)| *there).map(|(_, loss)| loss).collect() }
    }
}

/// A program a MIDI file plays notes with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiProgram {
    /// As the file numbers it, from 0, with 128 for each bank it selects.
    pub number: u16,
    /// Of the tenth channel, which plays drums whatever its number is.
    pub drums: bool,
    /// How many notes it plays with each key.
    pub keys: BTreeMap<u8, usize>,
}

impl MidiProgram {
    pub fn notes(&self) -> usize {
        self.keys.values().sum()
    }

    /// How many of its notes an instrument has no sound for.
    pub fn silent(&self, bank: &Bank, instrument: u16) -> usize {
        let heard = |key: u8| bank.voice(usize::from(instrument), key).is_some_and(|voice| voice.kind != VoiceKind::Silent);
        self.keys.iter().filter(|(key, _)| !heard(**key)).map(|(_, notes)| notes).sum()
    }
}

/// A MIDI file read as a song, its times in ticks of [`SEQUENCE_BEAT`] to a beat.
#[derive(Debug, Clone, PartialEq)]
pub struct MidiSong {
    pub format: u16,
    /// Every program that is set or played. The ones without notes need no instrument.
    pub programs: Vec<MidiProgram>,
    pub notes: usize,
    /// The most notes held at once.
    pub most: usize,
    /// Where it ends, to the nearest beat.
    pub end: u32,
    /// The loop the file marks.
    pub looped: Option<(u32, u32)>,
    /// How many channels are left out, being past the sixteen tracks there are.
    pub channels_left_out: usize,
    /// Controllers it uses that the DS has nothing for.
    pub ignored: BTreeSet<u8>,
    /// A tempo is not a whole number of beats a minute, as the DS needs it.
    pub tempo_rounded: bool,
    /// Notes that were not on one of the sequence's ticks, and were moved to the nearest.
    pub moved: usize,
    /// How often it sets the variable that enemies dance to.
    pub bahs: usize,
    /// It comes from [`Song::midi`], and says again within a loop all that the loop needs.
    made_here: bool,
    /// What each track does. Programs are places in `programs`.
    tracks: Vec<Vec<(u32, Cue)>>,
}

/// How a [`MidiSong`] is to be made into a sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiChoice {
    /// The instrument for each of its programs.
    pub instruments: Vec<u16>,
    pub looped: Option<(u32, u32)>,
}

/// What a channel is at while its events are read.
struct Channel {
    cues: Vec<(u32, Cue)>,
    bank: u8,
    program: Option<usize>,
    /// The registered parameter being set.
    parameter: (u8, u8),
    pedal: bool,
    /// The notes sounding and the notes the pedal holds, by key.
    down: HashMap<u8, VecDeque<usize>>,
    held: HashMap<u8, Vec<usize>>,
    volume: bool,
}

impl Channel {
    fn end(&mut self, notes: impl IntoIterator<Item = usize>, tick: u32) {
        for note in notes {
            if let Some((start, Cue::Note { length, .. })) = self.cues.get_mut(note) {
                // One of no length would be held for ever.
                *length = tick.saturating_sub(*start).max(1);
            }
        }
    }

    fn end_all(&mut self, tick: u32) {
        let down = std::mem::take(&mut self.down).into_values().flatten();
        let notes: Vec<usize> = std::mem::take(&mut self.held).into_values().flatten().chain(down).collect();
        self.end(notes, tick);
    }
}

/// A command written out as text, `tieon` or `setvar 4, 40`.
fn command_of(text: &str) -> Option<Cue> {
    let (name, rest) = text.split_once(' ').unwrap_or((text, ""));
    let mut numbers = rest.split(',').map(|value| value.trim().parse::<i32>().ok());
    if let Some(state) = name.strip_prefix("tie").or(name.strip_prefix("porta_")).filter(|state| matches!(*state, "on" | "off")) {
        return Some(Cue::Set { command: if name.starts_with("tie") { TIE } else { PORTAMENTO }, value: i32::from(state == "on") });
    }
    let value = numbers.next()??;
    if name == "setvar" {
        return Some(Cue::Variable { variable: u8::try_from(value).ok()?, value: i16::try_from(numbers.next()??).ok()? });
    }
    let (command, ..) = COMMANDS.iter().find(|(command, _, known, _)| *known == name && *command != PROGRAM)?;
    let range = if *command >= 0xe0 { -0x8000..=0x7fff } else { -128..=255 };
    range.contains(&value).then_some(Cue::Set { command: *command, value })
}

/// The commands a controller stands for.
fn control(number: u8, value: u8) -> Option<Cue> {
    let value = i32::from(value);
    let (command, value) = match number {
        // Ten at a time, and by quarters of a semitone and more.
        27 => (0xe0, value * 10),
        29 => (0xe3, (value - 64) * 24),
        65 => (PORTAMENTO, i32::from(value >= 64)),
        _ => {
            if let Some((_, variable)) = VARIABLES.iter().find(|(known, _)| *known == number) {
                return Some(Cue::Variable { variable: *variable, value: value as i16 });
            }
            let (command, plus) =
                COMMANDS.iter().find_map(|(command, control, ..)| control.filter(|(known, _)| *known == number).map(|(_, plus)| (*command, plus)))?;
            (command, value - plus)
        }
    };
    Some(Cue::Set { command, value })
}

/// Where a text says a loop starts or ends.
fn loop_marker(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "[" | "loopstart" | "startloop" | "loopbegin" => Some(true),
        "]" | "loopend" | "endloop" => Some(false),
        _ => None,
    }
}

/// Has tied notes last into the next of the same key again, which [`Song::midi`] keeps apart.
fn join_tied(cues: &mut [(u32, Cue)]) {
    let starts: BTreeSet<(u32, u8)> =
        cues.iter().filter_map(|(tick, cue)| if let Cue::Note { key, .. } = cue { Some((*tick, *key)) } else { None }).collect();
    let mut tied = false;
    for (tick, cue) in cues {
        match cue {
            Cue::Set { command: TIE, value } => tied = *value != 0,
            Cue::Note { key, length, .. } if tied && starts.contains(&(*tick + *length, *key)) => *length += 1,
            _ => {}
        }
    }
}

/// Reads a MIDI file to be played by the DS.
pub fn parse_midi_song(data: &[u8]) -> Result<MidiSong, MidiProblem> {
    let file = parse_midi(data)?;
    let division = u64::from(file.division);
    let beat = u64::from(SEQUENCE_BEAT);
    let mut end = file.tracks.iter().map(|(_, end)| *end).max().unwrap_or(0);
    let mut events: Vec<MidiTimed> = file.tracks.into_iter().flat_map(|(events, _)| events).collect();
    events.sort_by_key(|event| event.tick);
    end = end.max(events.last().map_or(0, |event| event.tick));
    if end * beat / division > LONGEST {
        return Err(MidiProblem::TooLong);
    }
    let ticks = |tick: u64| ((tick * beat * 2 + division) / (division * 2)) as u32;
    let made_here = events.iter().any(|event| event.event == MidiEvent::Text(MADE_HERE.to_owned()));
    let mut song = MidiSong {
        format: file.format,
        programs: Vec::new(),
        notes: 0,
        most: 0,
        end: 0,
        looped: None,
        channels_left_out: 0,
        ignored: BTreeSet::new(),
        tempo_rounded: false,
        moved: 0,
        bahs: 0,
        made_here,
        tracks: Vec::new(),
    };
    let mut channels: BTreeMap<u8, Channel> = BTreeMap::new();
    let (mut tempo, mut loop_start, mut loop_end) = (Vec::new(), None, None);
    let mut labels: HashMap<String, u32> = HashMap::new();
    let program_of = |song: &mut MidiSong, number: u16, drums: bool| {
        song.programs.iter().position(|program| (program.number, program.drums) == (number, drums)).unwrap_or_else(|| {
            song.programs.push(MidiProgram { number, drums, keys: BTreeMap::new() });
            song.programs.len() - 1
        })
    };
    for MidiTimed { tick, channel: number, event } in events {
        let off_grid = tick * beat % division != 0;
        let tick = ticks(tick);
        // A command written as text names its track.
        let (number, cue) = match &event {
            MidiEvent::Tempo(_) if file.timed => continue,
            MidiEvent::Tempo(beat) => {
                let exact = 60_000_000.0 / f64::from((*beat).max(1));
                let whole = exact.round().clamp(1.0, 32767.0);
                song.tempo_rounded |= (exact - whole).abs() > 0.01;
                tempo.push((tick, Cue::Set { command: TEMPO, value: whole as i32 }));
                continue;
            }
            MidiEvent::Text(text) => {
                match loop_marker(text) {
                    Some(true) => loop_start = loop_start.or(Some(tick)),
                    Some(false) => loop_end = Some(tick),
                    None => {}
                }
                if let Some(start) = text.strip_prefix("jump ").and_then(|label| labels.get(label)) {
                    (loop_start, loop_end) = (Some(*start), Some(tick));
                }
                let command = text
                    .split_once(": ")
                    .and_then(|(track, command)| Some((track.parse::<u8>().ok().filter(|track| *track < 16)?, command_of(command)?)));
                labels.entry(text.clone()).or_insert(tick);
                match command {
                    Some((track, cue)) => (track, Some(cue)),
                    None => continue,
                }
            }
            _ => (number, None),
        };
        let drums = number % 16 == DRUMS && !made_here;
        let channel = channels.entry(number).or_insert_with(|| Channel {
            cues: Vec::new(),
            bank: 0,
            program: None,
            parameter: (127, 127),
            pedal: false,
            down: HashMap::new(),
            held: HashMap::new(),
            volume: made_here,
        });
        if let Some(cue) = cue {
            channel.cues.push((tick, cue));
            continue;
        }
        let mut set = |command: u8, value: i32| channel.cues.push((tick, Cue::Set { command, value }));
        match event {
            MidiEvent::Note { key, velocity: 0 } => {
                if let Some(note) = channel.down.get_mut(&key).and_then(VecDeque::pop_front) {
                    if channel.pedal {
                        channel.held.entry(key).or_default().push(note);
                    } else {
                        channel.end([note], tick);
                    }
                }
            }
            MidiEvent::Note { key, velocity } => {
                if channel.program.is_none() {
                    let program = program_of(&mut song, 0, drums);
                    channel.program = Some(program);
                    channel.cues.push((tick, Cue::Set { command: PROGRAM, value: program as i32 }));
                }
                if !std::mem::replace(&mut channel.volume, true) {
                    // What MIDI has a channel start at.
                    channel.cues.push((tick, Cue::Set { command: VOLUME, value: 100 }));
                }
                // Struck again, a string the pedal held starts over.
                let held = channel.held.remove(&key).unwrap_or_default();
                channel.end(held, tick);
                channel.down.entry(key).or_default().push_back(channel.cues.len());
                channel.cues.push((tick, Cue::Note { key, velocity, length: 0 }));
                if let Some(program) = channel.program.and_then(|program| song.programs.get_mut(program)) {
                    *program.keys.entry(key).or_default() += 1;
                }
                song.notes += 1;
                song.moved += usize::from(off_grid);
            }
            MidiEvent::Bend(bend) => set(BEND, ((f64::from(bend) / 64.0).round() as i32).min(127)),
            MidiEvent::Program(program) => {
                let program = program_of(&mut song, u16::from(channel.bank) << 7 | u16::from(program), drums);
                channel.program = Some(program);
                channel.cues.push((tick, Cue::Set { command: PROGRAM, value: program as i32 }));
            }
            MidiEvent::Control { number, value } => match (number, channel.parameter) {
                (0, _) => channel.bank = value,
                (6, (0, 0)) => set(BEND_RANGE, value.into()),
                (6, (0, 2)) => set(TRANSPOSE, i32::from(value) - 64),
                (101, (_, low)) => channel.parameter = (value, low),
                (100, (high, _)) => channel.parameter = (high, value),
                (98 | 99, _) => channel.parameter = (127, 127),
                (64, _) => {
                    channel.pedal = value >= 64;
                    if !channel.pedal {
                        let held: Vec<usize> = std::mem::take(&mut channel.held).into_values().flatten().collect();
                        channel.end(held, tick);
                    }
                }
                (120 | 123..=127, _) => channel.end_all(tick),
                (121, _) => [(BEND, 0), (MODULATION, 0), (EXPRESSION, 127)].into_iter().for_each(|(command, value)| set(command, value)),
                // RPG Maker's loop start, and the pair that game music's older formats use.
                (89 | 111 | 116, _) if number != 89 || value == 0 => loop_start = loop_start.or(Some(tick)),
                (117 | 90, _) => loop_end = Some(tick),
                (32 | 38, _) => {}
                _ => match control(number, value) {
                    Some(cue) => {
                        channel.volume |= number == 7;
                        channel.cues.push((tick, cue));
                    }
                    None => drop(song.ignored.insert(number)),
                },
            },
            MidiEvent::Tempo(_) | MidiEvent::Text(_) | MidiEvent::Name(_) => {}
        }
    }
    // Nothing is left sounding past the end.
    let last = ticks(end);
    channels.values_mut().for_each(|channel| channel.end_all(last));
    if song.notes == 0 {
        return Err(MidiProblem::Empty);
    }
    if channels.values().map(|channel| channel.cues.len()).sum::<usize>() > 1 << 20 {
        return Err(MidiProblem::TooLong);
    }
    song.end = ((last + SEQUENCE_BEAT / 2) / SEQUENCE_BEAT).max(1) * SEQUENCE_BEAT;
    let start = loop_start.unwrap_or(0);
    let stop = loop_end.filter(|end| *end > start).unwrap_or(song.end);
    song.looped = (loop_start.is_some() || loop_end.is_some()).then_some((start, stop)).filter(|(start, end)| end > start);

    // A channel is the track of its own number, so that files keep their order; where they use more than sixteen, the
    // ones they use, in order.
    let heard = |cues: &[(u32, Cue)]| cues.iter().any(|(_, cue)| matches!(cue, Cue::Note { .. } | Cue::Variable { .. }));
    channels.retain(|_, channel| heard(&channel.cues));
    let own = channels.keys().all(|number| *number < 16);
    if made_here {
        channels.values_mut().for_each(|channel| join_tied(&mut channel.cues));
    }
    song.tracks = vec![Vec::new(); SOUND_TRACKS];
    song.channels_left_out = channels.len().saturating_sub(SOUND_TRACKS);
    for (at, (number, channel)) in channels.into_iter().enumerate() {
        if let Some(track) = song.tracks.get_mut(if own { number.into() } else { at }) {
            *track = channel.cues;
        }
    }
    if let Some(first) = song.tracks.first_mut() {
        tempo.append(first);
        *first = tempo;
        first.sort_by_key(|(tick, _)| *tick);
    }
    song.most = song.most_held();
    song.bahs = song.tracks.iter().flatten().filter(|(_, cue)| matches!(cue, Cue::Variable { variable: BAH, value: 1.. })).count();
    Ok(song)
}

impl MidiSong {
    fn most_held(&self) -> usize {
        let notes = self.tracks.iter().flatten().filter_map(|(tick, cue)| match cue {
            Cue::Note { length, .. } => Some([(*tick, 1), (tick + length, -1)]),
            _ => None,
        });
        let mut changes: Vec<(u32, i32)> = notes.flatten().collect();
        changes.sort_unstable();
        let (mut held, mut most) = (0, 0);
        for (_, change) in changes {
            held += change;
            most = most.max(held);
        }
        most.max(0) as usize
    }

    /// The instruments the file's own numbers name in a bank; for the drums, the bank's first set of them when that is
    /// not one.
    pub fn instruments(&self, bank: &Bank) -> Vec<u16> {
        let is_drums = |number: usize| matches!(bank.instruments.get(number), Some(Instrument::Drums { .. }));
        let drums = (0..bank.instruments.len()).find(|number| is_drums(*number));
        let choose = |program: &MidiProgram| match drums {
            Some(first) if program.drums && !is_drums(program.number.into()) => first as u16,
            _ => program.number,
        };
        self.programs.iter().map(choose).collect()
    }

    /// How many notes a loop leaves out, starting where it has turned back.
    pub fn notes_after(&self, end: u32) -> usize {
        self.tracks.iter().flatten().filter(|(tick, cue)| *tick >= end && matches!(cue, Cue::Note { .. })).count()
    }

    /// The commands of a sequence that plays this, for a place `base` bytes into where its offsets count from. A loop
    /// that does not end after it starts, or ends after the longest song there can be, is none.
    pub fn encode(&self, choice: &MidiChoice, base: usize) -> Vec<u8> {
        let looped = choice.looped.filter(|(start, end)| start < end && u64::from(*end) <= LONGEST);
        let used: Vec<usize> =
            (0..self.tracks.len()).filter(|track| *track == 0 || self.tracks.get(*track).is_some_and(|cues| !cues.is_empty())).collect();
        let mut bytes = Vec::new();
        let others = used.get(1..).unwrap_or_default();
        if !others.is_empty() {
            let mask = used.iter().fold(0u16, |mask, track| mask | 1 << track);
            bytes.push(0xfe);
            bytes.extend(mask.to_le_bytes());
        }
        let opened = bytes.len();
        bytes.resize(opened + others.len() * 5, 0);
        for (at, track) in used.iter().enumerate() {
            let [low, middle, high, _] = ((base + bytes.len()) as u32).to_le_bytes();
            if let Some(place) = at.checked_sub(1).and_then(|at| bytes.get_mut(opened + at * 5..opened + at * 5 + 5)) {
                place.copy_from_slice(&[0x93, *track as u8, low, middle, high]);
            }
            if let Some(cues) = self.tracks.get(*track) {
                self.encode_track(&mut bytes, cues, choice, looped, base);
            }
        }
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes
    }

    fn encode_track(&self, bytes: &mut Vec<u8>, cues: &[(u32, Cue)], choice: &MidiChoice, looped: Option<(u32, u32)>, base: usize) {
        let default = |command: u8| COMMANDS.iter().find(|(known, ..)| *known == command).map_or(0, |(.., value)| *value);
        let looped = looped.filter(|(start, end)| cues.iter().any(|(tick, _)| (start..end).contains(&tick)));
        let cues = cues.get(..cues.partition_point(|(tick, _)| looped.is_none_or(|(_, end)| *tick < end))).unwrap_or_default();
        // What everything is set to so far: only a change is written.
        let mut state: BTreeMap<u8, i32> = BTreeMap::new();
        let follow = |state: &mut BTreeMap<u8, i32>, cue: &Cue| {
            if let Cue::Set { command, value } = cue {
                let command = if *command == PORTAMENTO_KEY { PORTAMENTO } else { *command };
                state.insert(command, if command == PORTAMENTO { i32::from(*value != 0) } else { *value });
            }
        };
        // Notes go on while the next command is read.
        bytes.extend([0xc7, 0]);
        let (mut at, mut ends, mut turn) = (0, 0, None);
        let wait = |bytes: &mut Vec<u8>, at: &mut u32, until: u32| {
            if until > *at {
                bytes.push(0x80);
                bytes.extend(number(until - *at));
                *at = until;
            }
        };
        let put = |bytes: &mut Vec<u8>, state: &mut BTreeMap<u8, i32>, cue: &Cue| match *cue {
            Cue::Note { key, velocity, length } => {
                bytes.extend([key, velocity]);
                bytes.extend(number(length));
            }
            Cue::Variable { variable, value } => {
                bytes.extend([0xb0, variable]);
                bytes.extend(value.to_le_bytes());
            }
            Cue::Set { command, value } => {
                if command != PORTAMENTO_KEY && state.get(&command) == Some(&value) {
                    return;
                }
                follow(state, cue);
                match command {
                    PROGRAM => {
                        if self.programs.get(value as usize).is_some_and(|program| !program.keys.is_empty()) {
                            bytes.push(command);
                            bytes.extend(number(choice.instruments.get(value as usize).copied().unwrap_or(0).into()));
                        }
                    }
                    0xe0.. => {
                        bytes.push(command);
                        bytes.extend((value as i16).to_le_bytes());
                    }
                    _ => bytes.extend([command, value as u8]),
                }
            }
            Cue::End => {}
        };
        let turn_at = |bytes: &mut Vec<u8>, at: &mut u32, state: &mut BTreeMap<u8, i32>, start: u32| {
            wait(bytes, at, start);
            let label = base + bytes.len();
            if self.made_here {
                state.clear();
                return label;
            }
            // Coming round again, what the song changed since is put back as it was here, as a sequencer does.
            let mut later = state.clone();
            cues.iter().filter(|(tick, _)| *tick >= start).for_each(|(_, cue)| follow(&mut later, cue));
            for (command, value) in later {
                // Set right here anyway, whatever it was.
                if cues.iter().any(|(tick, cue)| *tick == start && matches!(cue, Cue::Set { command: here, .. } if *here == command)) {
                    state.remove(&command);
                    continue;
                }
                let was = state.get(&command).copied().unwrap_or_else(|| default(command));
                if was != value && command != PROGRAM || command == PROGRAM && state.get(&command).is_some_and(|was| *was != value) {
                    state.remove(&command);
                    put(bytes, state, &Cue::Set { command, value: was });
                }
            }
            label
        };
        for (tick, cue) in cues {
            if let Some((start, _)) = looped.filter(|(start, _)| turn.is_none() && tick >= start) {
                turn = Some(turn_at(bytes, &mut at, &mut state, start));
            }
            wait(bytes, &mut at, *tick);
            put(bytes, &mut state, cue);
            if let Cue::Note { length, .. } = cue {
                ends = ends.max(tick + length);
            }
        }
        match (turn, looped) {
            (Some(turn), Some((_, end))) => {
                wait(bytes, &mut at, end);
                bytes.push(0x94);
                bytes.extend((turn as u32).to_le_bytes().get(..3).unwrap_or_default());
            }
            _ => {
                // The end of a track lets go of its notes.
                wait(bytes, &mut at, ends);
                bytes.push(0xff);
            }
        }
    }
}
