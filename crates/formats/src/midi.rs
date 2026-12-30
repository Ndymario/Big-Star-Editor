//! Standard MIDI files, of the events a sequence can do something with.

/// Why a MIDI file cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiProblem {
    NotMidi,
    /// Format 2: songs one after another, rather than tracks of one.
    Separate,
    Damaged,
    /// It has no notes.
    Empty,
    /// More than a sequence can hold.
    TooLong,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MidiEvent {
    /// A velocity of 0 lets go of the key.
    Note {
        key: u8,
        velocity: u8,
    },
    Control {
        number: u8,
        value: u8,
    },
    Program(u8),
    /// From -8192 to 8191.
    Bend(i16),
    /// Millionths of a second a beat; of no channel.
    Tempo(u32),
    /// A text, marker or cue point; of no channel.
    Text(String),
    /// The track's name; of no channel. Written, not read.
    Name(String),
}

/// An event with its tick and its channel, from 0. A file that uses several ports has 16 channels for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MidiTimed {
    pub tick: u64,
    pub channel: u8,
    pub event: MidiEvent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MidiFile {
    pub format: u16,
    /// Ticks a beat.
    pub division: u32,
    /// Its ticks are of a second, and tempo changes nothing.
    pub timed: bool,
    /// Each with the tick it ends at.
    pub tracks: Vec<(Vec<MidiTimed>, u64)>,
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], MidiProblem> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or(MidiProblem::Damaged)?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, MidiProblem> {
        self.take(1)?.first().copied().ok_or(MidiProblem::Damaged)
    }

    /// The bytes of a number, most first.
    fn big(&mut self, count: usize) -> Result<u32, MidiProblem> {
        Ok(self.take(count)?.iter().fold(0, |value, byte| value << 8 | u32::from(*byte)))
    }

    /// A number of 7 bits a byte, at most four of them.
    fn number(&mut self) -> Result<u32, MidiProblem> {
        let mut value = 0;
        for _ in 0..4 {
            let byte = self.byte()?;
            value = value << 7 | u32::from(byte & 0x7f);
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(MidiProblem::Damaged)
    }

    fn data(&mut self) -> Result<u8, MidiProblem> {
        self.byte().and_then(|byte| if byte < 0x80 { Ok(byte) } else { Err(MidiProblem::Damaged) })
    }
}

/// A number of 7 bits a byte, most first, as MIDI files and sequences both have.
pub(crate) fn number(value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7f) as u8];
    let mut rest = value >> 7;
    while rest > 0 {
        bytes.push((rest & 0x7f) as u8 | 0x80);
        rest >>= 7;
    }
    bytes.reverse();
    bytes
}

pub(crate) fn parse_midi(data: &[u8]) -> Result<MidiFile, MidiProblem> {
    // Windows' .rmi is the same in a wrapper.
    let data = if data.starts_with(b"RIFF") && data.get(8..16) == Some(b"RMIDdata") { data.get(20..).unwrap_or_default() } else { data };
    let mut bytes = Bytes(data);
    if !data.starts_with(b"MThd") {
        return Err(MidiProblem::NotMidi);
    }
    bytes.take(4)?;
    let size = bytes.big(4)? as usize;
    let mut head = Bytes(bytes.take(size)?);
    let (format, _, division) = (head.big(2)? as u16, head.big(2)?, head.big(2)?);
    if format > 1 {
        return Err(MidiProblem::Separate);
    }
    let timed = division & 0x8000 != 0;
    let division = if timed {
        // Frames a second, negative, and ticks a frame. At 120 beats a minute a beat is half a second.
        let frames = 256 - (division >> 8);
        frames * (division & 0xff) / 2
    } else {
        division
    };
    if division == 0 {
        return Err(MidiProblem::Damaged);
    }
    let mut tracks = Vec::new();
    while bytes.0.len() >= 8 {
        let magic = bytes.take(4)?;
        let size = bytes.big(4)? as usize;
        let chunk = bytes.take(size)?;
        if magic == b"MTrk" {
            tracks.push(parse_track(chunk)?);
        }
    }
    Ok(MidiFile { format, division, timed, tracks })
}

fn parse_track(chunk: &[u8]) -> Result<(Vec<MidiTimed>, u64), MidiProblem> {
    let mut bytes = Bytes(chunk);
    let (mut events, mut tick, mut port, mut running) = (Vec::new(), 0u64, 0u8, 0u8);
    while !bytes.0.is_empty() {
        tick += u64::from(bytes.number()?);
        let status = match bytes.0.first() {
            Some(status @ 0x80..) => {
                let status = *status;
                bytes.take(1)?;
                status
            }
            // Of the same kind as the one before.
            _ if running != 0 => running,
            _ => return Err(MidiProblem::Damaged),
        };
        let mut channel = port << 4 | status & 0xf;
        let event = match status {
            0x80..0x90 => {
                let key = bytes.data()?;
                bytes.data()?;
                Some(MidiEvent::Note { key, velocity: 0 })
            }
            0x90..0xa0 => Some(MidiEvent::Note { key: bytes.data()?, velocity: bytes.data()? }),
            0xb0..0xc0 => Some(MidiEvent::Control { number: bytes.data()?, value: bytes.data()? }),
            0xc0..0xd0 => Some(MidiEvent::Program(bytes.data()?)),
            0xe0..0xf0 => {
                let (low, high) = (i16::from(bytes.data()?), i16::from(bytes.data()?));
                Some(MidiEvent::Bend((high << 7 | low) - 0x2000))
            }
            // How hard a key is held, which the DS has nothing for.
            0xa0..0xb0 => bytes.data().and_then(|_| bytes.data()).map(|_| None)?,
            0xd0..0xe0 => bytes.data().map(|_| None)?,
            0xf0 | 0xf7 => {
                let size = bytes.number()? as usize;
                bytes.take(size)?;
                None
            }
            0xff => {
                let kind = bytes.byte()?;
                let size = bytes.number()? as usize;
                let body = bytes.take(size)?;
                channel = 0;
                match (kind, body) {
                    (0x2f, _) => return Ok((events, tick)),
                    (0x21, [number]) => {
                        port = number & 0xf;
                        None
                    }
                    (0x51, [high, middle, low]) => Some(MidiEvent::Tempo(u32::from_be_bytes([0, *high, *middle, *low]))),
                    (0x01 | 0x06 | 0x07, _) => Some(MidiEvent::Text(String::from_utf8_lossy(body).trim().to_owned())),
                    _ => None,
                }
            }
            _ => return Err(MidiProblem::Damaged),
        };
        if status < 0xf0 {
            running = status;
        }
        events.extend(event.map(|event| MidiTimed { tick, channel, event }));
    }
    Ok((events, tick))
}

impl MidiFile {
    pub fn write(&self) -> Vec<u8> {
        let mut bytes = b"MThd\0\0\0\x06".to_vec();
        for word in [self.format, self.tracks.len() as u16, self.division as u16] {
            bytes.extend(word.to_be_bytes());
        }
        for (events, end) in &self.tracks {
            let (mut body, mut at) = (Vec::new(), 0);
            let mut put = |tick: u64, event: &[u8]| {
                body.extend(number(tick.saturating_sub(at) as u32));
                at = at.max(tick);
                body.extend(event);
            };
            let meta = |kind: u8, body: &[u8]| [&[0xff, kind][..], &number(body.len() as u32), body].concat();
            for MidiTimed { tick, channel, event } in events {
                let bytes = match event {
                    MidiEvent::Note { key, velocity: 0 } => vec![0x80 | channel, *key, 64],
                    MidiEvent::Note { key, velocity } => vec![0x90 | channel, *key, *velocity],
                    MidiEvent::Control { number, value } => vec![0xb0 | channel, *number, *value],
                    MidiEvent::Program(program) => vec![0xc0 | channel, *program],
                    MidiEvent::Bend(bend) => {
                        let bend = (bend + 0x2000) as u16;
                        vec![0xe0 | channel, (bend & 0x7f) as u8, (bend >> 7) as u8]
                    }
                    MidiEvent::Tempo(tempo) => meta(0x51, tempo.to_be_bytes().get(1..).unwrap_or_default()),
                    MidiEvent::Text(text) => meta(0x06, text.as_bytes()),
                    MidiEvent::Name(name) => meta(0x03, name.as_bytes()),
                };
                put(*tick, &bytes);
            }
            put(*end, &meta(0x2f, &[]));
            bytes.extend(b"MTrk");
            bytes.extend((body.len() as u32).to_be_bytes());
            bytes.extend(body);
        }
        bytes
    }
}
