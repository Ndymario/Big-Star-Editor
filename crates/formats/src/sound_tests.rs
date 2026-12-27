//! The sound archive's reader and its player, against an archive made here from nothing of the game's.

use std::sync::Arc;

use super::*;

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

/// Against a real ROM, named by `BIGSTAR_NSMB_ROM`: everything in both its sound archives reads and plays, and nearly
/// all of it is heard. Skipped without one.
#[test]
fn a_real_roms_sounds_all_play() {
    let Some(path) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let rom = std::fs::read(path).unwrap();
    let header = bigstar_nds::parse_rom_header(&rom).unwrap();
    let region = |offset: u32, size: u32| &rom[offset as usize..(offset + size) as usize];
    let fat = bigstar_nds::parse_fat(region(header.fat.rom_offset, header.fat.size)).unwrap();
    let files = bigstar_nds::parse_fnt(region(header.fnt.rom_offset, header.fnt.size)).unwrap();
    for (name, sounds) in [("sound_data.sdat", 502), ("mgvs_sound_data.sdat", 654)] {
        let entry = fat[usize::from(files.iter().find(|file| file.path == name).unwrap().id)];
        let archive = parse_sound_archive(region(entry.start_address, entry.size()).to_vec()).unwrap();
        assert!(archive.sets.iter().flatten().all(|set| set.problem.is_none()));
        let ids = archive.sounds();
        let silent = ids.iter().filter(|id| {
            let mut playback = SoundPlayback::new(Arc::new(archive.song(**id).unwrap()));
            hear(&mut playback, 0.5).iter().all(|sample| *sample == 0.0)
        });
        assert!(ids.len() == sounds && silent.count() < sounds / 5, "{name}");
    }
}
