//! Plays a [`Song`] as the DS does: the sequencer of its sound driver, which steps about 192 times a second, over the 16
//! channels of its sound hardware, mixed at the rate the hardware mixes.
//!
//! The sequencer and channels are adapted from Kermalis' VGMusicStudio and its descendant, Gota7's GotaSequenceLib; the
//! hardware is as GBATEK describes it. See docs/licenses.md.

use std::collections::HashMap;
use std::sync::Arc;

use crate::{Song, Voice, VoiceKind, Wave, write_wav};

/// The clock the channels' timers count, in Hz.
pub const SOUND_CLOCK: u32 = 16_756_991;
/// Clock cycles between two samples of the mix.
const SAMPLE_CYCLES: u32 = 512;
/// Clock cycles between two steps of the sequencer.
const STEP_CYCLES: u32 = 64 * 2728 / 2;
/// Samples a second in the mix, 32728.5 on the hardware.
pub const SOUND_RATE: u32 = SOUND_CLOCK / SAMPLE_CYCLES;
pub const SOUND_TRACKS: usize = 16;

/// Commands a track may run without waiting before it is taken for a runaway and stopped.
const COMMAND_LIMIT: usize = 4096;
/// Steps a sound is followed for to find its end: ten minutes.
const FOLLOW_LIMIT: u64 = 10 * 60 * SOUND_CLOCK as u64 / STEP_CYCLES as u64;
/// What a sound that neither ends nor repeats counts as long: ten seconds.
const ENDLESS_LENGTH: u64 = 10 * SOUND_CLOCK as u64 / STEP_CYCLES as u64;
/// How long a repeating sound takes to fade out when it is not to repeat, in samples: three seconds.
const FADE_SAMPLES: u32 = 3 * SOUND_RATE;

/// Loudness is in tenths of a decibel below full; this is silence.
const SILENCE: i32 = -723;
/// An envelope keeps 7 more bits.
const ENVELOPE_SILENCE: i32 = SILENCE << 7;

/// The seconds `steps` of the sequencer last.
pub fn sound_seconds(steps: u64) -> f64 {
    steps as f64 * f64::from(STEP_CYCLES) / f64::from(SOUND_CLOCK)
}

/// The loudness of a volume, velocity or sustain level from 0 to 127.
fn loudness(level: u8) -> i32 {
    match level {
        0 => SILENCE,
        1 => SILENCE + 1,
        _ => (400.0 * (f64::from(level.min(127)) / 127.0).log10()).round() as i32,
    }
}

/// What a channel's volume register and its divider make of a loudness, as a factor. The register has 7 bits, so the
/// divider is the largest that still fits.
fn amplitude(loudness: i32) -> f32 {
    if loudness <= SILENCE {
        return 0.0;
    }
    let factor = 128.0 * 10f64.powf(f64::from(loudness.min(0)) / 200.0);
    let divider = match loudness {
        ..-240 => 16.0,
        -240..-120 => 4.0,
        -120..-60 => 2.0,
        _ => 1.0,
    };
    let register = (factor * divider).round().min(127.0);
    // The hardware reads 127 as 128.
    (if register > 126.0 { 128.0 } else { register } / 128.0 / divider) as f32
}

fn attack_rate(attack: u8) -> i32 {
    const FASTEST: [u8; 19] = [143, 137, 132, 127, 123, 116, 109, 100, 92, 84, 73, 63, 51, 38, 26, 14, 5, 1, 0];
    usize::from(attack).checked_sub(109).map_or(255 - i32::from(attack), |fast| FASTEST.get(fast).copied().unwrap_or(0).into())
}

/// How far decay or release takes an envelope down in a step.
fn fall_rate(rate: u8) -> i32 {
    match rate {
        0..50 => i32::from(rate) * 2 + 1,
        50..126 => (7680 + (126 - i32::from(rate)) / 2) / (126 - i32::from(rate)),
        126 => 15360,
        _ => 65535,
    }
}

/// The timer that plays a sound whose own is `base`, `pitch` 64ths of a semitone higher.
fn pitched_timer(base: u16, pitch: i32) -> u32 {
    let down = -pitch.clamp(-0x8000, 0x8000);
    let ratio = (65536.0 * 2f64.powf(f64::from(down.rem_euclid(768)) / 768.0)).round() as u64;
    let timer = u64::from(base) * ratio;
    let octaves = down.div_euclid(768) - 16;
    let timer = if octaves < 0 { timer >> octaves.unsigned_abs().min(63) } else { u64::MAX };
    timer.clamp(16, 0xffff) as u32
}

fn wobble(phase: u16) -> i32 {
    (127.0 * (f64::from(phase >> 8) * std::f64::consts::TAU / 128.0).sin()).round() as i32
}

#[derive(Debug, Clone, Copy, Default)]
struct Track {
    allocated: bool,
    running: bool,
    /// Its loop has come round, or it has ended: nothing new is to be heard from it.
    covered: bool,
    at: usize,
    wait: u32,
    waits_for_note: bool,
    note_wait: bool,
    tie: bool,
    flag: bool,
    /// Where calls return to and loops start, with the times left (0 for ever, `None` a call).
    stack: [(usize, Option<u8>); 3],
    depth: usize,
    program: usize,
    priority: u8,
    volume: u8,
    expression: u8,
    pan: i32,
    transpose: i32,
    bend: i32,
    bend_range: i32,
    portamento: bool,
    portamento_key: u8,
    portamento_time: u8,
    sweep: i32,
    envelope: [Option<u8>; 4],
    mod_kind: u8,
    mod_depth: i32,
    mod_range: i32,
    mod_speed: u16,
    mod_delay: u16,
}

impl Track {
    fn new(priority: u8) -> Self {
        Self {
            note_wait: true,
            flag: true,
            priority: priority.saturating_add(64),
            volume: 127,
            expression: 127,
            bend_range: 2,
            portamento_key: 60,
            mod_range: 1,
            mod_speed: 16,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Attack,
    Decay,
    Sustain,
    Release,
}

/// What a sounding channel plays.
#[derive(Debug, Clone)]
enum Source {
    Pcm(Arc<Wave>),
    Psg(u16),
    Noise(u16),
}

#[derive(Debug, Clone)]
struct Channel {
    source: Source,
    track: usize,
    priority: u8,
    stage: Stage,
    envelope: i32,
    attack: i32,
    decay: i32,
    sustain: i32,
    release: i32,
    key: u8,
    base_key: u8,
    velocity: u8,
    pan: i32,
    /// Where the note it plays is in the trace, if one is kept.
    note: usize,
    /// Ticks left, or `None` until its sample or its track ends.
    length: Option<u32>,
    sweep: i64,
    sweep_length: i64,
    sweep_at: i64,
    /// The sweep runs by the step, not by the tick.
    sweep_free: bool,
    mod_phase: u16,
    mod_wait: u16,
    base_timer: u16,
    timer: u32,
    cycles: u32,
    at: usize,
    left: f32,
    right: f32,
}

impl Channel {
    /// Moves the sound on by `cycles`; `false` when that is its end.
    fn advance(&mut self, cycles: u32) -> bool {
        self.cycles += cycles;
        let steps = self.cycles / self.timer.max(1);
        self.cycles %= self.timer.max(1);
        match &mut self.source {
            Source::Pcm(wave) => {
                self.at += steps as usize;
                if let Some(over) = self.at.checked_sub(wave.samples.len()) {
                    match wave.loop_start {
                        Some(start) => self.at = start + over % (wave.samples.len() - start).max(1),
                        None => return false,
                    }
                }
            }
            Source::Psg(_) => self.at = (self.at + steps as usize) % 8,
            Source::Noise(state) => (0..steps).for_each(|_| *state = *state >> 1 ^ if *state & 1 != 0 { 0x6000 } else { 0 }),
        }
        true
    }

    fn sample(&self) -> f32 {
        match &self.source {
            Source::Pcm(wave) => f32::from(wave.samples.get(self.at).copied().unwrap_or(0)) / 32768.0,
            Source::Psg(duty) => {
                if self.at + usize::from(*duty) < 7 || *duty == 7 {
                    -1.0
                } else {
                    1.0
                }
            }
            Source::Noise(state) => {
                if state & 1 != 0 {
                    -1.0
                } else {
                    1.0
                }
            }
        }
    }

    fn step_envelope(&mut self) {
        match self.stage {
            Stage::Attack => {
                let before = self.envelope >> 7;
                while self.envelope < 0 && self.envelope >> 7 == before {
                    self.envelope = self.envelope * self.attack / 256;
                }
                if self.envelope == 0 {
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.envelope -= self.decay;
                if self.envelope <= self.sustain {
                    self.envelope = self.sustain;
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => {}
            Stage::Release => self.envelope = (self.envelope - self.release).max(ENVELOPE_SILENCE),
        }
    }

    fn let_go(&mut self) {
        self.stage = Stage::Release;
        self.priority = 1;
    }
}

/// How a sound comes to an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundEnding {
    Stops,
    /// It goes back to this step.
    Repeats(u64),
    /// It goes on without repeating, a held note say.
    Endless,
}

/// How a sound runs, in steps of the sequencer (see [`sound_seconds`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundTimeline {
    pub length: u64,
    pub ending: SoundEnding,
    /// The tracks it uses, a bit each.
    pub tracks: u16,
    /// Notes that were not heard, or were cut short, because no channel was left for them.
    pub crowded: usize,
}

/// What a track of a sequence does, once its calls, loops, variables and chances are played out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cue {
    /// The key is as heard, after any transposition. The length is in ticks.
    Note {
        key: u8,
        velocity: u8,
        length: u32,
    },
    /// A command with a number, which stays until the next one of its kind.
    Set {
        command: u8,
        value: i32,
    },
    /// What a variable becomes. The game can read these: enemies step to the music by them.
    Variable {
        variable: u8,
        value: i16,
    },
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Traced {
    pub tick: u64,
    pub track: usize,
    pub cue: Cue,
    /// Where the command is that does it.
    pub at: usize,
}

/// A command that has its track go on in time: a rest, or a note that is waited for. A track's end is one without a
/// length.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Passing {
    pub tick: u64,
    pub track: usize,
    pub at: usize,
    pub length: Option<u32>,
    pub note_wait: bool,
    pub tie: bool,
    pub transpose: i32,
}

/// A sequence played out, 48 ticks to a beat.
#[derive(Debug, Clone, Default)]
pub(crate) struct Trace {
    pub cues: Vec<Traced>,
    /// Where each track that repeats goes back to, and from where.
    pub loops: [Option<(u64, u64)>; SOUND_TRACKS],
    pub end: u64,
    pub ending: Option<SoundEnding>,
    /// Tracks repeat at different places, and not all of that is here.
    pub uneven: bool,
    /// Something is left to chance, or depends on a variable, or on one that only the game sets.
    pub random: bool,
    pub conditional: bool,
    pub from_game: bool,
    /// Notes that last as long as their sample rather than for a length of their own.
    pub held: usize,
    pub passing: Vec<Passing>,
    /// The notes that are tied or have no length of their own, by the command that plays them.
    pub unmeasured: Vec<usize>,
    /// Of those, the ones still sounding.
    holding: Vec<usize>,
}

/// When a command was last reached, and the variables as they were.
#[derive(Debug, Clone, Copy)]
struct Visit {
    step: u64,
    tick: u64,
    variables: [i16; 32],
}

#[derive(Debug, Clone)]
struct Synth {
    song: Arc<Song>,
    tracks: [Track; SOUND_TRACKS],
    channels: [Option<Channel>; 16],
    variables: [i16; 32],
    volume: u8,
    tempo: u16,
    tempo_left: u32,
    random: u32,
    /// Clock cycles until the next step.
    until_step: u32,
    steps: u64,
    ticks: u64,
    muted: u16,
    crowded: usize,
    /// When each command was reached, by track, while a sound is followed to its end; and the latest loop's start.
    visits: Option<HashMap<(usize, usize), Visit>>,
    repeats: Option<u64>,
    /// What the tracks do, when that is asked for, and the command being run.
    trace: Option<Trace>,
    now: usize,
}

impl Synth {
    fn new(song: Arc<Song>) -> Self {
        let mut tracks = [Track::new(song.settings.channel_priority); SOUND_TRACKS];
        if let Some(first) = tracks.first_mut() {
            (first.allocated, first.running, first.at) = (true, true, song.start);
        }
        Self {
            song,
            tracks,
            channels: Default::default(),
            variables: [-1; 32],
            volume: 127,
            tempo: 120,
            tempo_left: 0,
            random: 0x1234_5678,
            until_step: 0,
            steps: 0,
            ticks: 0,
            muted: 0,
            crowded: 0,
            visits: None,
            repeats: None,
            trace: None,
            now: 0,
        }
    }

    fn finished(&self) -> bool {
        self.tracks.iter().all(|track| !track.running) && self.channels.iter().all(Option::is_none)
    }

    fn random(&mut self, low: i16, high: i16) -> i32 {
        self.random = self.random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let span = i64::from(high) - i64::from(low) + 1;
        (i64::from(low) + ((i64::from(self.random >> 16) * span) >> 16)) as i32
    }

    /// One step of the driver: the ticks that are due, then the channels.
    fn step(&mut self) {
        while self.tempo_left >= 240 {
            self.tempo_left -= 240;
            for index in 0..SOUND_TRACKS {
                self.tick(index);
            }
            self.ticks += 1;
        }
        self.tempo_left += u32::from(self.tempo);
        self.update_channels();
        self.steps += 1;
    }

    fn cue(&mut self, track: usize, cue: Cue) {
        let (tick, at) = (self.ticks, self.now);
        if let Some(trace) = &mut self.trace {
            trace.cues.push(Traced { tick, track, cue, at });
        }
    }

    fn pass(&mut self, index: usize, track: &Track, length: Option<u32>) {
        let (tick, at) = (self.ticks, self.now);
        if let Some(trace) = &mut self.trace {
            let Track { note_wait, tie, transpose, .. } = *track;
            trace.passing.push(Passing { tick, track: index, at, length, note_wait, tie, transpose });
        }
    }

    /// Gives the notes without a length the one they turn out to have, once they are let go of.
    fn measure_held(&mut self) {
        let sounding: Vec<usize> =
            self.channels.iter().flatten().filter(|channel| channel.stage != Stage::Release).map(|channel| channel.note).collect();
        let Some(trace) = &mut self.trace else { return };
        let (holding, over): (Vec<_>, Vec<_>) = std::mem::take(&mut trace.holding).into_iter().partition(|note| sounding.contains(note));
        trace.holding = holding;
        for note in over {
            if let Some(Traced { tick, cue: Cue::Note { length, .. }, .. }) = trace.cues.get_mut(note) {
                *length = self.ticks.saturating_sub(*tick).max(1) as u32;
            }
        }
    }

    fn channels_of(&mut self, track: usize) -> impl Iterator<Item = &mut Channel> {
        self.channels.iter_mut().flatten().filter(move |channel| channel.track == track)
    }

    fn tick(&mut self, index: usize) {
        // Worked on as a copy, which running a command may need beside the rest of the player.
        let Some(mut track) = self.tracks.get(index).copied().filter(|track| track.running) else { return };
        track.wait = track.wait.saturating_sub(1);
        for channel in self.channels_of(index) {
            channel.length = channel.length.map(|left| left.saturating_sub(1));
            if !channel.sweep_free && channel.sweep_at < channel.sweep_length {
                channel.sweep_at += 1;
            }
        }
        track.waits_for_note &= self.channels_of(index).next().is_some();
        for ran in 0.. {
            if track.wait > 0 || track.waits_for_note {
                break;
            }
            if ran == COMMAND_LIMIT || self.run(index, &mut track).is_none() {
                (track.allocated, track.running, track.covered) = (false, false, true);
                self.cue(index, Cue::End);
                self.channels_of(index).for_each(Channel::let_go);
                break;
            }
        }
        if let Some(slot) = self.tracks.get_mut(index) {
            *slot = track;
        }
    }

    fn byte(&self, track: &mut Track) -> Option<u8> {
        let byte = self.song.data.get(track.at).copied()?;
        track.at += 1;
        Some(byte)
    }

    fn short(&self, track: &mut Track) -> Option<i16> {
        Some(i16::from_le_bytes([self.byte(track)?, self.byte(track)?]))
    }

    fn offset(&self, track: &mut Track) -> Option<usize> {
        Some(u32::from_le_bytes([self.byte(track)?, self.byte(track)?, self.byte(track)?, 0]) as usize)
    }

    /// A number of 7 bits a byte, most first.
    fn number(&self, track: &mut Track) -> Option<i32> {
        let mut value = 0;
        for _ in 0..4 {
            let byte = self.byte(track)?;
            value = value << 7 | i32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                break;
            }
        }
        Some(value)
    }

    /// A loop came round to `start`. One that goes back only on a condition is a loop once it does so with nothing
    /// changed since: before that it counts something.
    fn repeat(&mut self, index: usize, track: &mut Track, start: usize, conditional: bool) {
        let began = self.visits.as_ref().and_then(|visits| visits.get(&(index, start)).copied());
        if let Some(began) = began.filter(|began| !track.covered && (!conditional || began.variables == self.variables)) {
            track.covered = true;
            self.repeats = Some(began.step);
            if let Some(slot) = self.trace.as_mut().and_then(|trace| trace.loops.get_mut(index)) {
                *slot = Some((began.tick, self.ticks));
            }
        }
    }

    /// Runs a track's next command; `None` when that ends the track.
    fn run(&mut self, index: usize, track: &mut Track) -> Option<()> {
        #[derive(Clone, Copy)]
        enum Kind {
            Byte,
            Short,
            Number,
        }
        /// Where a command's last argument comes from, when a prefix says it is not in the command.
        #[derive(Clone, Copy)]
        enum Origin {
            Command,
            Random,
            Variable,
        }
        self.now = track.at;
        let visit = Visit { step: self.steps, tick: self.ticks, variables: self.variables };
        if let Some(visits) = &mut self.visits {
            visits.insert((index, track.at), visit);
        }
        let (mut from, mut doing, mut conditional) = (Origin::Command, true, false);
        let command = loop {
            match self.byte(track)? {
                0xa0 => from = Origin::Random,
                0xa1 => from = Origin::Variable,
                0xa2 => (doing, conditional) = (track.flag, true),
                command => break command,
            }
        };
        if let Some(trace) = &mut self.trace {
            trace.random |= matches!(from, Origin::Random) || command == 0xb6;
            trace.conditional |= conditional;
        }
        let last = |player: &mut Self, track: &mut Track, kind: Kind| -> Option<i32> {
            match (from, kind) {
                (Origin::Random, _) => {
                    let (low, high) = (player.short(track)?, player.short(track)?);
                    Some(player.random(low, high))
                }
                (Origin::Variable, _) => {
                    let variable = player.byte(track)?;
                    let value = player.variables.get(usize::from(variable)).copied().unwrap_or(-1);
                    if let Some(trace) = player.trace.as_mut().filter(|_| value == -1) {
                        trace.from_game = true;
                    }
                    Some(value.into())
                }
                (Origin::Command, Kind::Byte) => player.byte(track).map(i32::from),
                (Origin::Command, Kind::Short) => player.short(track).map(i32::from),
                (Origin::Command, Kind::Number) => player.number(track),
            }
        };
        let key = |key: i32, track: &Track| (key + track.transpose).clamp(0, 127) as u8;
        match command {
            0..0x80 => {
                let velocity = self.byte(track)?;
                let length = last(self, track, Kind::Number)?.max(0) as u32;
                if doing {
                    let key = key(command.into(), track);
                    self.cue(index, Cue::Note { key, velocity, length });
                    self.play(index, track, key, velocity, length);
                    track.portamento_key = key;
                    if track.note_wait {
                        track.wait = length;
                        track.waits_for_note = length == 0;
                        self.pass(index, track, Some(length));
                    }
                }
            }
            0x80..0x90 => {
                let value = last(self, track, Kind::Number)?.max(0);
                match command {
                    0x80 if doing => {
                        track.wait = value as u32;
                        self.pass(index, track, Some(track.wait));
                    }
                    0x81 if doing => {
                        track.program = value as usize;
                        self.cue(index, Cue::Set { command, value });
                    }
                    _ => {}
                }
            }
            0x93 => {
                let other = usize::from(self.byte(track)?);
                let at = self.offset(track)?;
                if let Some(other) = self.tracks.get_mut(other).filter(|other| doing && index == 0 && other.allocated && !other.running) {
                    (other.running, other.at) = (true, at);
                }
            }
            0x94 => {
                let at = self.offset(track)?;
                if doing {
                    if track.depth == 0 {
                        self.repeat(index, track, at, conditional);
                    }
                    track.at = at;
                }
            }
            0x95 => {
                let at = self.offset(track)?;
                if let Some(slot) = track.stack.get_mut(track.depth).filter(|_| doing) {
                    *slot = (track.at, None);
                    track.depth += 1;
                    track.at = at;
                }
            }
            0xb0..0xc0 => {
                let number = self.byte(track)?;
                let value = last(self, track, Kind::Short)? as i16;
                let random = if command == 0xb6 && doing { self.random(0, value.saturating_abs()) as i16 } else { 0 };
                if let Some(variable) = self.variables.get_mut(usize::from(number)).filter(|_| doing) {
                    match command {
                        0xb0 => *variable = value,
                        0xb1 => *variable = variable.wrapping_add(value),
                        0xb2 => *variable = variable.wrapping_sub(value),
                        0xb3 => *variable = variable.wrapping_mul(value),
                        0xb4 => *variable = variable.checked_div(value).unwrap_or(*variable),
                        0xb5 if value < 0 => *variable >>= value.unsigned_abs().min(15),
                        0xb5 => *variable = variable.checked_shl(value.unsigned_abs().into()).unwrap_or(0),
                        0xb6 => *variable = if value < 0 { -random } else { random },
                        0xb8 => track.flag = *variable == value,
                        0xb9 => track.flag = *variable >= value,
                        0xba => track.flag = *variable > value,
                        0xbb => track.flag = *variable <= value,
                        0xbc => track.flag = *variable < value,
                        0xbd => track.flag = *variable != value,
                        _ => {}
                    }
                    if command < 0xb8 {
                        let cue = Cue::Variable { variable: number, value: *variable };
                        self.cue(index, cue);
                    }
                }
            }
            0xc0..0xe0 => {
                let value = last(self, track, Kind::Byte)?;
                if doing {
                    self.set(index, track, command, value as u8);
                }
            }
            0xe0..0xf0 => {
                let value = last(self, track, Kind::Short)?;
                if doing {
                    self.cue(index, Cue::Set { command, value });
                }
                match command {
                    0xe0 if doing => track.mod_delay = value as u16,
                    0xe1 if doing => self.tempo = value.max(0) as u16,
                    0xe3 if doing => track.sweep = value,
                    _ => {}
                }
            }
            0xfc if doing => {
                if let Some((start, Some(times))) = track.depth.checked_sub(1).and_then(|top| track.stack.get_mut(top)) {
                    let start = *start;
                    match *times {
                        1 => track.depth -= 1,
                        0 => {
                            track.at = start;
                            self.repeat(index, track, start, conditional);
                        }
                        _ => {
                            *times -= 1;
                            track.at = start;
                        }
                    }
                }
            }
            0xfd if doing => {
                if let Some((back, _)) = track.depth.checked_sub(1).and_then(|top| track.stack.get(top)) {
                    track.at = *back;
                    track.depth -= 1;
                }
            }
            0xfe => {
                let mask = self.short(track)? as u16;
                for (bit, other) in self.tracks.iter_mut().enumerate().filter(|_| doing && index == 0) {
                    other.allocated |= mask >> bit & 1 != 0;
                }
            }
            0xff if doing => {
                self.pass(index, track, None);
                return None;
            }
            _ => {}
        }
        Some(())
    }

    /// The commands with a byte for an argument, which set something of the track's.
    fn set(&mut self, index: usize, track: &mut Track, command: u8, value: u8) {
        let signed = i32::from(value as i8);
        match command {
            // How notes are written, not how they sound.
            0xc3 | 0xc7 | 0xd4 => {}
            0xc4 => self.cue(index, Cue::Set { command, value: signed }),
            0xc9 => self.cue(index, Cue::Set { command, value: (i32::from(value) + track.transpose).clamp(0, 127) }),
            _ => self.cue(index, Cue::Set { command, value: value.into() }),
        }
        match command {
            0xc0 => track.pan = i32::from(value) - 64,
            0xc1 => track.volume = value,
            0xc2 => self.volume = value,
            0xc3 => track.transpose = signed,
            0xc4 => track.bend = signed,
            0xc5 => track.bend_range = value.into(),
            0xc6 => track.priority = self.song.settings.channel_priority.saturating_add(value),
            0xc7 => track.note_wait = value != 0,
            0xc8 => {
                track.tie = value != 0;
                self.channels_of(index).for_each(Channel::let_go);
            }
            0xc9 => {
                track.portamento_key = (i32::from(value) + track.transpose).clamp(0, 127) as u8;
                track.portamento = true;
            }
            0xca => track.mod_depth = value.into(),
            0xcb => track.mod_speed = value.into(),
            0xcc => track.mod_kind = value,
            0xcd => track.mod_range = value.into(),
            0xce => track.portamento = value != 0,
            0xcf => track.portamento_time = value,
            0xd0..=0xd3 => {
                if let Some(part) = track.envelope.get_mut(usize::from(command - 0xd0)) {
                    *part = (value != 0xff).then_some(value);
                }
            }
            0xd4 => {
                if let Some(slot) = track.stack.get_mut(track.depth) {
                    *slot = (track.at, Some(value));
                    track.depth += 1;
                }
            }
            0xd5 => track.expression = value,
            _ => {}
        }
    }
    fn play(&mut self, index: usize, track: &Track, key: u8, velocity: u8, length: u32) {
        let note = self.trace.as_ref().map_or(0, |trace| trace.cues.len().saturating_sub(1));
        if let Some(trace) = self.trace.as_mut().filter(|_| track.tie || length == 0) {
            trace.held += usize::from(length == 0);
            trace.unmeasured.push(self.now);
            trace.holding.push(note);
        }
        let tied = track.tie.then(|| self.channels.iter_mut().flatten().find(|channel| channel.track == index && channel.stage != Stage::Release));
        let channel = match tied.flatten() {
            Some(channel) => {
                (channel.key, channel.velocity, channel.note) = (key, velocity, note);
                channel
            }
            None => {
                let song = self.song.clone();
                let Some(voice) = song.bank.voice(track.program, key) else { return };
                let Some(source) = source(&song, voice) else { return };
                let Some(slot) = self.free_channel(voice.kind, track.priority) else { return };
                // A note without a length lasts as long as its sample, or for ever.
                let endless = track.tie || length == 0 || voice.release == 0xff;
                slot.insert(Channel {
                    base_timer: if let Source::Pcm(wave) = &source { wave.timer } else { 8006 },
                    source,
                    track: index,
                    priority: track.priority,
                    stage: Stage::Attack,
                    envelope: ENVELOPE_SILENCE,
                    attack: attack_rate(voice.attack),
                    decay: fall_rate(voice.decay),
                    sustain: loudness(voice.sustain) << 7,
                    release: fall_rate(if voice.release == 0xff { 0 } else { voice.release }),
                    key,
                    base_key: if voice.kind != VoiceKind::Pcm && voice.base_key == 127 { 60 } else { voice.base_key },
                    velocity,
                    pan: i32::from(voice.pan) - 64,
                    note,
                    length: (!endless).then_some(length),
                    sweep: 0,
                    sweep_length: 0,
                    sweep_at: 0,
                    sweep_free: false,
                    mod_phase: 0,
                    mod_wait: 0,
                    timer: u32::MAX,
                    cycles: 0,
                    at: 0,
                    left: 0.0,
                    right: 0.0,
                })
            }
        };
        let [attack, decay, sustain, release] = track.envelope;
        channel.attack = attack.map_or(channel.attack, attack_rate);
        channel.decay = decay.map_or(channel.decay, fall_rate);
        channel.sustain = sustain.map_or(channel.sustain, |sustain| loudness(sustain) << 7);
        channel.release = release.map_or(channel.release, fall_rate);
        let slide = if track.portamento { (i32::from(track.portamento_key) - i32::from(key)) << 6 } else { 0 };
        channel.sweep = i64::from(track.sweep + slide);
        channel.sweep_at = 0;
        channel.sweep_free = track.portamento_time != 0;
        channel.sweep_length = match i64::from(track.portamento_time) {
            0 => length.into(),
            time => (time * time * channel.sweep.abs()) >> 11,
        };
    }

    /// The channel a note goes to: a free one, else the one that matters least, unless the note matters less.
    fn free_channel(&mut self, kind: VoiceKind, priority: u8) -> Option<&mut Option<Channel>> {
        // The driver's own order, which keeps the channels that can do more than play samples for last.
        let order: &[usize] = match kind {
            VoiceKind::Pcm => &[4, 5, 6, 7, 2, 0, 3, 1, 8, 9, 10, 11, 14, 12, 15, 13],
            VoiceKind::Psg => &[8, 9, 10, 11, 12, 13],
            VoiceKind::Noise => &[14, 15],
            VoiceKind::Silent => &[],
        };
        let rank = |index: usize| {
            let channel = self.channels.get(index).and_then(Option::as_ref);
            channel.map_or((0, 0), |channel| (channel.priority, ((channel.left + channel.right) * 1e6) as u32))
        };
        let index = order.iter().copied().filter(|index| self.song.channels >> index & 1 != 0).min_by_key(|index| rank(*index))?;
        let refused = rank(index).0 > priority;
        let slot = self.channels.get_mut(index)?;
        self.crowded += usize::from(slot.as_ref().is_some_and(|channel| channel.stage != Stage::Release));
        (!refused).then_some(slot)
    }

    fn update_channels(&mut self) {
        let player = loudness(self.volume) + loudness(self.song.settings.volume);
        for slot in &mut self.channels {
            let Some(channel) = slot else { continue };
            let Some(track) = self.tracks.get(channel.track) else { continue };
            if channel.length == Some(0) {
                channel.let_go();
            }
            channel.step_envelope();
            let mut level = loudness(channel.velocity) + (channel.envelope >> 7) + player + loudness(track.volume) + loudness(track.expression);
            let mut pitch = (i32::from(channel.key) - i32::from(channel.base_key)) << 6;
            pitch += (track.bend * track.bend_range) >> 1;
            let mut pan = channel.pan + track.pan;
            if channel.sweep != 0 && channel.sweep_at < channel.sweep_length {
                pitch += (channel.sweep * (channel.sweep_length - channel.sweep_at) / channel.sweep_length) as i32;
                channel.sweep_at += i64::from(channel.sweep_free);
            }
            if channel.mod_wait < track.mod_delay {
                channel.mod_wait += 1;
            } else {
                let depth = wobble(channel.mod_phase) * track.mod_depth * track.mod_range;
                match track.mod_kind {
                    0 => pitch += depth >> 8,
                    1 => level += (depth * 60) >> 14,
                    2 => pan += depth >> 8,
                    _ => {}
                }
                channel.mod_phase = (channel.mod_phase + (track.mod_speed << 6)) % 0x8000;
            }
            if channel.stage == Stage::Release && level <= SILENCE {
                *slot = None;
                continue;
            }
            channel.timer = pitched_timer(channel.base_timer, pitch);
            let amplitude = amplitude(level);
            let right = (pan.clamp(-64, 63) + 64) as f32 / 128.0;
            (channel.left, channel.right) = (amplitude * (1.0 - right), amplitude * right);
        }
    }

    /// The next sample of the mix. Louder than 1 is more than the hardware can put out.
    fn sample(&mut self) -> [f32; 2] {
        if self.until_step < SAMPLE_CYCLES {
            self.step();
            self.until_step += STEP_CYCLES;
        }
        self.until_step -= SAMPLE_CYCLES;
        let (mut left, mut right) = (0.0, 0.0);
        for slot in &mut self.channels {
            let Some(channel) = slot else { continue };
            if !channel.advance(SAMPLE_CYCLES) {
                *slot = None;
            } else if self.muted >> channel.track & 1 == 0 {
                let sample = channel.sample();
                left += sample * channel.left;
                right += sample * channel.right;
            }
        }
        [left, right]
    }

    /// Goes a step on without a sound.
    fn skip(&mut self) {
        self.step();
        self.measure_held();
        for slot in &mut self.channels {
            if slot.as_mut().is_some_and(|channel| !channel.advance(STEP_CYCLES)) {
                *slot = None;
            }
        }
    }

    /// Runs the sound to its end, or to where it has all been heard.
    fn follow(&mut self) -> SoundTimeline {
        self.visits = Some(HashMap::new());
        let mut tracks = 0;
        let ending = loop {
            self.skip();
            for channel in self.channels.iter().flatten() {
                tracks |= 1 << channel.track;
            }
            if self.finished() {
                break SoundEnding::Stops;
            }
            if let Some(start) = self.repeats
                && self.tracks.iter().all(|track| !track.running || track.covered)
            {
                break SoundEnding::Repeats(start);
            }
            if self.steps >= FOLLOW_LIMIT {
                break SoundEnding::Endless;
            }
        };
        let length = if ending == SoundEnding::Endless { ENDLESS_LENGTH } else { self.steps };
        SoundTimeline { length, ending, tracks, crowded: self.crowded }
    }
}

/// Plays a sequence out: once through, and as far again as it takes for every track to have come round together.
pub(crate) fn trace(song: Arc<Song>) -> Trace {
    /// Beats a sound without an end is given after the last thing it does.
    const ENDLESS_BEATS: u64 = 4;
    /// How far tracks of different lengths are followed for a place where they all start again: ten minutes at 120 beats.
    const TOGETHER_LIMIT: u64 = 10 * 120 * 48;
    fn common(a: u64, b: u64) -> u64 {
        if b == 0 { a } else { common(b, a % b) }
    }
    let mut synth = Synth::new(song);
    synth.trace = Some(Trace::default());
    let ending = synth.follow().ending;
    let loops: Vec<(u64, u64)> =
        synth.trace.iter().flat_map(|trace| trace.loops.iter().flatten().copied()).filter(|(start, end)| end > start).collect();
    let mut uneven = false;
    let end = match loops.iter().map(|(start, _)| *start).max() {
        Some(start) if matches!(ending, SoundEnding::Repeats(_)) => {
            let period = loops.iter().fold(1, |all: u64, (start, end)| all.saturating_mul((end - start) / common(all, end - start)));
            uneven = start + period > TOGETHER_LIMIT.max(synth.ticks);
            let end = if uneven { synth.ticks } else { start + period };
            if let Some(trace) = &mut synth.trace {
                trace.loops = trace.loops.map(|track| track.map(|_| (start, end)));
            }
            end
        }
        _ if ending == SoundEnding::Endless => {
            synth.trace.iter().flat_map(|trace| trace.cues.last()).map(|last| last.tick).max().unwrap_or(0) + ENDLESS_BEATS * 48
        }
        _ => synth.ticks,
    };
    while synth.ticks < end && !synth.finished() {
        synth.skip();
    }
    // What is still held is let go of here.
    synth.ticks = end;
    synth.channels = Default::default();
    synth.measure_held();
    let mut trace = synth.trace.unwrap_or_default();
    (trace.end, trace.ending, trace.uneven) = (end, Some(ending), uneven);
    trace.cues.retain(|traced| traced.tick < end || traced.cue == Cue::End);
    trace.passing.retain(|passing| passing.tick < end || passing.length.is_none());
    // A track's end, and the command that ties notes, let go of what the track plays.
    let mut sounding: [Vec<usize>; SOUND_TRACKS] = Default::default();
    for at in 0..trace.cues.len() {
        let Some(&Traced { tick, track, cue, .. }) = trace.cues.get(at) else { continue };
        let Some(notes) = sounding.get_mut(track) else { continue };
        match cue {
            Cue::Note { .. } => notes.push(at),
            Cue::End | Cue::Set { command: 0xc8, .. } => {
                for note in notes.drain(..) {
                    if let Some(Traced { tick: start, cue: Cue::Note { length, .. }, .. }) = trace.cues.get_mut(note) {
                        *length = (*length).min(tick.saturating_sub(*start).max(1) as u32);
                    }
                }
            }
            _ => {}
        }
    }
    trace
}

fn source(song: &Song, voice: &Voice) -> Option<Source> {
    Some(match voice.kind {
        VoiceKind::Pcm => {
            Source::Pcm(song.waves.get(usize::from(voice.archive))?.get(usize::from(voice.wave)).filter(|wave| !wave.samples.is_empty())?.clone())
        }
        VoiceKind::Psg => Source::Psg(voice.wave & 7),
        VoiceKind::Noise => Source::Noise(0x7fff),
        VoiceKind::Silent => return None,
    })
}

/// A sound being played: the player's controls over the synthesiser.
#[derive(Debug, Clone)]
pub struct SoundPlayback {
    synth: Synth,
    timeline: SoundTimeline,
    /// Whether a sound that repeats goes on for ever, rather than fading out once it has been heard.
    repeat: bool,
    /// Samples left of the fade.
    fade: Option<u32>,
    /// The two samples of the mix the output is between, and how far.
    between: [[f32; 2]; 2],
    along: f64,
}

impl SoundPlayback {
    pub fn new(song: Arc<Song>) -> Self {
        let timeline = Synth::new(song.clone()).follow();
        Self { synth: Synth::new(song), timeline, repeat: false, fade: None, between: [[0.0; 2]; 2], along: 0.0 }
    }

    pub fn timeline(&self) -> SoundTimeline {
        self.timeline
    }

    /// The step it is at; one that repeats comes back to its loop's start.
    pub fn position(&self) -> u64 {
        match self.timeline.ending {
            SoundEnding::Repeats(start) if self.synth.steps > self.timeline.length => {
                start + (self.synth.steps - start) % (self.timeline.length - start).max(1)
            }
            _ => self.synth.steps.min(self.timeline.length),
        }
    }

    /// The tick it is at, once `looped` has brought it back.
    pub fn tick(&self, looped: Option<(u32, u32)>) -> u32 {
        let tick = self.synth.ticks;
        let tick = match looped.map(|(start, end)| (u64::from(start), u64::from(end))) {
            Some((start, end)) if tick >= end && start < end => start + (tick - start) % (end - start),
            _ => tick,
        };
        u32::try_from(tick).unwrap_or(u32::MAX)
    }

    pub fn seek_tick(&mut self, tick: u32) {
        self.seek(0);
        while self.synth.ticks < tick.into() && !self.synth.finished() && self.synth.steps < FOLLOW_LIMIT {
            self.synth.skip();
        }
    }

    pub fn seek(&mut self, step: u64) {
        let muted = self.synth.muted;
        self.synth = Synth::new(self.synth.song.clone());
        self.synth.muted = muted;
        while self.synth.steps < step.min(self.timeline.length) {
            self.synth.skip();
        }
        (self.fade, self.between, self.along) = (None, [[0.0; 2]; 2], 0.0);
    }

    /// Silences tracks, a bit each.
    pub fn mute(&mut self, tracks: u16) {
        self.synth.muted = tracks;
    }

    pub fn set_repeat(&mut self, repeat: bool) {
        self.repeat = repeat;
        if repeat {
            self.fade = None;
        }
    }

    pub fn finished(&self) -> bool {
        self.fade == Some(0) || self.synth.finished()
    }

    /// How loud each track is, from 0 to 1.
    pub fn levels(&self) -> [f32; SOUND_TRACKS] {
        let mut levels = [0f32; SOUND_TRACKS];
        for channel in self.synth.channels.iter().flatten() {
            if let Some(level) = levels.get_mut(channel.track) {
                *level = level.max(channel.left + channel.right);
            }
        }
        levels
    }

    /// The next sample at [`SOUND_RATE`]. Louder than 1 is more than the hardware can put out.
    pub fn sample(&mut self) -> [f32; 2] {
        if self.finished() {
            return [0.0; 2];
        }
        let before = self.position();
        let sample = self.synth.sample();
        if !self.repeat && self.fade.is_none() && self.timeline.ending != SoundEnding::Stops {
            // Turned back at the loop, or, without one, all of its length gone by.
            let over = self.position() < before || self.synth.steps == self.timeline.length + 1;
            self.fade = over.then_some(FADE_SAMPLES);
        }
        let Some(left) = &mut self.fade else { return sample };
        *left = left.saturating_sub(1);
        let level = *left as f32 / FADE_SAMPLES as f32;
        sample.map(|side| side * level)
    }

    /// Fills a device's buffer at `rate` samples a second.
    pub fn fill(&mut self, out: &mut [[f32; 2]], rate: u32) {
        let step = f64::from(SOUND_RATE) / f64::from(rate.max(1));
        for frame in out {
            self.along += step;
            while self.along >= 1.0 {
                self.along -= 1.0;
                let [_, last] = self.between;
                self.between = [last, self.sample()];
            }
            let [[left, right], [next_left, next_right]] = self.between;
            let along = self.along as f32;
            *frame = [left + (next_left - left) * along, right + (next_right - right) * along].map(|side| side.clamp(-1.0, 1.0));
        }
    }

    /// The sound from its start as a WAV file: once through, and a fade when it would repeat, with the muted tracks left out.
    pub fn wav(&self) -> Vec<u8> {
        let mut playback = self.clone();
        playback.set_repeat(false);
        playback.seek(0);
        let mut data = Vec::new();
        while !playback.finished() {
            for side in playback.sample() {
                data.extend(((side * 32767.0).round() as i16).to_le_bytes());
            }
        }
        write_wav(&data, 2, SOUND_RATE, None)
    }
}
