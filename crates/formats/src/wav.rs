//! WAV files, and what of them becomes a DS sample: one channel, at a rate the hardware's timers can keep, in one of its
//! encodings, looping where the hardware can loop.

use crate::sound_archive::Adpcm;
use crate::{SOUND_CLOCK, Wave, WaveEncoding};

/// A WAV file as it was read, its channels mixed into one.
#[derive(Debug, Clone, PartialEq)]
pub struct WavSound {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    /// From -1 to 1.
    pub samples: Vec<f32>,
    /// The first loop the file names: its first sample, and the one after its last.
    pub looped: Option<(usize, usize)>,
}

/// Why a file cannot become a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavProblem {
    NotWav,
    /// The file is compressed in a way that is not read here: its format number.
    Compressed(u16),
    /// Its sample size in bits.
    Bits(u16),
    /// It has no format, channels or rate, or ends before they do.
    Damaged,
    Empty,
    /// The loop ends before it starts, or outside the sound.
    Loop,
    /// The loop starts further in than the DS can count.
    LoopTooFar,
    /// More than the game's whole sound memory.
    TooLong,
}

/// More than any sample can take up: the memory the game keeps all its sound in.
const SAMPLE_LIMIT: usize = 0xc0000;
/// Files past this many frames are refused before they are read: 5 minutes at 48 kHz.
const FRAME_LIMIT: usize = 5 * 60 * 48_000;

pub fn parse_wav(data: &[u8]) -> Result<WavSound, WavProblem> {
    let word = |at: usize| data.get(at..at + 2).and_then(|b| b.try_into().ok()).map(u16::from_le_bytes);
    let long = |at: usize| data.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    if data.get(..4) != Some(b"RIFF".as_slice()) || data.get(8..12) != Some(b"WAVE".as_slice()) {
        return Err(WavProblem::NotWav);
    }
    let (mut format, mut frames, mut looped) = (None, None, None);
    let mut at = 12;
    while let (Some(name), Some(size)) = (data.get(at..at + 4), long(at + 4)) {
        let body = at + 8;
        // A recorder that was cut off leaves a size past the end of its file.
        let end = body.saturating_add(size as usize).min(data.len());
        match name {
            b"fmt " if format.is_none() => {
                let (Some(mut kind), Some(channels), Some(rate), Some(bits)) = (word(body), word(body + 2), long(body + 4), word(body + 14)) else {
                    return Err(WavProblem::Damaged);
                };
                // "Extensible" says what it is further on.
                if kind == 0xfffe {
                    kind = word(body + 24).ok_or(WavProblem::Damaged)?;
                }
                format = Some((kind, channels, rate, bits));
            }
            b"data" if frames.is_none() => frames = data.get(body..end),
            // The first loop, whose end is its last sample.
            b"smpl" if long(body + 28).is_some_and(|loops| loops > 0) => {
                looped = long(body + 44).zip(long(body + 48)).map(|(start, last)| (start as usize, (last as usize).saturating_add(1)));
            }
            _ => {}
        }
        at = end.saturating_add(size as usize % 2);
    }
    let (kind, channels, rate, bits) = format.ok_or(WavProblem::Damaged)?;
    if channels == 0 || rate == 0 {
        return Err(WavProblem::Damaged);
    }
    let value: fn(&[u8]) -> f32 = match (kind, bits) {
        (1, 8) => |b| b.first().map_or(0.0, |b| (f32::from(*b) - 128.0) / 128.0),
        (1, 16 | 24 | 32) => |b| b.iter().rev().take(2).fold(0i32, |value, b| value << 8 | i32::from(*b)) as i16 as f32 / 32768.0,
        (3, 32) => |b| b.try_into().map_or(0.0, f32::from_le_bytes),
        (3, 64) => |b| b.try_into().map_or(0.0, f64::from_le_bytes) as f32,
        (1 | 3, _) => return Err(WavProblem::Bits(bits)),
        _ => return Err(WavProblem::Compressed(kind)),
    };
    let size = usize::from(bits / 8);
    let frames = frames.unwrap_or_default().chunks_exact(size * usize::from(channels));
    if frames.len() > FRAME_LIMIT {
        return Err(WavProblem::TooLong);
    }
    let samples: Vec<f32> =
        frames.map(|frame| frame.chunks_exact(size).map(value).filter(|value| value.is_finite()).sum::<f32>() / f32::from(channels)).collect();
    if samples.is_empty() {
        return Err(WavProblem::Empty);
    }
    let looped = looped.filter(|(start, end)| start < end && *end <= samples.len());
    Ok(WavSound { rate, channels, bits, samples, looped })
}

/// 16-bit samples as a WAV file, with the loop it names, if any: its start, and its end after its last sample.
pub(crate) fn write_wav(data: &[u8], channels: u16, rate: u32, looped: Option<(u32, u32)>) -> Vec<u8> {
    let frame = channels * 2;
    let mut chunks = vec![(
        b"fmt ",
        [&[1, 0][..], &channels.to_le_bytes(), &rate.to_le_bytes(), &(rate * u32::from(frame)).to_le_bytes(), &frame.to_le_bytes(), &[16, 0]]
            .concat(),
    )];
    if let Some((start, end)) = looped {
        // Middle C, one loop, forwards and for ever.
        let values = [0, 0, 1_000_000_000 / rate.max(1), 60, 0, 0, 0, 1, 0, 0, 0, start, end - 1, 0, 0];
        chunks.push((b"smpl", values.iter().flat_map(|value: &u32| value.to_le_bytes()).collect()));
    }
    let size = 4 + chunks.iter().map(|(_, body)| body.len() + 8).sum::<usize>() + 8 + data.len();
    let mut wav = Vec::with_capacity(size + 8);
    wav.extend(b"RIFF");
    wav.extend((size as u32).to_le_bytes());
    wav.extend(b"WAVE");
    for (name, body) in chunks.iter().map(|(name, body)| (*name, body.as_slice())).chain([(b"data", data)]) {
        wav.extend(name);
        wav.extend((body.len() as u32).to_le_bytes());
        wav.extend(body);
    }
    wav
}

impl Wave {
    /// The sample as it is, at its own rate and with its loop.
    pub fn wav(&self) -> Vec<u8> {
        let data: Vec<u8> = self.samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        let looped = self.loop_start.map(|start| (start as u32, self.samples.len() as u32));
        write_wav(&data, 1, wave_rate(self.timer).round() as u32, looped)
    }
}

/// The samples a second that `timer` plays.
pub fn wave_rate(timer: u16) -> f64 {
    f64::from(SOUND_CLOCK) / f64::from(timer.max(1))
}

/// How a WAV file is to become a sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveChoice {
    pub encoding: WaveEncoding,
    /// The timer to play it with, which it is resampled to; `None` keeps the file's rate, as near as a timer comes.
    pub timer: Option<u16>,
    /// Where in the file it loops, the end after its last sample. What is after the loop is never heard, so it goes.
    pub looped: Option<(usize, usize)>,
}

/// Makes a sample, as a wave archive holds it. It sounds at the pitch the file does, whatever its rate becomes.
pub fn encode_wave(sound: &WavSound, choice: &WaveChoice) -> Result<Vec<u8>, WavProblem> {
    let word = choice.encoding.word();
    // The archive keeps the rate in 16 bits, so a timer below 256 has none.
    let nearest = (f64::from(SOUND_CLOCK) / f64::from(sound.rate.max(1))).round();
    let timer = choice.timer.unwrap_or(nearest.min(65535.0) as u16).max(256);
    // Within half a clock of the file's rate, its samples are taken as they are.
    let ratio = if f64::from(timer) == nearest { 1.0 } else { wave_rate(timer) / f64::from(sound.rate.max(1)) };
    let (samples, loop_start) = match choice.looped {
        None => {
            let mut samples = resample(ratio, (sound.samples.len() as f64 * ratio).ceil() as usize, |at| {
                usize::try_from(at).ok().and_then(|at| sound.samples.get(at)).copied().unwrap_or(0.0)
            })?;
            // The hardware needs four words at least.
            samples.resize(samples.len().max(4 * word).next_multiple_of(word), 0.0);
            (samples, None)
        }
        Some((start, end)) => {
            if start >= end || end > sound.samples.len() {
                return Err(WavProblem::Loop);
            }
            // The hardware loops by the word. A loop that is no whole number of them is stretched to one when that is
            // not heard (2 cents), and goes round more than once when it would be.
            let length = (end - start) as f64;
            let (rounds, words) = (1..=64)
                .map(|rounds| (rounds, (length * f64::from(rounds) * ratio / word as f64).round()))
                .find(|(rounds, words)| *words >= 4.0 && (words * word as f64 / (length * f64::from(*rounds) * ratio)).log2().abs() * 1200.0 <= 2.0)
                .ok_or(WavProblem::Loop)?;
            let loop_samples = words as usize * word;
            let ratio = loop_samples as f64 / (length * f64::from(rounds));
            let before = (start as f64 * ratio).round() as usize;
            // Silence of a few samples in front puts the loop's start on a word.
            let silence = before.next_multiple_of(word) - before;
            let looped = resample(ratio, before + loop_samples, |at| {
                let at = usize::try_from(at).ok().map(|at| if at < end { at } else { start + (at - start) % (end - start) });
                at.and_then(|at| sound.samples.get(at)).copied().unwrap_or(0.0)
            })?;
            (std::iter::repeat_n(0.0, silence).chain(looped).collect(), Some(before + silence))
        }
    };
    let mut data = match choice.encoding {
        WaveEncoding::Pcm8 => samples.iter().map(|sample| (sample * 128.0).round().clamp(-128.0, 127.0) as i8 as u8).collect(),
        WaveEncoding::Pcm16 => samples.iter().flat_map(|sample| whole(*sample).to_le_bytes()).collect(),
        WaveEncoding::Adpcm => encode_adpcm(&samples),
    };
    if data.len() > SAMPLE_LIMIT {
        return Err(WavProblem::TooLong);
    }
    let state = usize::from(choice.encoding == WaveEncoding::Adpcm);
    let loop_words = u16::try_from(loop_start.unwrap_or(0) / word + state).map_err(|_| WavProblem::LoopTooFar)?;
    let kind = match choice.encoding {
        WaveEncoding::Pcm8 => 0,
        WaveEncoding::Pcm16 => 1,
        WaveEncoding::Adpcm => 2,
    };
    let mut wave = vec![kind, loop_start.is_some().into()];
    wave.extend((wave_rate(timer).min(65535.0) as u16).to_le_bytes());
    wave.extend(timer.to_le_bytes());
    wave.extend(loop_words.to_le_bytes());
    wave.extend(((data.len() / 4) as u32 - u32::from(loop_words)).to_le_bytes());
    wave.append(&mut data);
    Ok(wave)
}

fn whole(sample: f32) -> i16 {
    (sample * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

/// `count` samples of a sound, `ratio` of them for each of its own, which `source` gives by number. A windowed sinc.
fn resample(ratio: f64, count: usize, source: impl Fn(i64) -> f32) -> Result<Vec<f32>, WavProblem> {
    // Two samples a byte is the least any encoding takes.
    if count > SAMPLE_LIMIT * 2 {
        return Err(WavProblem::TooLong);
    }
    if ratio == 1.0 {
        return Ok((0..count as i64).map(source).collect());
    }
    // What the new rate cannot hold is left out.
    let cut = ratio.min(1.0);
    let reach = 16.0 / cut;
    Ok((0..count)
        .map(|index| {
            let centre = index as f64 / ratio;
            let (mut sum, mut weights) = (0.0, 0.0);
            for at in (centre - reach).ceil() as i64..=(centre + reach).floor() as i64 {
                let away = (at as f64 - centre) * std::f64::consts::PI;
                let sinc = if away == 0.0 { 1.0 } else { (away * cut).sin() / (away * cut) };
                let weight = sinc * (0.5 + 0.5 * (away / reach).cos());
                sum += weight * f64::from(source(at));
                weights += weight;
            }
            (sum / weights) as f32
        })
        .collect())
}

/// Each nibble is the one that comes nearest, from the starting step that does best on the sound's beginning.
fn encode_adpcm(samples: &[f32]) -> Vec<u8> {
    let follow = |mut state: Adpcm, samples: &[f32], mut each: Box<dyn FnMut(u8) + '_>| -> i64 {
        let mut error = 0i64;
        for sample in samples {
            let wanted = i32::from(whole(*sample));
            let sign = if wanted < state.value { 8 } else { 0 };
            // Of the eight sizes, an eighth of a step apart in twos: ((2n + 1) / 8) steps.
            let size = ((wanted - state.value).abs() * 4 / state.step()).min(7) as u8;
            state = state.next(sign | size);
            each(sign | size);
            error += i64::from(wanted - state.value).pow(2);
        }
        error
    };
    let value = i32::from(samples.first().copied().map_or(0, whole)).max(-0x7fff);
    let beginning = samples.get(..64).unwrap_or(samples);
    let index = (0..=88).min_by_key(|index| follow(Adpcm { value, index: *index }, beginning, Box::new(|_| {}))).unwrap_or(0);
    let mut data = Vec::with_capacity(samples.len() / 2 + 4);
    data.extend((value as i16).to_le_bytes());
    data.extend([index as u8, 0]);
    let mut low = None;
    follow(
        Adpcm { value, index },
        samples,
        Box::new(|nibble| match low.take() {
            None => low = Some(nibble),
            Some(first) => data.push(first | nibble << 4),
        }),
    );
    data
}
