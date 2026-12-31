//! The sound archive's reader and its player, against an archive made here from nothing of the game's.

use std::sync::Arc;

use bigstar_core::LittleEndianReader;

use super::*;
use crate::sound_archive::offsets;
use crate::sound_edit::{replace_file, replace_sample};
use crate::synth::{Cue, Trace, trace};
use crate::wav::write_wav;

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_le_bytes()).collect()
}

/// A Nitro file of one block, `head` after the block's header.
fn file(magic: &[u8; 4], block: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = body.len() as u32 + 24;
    [&magic[..], &[0xff, 0xfe, 0, 1], &words(&[size, 0x0001_0010]), block, &words(&[size - 16]), body].concat()
}

/// A count and that many offsets to `entries`, which follow them, `None` as 0; the offsets start at `at`.
fn table(at: usize, entries: &[Option<Vec<u8>>]) -> Vec<u8> {
    let (mut head, mut body) = (words(&[entries.len() as u32]), Vec::new());
    for entry in entries {
        let offset = at + 4 + entries.len() * 4 + body.len();
        head.extend(words(&[if entry.is_some() { offset as u32 } else { 0 }]));
        body.extend(entry.iter().flatten());
    }
    [head, body].concat()
}

/// `INFO` or `SYMB`: its eight tables one after another, each made by a function of where it starts.
fn tables(magic: &[u8; 4], made: [&dyn Fn(usize) -> Vec<u8>; 8]) -> Vec<u8> {
    let (mut offsets, mut body) = (Vec::new(), Vec::new());
    for make in made {
        let at = 0x40 + body.len();
        offsets.extend(words(&[at as u32]));
        body.extend(make(at));
        body.resize(body.len().next_multiple_of(4), 0);
    }
    [&magic[..], &words(&[body.len() as u32 + 0x40]), &offsets, &[0; 0x18], &body].concat()
}

fn wave(kind: u8, looped: bool, timer: u16, loop_words: u16, data: &[u8]) -> Vec<u8> {
    let rest = (data.len() / 4) as u32 - u32::from(loop_words);
    let rate = (SOUND_CLOCK / u32::from(timer)) as u16;
    [&[kind, looped.into()][..], &rate.to_le_bytes(), &timer.to_le_bytes(), &loop_words.to_le_bytes(), &words(&[rest]), data].concat()
}

const SQUARE: [u8; 10] = [3, 0, 0, 0, 60, 127, 127, 127, 127, 64];
const SAMPLE: [u8; 10] = [0, 0, 0, 0, 60, 127, 127, 127, 127, 64];

/// Two songs, the first of two tracks and repeating from its second beat, and a set of effects with a number unused.
/// Every note is a square wave but the effect's, which is a sample.
fn demo() -> Vec<u8> {
    let song = [
        &[0xfe, 3, 0][..],           // tracks 0 and 1
        &[0x93, 1, 23, 0, 0],        // track 1 starts at 23
        &[0xe1, 120, 0, 0x81, 0],    // 120 beats a minute, program 0
        &[69, 127, 48],              // A4 for a beat
        &[57, 127, 48],              // from here on, A3
        &[0x94, 16, 0, 0],           // again from the second note
        &[0x81, 0, 81, 127, 48],     // track 1: A5 for a beat
        &[0x80, 48, 0x94, 28, 0, 0], // and nothing after it
    ]
    .concat();
    let fanfare = [0xe1, 120, 0, 0x81, 0, 60, 127, 24, 64, 127, 24, 67, 127, 48, 0xff];
    let effect = [0x81, 1, 72, 127, 48, 0xff];
    let sequence = |data: &[u8]| file(b"SSEQ", b"DATA", &[&words(&[0x1c]), data].concat());
    let settings = [0, 0, 127, 64, 32, 0, 0, 0];
    let entry = |file: u32| Some([&words(&[file]), &settings[..]].concat());
    let set = file(b"SSAR", b"DATA", &[&words(&[0x38, 2]), &words(&[u32::MAX, 0, 0]), &words(&[0]), &settings[..], &effect].concat());
    let bank = {
        let split = [&[59, 127, 0, 0, 0, 0, 0, 0, 2, 0][..], &SQUARE, &[1, 0], &SAMPLE].concat();
        let instrument = |kind: u32, at: usize| kind | (at as u32) << 8;
        let head = words(&[0, 0, 0, 0, 0, 0, 0, 0, 3, instrument(2, 0x48), 0, instrument(17, 0x52)]);
        file(b"SBNK", b"DATA", &[head, SQUARE.to_vec(), split].concat())
    };
    // A sine of 64 samples, which its timer makes a middle C, and four samples of ADPCM.
    let sine: Vec<u8> = (0..64).flat_map(|i| (((f64::from(i) * std::f64::consts::TAU / 64.0).sin() * 16000.0) as i16).to_le_bytes()).collect();
    let waves = [wave(1, true, 1001, 0, &sine), wave(2, false, 1001, 1, &[0, 0, 0, 0, 0xf7, 0, 0, 0])];
    let waves = file(b"SWAR", b"DATA", &[words(&[0; 8]), table(0x38, &waves.map(Some))].concat());
    let files = [sequence(&song), sequence(&fanfare), set, bank, waves];

    let none = |_: usize| words(&[0]);
    let info = tables(
        b"INFO",
        [
            &|at| table(at, &[entry(0), None, entry(1)]),
            &|at| table(at, &[Some(words(&[2]))]),
            &|at| table(at, &[Some([&words(&[3]), &[0u8, 0][..], &[0xff; 6]].concat())]),
            &|at| table(at, &[Some(words(&[4]))]),
            &|at| table(at, &[Some(words(&[1, 0]))]),
            &|at| table(at, &[Some(words(&[1, 0x0700, 2]))]),
            &none,
            &none,
        ],
    );
    let name = |text: &str| Some([text.as_bytes(), &[0]].concat());
    let names = tables(
        b"SYMB",
        [
            &|at| table(at, &[name("BGM_DEMO"), None, name("BGM_FANFARE")]),
            &|at| {
                let effects = table(at + 12, &[None, name("SE_DEMO_COIN")]);
                [words(&[1, (at + 12 + effects.len()) as u32, at as u32 + 12]), effects, b"SE_DEMO\0".to_vec()].concat()
            },
            &|at| table(at, &[name("BANK_DEMO")]),
            &|at| table(at, &[name("WAVE_DEMO")]),
            &|at| table(at, &[name("PLAYER_DEMO")]),
            &|at| table(at, &[name("GROUP_DEMO")]),
            &none,
            &none,
        ],
    );
    let fat = 0x40 + names.len() + info.len();
    let data = fat + 12 + files.len() * 16;
    let (mut entries, mut body) = (Vec::new(), Vec::new());
    for file in &files {
        entries.extend(words(&[(data + 16 + body.len()) as u32, file.len() as u32, 0, 0]));
        body.extend(file);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    let blocks = [0x40, names.len(), 0x40 + names.len(), info.len(), fat, data - fat, data, body.len() + 16].map(|value| value as u32);
    let end = data + 16 + body.len();
    [
        &b"SDAT\xff\xfe\0\x01"[..],
        &words(&[end as u32, 0x0004_0040]),
        &words(&blocks),
        &[0; 16],
        &names,
        &info,
        b"FAT ",
        &words(&[(data - fat) as u32, files.len() as u32]),
        &entries,
        b"FILE",
        &words(&[body.len() as u32 + 16, files.len() as u32, 0]),
        &body,
    ]
    .concat()
}

fn playback(id: SoundId) -> SoundPlayback {
    SoundPlayback::new(Arc::new(parse_sound_archive(demo()).unwrap().song(id).unwrap()))
}

const COIN: SoundId = SoundId::Effect { set: 0, index: 1 };

/// The next `seconds` of a sound, its left side.
fn hear(playback: &mut SoundPlayback, seconds: f64) -> Vec<f32> {
    (0..(seconds * f64::from(SOUND_RATE)) as usize).map(|_| playback.sample()[0]).collect()
}

/// Times a second that a sound rises through nothing, from the first time to the last.
fn pitch(sound: &[f32], rate: u32) -> f64 {
    let rises: Vec<usize> = sound.windows(2).enumerate().filter(|(_, pair)| pair[0] <= 0.0 && pair[1] > 0.0).map(|(at, _)| at).collect();
    (rises.len() - 1) as f64 * f64::from(rate) / (rises[rises.len() - 1] - rises[0]) as f64
}

fn near(got: f64, wanted: f64, within: f64) {
    assert!((got - wanted).abs() <= within, "{got} is not {wanted}");
}

#[test]
fn an_archive_lists_what_it_holds_by_its_own_names() {
    let archive = parse_sound_archive(demo()).unwrap();
    assert_eq!(archive.sounds(), [SoundId::Sequence(0), SoundId::Sequence(2), COIN]);
    assert_eq!(archive.sequences[2].as_ref().unwrap().name, "BGM_FANFARE");
    assert_eq!((archive.sets[0].as_ref().unwrap().name.as_str(), archive.effect(0, 1).unwrap().name.as_str()), ("SE_DEMO", "SE_DEMO_COIN"));
    let settings = SequenceSettings { bank: 0, volume: 127, channel_priority: 64, player_priority: 32, player: 0 };
    assert_eq!((archive.settings(SoundId::Sequence(0)), archive.settings(COIN)), (Some(settings), Some(settings)));
    assert_eq!(archive.banks[0].as_ref().unwrap().wave_archives, [Some(0), None, None, None]);
    assert_eq!(archive.players[0].as_ref().unwrap().name, "PLAYER_DEMO");
    assert_eq!(archive.groups[0].as_ref().unwrap().items, [SoundGroupItem { kind: 0, load: 7, reserved: 0, index: 2 }]);
}

/// The interface's demo host serves this archive.
#[test]
fn the_demo_archive_is_the_one_made_here() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui-egui/assets/demo/demo.sdat");
    if std::env::var_os("BIGSTAR_WRITE_DEMO").is_some() {
        std::fs::write(path, demo()).unwrap();
    }
    assert!(std::fs::read(path).unwrap() == demo(), "run this test with BIGSTAR_WRITE_DEMO=1 to write it again");
}

#[test]
fn a_song_plays_its_notes_at_their_pitch_for_as_long_as_they_last() {
    let mut fanfare = playback(SoundId::Sequence(2));
    let timeline = fanfare.timeline();
    // Two eighths and a quarter at 120 beats a minute, and the last note's release.
    near(sound_seconds(timeline.length), 1.0, 0.03);
    assert_eq!((timeline.ending, timeline.tracks), (SoundEnding::Stops, 1));
    for (seconds, frequency) in [(0.25, 261.63), (0.25, 329.63), (0.5, 392.0)] {
        // Past the last of the note before.
        hear(&mut fanfare, 0.03);
        near(pitch(&hear(&mut fanfare, seconds - 0.03), SOUND_RATE), frequency, 2.0);
    }
    // The effect is program 1, which the bank leaves empty.
    assert!(hear(&mut playback(COIN), 0.5).iter().all(|sample| *sample == 0.0));
}

#[test]
fn a_song_that_repeats_goes_round_or_fades_out() {
    let mut song = playback(SoundId::Sequence(0));
    let timeline = song.timeline();
    let SoundEnding::Repeats(start) = timeline.ending else { panic!("{timeline:?}") };
    near(sound_seconds(start), 0.5, 0.03);
    near(sound_seconds(timeline.length), 1.0, 0.03);
    assert_eq!(timeline.tracks, 3);
    // Track 1 is silenced: what is left is track 0's A4, then its A3 for ever.
    song.mute(2);
    song.set_repeat(true);
    near(pitch(&hear(&mut song, 0.5), SOUND_RATE), 440.0, 2.0);
    near(pitch(&hear(&mut song, 4.0), SOUND_RATE), 220.0, 1.0);
    assert!((start..=timeline.length).contains(&song.position()));
    song.mute(3);
    assert!(hear(&mut song, 0.2).iter().all(|sample| *sample == 0.0));
    song.mute(1);
    song.seek(0);
    near(pitch(&hear(&mut song, 0.5), SOUND_RATE), 880.0, 3.0);
    // Once through and three seconds of fade, two sides of two bytes each.
    let wav = song.wav();
    assert_eq!((&wav[..4], &wav[8..16]), (&b"RIFF"[..], &b"WAVEfmt "[..]));
    near((wav.len() - 44) as f64 / 4.0 / f64::from(SOUND_RATE), 4.0, 0.05);
}

/// The device's rate changes neither the pitch nor the length.
#[test]
fn a_sound_keeps_its_pitch_at_any_rate() {
    for rate in [22_050, 48_000, 96_000] {
        let mut frames = vec![[0.0; 2]; rate as usize / 2];
        let mut song = playback(SoundId::Sequence(0));
        song.mute(2);
        song.fill(&mut frames, rate);
        let left: Vec<f32> = frames.iter().map(|frame| frame[0]).collect();
        near(pitch(&left, rate), 440.0, 2.0);
    }
}

#[test]
fn samples_decode_and_play_at_their_key() {
    let archive = parse_sound_archive(demo()).unwrap();
    let waves = parse_wave_archive(archive.file(4).unwrap()).unwrap();
    // Nibbles 7 and 15 by hand: 0+1+3+7 up at a step of 7, then 2+4+8+16 down at 16.
    assert_eq!(waves[1].samples[..2], [11, -19]);
    assert_eq!((waves[0].samples.len(), waves[0].loop_start, waves[1].loop_start), (64, Some(0), None));
    let mut song = archive.song(COIN).unwrap();
    // Program 2 splits at middle C, squares below it and the sample from there up: 72 is an octave above its key.
    song.data[1] = 2;
    let mut coin = SoundPlayback::new(Arc::new(song));
    near(pitch(&hear(&mut coin, 0.4), SOUND_RATE), 523.25, 2.0);
}

/// Whatever a damaged archive says, reading and playing it ends, in an error or in some sound.
#[test]
fn a_damaged_archive_is_an_error_or_a_noise() {
    let whole = demo();
    let try_all = |bytes: Vec<u8>| {
        let Ok(archive) = parse_sound_archive(bytes) else { return };
        for id in archive.sounds().into_iter().take(4) {
            let Ok(song) = archive.song(id) else { continue };
            let mut playback = SoundPlayback::new(Arc::new(song));
            hear(&mut playback, 0.01);
        }
    };
    (0..whole.len()).step_by(7).for_each(|end| try_all(whole[..end].to_vec()));
    for at in 0x10..whole.len() {
        for value in [0, 0x7f, 0xff] {
            let mut bytes = whole.clone();
            bytes[at] = value;
            try_all(bytes);
        }
    }
}

/// A second of a sine at `frequency`, as a WAV file of 16 bits on each of two sides.
fn sine_wav(frequency: f64, rate: u32) -> Vec<u8> {
    let sample = |at: u32| ((f64::from(at) * frequency * std::f64::consts::TAU / f64::from(rate)).sin() * 20000.0) as i16;
    let data: Vec<u8> = (0..rate).flat_map(|at| [sample(at), sample(at)]).flat_map(i16::to_le_bytes).collect();
    write_wav(&data, 2, rate, None)
}

#[test]
fn an_archive_is_written_as_it_was_read_and_an_edit_changes_only_itself() {
    let original = parse_sound_archive(demo()).unwrap();
    assert!(original.edited(&SoundEdits::default()).unwrap().bytes == demo());
    let louder = SequenceSettings { bank: 0, volume: 90, channel_priority: 1, player_priority: 2, player: 3 };
    let sample =
        encode_wave(&parse_wav(&sine_wav(440.0, 22050)).unwrap(), &WaveChoice { encoding: WaveEncoding::Pcm8, timer: None, looped: None }).unwrap();
    let mut edits = SoundEdits::default();
    edits.set_settings(&original, SoundId::Sequence(2), louder).unwrap();
    edits.set_settings(&original, COIN, louder).unwrap();
    edits.replace_sample(&original, 0, 0, &sample).unwrap();
    let edited = original.edited(&edits).unwrap();
    assert_eq!((edited.settings(SoundId::Sequence(2)), edited.settings(COIN)), (Some(louder), Some(louder)));
    assert_eq!(edited.settings(SoundId::Sequence(0)), original.settings(SoundId::Sequence(0)));
    let kept = |archive: &SoundArchive| [0, 1, 3].map(|file| archive.file(file).unwrap().to_vec());
    assert!(kept(&edited) == kept(&original), "the songs and the bank are as they were");
    assert_eq!(edited.effect(0, 1).unwrap().name, "SE_DEMO_COIN");
    let (before, after) = (parse_sample(original.file(4).unwrap(), 1).unwrap(), parse_sample(edited.file(4).unwrap(), 1).unwrap());
    assert_eq!((before.samples, before.timer), (after.samples, after.timer));
    assert_eq!(edited.bytes.len(), LittleEndianReader::new(&edited.bytes).u32(8).unwrap() as usize);
    // Each put back as it was, nothing is left of the edits.
    let settings = original.settings(COIN).unwrap();
    edits.set_settings(&original, SoundId::Sequence(2), settings).unwrap();
    edits.set_settings(&original, COIN, settings).unwrap();
    let info = wave_infos(original.file(4).unwrap()).unwrap()[0];
    let at = 0x3c + 8;
    edits.replace_sample(&original, 0, 0, &original.file(4).unwrap()[at..at + info.bytes]).unwrap();
    assert!(edits.is_empty());
    assert!(edits.replace_sample(&original, 0, 9, &sample).is_err() && edits.replace_sample(&original, 0, 0, &[7; 20]).is_err());
}

/// Two files on the same bytes: changing one leaves the other, and what follows, alone.
#[test]
fn a_file_that_shares_its_bytes_is_changed_on_its_own() {
    let mut bytes = demo();
    let fat = LittleEndianReader::new(&bytes).u32(0x20).unwrap() as usize;
    bytes.copy_within(fat + 12 + 32..fat + 12 + 40, fat + 12 + 48);
    let original = parse_sound_archive(bytes).unwrap();
    assert_eq!(original.files[2], original.files[3]);
    let mut edits = SoundEdits::default();
    edits.set_settings(&original, COIN, SequenceSettings { volume: 5, ..original.settings(COIN).unwrap() }).unwrap();
    let edited = original.edited(&edits).unwrap();
    assert_eq!(edited.settings(COIN).unwrap().volume, 5);
    assert!([0, 1, 3, 4].iter().all(|file| edited.file(*file).unwrap() == original.file(*file).unwrap()));
}

#[test]
fn a_wav_becomes_a_sample_of_the_same_pitch_in_every_encoding() {
    for (frequency, rate) in [(440.0, 44_100), (261.63, 8000), (880.0, 96_000)] {
        let sound = parse_wav(&sine_wav(frequency, rate)).unwrap();
        assert_eq!((sound.rate, sound.channels, sound.samples.len()), (rate, 2, rate as usize));
        for encoding in WaveEncoding::ALL {
            for timer in [None, Some(1001), Some(700)] {
                // Loops from its middle to nearly its end, neither of them on a word of any encoding.
                let end = (rate as f64 * 0.9) as usize | 1;
                for looped in [None, Some((rate as usize / 2 + 1, end))] {
                    let made = encode_wave(&sound, &WaveChoice { encoding, timer, looped }).unwrap();
                    assert_eq!(made.len() % 4, 0);
                    let wave = decode_wave(&made).unwrap();
                    assert_eq!((wave.loop_start.is_some(), wave.loop_start.unwrap_or(0) % encoding.word()), (looped.is_some(), 0));
                    assert_eq!((wave.samples.len() - wave.loop_start.unwrap_or(0)) % encoding.word(), 0);
                    let played: Vec<f32> = wave.samples.iter().map(|sample| f32::from(*sample)).collect();
                    // Played at its timer's rate, which whole numbers bring within 3 cents of what was asked for.
                    // Near either end's silence the encoder can cross nothing once more than the sound does.
                    let heard = pitch(&played[played.len() / 20..played.len() * 19 / 20], 1) * wave_rate(wave.timer);
                    near((heard / frequency).log2() * 1200.0, 0.0, 1.5);
                    let peak = played.iter().fold(0f32, |peak, sample| peak.max(sample.abs()));
                    near(peak.into(), 20000.0, 900.0);
                }
            }
        }
    }
}

/// One wave of a tone, as instruments loop them: stretched to whole words it would be out of tune, so it goes round more
/// than once.
#[test]
fn a_short_loop_stays_in_tune() {
    let data: Vec<u8> = (0..45).flat_map(|at| (((f64::from(at) * std::f64::consts::TAU / 45.0).sin() * 16000.0) as i16).to_le_bytes()).collect();
    let sound = parse_wav(&write_wav(&data, 1, 22050, Some((0, 45)))).unwrap();
    assert_eq!(sound.looped, Some((0, 45)));
    for encoding in WaveEncoding::ALL {
        let wave = decode_wave(&encode_wave(&sound, &WaveChoice { encoding, timer: None, looped: sound.looped }).unwrap()).unwrap();
        let rate = wave_rate(wave.timer);
        let mut playback = SoundPlayback::new(Arc::new(Song::of_sample(wave)));
        assert_eq!(playback.timeline().ending, SoundEnding::Endless);
        near(pitch(&hear(&mut playback, 2.0), SOUND_RATE), rate / 45.0, 0.7);
    }
}

#[test]
fn a_sample_exports_with_its_loop_and_comes_back_as_it_was() {
    let archive = parse_sound_archive(demo()).unwrap();
    let wave = parse_sample(archive.file(4).unwrap(), 0).unwrap();
    let sound = parse_wav(&wave.wav()).unwrap();
    assert_eq!(sound.looped, Some((0, 64)));
    let again = encode_wave(&sound, &WaveChoice { encoding: WaveEncoding::Pcm16, timer: None, looped: sound.looped }).unwrap();
    assert_eq!(again, archive.file(4).unwrap()[0x44..0x44 + 12 + 128]);
}

#[test]
fn a_file_that_cannot_be_a_sample_says_why() {
    let good = sine_wav(440.0, 8000);
    let with = |at: usize, value: &[u8]| {
        let mut bytes = good.clone();
        bytes[at..at + value.len()].copy_from_slice(value);
        parse_wav(&bytes).map(|_| ()).unwrap_err()
    };
    assert_eq!(parse_wav(b"ID3 not one of these").unwrap_err(), WavProblem::NotWav);
    assert_eq!(with(20, &[2, 0]), WavProblem::Compressed(2));
    assert_eq!(with(34, &[12, 0]), WavProblem::Bits(12));
    assert_eq!((with(22, &[0, 0]), with(24, &[0; 4])), (WavProblem::Damaged, WavProblem::Damaged));
    assert_eq!(parse_wav(&good[..44]).unwrap_err(), WavProblem::Empty);
    assert_eq!(parse_wav(&good[..30]).unwrap_err(), WavProblem::Damaged);
    // One cut off in its samples is read as far as it goes.
    assert_eq!(parse_wav(&good[..44 + 400]).unwrap().samples.len(), 100);
    let sound = parse_wav(&good).unwrap();
    let choice = |looped| WaveChoice { encoding: WaveEncoding::Pcm16, timer: None, looped };
    assert_eq!(encode_wave(&sound, &choice(Some((10, 9)))).unwrap_err(), WavProblem::Loop);
    assert_eq!(encode_wave(&sound, &choice(Some((10, 9000)))).unwrap_err(), WavProblem::Loop);
    let long = WavSound { samples: vec![0.1; 1 << 20], ..sound };
    assert_eq!(encode_wave(&long, &choice(None)).unwrap_err(), WavProblem::TooLong);
    assert_eq!(
        encode_wave(&WavSound { samples: vec![0.1; 200_000], ..long }, &choice(Some((150_000, 160_000)))).unwrap_err(),
        WavProblem::LoopTooFar
    );
}

#[test]
fn a_sample_knows_its_instruments_and_a_group_its_memory() {
    let archive = parse_sound_archive(demo()).unwrap();
    assert_eq!(archive.sample_users(0), [(0, 0, 2)]);
    let area = AreaSounds { group: 9, background: 0x2f, song: Some(2) };
    let (all, song) = archive.area_memory(area);
    // The song's own memory holds its bank, its samples and its sequence, each with 32 bytes over and a block's head.
    let size = |file: u32| 32 + (archive.file(file).unwrap().len() + 32).next_multiple_of(32);
    assert_eq!(song.unwrap().used, 128 + size(1) + size(3) + size(4));
    assert!(all.fits() && song.unwrap().fits() && archive.area_memory(AreaSounds { background: 0, ..area }).1.is_none());
}

/// The sound archives of the ROM that `BIGSTAR_NSMB_ROM` names.
fn real_archives() -> Option<[(&'static str, SoundArchive); 2]> {
    let rom = std::fs::read(std::env::var_os("BIGSTAR_NSMB_ROM")?).unwrap();
    let header = bigstar_nds::parse_rom_header(&rom).unwrap();
    let region = |offset: u32, size: u32| &rom[offset as usize..(offset + size) as usize];
    let fat = bigstar_nds::parse_fat(region(header.fat.rom_offset, header.fat.size)).unwrap();
    let files = bigstar_nds::parse_fnt(region(header.fnt.rom_offset, header.fnt.size)).unwrap();
    Some(["sound_data.sdat", "mgvs_sound_data.sdat"].map(|name| {
        let entry = fat[usize::from(files.iter().find(|file| file.path == name).unwrap().id)];
        (name, parse_sound_archive(region(entry.start_address, entry.size()).to_vec()).unwrap())
    }))
}

/// Against a real ROM: every file of both archives, put back where it is, gives the archive byte for byte; and any one
/// made longer or shorter leaves every other as it was.
#[test]
fn a_real_roms_archives_are_written_back_byte_for_byte() {
    let Some(archives) = real_archives() else { return };
    for (name, archive) in &archives {
        for file in 0..archive.files.len() {
            assert!(replace_file(&archive.bytes, file, archive.file(file as u32).unwrap()).unwrap() == archive.bytes, "{name} {file}");
        }
        for file in (0..archive.files.len()).step_by(7) {
            for size in [1, 40, 5000] {
                let changed = parse_sound_archive(replace_file(&archive.bytes, file, &vec![7; size]).unwrap()).unwrap();
                assert_eq!(changed.file(file as u32).unwrap(), vec![7; size]);
                assert!(changed.files.iter().all(|range| range.start % 32 == 0));
                assert!(
                    (0..archive.files.len())
                        .filter(|other| *other != file)
                        .all(|other| changed.file(other as u32).unwrap() == archive.file(other as u32).unwrap())
                );
                assert_eq!(
                    changed.sounds().len(),
                    if archive.sets.iter().flatten().any(|set| set.file as usize == file) { changed.sounds().len() } else { archive.sounds().len() }
                );
            }
        }
        for info in archive.wave_archives.iter().flatten() {
            let file = archive.file(info.file).unwrap();
            for (index, at) in offsets(&LittleEndianReader::new(file), 0x38).unwrap().into_iter().enumerate() {
                let sample = &file[at as usize..][..wave_infos(file).unwrap()[index].bytes];
                assert!(replace_sample(file, index, sample).unwrap() == file, "{name} {} {index}", info.name);
            }
        }
        assert!(archive.minigame_memory().iter().all(|(_, memory)| memory.fits()) || *name == "sound_data.sdat");
    }
}

/// Against a real ROM, named by `BIGSTAR_NSMB_ROM`: everything in both its sound archives reads and plays, and nearly
/// all of it is heard. Skipped without one.
#[test]
fn a_real_roms_sounds_all_play() {
    let Some(archives) = real_archives() else { return };
    for ((name, archive), sounds) in archives.iter().zip([502, 654]) {
        assert!(archive.sets.iter().flatten().all(|set| set.problem.is_none()));
        let ids = archive.sounds();
        let silent = ids.iter().filter(|id| {
            let mut playback = SoundPlayback::new(Arc::new(archive.song(**id).unwrap()));
            hear(&mut playback, 0.5).iter().all(|sample| *sample == 0.0)
        });
        assert!(ids.len() == sounds && silent.count() < sounds / 5, "{name}");
    }
}

/// What a sequence does, track by track, without the commands that change nothing and in one order within a tick.
fn deeds(trace: &Trace) -> Vec<(usize, u64, String)> {
    let mut state = std::collections::HashMap::new();
    let mut deeds = Vec::new();
    for traced in &trace.cues {
        let deed = match traced.cue {
            Cue::Note { velocity: 0, .. } | Cue::End => continue,
            // An instrument counts where it plays.
            Cue::Set { command: 0x81, value } => {
                state.insert((traced.track, 0x81), value);
                continue;
            }
            Cue::Set { command, value } => {
                let default = match command {
                    0xc0 | 0xc6 => 64,
                    0xc1 | 0xc2 | 0xd5 => 127,
                    0xc5 => 2,
                    0xcb => 16,
                    0xcd => 1,
                    0xd0..=0xd3 => 255,
                    0xe1 => 120,
                    0xc9 => -1,
                    _ => 0,
                };
                // The tempo is every track's.
                let key = (if command == 0xe1 { 0 } else { traced.track }, command);
                let value = if command == 0xce { i32::from(value != 0) } else { value };
                if state.insert(key, value).unwrap_or(default) == value && command != 0xc9 {
                    continue;
                }
                if command == 0xc9 {
                    state.insert((traced.track, 0xce), 1);
                }
                format!("set {command:x} {value}")
            }
            Cue::Variable { variable, value } => format!("variable {variable} {value}"),
            Cue::Note { key, velocity, length } => {
                format!("note {key} {velocity} {length} by {}", state.get(&(traced.track, 0x81)).copied().unwrap_or(0))
            }
        };
        deeds.push((if deed.starts_with("set e1") { 0 } else { traced.track }, traced.tick, deed));
    }
    deeds.sort();
    deeds
}

/// A sound out to MIDI and back in its own place, with the instruments it had.
fn there_and_back(archive: &SoundArchive, id: SoundId) -> (MidiExport, MidiSong, SoundArchive) {
    let export = archive.song(id).unwrap().midi("name");
    let song = parse_midi_song(&export.bytes).unwrap();
    let choice = MidiChoice { instruments: song.programs.iter().map(|program| program.number).collect(), looped: song.looped };
    let mut edits = SoundEdits::default();
    edits.replace_sequence(archive, id, |base| song.encode(&choice, base)).unwrap();
    (export, song, archive.edited(&edits).unwrap())
}

/// Everything of a sound comes back from MIDI: its notes, tempo, instruments, signals to the game and loop.
#[test]
fn a_real_roms_songs_come_back_from_midi() {
    let Some(archives) = real_archives() else { return };
    let (mut songs, mut effects, mut tied, mut silent) = (0, 0, 0, 0);
    for (_, archive) in &archives {
        for id in archive.sounds() {
            let before = trace(Arc::new(archive.song(id).unwrap()));
            if parse_midi_song(&archive.song(id).unwrap().midi("").bytes) == Err(MidiProblem::Empty) {
                silent += 1;
                continue;
            }
            let (_, _, edited) = there_and_back(archive, id);
            let after = trace(Arc::new(edited.song(id).unwrap()));
            let same = deeds(&before) == deeds(&after);
            let first = |trace: &Trace| trace.loops.iter().flatten().next().copied();
            if matches!(id, SoundId::Sequence(_)) {
                assert!(same && first(&before) == first(&after), "{id:?}");
                songs += 1;
            } else {
                effects += usize::from(same);
                // Notes tied across the turn of the loop overlap by a tick.
                tied += usize::from(!same);
            }
        }
    }
    assert_eq!((songs, effects, tied, silent), (85, 1020, 5, 46));
}

/// A MIDI file of `format`, with the bytes of each track.
fn smf(format: u16, division: u16, tracks: &[&[u8]]) -> Vec<u8> {
    let mut bytes = b"MThd\0\0\0\x06".to_vec();
    [format, tracks.len() as u16, division].iter().for_each(|word| bytes.extend(word.to_be_bytes()));
    for track in tracks {
        bytes.extend(b"MTrk");
        bytes.extend((track.len() as u32 + 4).to_be_bytes());
        bytes.extend([*track, &[0, 0xff, 0x2f, 0]].concat());
    }
    bytes
}

/// A MIDI file in the place of the demo archive's last song, and what that then does.
fn imported(midi: &[u8], looped: Option<(u32, u32)>) -> (MidiSong, Vec<(usize, u64, String)>, SoundArchive) {
    let archive = parse_sound_archive(demo()).unwrap();
    let song = parse_midi_song(midi).unwrap();
    let choice = MidiChoice { instruments: vec![0; song.programs.len()], looped: looped.or(song.looped) };
    let mut edits = SoundEdits::default();
    edits.replace_sequence(&archive, SoundId::Sequence(2), |base| song.encode(&choice, base)).unwrap();
    let edited = archive.edited(&edits).unwrap();
    let deeds = deeds(&trace(Arc::new(edited.song(SoundId::Sequence(2)).unwrap())));
    (song, deeds, edited)
}

fn deed(track: usize, tick: u64, deed: &str) -> (usize, u64, String) {
    (track, tick, deed.to_owned())
}

#[test]
fn a_midi_file_of_someone_elses_becomes_a_song() {
    // Format 0 at 96 to a beat: 90 beats a minute, a pedal held over two notes that overlap, a note of no length, all
    // in running status.
    let format_0 = smf(
        0,
        96,
        &[&[
            0, 0xff, 0x51, 3, 0x0a, 0x2c, 0x2b, 0, 0xc0, 0, 0, 0xb0, 64, 127, 0, 0x90, 60, 100, 48, 60, 90, 48, 60, 0, 0, 60, 0, 96, 0xb0, 64, 0, 0,
            0x90, 64, 80, 0, 64, 0,
        ]],
    );
    let (song, deeds, _) = imported(&format_0, None);
    assert_eq!((song.format, song.notes, song.most, song.looped, song.bahs), (0, 3, 2, None, 0));
    let wanted = [
        deed(0, 0, "note 60 100 96 by 0"),
        deed(0, 0, "set c1 100"),
        deed(0, 0, "set e1 90"),
        deed(0, 24, "note 60 90 72 by 0"),
        deed(0, 96, "note 64 80 1 by 0"),
    ];
    assert_eq!(deeds, wanted);

    // Format 1 at 480 to a beat: drums on the tenth channel, a signal to the enemies, a bend with its range, and a loop
    // of the second beat, which sets the volume anew.
    let conductor = [&[0x83, 0x60, 0xff, 6, 9][..], b"loopStart", &[0x83, 0x60, 0xff, 6, 7], b"loopEnd"].concat();
    let drums = [0, 0x99, 36, 127, 0x83, 0x60, 0x89, 36, 0, 0, 0xb9, 18, 1];
    let lead = [
        0, 0xb1, 101, 0, 0, 100, 0, 0, 6, 12, 0, 7, 90, 0, 0x91, 72, 64, 0x81, 0x70, 0xe1, 0, 0x60, 0x81, 0x70, 0x81, 72, 64, 0, 0x91, 74, 64, 10,
        0xb1, 7, 30, 0x83, 0x56, 0x81, 74, 0,
    ];
    let format_1 = smf(1, 480, &[&conductor, &drums, &lead]);
    let (song, deeds, _) = imported(&format_1, None);
    assert_eq!((song.format, song.notes, song.looped, song.bahs), (1, 3, Some((48, 96)), 1));
    assert!(song.programs.iter().any(|program| program.drums && program.keys.get(&36) == Some(&1)));
    let wanted = [
        deed(1, 0, "note 72 64 48 by 0"),
        deed(1, 0, "set c1 90"),
        deed(1, 0, "set c5 12"),
        deed(1, 24, "set c4 64"),
        deed(1, 48, "note 74 64 48 by 0"),
        deed(1, 49, "set c1 30"),
        deed(9, 0, "note 36 127 48 by 0"),
        deed(9, 0, "set c1 100"),
        deed(9, 48, "variable 2 1"),
    ];
    assert_eq!(deeds, wanted);
    // Coming round, the volume is back at what it was: it is set again at the start of the loop.
    let (_, deeds, archive) = imported(&format_1, Some((0, 96)));
    assert_eq!(deeds.iter().filter(|(_, _, deed)| deed == "set c1 90").count(), 1);
    let round = trace(Arc::new(archive.song(SoundId::Sequence(2)).unwrap()));
    assert_eq!((round.loops[1], round.end), (Some((0, 96)), 96));

    // Twenty square waves at once are fourteen more than the DS has channels for.
    let chord: Vec<u8> = (40..60).flat_map(|key| [0, 0x90, key, 100]).chain([48]).chain((40..60).flat_map(|key| [0x80, key, 0, 0])).collect();
    let (song, _, archive) = imported(&smf(0, 48, &[&chord[..chord.len() - 1]]), None);
    assert_eq!((song.most, SoundPlayback::new(Arc::new(archive.song(SoundId::Sequence(2)).unwrap())).timeline().crowded), (20, 14));

    // A second port has sixteen channels more, and there are but sixteen tracks.
    let port = |port: u8| -> Vec<u8> {
        let notes = (0..10).flat_map(|channel| [0, 0x90 | channel, 60, 100]);
        [0, 0xff, 0x21, 1, port].into_iter().chain(notes).collect()
    };
    let (song, deeds, _) = imported(&smf(1, 48, &[&port(0), &port(1)]), None);
    assert_eq!((song.notes, song.channels_left_out), (20, 4));
    assert_eq!(deeds.iter().filter(|(_, _, deed)| deed.starts_with("note")).count(), 16);
}

#[test]
fn a_song_goes_out_as_midi_and_comes_back() {
    let archive = parse_sound_archive(demo()).unwrap();
    for id in archive.sounds() {
        let before = trace(Arc::new(archive.song(id).unwrap()));
        let (_, _, edited) = there_and_back(&archive, id);
        let after = trace(Arc::new(edited.song(id).unwrap()));
        assert_eq!((deeds(&before), before.loops[0]), (deeds(&after), after.loops[0]), "{id:?}");
        for other in archive.sounds().into_iter().filter(|other| *other != id) {
            let of = |archive: &SoundArchive| deeds(&trace(Arc::new(archive.song(other).unwrap())));
            assert_eq!(of(&archive), of(&edited), "{other:?} after {id:?}");
        }
    }
}

#[test]
fn a_file_that_is_no_usable_midi_says_so() {
    assert_eq!(parse_midi_song(b"RIFF"), Err(MidiProblem::NotMidi));
    let good = smf(1, 480, &[&[0, 0x90, 60, 100, 0x83, 0x60, 60, 0]]);
    let mut separate = good.clone();
    separate[9] = 2;
    assert_eq!(parse_midi_song(&separate), Err(MidiProblem::Separate));
    assert_eq!(parse_midi_song(&good[..good.len() - 6]), Err(MidiProblem::Damaged));
    assert_eq!(parse_midi_song(&smf(0, 480, &[&[0, 60, 100]])), Err(MidiProblem::Damaged));
    assert_eq!(parse_midi_song(&smf(0, 480, &[&[]])), Err(MidiProblem::Empty));
    let far: Vec<u8> = (0..200).flat_map(|_| [0xff, 0xff, 0xff, 0x7f, 0x90, 60, 100]).collect();
    assert_eq!(parse_midi_song(&smf(0, 1, &[&far])), Err(MidiProblem::TooLong));
    // Whatever is wrong with one, it is refused or played, and nothing worse.
    let archive = parse_sound_archive(demo()).unwrap();
    let export = archive.song(SoundId::Sequence(0)).unwrap().midi("name").bytes;
    for at in 0..export.len() {
        for value in [0, 0x7f, 0x80, 0xff] {
            let mut broken = export.clone();
            broken[at] = value;
            if let Ok(song) = parse_midi_song(&broken) {
                let _ = song.encode(&MidiChoice { instruments: Vec::new(), looped: Some((5, 3)) }, 0);
                let _ = song.encode(&MidiChoice { instruments: Vec::new(), looped: song.looped }, 0);
            }
        }
        let _ = parse_midi_song(&export[..at]);
    }
}

fn edit(archive: &SoundArchive, id: SoundId, edits: &[SequenceEdit]) -> bigstar_core::Result<SoundArchive> {
    let mut made = SoundEdits::default();
    made.edit_sequence(archive, id, archive.song(id)?, edits)?;
    archive.edited(&made)
}

/// What is heard, without the commands that play it, which an edit moves.
type Heard = (Vec<[u32; 5]>, Vec<[u32; 2]>, Vec<(usize, u64, String)>);
fn heard(archive: &SoundArchive, id: SoundId) -> Heard {
    let song = archive.song(id).unwrap();
    let mut others = deeds(&trace(Arc::new(song.clone())));
    others.retain(|(_, _, deed)| !deed.starts_with("note") && !deed.starts_with("variable 2"));
    let view = song.notes();
    let mut notes: Vec<[u32; 5]> =
        view.notes.iter().map(|note| [note.track as u32, note.start, note.key.into(), note.velocity.into(), note.length]).collect();
    let mut bahs: Vec<[u32; 2]> = view.bahs.iter().map(|bah| [bah.track as u32, bah.tick]).collect();
    notes.sort_unstable();
    bahs.sort_unstable();
    (notes, bahs, others)
}

/// Edits to notes all over a sound do what they say and nothing else, whatever its loops, calls and jumps.
fn edits_do_only_what_they_say(archive: &SoundArchive, id: SoundId, tally: &mut [usize; 3]) {
    let view = archive.song(id).unwrap().notes();
    let was = heard(archive, id);
    // A note as long as its sample is waited for until the track is quiet, so a longer one before it holds it up.
    let longer = if view.notes.iter().any(|note| note.fixed) { 0 } else { 200 };
    let free: Vec<_> = view.notes.iter().filter(|note| !note.fixed && note.velocity > 0).collect();
    let plain = |note: &SequenceNote| [note.track as u32, note.start, note.key.into(), note.velocity.into(), note.length];
    for note in free.iter().step_by(free.len().div_ceil(6).max(1)) {
        let command = note.command;
        let same: Vec<_> = view.notes.iter().filter(|other| other.command == command).collect();
        // Higher or lower, louder and longer, wherever its passage is played.
        let keys = if same.iter().any(|note| note.key == 127) { -1 } else { 1 };
        let change = SequenceEdit::Change { command, keys, velocity: 99, length: note.length + longer };
        match edit(archive, id, &[change]) {
            Ok(edited) => {
                let mut wanted = was.clone();
                for note in &same {
                    let at = wanted.0.iter().position(|other| *other == plain(note)).unwrap();
                    wanted.0[at] = [note.track as u32, note.start, (i32::from(note.key) + keys) as u32, 99, note.length + longer];
                }
                wanted.0.sort_unstable();
                let mut got = heard(&edited, id);
                // A track's end cuts what is longer, and so does the command that ties.
                for (got, wanted) in got.0.iter_mut().zip(&wanted.0) {
                    if got[4] < wanted[4] && got[4] >= wanted[4] - longer {
                        got[4] = wanted[4];
                    }
                }
                assert!(got == wanted, "{id:?} {note:?}");
                tally[0] += 1;
            }
            Err(error) => {
                assert_eq!(error.message, "this passage is played in more than one way, so it cannot be edited", "{id:?} {note:?}");
                tally[2] += 1;
            }
        }
        // Moved seven ticks on, and a bah point there.
        let start = note.start + 7;
        let edits = [
            SequenceEdit::Remove { command },
            SequenceEdit::Add { track: note.track, start, length: note.length, key: note.key, velocity: note.velocity },
            SequenceEdit::AddBah { track: note.track, tick: start },
        ];
        if same.len() == 1
            && start < view.end
            && let Ok(edited) = edit(archive, id, &edits)
        {
            let got = heard(&edited, id);
            let moved = got.0.iter().filter(|other| !was.0.contains(other)).count();
            assert!(got.0.iter().any(|other| other[..2] == [note.track as u32, start]), "{id:?} {note:?}");
            assert!(got.1.contains(&[note.track as u32, start]) && got.2 == was.2, "{id:?} {note:?}");
            // Where the place is one that is played again and again, so is what was put there.
            assert!(moved >= 1 && got.0.len() == was.0.len() - 1 + got.1.len() - was.1.len(), "{id:?} {note:?}");
            tally[1] += 1;
        }
    }
}

#[test]
fn a_note_is_edited_in_the_commands_there_are() {
    let archive = parse_sound_archive(demo()).unwrap();
    let mut tally = [0; 3];
    archive.sounds().into_iter().for_each(|id| edits_do_only_what_they_say(&archive, id, &mut tally));
    assert!(tally[0] > 0 && tally[1] > 0);
}

/// Each track's instruments are changed for another: its notes play that, with those of the tracks it is said to share
/// with, and all else stays. The answer is how many could be, how many of them share, and how many could not.
fn instruments_change_alone(archive: &SoundArchive, id: SoundId, tally: &mut [usize; 3]) {
    type Voices = Vec<(usize, u32, std::collections::BTreeMap<u8, usize>)>;
    let voices = |view: &SequenceNotes| -> Voices { view.instruments.iter().map(|one| (one.track, one.number, one.keys.clone())).collect() };
    let was = archive.song(id).unwrap().notes();
    for instrument in was.instruments.iter().filter(|instrument| !instrument.fixed) {
        let (track, from) = (instrument.track, instrument.number);
        // One of two bytes, which moves what comes after.
        let to = 200 + was.instruments.iter().map(|other| other.number).max().unwrap();
        let Ok(edited) = edit(archive, id, &[SequenceEdit::Instrument { track, from, to }]) else {
            tally[2] += 1;
            continue;
        };
        tally[0] += 1;
        tally[1] += usize::from(!instrument.shared.is_empty());
        let got = edited.song(id).unwrap().notes();
        for (was, got) in voices(&was).iter().zip(voices(&got)).filter(|(was, _)| was.0 != track && !instrument.shared.contains(&was.0)) {
            assert_eq!((was.0, was.1), (got.0, got.1), "{id:?} {track} {from}");
        }
        assert!(got.instruments.iter().all(|other| (other.track, other.number) != (track, from)), "{id:?} {track} {from}");
        // How long a sample is decides when the rest comes, where a note lasts as long as that.
        if was.notes.iter().all(|note| !note.fixed) {
            let plain = |view: &SequenceNotes| view.notes.iter().map(|note| (note.track, note.start, note.length, note.key)).collect::<Vec<_>>();
            assert!(plain(&got) == plain(&was) && got.bahs.len() == was.bahs.len(), "{id:?} {track} {from}");
            let mut wanted = voices(&was);
            wanted.iter_mut().filter(|other| (other.0, other.1) == (track, from)).for_each(|other| other.1 = to);
            if instrument.shared.is_empty() {
                assert!(voices(&got) == wanted, "{id:?} {track} {from}");
            }
        }
    }
}

#[test]
fn a_track_takes_another_instrument() {
    let archive = parse_sound_archive(demo()).unwrap();
    let mut tally = [0; 3];
    archive.sounds().into_iter().for_each(|id| instruments_change_alone(&archive, id, &mut tally));
    assert!(tally[0] > 0 && tally[2] == 0, "{tally:?}");
}

#[test]
fn a_real_roms_tracks_take_other_instruments() {
    let Some(archives) = real_archives() else { return };
    let tallies = std::thread::scope(|scope| {
        let hands: Vec<_> = archives
            .iter()
            .flat_map(|(_, archive)| (0..8).map(move |part| (archive, part)))
            .map(|(archive, part)| {
                scope.spawn(move || {
                    let mut tally = [0; 3];
                    let ids = archive.sounds().into_iter().skip(part).step_by(8);
                    ids.for_each(|id| instruments_change_alone(archive, id, &mut tally));
                    tally
                })
            })
            .collect();
        hands.into_iter().map(|hand| hand.join().unwrap()).fold([0; 3], |all, part| [all[0] + part[0], all[1] + part[1], all[2] + part[2]])
    });
    // The two left play a passage with the instrument they started on and with another.
    assert_eq!(tallies, [2109, 335, 2]);
}

/// The other sounds of a set stay as they were, but for those said to share the notes.
fn the_rest_of_its_set_stays(archive: &SoundArchive, id: SoundId) {
    let SoundId::Effect { set, index } = id else { return };
    let view = archive.song(id).unwrap().notes();
    let Some(note) = view.notes.iter().find(|note| !note.fixed && note.key < 127) else { return };
    let change = SequenceEdit::Change { command: note.command, keys: 1, velocity: note.velocity, length: note.length };
    let edited = edit(archive, id, &[change]).unwrap();
    let shared = archive.notes_shared_with(id);
    for (other, effect) in archive.sets[set].as_ref().unwrap().effects.iter().enumerate() {
        let Some(effect) = effect.as_ref().filter(|effect| other != index && !shared.contains(&effect.name)) else { continue };
        let other = SoundId::Effect { set, index: other };
        assert!(heard(&edited, other) == heard(archive, other), "{id:?} {}", effect.name);
    }
}

#[test]
fn a_song_written_out_plays_the_same_and_each_note_once() {
    let archive = parse_sound_archive(demo()).unwrap();
    for id in archive.sounds() {
        let mut edits = SoundEdits::default();
        if archive.song(id).unwrap().notes().notes.is_empty() || edits.write_out(&archive, id, &archive).is_err() {
            continue;
        }
        let out = archive.edited(&edits).unwrap();
        assert_eq!((heard(&out, id).0, heard(&out, id).1), (heard(&archive, id).0, heard(&archive, id).1), "{id:?}");
        let mut commands = std::collections::BTreeSet::new();
        assert!(out.song(id).unwrap().notes().notes.iter().all(|note| !note.fixed && commands.insert(note.command)), "{id:?}");
    }
}

#[test]
fn a_real_roms_notes_are_edited_in_the_commands_there_are() {
    let Some(archives) = real_archives() else { return };
    let tally = std::thread::scope(|scope| {
        let mut hands = Vec::new();
        for (_, archive) in &archives {
            let ids = archive.sounds();
            for part in 0..8 {
                let ids: Vec<_> = ids.iter().copied().skip(part).step_by(8).collect();
                hands.push(scope.spawn(move || {
                    let mut tally = [0; 3];
                    for id in ids {
                        let song = archive.song(id).unwrap();
                        // Nothing changed is nothing written.
                        assert!(song.clone().with_edits(&[], &[song.start]).unwrap().0 == song.data, "{id:?}");
                        assert!(edit(archive, id, &[]).unwrap().bytes == archive.bytes, "{id:?}");
                        edits_do_only_what_they_say(archive, id, &mut tally);
                        if matches!(id, SoundId::Effect { index, .. } if index % 5 == 0) {
                            the_rest_of_its_set_stays(archive, id);
                        }
                    }
                    tally
                }));
            }
        }
        hands.into_iter().map(|hand| hand.join().unwrap()).fold([0; 3], |all, part| [all[0] + part[0], all[1] + part[1], all[2] + part[2]])
    });
    assert_eq!(tally, [1846, 1171, 0]);
}
