# License considerations

This repository is currently GPL-3.0 because the root `LICENSE` is GPL version 3. New code in this milestone is written from scratch for this repository.

## Old NSMB Editor

The current NSMB Editor repository contains GPL-3.0-or-later notices, and this repository is GPL-3.0, so the licensing is compatible in both directions.

Three things are taken from it. The `data/actors/*.lua` catalog is adapted from its `stageobjsettings.xml` metadata and the zero-settings behavior of `NSMBStageObj.GetGrabBounds()`. Individual actors' drawing is ported from `NSMBStageObj.cs`, one case at a time, with the upstream case named in each file's header comment. `data/actors/images` is a verbatim copy of `NSMBe5/Resources/Sprite Images` plus `sprite_invalid.png`, `tileoverrides.png` and `Icons/arrow_down.png`.

Copying those stills reverses an earlier decision to exclude them. Most NSMB actors are 3D models that neither editor renders as geometry, so the stills are the only way to draw them at all; they are NSMBe's own artwork under the same license, not Nintendo ROM data. No ROM data is vendored here.

## Interface font, icons and controls

`crates/ui-egui/assets/fonts/NotoSans-Regular.ttf` is Noto Sans, under the SIL Open Font License 1.1; its text is beside it as `OFL.txt`. The icons in `crates/ui-egui/src/icons.rs` are the SVG path data of Heroicons and Feather, both MIT.

The theme, the control set and the motion helpers (`theme.rs`, `controls.rs`, `dialogs.rs`, `motion.rs`, `icons.rs`) are adapted from the Rust frontend of Benkie, by the same author, who licenses that code here under this repository's GPL-3.0.

## NCPatcher

NCPatcher is an external C++ tool. M0 does not vendor it. The integration is a narrow external-process boundary that expects a user-installed `ncpatcher` executable and a project-local `ncpatcher.json`.

## NSMB Code Reference and Code Template

These repositories are references for symbols and workflows. They can involve SDK/toolchain assumptions and generated project files. Do not copy Nintendo SDK headers, Nitro SDK contents, or copyrighted game data. If future work copies template text or code, verify the license first and document attribution.

## NSMB DS decompilation

The world map editor's understanding of the game's world map tables (`crates/formats/src/worldmap.rs`: which fields a node, an exit, a path and a marker have, and what their bits do) was worked out by reading the `tylzars/nsmbds` decompilation. That repository has no license, so nothing is copied from it: no source, no names, no data. The tables themselves are read from the user's own ROM. The same holds for how the editor plays what the game moves on a map by itself (which files move which model, at what pace, and where the two roaming enemies go): facts read there, in the editor's own code.

## apicula

`third_party/apicula` is part of [apicula](https://github.com/scurest/apicula) by scurest, at commit `075ba9a4d5aab3639298c7cb79018b70313500c8`, under the 0BSD license (its text is beside it as `LICENSE`), which allows use, copying and changes for any purpose and is compatible with GPL-3.0 distribution. It reads the Nitro model, texture and animation files (NSBMD, NSBTX, NSBCA), which the world map editor draws a world's own model and path curves from. It is vendored rather than depended on because upstream is a program with a windowing and OpenGL stack, not a library, and is not published as one; only its readers are kept, and they build for the web. `third_party/apicula/README.md` lists what was taken, the few changes, and how to update it. It is used only through `crates/formats/src/nsbmd.rs`.

The writer for a world's `move` file (`crates/formats/src/nsbca.rs`) is Big Star Editor's own code. Its layout was worked out from the game's own files and from what apicula's reader says of the format; it uses no SDK tool, and an untouched file is written back byte for byte, which a test checks against the user's ROM. The scripts Blender runs (`crates/ui-egui/blender/`) are ours too and use only Blender's Python interface; Blender itself is not shipped or linked, only started as a program the user installed.

## Goombatlas

[Goombatlas](https://github.com/RicBent/Goombatlas) by RicBent is the older world map tool for the game, under the GNU GPL version 3. The world map editor reads maps that were made with it out of a ROM. Its source was read to learn the form of what it exports (which lists it writes, how each ends, and which words of the game's table it replaces); none of its code is used, and the reader is Big Star Editor's own.

## Nintendo ROM data and SDK content

No Nintendo ROM, SDK, Nitro SDK, extracted assets, or game data may be committed. Tests must use synthetic fixtures only.

## Future dependencies

Before adding third-party code under `third_party/`, document the license, source URL, version/commit, why vendoring is necessary, update policy, and compatibility with GPL-3.0 distribution.
