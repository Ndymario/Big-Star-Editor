# License considerations

This repository is currently GPL-3.0 because the root `LICENSE` is GPL version 3. New code in this milestone is written from scratch for this repository.

## Old NSMB Editor

The current NSMB Editor repository contains GPL-3.0-or-later notices, and this repository is GPL-3.0, so the licensing is compatible in both directions.

Three things are taken from it. The `data/actors/*.lua` catalog is adapted from its `stageobjsettings.xml` metadata and the zero-settings behavior of `NSMBStageObj.GetGrabBounds()`. Individual actors' drawing is ported from `NSMBStageObj.cs`, one case at a time, with the upstream case named in each file's header comment. `data/actors/images` is a verbatim copy of `NSMBe5/Resources/Sprite Images` plus `sprite_invalid.png`, `tileoverrides.png` and `Icons/arrow_down.png`.

Copying those stills reverses an earlier decision to exclude them. Most NSMB actors are 3D models that neither editor renders as geometry, so the stills are the only way to draw them at all; they are NSMBe's own artwork under the same license, not Nintendo ROM data. No ROM data is vendored here.

## Interface font, icons and controls

`crates/ui-egui/assets/fonts/NotoSans-Regular.ttf` is Noto Sans, under the SIL Open Font License 1.1; its text is beside it as `OFL.txt`. The icons in `crates/ui-egui/src/icons.rs` are the SVG path data of Heroicons and Feather, both MIT.

The theme, the control set and the motion helpers (`theme.rs`, `controls.rs`, `dialogs.rs`, `motion.rs`, `icons.rs`) are adapted from the Rust frontend of Benkie, by the same author, who licenses that code here under this repository's GPL-3.0.

## Sound archives and their playback

`crates/formats/src/sound_archive.rs` and `crates/formats/src/synth.rs` read the game's sound archives (SDAT) and play what is in them. They are written in Rust for this repository, adapted from these:

| Source | Commit | License | What comes from it |
|--------|--------|---------|--------------------|
| [Nitro Studio 2](https://github.com/Gota7/NitroStudio2), by Gota7 | `e9feb3e4f0271db802f2cdcc15308cb90d70b6c2` | none given | The layouts of SDAT, SSEQ, SSAR, SBNK, SWAR and STRM, from its `docs/specs` |
| [GotaSequenceLib](https://github.com/Gota7/GotaSequenceLib), by Gota7 | `ddd287b7b272ff7974028aca0213408f128aac1e` | GPL-3.0 | The sequencer's commands and the channels |
| [Nitro Studio 2](https://github.com/Gota7/NitroStudio2) and GotaSequenceLib, as above | as above | as above | Which MIDI controller stands for which command, the commands' names in text markers, and the loop markers `[` and `]`, in `crates/formats/src/sequence_midi.rs` |
| [VGMusicStudio](https://github.com/Kermalis/VGMusicStudio), by Kermalis | `d14a38e264eeb1392289eeb2bd5b450c92877949` | LGPL-3.0 | The player, tracks, channels and mixer that GotaSequenceLib itself comes from, and the ADPCM decoder |

Nitro Studio 2 has no license file. Its use here rests on Gota7's permission to use it for research and as a base for Big Star's own implementation, as reported by Nolan (Ndymario), this repository's owner. Nothing is taken from the libraries Nitro Studio 2 bundles as binaries.

The hardware's own behaviour (the mixer's rate, timers, channel volume and ADPCM) is as [GBATEK](https://problemkaputt.de/gbatek.htm) describes it. The archive writer (`sound_edit.rs`), the MIDI file reader and writer (`midi.rs`), the WAV reader, resampler and ADPCM encoder (`wav.rs`) and the count of the game's sound memory (`sound_memory.rs`) are this repository's own; the sizes and the loading order in the last were found by reading a decompilation of the game, from which no code is copied. No sound, sequence, bank or sample of the game's is in this repository: `crates/ui-egui/assets/demo/demo.sdat` is made by a test in `crates/formats/src/sound_tests.rs` from tones computed there.

The desktop app reaches the speakers through [cpal](https://github.com/RustAudio/cpal), under Apache-2.0.

## NCPatcher

NCPatcher is an external C++ tool. M0 does not vendor it. The integration is a narrow external-process boundary that expects a user-installed `ncpatcher` executable and a project-local `ncpatcher.json`.

## NSMB Code Reference and Code Template

These repositories are references for symbols and workflows. They can involve SDK/toolchain assumptions and generated project files. Do not copy Nintendo SDK headers, Nitro SDK contents, or copyrighted game data. If future work copies template text or code, verify the license first and document attribution.

## Nintendo ROM data and SDK content

No Nintendo ROM, SDK, Nitro SDK, extracted assets, or game data may be committed. Tests must use synthetic fixtures only.

## Future dependencies

Before adding third-party code under `third_party/`, document the license, source URL, version/commit, why vendoring is necessary, update policy, and compatibility with GPL-3.0 distribution.
