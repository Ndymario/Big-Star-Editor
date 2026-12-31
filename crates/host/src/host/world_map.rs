//! The world maps, which are data in a code overlay rather than a file.
//!
//! A ROM edited directly gets the overlay rewritten, as any of its files would be. An NCPatcher project never writes
//! into a ROM, so there the maps are saved the way a project changes code: as a source file of `ncp_over` patches in a
//! module, one for each run of bytes that differs from the clean ROM's overlay, which the next build applies. The maps
//! are read back as the clean ROM's with that file laid over them, so an edit shows before the build that applies it.
//!
//! Those patches change the game's tables where they are, so no list can change length. A project that turns on the
//! world map module gets the tables written anew instead, as data of the module's own that the build places, with the
//! game's table of worlds pointed at them: the same file, in the module, and the only one that patches the maps.
//!
//! The save file has 25 node flags and 30 path flags a world, and the game is compiled around those two numbers. The
//! module's save patch, a second source file that is there or not, changes the game's code so that a world holds
//! more: see the head of that file. It is written for the USA game, and added only where every word it replaces is
//! the USA game's and no source of the project hooks the same place.
//!
//! A ROM may carry maps made with Goombatlas, the older world map tool: it exports each world as source code that
//! is compiled into a block the ARM9 binary loads after the overlays, and points the table of worlds at it. Such
//! maps are read from both, for looking at only: see [`Patched`].

use bigstar_formats::{
    WORLD_MAP_MAX_NODES, WORLD_MAP_MAX_PATHS, WORLD_MAP_OVERLAY, WorldMaps, grow_world_maps, parse_world_maps, parse_world_maps_around,
    world_map_fault, world_map_files, world_map_lists, world_map_songs, world_map_table, world_maps_run_over, write_world_maps,
};
use bigstar_project::overlay_address;

use std::collections::HashMap;

use super::*;

/// The patch file, in a source directory of a module. Only this editor writes it.
const PATCH_FILE: &str = "bigstar_world_maps.s";
const PATCH_HEADER: &str = "// Written by Big Star Editor: the world maps, as changes to overlay 8 of the clean ROM.\n// Edit the maps in the editor; it rewrites this file whole.\n";

/// The module that holds the maps' tables once they are written anew: only this editor writes it.
const MODULE_KEY: &str = "bigstar-world-maps";
const MODULE_FILE: &str = "id: BigStarWorldMaps
name: World Maps
description: The world maps' tables, written by Big Star Editor so that they can grow. Edit the maps in the editor.

targets:
  - arm9:
      sources: \"source9/*\"
";
/// The save patch, a file of the module beside the maps'. Experimental.
const SAVE_FILE: &str = "bigstar_world_map_save.s";
const SAVE_PATCH: &str = include_str!("world_map_save_usa.s");

/// What the new tables are called in the patch file. Words that point into them are written by this name, for the
/// build to place.
const TABLES: &str = "bigstar_world_maps";

/// The patches of a file this editor wrote: where each run of bytes goes. New tables, which the build places, count as
/// starting at `tables`.
fn parse_patches(text: &str, tables: u32) -> Result<Vec<(u32, Vec<u8>)>> {
    let bad = || Error::new(ErrorCode::ParseError, format!("{PATCH_FILE} is not as Big Star Editor wrote it"));
    let hex = |text: &str| u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).map_err(|_| bad());
    let mut patches: Vec<(u32, Vec<u8>)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(arguments) = line.strip_prefix("ncp_over(") {
            let address = arguments.split(',').next().ok_or_else(bad)?;
            patches.push((hex(address)?, Vec::new()));
        } else if line.strip_suffix(':') == Some(TABLES) {
            patches.push((tables, Vec::new()));
        } else if let Some(offset) = line.strip_prefix(".word").and_then(|word| word.trim().strip_prefix(TABLES)) {
            let pointer = tables + hex(offset.trim().trim_start_matches('+'))?;
            patches.last_mut().ok_or_else(bad)?.1.extend(pointer.to_le_bytes());
        } else if let Some(bytes) = line.strip_prefix(".byte") {
            let run = &mut patches.last_mut().ok_or_else(bad)?.1;
            for byte in bytes.split(',') {
                run.push(u8::try_from(hex(byte)?).map_err(|_| bad())?);
            }
        }
    }
    Ok(patches)
}

/// The words of `image` from `start` to `end` as assembly. A word listed in `pointers` points into the new tables,
/// which begin at `tables` in the image, and is written by their name.
fn write_words(text: &mut String, image: &[u8], start: usize, end: usize, pointers: &[usize], tables: usize, ram_address: u32) {
    let mut row: Vec<String> = Vec::new();
    let flush = |text: &mut String, row: &mut Vec<String>| {
        if !row.is_empty() {
            text.push_str(&format!("\t.byte {}\n", row.join(", ")));
            row.clear();
        }
    };
    for (at, word) in (start..end).step_by(4).zip(image.get(start..end).unwrap_or_default().chunks(4)) {
        if pointers.binary_search(&at).is_ok() {
            flush(text, &mut row);
            let pointer = u32::from_le_bytes(word.try_into().unwrap_or_default());
            text.push_str(&format!("\t.word {TABLES} + 0x{:X}\n", pointer.wrapping_sub(ram_address + tables as u32)));
            continue;
        }
        row.extend(word.iter().map(|byte| format!("0x{byte:02X}")));
        if row.len() >= 16 {
            flush(text, &mut row);
        }
    }
    flush(text, &mut row);
}

/// A source file that turns `clean` into `edited`, or `None` when they are the same. Patches are whole words at word
/// addresses: NCPatcher reads an odd address as one of THUMB code and patches the byte before it. What `edited` has
/// after `clean` is new tables, written as data of the file's own; `pointers` lists the words that point into them.
fn write_patches(clean: &[u8], edited: &[u8], ram_address: u32, pointers: &[usize]) -> Option<String> {
    let mut text = String::from(PATCH_HEADER);
    let tables = clean.len().next_multiple_of(4);
    if edited.len() > tables {
        text.push_str(&format!("\n\t.section .rodata\n\t.balign 4\n\t.global {TABLES}\n{TABLES}:\n"));
        write_words(&mut text, edited, tables, edited.len(), pointers, tables, ram_address);
        text.push_str("\t.text\n");
    }
    let differs = |word: &usize| clean.get(*word..word + 4) != edited.get(*word..word + 4);
    let mut words = (0..clean.len()).step_by(4).peekable();
    while let Some(start) = words.find(differs) {
        let mut end = start + 4;
        while words.next_if(differs).is_some() {
            end += 4;
        }
        text.push_str(&format!("\nncp_over(0x{:08X}, {WORLD_MAP_OVERLAY})\n", ram_address + start as u32));
        write_words(&mut text, edited, start, end.min(clean.len()), pointers, tables, ram_address);
        text.push_str("ncp_endover()\n");
    }
    (text.len() > PATCH_HEADER.len()).then_some(text)
}

/// Every place a source text hooks or overwrites, as NCPatcher's marks name them: the address and, in an overlay, its
/// number.
fn hooked(text: &str) -> Vec<(u32, Option<u32>)> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices("ncp_") {
        let rest = text.get(at..).unwrap_or_default();
        let Some((open, close)) = rest.find('(').zip(rest.find(')')) else { continue };
        if open > 16 || close < open {
            continue;
        }
        let number = |text: &str| {
            let text = text.trim();
            let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
            hex.map_or_else(|| text.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok())
        };
        let mut arguments = rest.get(open + 1..close).unwrap_or_default().split(',');
        // An address of the game: anything else in the brackets is not a place.
        if let Some(address) = arguments.next().and_then(number).filter(|address| *address >= 0x0100_0000) {
            found.push((address, arguments.next().and_then(number)));
        }
    }
    found
}

/// A source text without its `//` and `/* */` comments: what is commented out is not built.
fn uncommented(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("//").into_iter().chain(rest.find("/*")).min() {
        let (before, comment) = rest.split_at(at);
        kept.push_str(before);
        rest = match comment.strip_prefix("/*") {
            Some(block) => block.find("*/").map_or("", |end| block.get(end + 2..).unwrap_or_default()),
            None => comment.find('\n').map_or("", |end| comment.get(end..).unwrap_or_default()),
        };
        // A comment parts what is on either side of it.
        kept.push(' ');
    }
    kept.push_str(rest);
    kept
}

/// Whether a source text changes the game's table of worlds, at `table` in the world map overlay, by a mark that is
/// not commented out.
#[cfg(test)]
fn overrides_table(text: &str, table: &std::ops::Range<u32>) -> bool {
    !patched_in(text, std::slice::from_ref(table)).is_empty()
}

/// The addresses in `places` that a source text patches, in the world map overlay or with no overlay named.
fn patched_in(text: &str, places: &[std::ops::Range<u32>]) -> Vec<u32> {
    let marks = hooked(&uncommented(text)).into_iter();
    let ours = marks
        .filter(|(address, overlay)| places.iter().any(|place| place.contains(address)) && overlay.is_none_or(|number| number == WORLD_MAP_OVERLAY));
    ours.map(|(address, _)| address).collect()
}

/// What to say of a ROM whose table of worlds was made longer than eight, if `overlay` is one's.
fn run_over_note(overlay: &[u8], ram_address: u32) -> Option<String> {
    let worlds = world_maps_run_over(overlay, ram_address);
    let names = worlds.iter().map(|world| format!("World {world}")).collect::<Vec<_>>().join(", ");
    (!worlds.is_empty()).then(|| {
        format!(
            "{names} may be damaged: this ROM's table of worlds was made longer than the game's eight by a code patch, and what was added lies over the start of those lists in overlay {WORLD_MAP_OVERLAY}. Check the nodes, paths and places of {names} before trusting them."
        )
    })
}

/// The source files under `directory`, a module's, however deep.
fn source_files(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            source_files(&path, found);
        } else if path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| SOURCE_EXTENSIONS.contains(&extension)) {
            found.push(path);
        }
    }
}
const SOURCE_EXTENSIONS: [&str; 9] = ["c", "cc", "cpp", "cxx", "h", "hpp", "inc", "s", "S"];

/// The project's own sources that patch any of `places`, with the addresses each patches there. Those that change
/// the table of worlds are what a project whose maps were made with Goombatlas has: every source in an enabled module but the files this editor writes and those of a component that is
/// off. A module's own targets take sources by pattern, so every source in it is looked at: one the build leaves
/// out is named too, which errs on the side of not writing over a person's maps.
fn overriding_sources(open: &OpenProject, places: &[std::ops::Range<u32>]) -> Vec<(PathBuf, Vec<u32>)> {
    let Some((graph, _)) = open.patcher.as_ref() else { return Vec::new() };
    let mut found = Vec::new();
    for module in graph.modules.iter().filter(|module| module.enabled) {
        // What a component that is off names, as far as its pattern is plain.
        let off: Vec<PathBuf> = module
            .components
            .iter()
            .filter(|component| !component.enabled)
            .flat_map(|component| &component.sources)
            .map(|source| module.dir.join(source.to_string_lossy().split('*').next().unwrap_or_default()))
            .collect();
        let mut sources = Vec::new();
        source_files(&module.dir, &mut sources);
        let ours = |file: &PathBuf| file.file_name().is_some_and(|name| name == PATCH_FILE || name == SAVE_FILE);
        found.extend(
            sources
                .into_iter()
                .filter(|file| !ours(file) && !off.iter().any(|left| file.starts_with(left)))
                // A source that is not text overrides nothing.
                .map(|file| {
                    let patched = patched_in(&String::from_utf8(read_file(&file).unwrap_or_default()).unwrap_or_default(), places);
                    (file, patched)
                })
                .filter(|(_, patched)| !patched.is_empty()),
        );
    }
    found.sort();
    found.dedup();
    found
}

/// The ARM9 program as the game runs it, each part by where it is loaded: the parts its startup code moves, then the
/// rest, decompressed.
fn arm9_parts(rom: &mut RomReader) -> Result<Vec<(u32, Vec<u8>)>> {
    let bad = || Error::new(ErrorCode::ParseError, "the ROM's ARM9 program is not laid out as the SDK's");
    let base = rom.header().arm9.ram_address;
    let mut data = rom.read_arm9()?;
    let word = |data: &[u8], at: usize| data.get(at..at + 4).and_then(|bytes| bytes.try_into().ok()).map(u32::from_le_bytes);
    // The SDK's list of the program's parts ends in two words that are always the same.
    let marks = (0..data.len()).step_by(4).find(|at| word(&data, *at) == Some(0xDEC0_0621) && word(&data, at + 4) == Some(0x2106_C0DE));
    let list = marks.and_then(|at| at.checked_sub(0x1C)).ok_or_else(bad)?;
    let field = |index: usize| word(&data, list + index * 4).unwrap_or(0);
    let (first, last, moved, packed) = (field(0), field(1), field(2), field(5));
    if packed != 0 {
        let end = packed.checked_sub(base).ok_or_else(bad)? as usize;
        data = decompress_blz_overlay(data.get(..end).ok_or_else(bad)?)?;
    }
    let offset = |address: u32| address.checked_sub(base).map(|offset| offset as usize).ok_or_else(bad);
    let mut at = offset(moved)?;
    let mut parts = Vec::new();
    for entry in (offset(first)?..offset(last)?).step_by(12) {
        let (address, size) = (word(&data, entry).ok_or_else(bad)?, word(&data, entry + 4).ok_or_else(bad)? as usize);
        parts.push((address, data.get(at..at + size).ok_or_else(bad)?.to_vec()));
        at += size;
    }
    data.truncate(offset(moved)?);
    parts.push((base, data));
    Ok(parts)
}

/// A number that stands for the game's own words at every place the save patch changes, in the order the patch
/// names them: the patch says what it is for the USA game.
fn save_patch_check(rom: &mut RomReader) -> Result<u32> {
    let arm9 = arm9_parts(rom)?;
    let mut check: u32 = 0x811C_9DC5;
    for (address, overlay) in hooked(SAVE_PATCH) {
        // The reader keeps the overlays it has read.
        let loaded = match overlay {
            Some(number) => {
                let entry = rom.overlay_entry(number).ok_or_else(|| not_found(format!("the ROM has no overlay {number}")))?;
                Some((entry.ram_address, rom.read_overlay(number)?))
            }
            None => None,
        };
        let part = match &loaded {
            Some((start, bytes)) => Some((*start, bytes)),
            None => arm9.iter().find(|(start, bytes)| (*start..*start + bytes.len() as u32).contains(&address)).map(|(start, bytes)| (*start, bytes)),
        };
        let word = part.and_then(|(start, bytes)| bytes.get((address.checked_sub(start)?) as usize..)?.get(..4));
        for byte in word.ok_or_else(|| Error::new(ErrorCode::OutOfBounds, format!("the ROM has nothing at {address:#010X}")))? {
            check = (check ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
        }
    }
    Ok(check)
}

/// The directories the enabled modules compile ARM9 sources from, the active module's first and the shallowest of a
/// module first: where the patch file is looked for, and the first is where a new one goes.
fn source_directories(open: &OpenProject) -> Vec<PathBuf> {
    let Some((graph, _)) = open.patcher.as_ref() else { return Vec::new() };
    let mut modules: Vec<&ModuleInfo> = graph.modules.iter().filter(|module| module.enabled).collect();
    modules.sort_by_key(|module| module.key != open.settings.active_module);
    let mut directories = Vec::new();
    for module in modules {
        let sources = module.components.iter().filter(|component| component.enabled && component.arm9).flat_map(|component| &component.sources);
        let mut found: Vec<PathBuf> = sources.filter_map(|source| source.parent().map(Path::to_path_buf)).collect();
        found.sort_by_key(|directory| directory.components().count());
        found.dedup();
        directories.extend(found);
    }
    directories
}

/// The world map overlay as the project has it now.
struct MapOverlay {
    bytes: Vec<u8>,
    /// Where the game loads it.
    ram_address: u32,
    /// For an NCPatcher project: the clean ROM's own copy, and the patch file an edit goes to (empty when no module
    /// can take one).
    project: Option<(Vec<u8>, PathBuf)>,
    /// With the world map module on: the patch file an older save left in another module, which the next save removes.
    left: Option<PathBuf>,
    /// Whether the project's world map module is on, so that the tables are written anew and can grow.
    grown: bool,
    /// With the module on: whether its save patch is there.
    more: Option<bool>,
    /// The ROM's files by the number the game knows each by: it counts them from the first that has a name.
    files: HashMap<u32, String>,
    /// For a ROM whose maps a code patch moved: the memory they are read from.
    patched: Option<Patched>,
    /// The project's own sources that patch words inside the game's lists, each with the words it may reach: from
    /// where it patches to the end of that list, since a mark does not say how much it writes.
    also: Vec<(String, std::ops::Range<u32>)>,
}

/// What to say of a project whose own sources patch words inside the game's lists.
fn also_note(also: &[(String, std::ops::Range<u32>)], grown: bool) -> Option<String> {
    let mut files: Vec<&str> = also.iter().map(|(file, _)| file.as_str()).collect();
    files.dedup();
    let then = if grown {
        "With the world map module on the game reads the module's lists, so what those patches change of a world's nodes, exits, paths, places, signs, buildings or routes no longer has any effect; put those changes in here instead"
    } else {
        "The maps are shown here without those changes. Both are built into the ROM, so a save here that changes the same words is refused"
    };
    (!files.is_empty()).then(|| {
        format!(
            "This project's own code patches words inside the game's world map lists in overlay {WORLD_MAP_OVERLAY}: {}. {then}.",
            files.join(", ")
        )
    })
}

/// The console's memory around the world map overlay, in a ROM whose code patch carries its own maps: the ARM9
/// program, the blocks it loads elsewhere, and the overlay, each where the game has it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Patched {
    memory: Vec<u8>,
    /// Where `memory` starts.
    base: u32,
    /// The overlay's part of it.
    overlay: std::ops::Range<usize>,
    /// The parts nothing is known of: no list may be there.
    holes: Vec<std::ops::Range<usize>>,
}

impl Patched {
    fn maps(&self) -> Result<WorldMaps> {
        parse_world_maps_around(&self.memory, self.base, &self.holes, self.overlay.clone())
    }
}

/// The memory a patched ROM's maps may be in. `None` where the ARM9 binary is compressed, which a patched one never
/// is, or is not laid out as the SDK's.
fn patched_memory(overlay: &[u8], ram_address: u32, arm9: &[u8], arm9_address: u32) -> Option<Patched> {
    let word = |offset: usize| arm9.get(offset..offset + 4).and_then(|bytes| bytes.try_into().ok()).map(u32::from_le_bytes);
    let in_file = |address: u32| address.checked_sub(arm9_address).map(|offset| offset as usize);
    // The binary's own parameters end in two words every game has; they say where its list of blocks is.
    let marker = arm9.windows(8).position(|window| window == [0x21, 0x06, 0xC0, 0xDE, 0xDE, 0xC0, 0x06, 0x21])?;
    let parameters = marker.checked_sub(0x1C)?;
    let (list, list_end, mut data) = (in_file(word(parameters)?)?, in_file(word(parameters + 4)?)?, in_file(word(parameters + 8)?)?);
    if word(parameters + 0x14)? != 0 || list_end < list || list_end > arm9.len() || data > arm9.len() {
        return None;
    }
    // The program itself is what comes before the blocks' bytes.
    let mut memory = arm9.get(..data)?.to_vec();
    let mut known: Vec<_> = std::iter::once(0..data).collect();
    let mut lay = |memory: &mut Vec<u8>, address: u32, bytes: &[u8], zeroed: usize| {
        // Only the console's main memory, from the program on, is laid out.
        let Some(start) = in_file(address).filter(|_| address < 0x0240_0000 && bytes.len() + zeroed < 0x40_0000) else { return };
        let end = start + bytes.len();
        memory.resize(memory.len().max(end + zeroed), 0);
        if let Some(slot) = memory.get_mut(start..end) {
            slot.copy_from_slice(bytes);
        }
        known.push(start..end + zeroed);
    };
    for entry in (list..list_end).step_by(12) {
        let (address, size, zeroed) = (word(entry)?, word(entry + 4)? as usize, word(entry + 8)? as usize);
        lay(&mut memory, address, arm9.get(data..data.checked_add(size)?)?, zeroed);
        data += size;
    }
    // Last, over whatever else is loaded there at other times.
    lay(&mut memory, ram_address, overlay, 0);
    let start = in_file(ram_address)?;
    known.sort_by_key(|range| range.start);
    let holes = known.windows(2).filter_map(|pair| Some(pair.first()?.end..pair.get(1)?.start)).filter(|hole| !hole.is_empty()).collect();
    Some(Patched { memory, base: arm9_address, overlay: start..start + overlay.len(), holes })
}

/// Where `overlay`, a ROM's world map overlay, does not hold the maps itself: the memory around it, when the maps
/// are then found there, as Goombatlas's are.
fn goombatlas_memory(rom: &mut RomReader, overlay: &[u8], ram_address: u32) -> Result<Option<Patched>> {
    if parse_world_maps(overlay, ram_address).is_ok() {
        return Ok(None);
    }
    let arm9 = rom.read_arm9()?;
    Ok(patched_memory(overlay, ram_address, &arm9, rom.header().arm9.ram_address).filter(|patched| patched.maps().is_ok()))
}

/// Another ROM's maps made fit to bring into a project, and what a person should know of it. A cutscene route's
/// step on a path the world does not have is taken out: Goombatlas leaves a world the original game's routes.
fn imported(mut maps: WorldMaps, goombatlas: bool) -> (WorldMaps, Vec<String>) {
    let mut notes = Vec::new();
    if goombatlas {
        notes.push("These maps were made with Goombatlas. Its export leaves each world the original game's cutscene routes: check them.".to_owned());
    }
    for (number, world) in maps.worlds.iter_mut().enumerate() {
        let number = number + 1;
        let paths = world.paths.len();
        for (route, steps) in world.routes.iter_mut().enumerate() {
            let before = steps.len();
            steps.retain(|step| usize::from(step.path) < paths);
            if steps.len() != before {
                notes.push(format!(
                    "World {number}, cutscene route {route}: {} step(s) on paths the world does not have were taken out.",
                    before - steps.len()
                ));
            }
        }
        if let Some(fault) = world_map_fault(number, world) {
            notes.push(format!("{fault}. Put it right before saving."));
        }
    }
    (maps, notes)
}

fn numbered_files(rom: &RomReader) -> HashMap<u32, String> {
    let first = rom.files().iter().map(|file| file.id).min().unwrap_or(0);
    rom.files().iter().map(|file| (u32::from(file.id - first), file.path.clone())).collect()
}

impl Shared {
    fn world_map_overlay(&self, open: &mut OpenProject) -> Result<MapOverlay> {
        if let Backing::Rom(doc) = &open.backing {
            let edited = doc.edits.get(&overlay_address(WORLD_MAP_OVERLAY)).cloned();
            let rom = open.rom.as_mut().ok_or_else(|| not_found("no ROM is open"))?;
            let entry = rom.overlay_entry(WORLD_MAP_OVERLAY).ok_or_else(|| not_found("the ROM has no world map overlay"))?;
            let bytes = match edited {
                Some(bytes) => bytes,
                None => rom.read_overlay(WORLD_MAP_OVERLAY)?,
            };
            let patched = goombatlas_memory(rom, &bytes, entry.ram_address)?;
            return Ok(MapOverlay {
                patched,
                bytes,
                ram_address: entry.ram_address,
                project: None,
                left: None,
                grown: false,
                more: None,
                files: numbered_files(rom),
                also: Vec::new(),
            });
        }
        self.ensure_patcher(open);
        let mut rom = layers::clean_rom(open).ok_or_else(|| not_found("the project has no clean ROM to read the world maps from"))?;
        let entry = rom.overlay_entry(WORLD_MAP_OVERLAY).ok_or_else(|| not_found("the ROM has no world map overlay"))?;
        let clean = rom.read_overlay(WORLD_MAP_OVERLAY)?;
        // Two things cannot patch the same words: where the project's own code replaces the maps, this editor shows
        // and writes none.
        let table = world_map_table(&clean, entry.ram_address)?;
        let lists = world_map_lists(&clean, entry.ram_address)?;
        let named = |file: &Path| file.strip_prefix(&open.directory).unwrap_or(file).display().to_string();
        let patching = overriding_sources(open, &[std::slice::from_ref(&table), &lists].concat());
        // Inside a list a patch is a person's own change to a word or two, which is theirs to keep.
        let reach = |address: u32| lists.iter().find(|list| list.contains(&address)).map(|list| address..list.end);
        let also: Vec<_> =
            patching.iter().flat_map(|(file, patched)| patched.iter().filter_map(|address| Some((named(file), reach(*address)?)))).collect();
        let overriding: Vec<&PathBuf> =
            patching.iter().filter(|(_, patched)| patched.iter().any(|address| table.contains(address))).map(|(file, _)| file).collect();
        if !overriding.is_empty() {
            let files = overriding.iter().map(|file| file.strip_prefix(&open.directory).unwrap_or(file).display().to_string()).collect::<Vec<_>>();
            return Err(invalid(format!(
                "This project's own code replaces the world maps: {} changes the game's table of worlds in overlay {WORLD_MAP_OVERLAY}, as Goombatlas's export does (every source in an enabled module is looked at). The maps cannot be shown or saved here while it does, since they would not be the ones the game gets. To edit them here: build the project and keep that ROM, then disable those overrides (comment them out, or take the files out of the module's sources), open the world maps again, turn on the world map module and use Import from a ROM on the ROM you kept. Nothing of the project was changed.",
                files.join(", ")
            )));
        }
        let mut directories = source_directories(open);
        // The module's own file is the one that counts once it is there; until then an older file's edits still show.
        let module = open
            .patcher
            .as_ref()
            .and_then(|(graph, _)| graph.find(MODULE_KEY))
            .filter(|module| module.enabled)
            .map(|module| module.dir.join("source9"));
        directories.retain(|directory| Some(directory) != module.as_ref());
        let elsewhere = directories.iter().map(|directory| directory.join(PATCH_FILE)).find(|file| file.is_file());
        let own = module.as_ref().map(|directory| directory.join(PATCH_FILE));
        let existing = own.clone().filter(|file| file.is_file()).or_else(|| elsewhere.clone());
        let mut bytes = clean.clone();
        let tables = clean.len().next_multiple_of(4);
        if let Some(file) = &existing {
            let text = String::from_utf8(read_file(file)?).map_err(|_| Error::new(ErrorCode::ParseError, format!("{PATCH_FILE} is not text")))?;
            for (address, run) in parse_patches(&text, entry.ram_address + tables as u32)? {
                let start = address.checked_sub(entry.ram_address).map(|offset| offset as usize);
                // New tables lie after the overlay.
                if let Some(end) = start.filter(|start| *start == tables).map(|start| start + run.len()) {
                    bytes.resize(end.max(bytes.len()), 0);
                }
                let slot = start.and_then(|start| bytes.get_mut(start..start + run.len()));
                slot.ok_or_else(|| Error::new(ErrorCode::OutOfBounds, format!("{PATCH_FILE} patches outside the world map overlay")))?
                    .copy_from_slice(&run);
            }
        }
        let grown = own.is_some();
        let more = module.as_ref().map(|directory| directory.join(SAVE_FILE).is_file());
        let target = own.or(existing).or_else(|| directories.first().map(|directory| directory.join(PATCH_FILE)));
        let left = elsewhere.filter(|_| grown);
        Ok(MapOverlay {
            bytes,
            ram_address: entry.ram_address,
            project: Some((clean, target.unwrap_or_default())),
            left,
            grown,
            more,
            files: numbered_files(&rom),
            patched: None,
            also,
        })
    }

    pub(super) fn world_maps(&self) -> Result<Response> {
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        let MapOverlay { bytes: overlay, ram_address, files, project, grown, more, patched, also, .. } = self.world_map_overlay(open)?;
        let notes = [run_over_note(&overlay, ram_address), also_note(&also, grown)];
        let read = match &patched {
            Some(patched) => patched.maps(),
            None => parse_world_maps(&overlay, ram_address),
        };
        // Maps that cannot be read at all may be so for the same reason.
        let mut maps = read.map_err(|error| match &notes[0] {
            Some(note) => Error::new(error.code, format!("{} ({note})", error.message)),
            None => error,
        })?;
        maps.read_only = patched.is_some();
        maps.room = project.map(|_| grown);
        maps.more = more;
        // What each world is drawn with; without the table the editor draws by the original game's.
        for (world, files) in maps.worlds.iter_mut().zip(world_map_files(&overlay, |number| files.get(&number).cloned()).unwrap_or_default()) {
            world.files = files;
        }
        for (world, song) in maps.worlds.iter_mut().zip(world_map_songs(&overlay, |number| files.get(&number).cloned()).unwrap_or_default()) {
            world.song = Some(song);
        }
        drop(state);
        for note in notes.into_iter().flatten() {
            self.log(LogLevel::Warning, note);
        }
        Ok(Response::WorldMaps(Box::new(maps)))
    }

    pub(super) fn write_world_maps(&self, maps: &WorldMaps) -> Result<Response> {
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        let MapOverlay { bytes: mut overlay, ram_address, project, left, grown, more, patched, also, .. } = self.world_map_overlay(open)?;
        if patched.is_some() {
            return Err(invalid(
                "These world maps were made with Goombatlas and are compiled into the ROM's code, so they cannot be saved here. Import them into an NCPatcher project to edit them.",
            ));
        }
        let mut pointers = Vec::new();
        match &project {
            Some((clean, _)) if grown => {
                // How much a world may hold is the project's to say, not the sender's.
                let maps = &WorldMaps { more, ..maps.clone() };
                let tables = grow_world_maps(clean, ram_address, maps)?;
                (overlay, pointers) = (tables.image, tables.pointers);
            }
            _ => write_world_maps(&mut overlay, ram_address, maps)?,
        }
        let Some((clean, target)) = project else {
            self.commit_rom(open, vec![(overlay_address(WORLD_MAP_OVERLAY), overlay)], None)?;
            drop(state);
            self.log(LogLevel::Info, "Saved the world maps into the ROM");
            return Ok(Response::Done);
        };
        // Two things cannot patch the same words: the build would take one of them, and not say which.
        let changed = |place: &std::ops::Range<u32>| {
            let at = |address: u32| (address - ram_address) as usize;
            clean.get(at(place.start)..at(place.end)) != overlay.get(at(place.start)..at(place.end))
        };
        if let Some((file, place)) = also.iter().find(|(_, place)| changed(place)) {
            return Err(invalid(format!(
                "This save changes words of the game's world map lists that the project's own code patches too: {file} patches at {:#010x} in overlay {WORLD_MAP_OVERLAY} (a patch is taken to reach the end of its list, since its mark does not say how much it writes). Take that patch out of the source and make its change here, or leave those values as they are. Nothing was saved.",
                place.start
            )));
        }
        if target.as_os_str().is_empty() {
            return Err(invalid(
                "The world maps are saved as a source file, and no enabled module compiles ARM9 sources. Add a module with an arm9 target first.",
            ));
        }
        let text = write_patches(&clean, &overlay, ram_address, &pointers);
        back_up_sources(&open.directory, &target, left.as_deref(), text.as_deref())?;
        prune_patch_backups(&open.directory, open_backups_kept(&open.settings));
        let message = match text {
            Some(text) => {
                if let Some(directory) = target.parent() {
                    std::fs::create_dir_all(directory)
                        .map_err(|_| Error::new(ErrorCode::IoError, format!("could not make {}", directory.display())))?;
                }
                write_file_atomically(&target, text.as_bytes())?;
                // Only one file may patch the maps: the module's replaces the one an older save left elsewhere.
                if let Some(left) = left {
                    std::fs::remove_file(&left).map_err(|_| Error::new(ErrorCode::IoError, format!("could not remove {}", left.display())))?;
                }
                format!("Saved the world maps as {}; the next build applies them", target.display())
            }
            // Edited back to the clean ROM's: no patch is left to build.
            None => {
                if target.is_file() {
                    std::fs::remove_file(&target).map_err(|_| Error::new(ErrorCode::IoError, format!("could not remove {}", target.display())))?;
                }
                "The world maps are the clean ROM's again".to_owned()
            }
        };
        drop(state);
        self.log(LogLevel::Info, message);
        Ok(Response::Done)
    }

    /// Reads the maps of the ROM at `path` for the open project to take: see [`imported`]. The files that ROM draws
    /// its maps with and the project's clean ROM has otherwise are sent with them when `files` asks, and named
    /// otherwise, since the maps then go without them.
    pub(super) fn import_world_maps(&self, path: &str, files: bool) -> Result<Response> {
        let file = super::rom::local_path(self, path)?;
        let mut rom = RomReader::open(&file)?;
        let entry = rom.overlay_entry(WORLD_MAP_OVERLAY).ok_or_else(|| not_found("that ROM has no world map overlay"))?;
        let memory = rom.read_overlay(WORLD_MAP_OVERLAY)?;
        let patched = goombatlas_memory(&mut rom, &memory, entry.ram_address)?;
        let maps = match &patched {
            Some(patched) => patched.maps()?,
            None => parse_world_maps(&memory, entry.ram_address)?,
        };
        let (maps, mut notes) = imported(maps, patched.is_some());
        notes.extend(run_over_note(&memory, entry.ram_address));
        let names = numbered_files(&rom);
        let mut theirs: Vec<String> = world_map_files(&memory, |number| names.get(&number).cloned()).unwrap_or_default().concat();
        theirs.sort();
        theirs.dedup();
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        // A project whose own code replaces the maps takes none: see `world_map_overlay`.
        self.world_map_overlay(open)?;
        let mut differ = Vec::new();
        // A name with no folder is the table's stand-in for no file.
        for path in theirs.into_iter().filter(|path| path.contains('/')) {
            if let Ok(bytes) = rom.read(&path)
                && self.ensure_graphics(open)?.read_file(&path).ok().as_ref() != Some(&bytes)
            {
                differ.push(bigstar_protocol::FileWrite { path, bytes });
            }
        }
        if !files {
            if !differ.is_empty() {
                let names = differ.iter().map(|file| file.path.as_str()).collect::<Vec<_>>().join(", ");
                notes.push(format!(
                    "The maps are drawn and walked with these files of that ROM, which are not the project's and were left behind: {names}."
                ));
            }
            differ.clear();
        }
        // The files a module of the project has its own of are the person's work: a copy of each is kept before
        // anything can be written over it, whatever they then answer.
        self.ensure_filesystem(open)?;
        let mut replaced = Vec::new();
        let mut targets = Vec::new();
        for file in &differ {
            if open.filesystem.as_ref().and_then(|view| view.find(&file.path)).is_some_and(|entry| !entry.module.is_empty()) {
                let module = Self::target_module(open, &file.path)?;
                targets.push((module_file_target(&module, &open.settings.active_variant, &file.path, &[])?, Vec::new()));
                replaced.push(file.path.clone());
            }
        }
        if !targets.is_empty() {
            back_up(&open.directory, "world-map-import", &targets)?;
        }
        drop(state);
        if !differ.is_empty() {
            let names = differ.iter().map(|file| file.path.as_str()).collect::<Vec<_>>().join(", ");
            notes.push(format!(
                "These files of that ROM, which the maps are drawn and walked with, differ from the project's and can come along: {names}."
            ));
        }
        self.log(LogLevel::Info, format!("Read the world maps of {}; they are in the editor, not yet saved", file.display()));
        for note in notes {
            self.log(LogLevel::Warning, note);
        }
        Ok(Response::ImportedWorldMaps { maps: Box::new(maps), files: differ, replaced })
    }

    /// Turns the world map module on: makes it, names it in the project's `modules.enabled`, and saves the maps into it.
    pub(super) fn grow_world_maps(&self) -> Result<Response> {
        let maps = {
            let mut state = lock(&self.state);
            let open = state.open.as_mut().ok_or_else(no_project)?;
            if open.backing.is_rom() {
                return Err(invalid(
                    "A ROM edited directly has no build to place new tables, so its world maps keep their sizes. Open it as an NCPatcher project to let them grow.",
                ));
            }
            // Nothing is made for a project whose maps cannot be read: one whose own code replaces them, say.
            self.world_map_overlay(open)?;
            let (graph, _) = open.patcher.as_ref().ok_or_else(|| not_found("NCPatcher did not report the project's modules"))?;
            if graph.find(MODULE_KEY).is_some_and(|module| module.enabled) {
                return Ok(Response::Done);
            }
            let modules = if graph.dir.as_os_str().is_empty() { open.directory.join("modules") } else { graph.dir.clone() };
            let module = modules.join(MODULE_KEY);
            std::fs::create_dir_all(module.join("source9"))
                .map_err(|_| Error::new(ErrorCode::IoError, format!("could not make {}", module.display())))?;
            write_file_atomically(&module.join("module.yaml"), MODULE_FILE.as_bytes())?;
            let config = bigstar_patching::detect_project_config(&open.directory).file;
            let text = String::from_utf8(read_file(&config)?).map_err(|_| Error::new(ErrorCode::ParseError, "ncpatcher.yaml is not text"))?;
            let enabled = enable_module(&text).ok_or_else(|| {
                invalid(format!(
                    "Could not find the list under modules: enabled: in {}. Add \"- {MODULE_KEY}\" to it by hand; the module is ready in {}.",
                    config.display(),
                    module.display()
                ))
            })?;
            write_file_atomically(&config, enabled.as_bytes())?;
            open.patcher = None;
            self.ensure_patcher(open);
            let MapOverlay { bytes, ram_address, grown, .. } = self.world_map_overlay(open)?;
            if !grown {
                return Err(invalid(format!("NCPatcher does not list {MODULE_KEY} as enabled after it was added to {}", config.display())));
            }
            parse_world_maps(&bytes, ram_address)?
        };
        self.log(LogLevel::Info, format!("Turned on the world map module, modules/{MODULE_KEY}: the maps' lists can now grow"));
        self.write_world_maps(&maps)
    }

    /// Adds the module's save patch, or takes it away. It goes in only where it is known to fit: every word it
    /// replaces is the USA game's, and no source of the project hooks the same place.
    pub(super) fn set_world_map_save_patch(&self, on: bool) -> Result<Response> {
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        let MapOverlay { bytes, ram_address, grown, .. } = self.world_map_overlay(open)?;
        let module = open.patcher.as_ref().and_then(|(graph, _)| graph.find(MODULE_KEY)).filter(|_| grown).map(|module| module.dir.join("source9"));
        let file = module.ok_or_else(|| invalid("Turn on the world map module first: the save patch is a part of it."))?.join(SAVE_FILE);
        if !on {
            let maps = parse_world_maps(&bytes, ram_address)?;
            let over = |world: &bigstar_formats::WorldMap| world.nodes.len() > WORLD_MAP_MAX_NODES || world.paths.len() > WORLD_MAP_MAX_PATHS;
            if let Some(world) = maps.worlds.iter().position(over) {
                return Err(invalid(format!(
                    "World {} has more than {WORLD_MAP_MAX_NODES} nodes or {WORLD_MAP_MAX_PATHS} paths, which only the save patch makes room for. Remove them first.",
                    world + 1
                )));
            }
            if file.is_file() {
                std::fs::remove_file(&file).map_err(|_| Error::new(ErrorCode::IoError, format!("could not remove {}", file.display())))?;
            }
            drop(state);
            self.log(LogLevel::Info, "Took the save patch out of the world map module");
            return Ok(Response::Done);
        }
        let mut rom = layers::clean_rom(open).ok_or_else(|| not_found("the project has no clean ROM to check the save patch against"))?;
        let wanted = SAVE_PATCH.lines().find_map(|line| line.strip_prefix("// check: 0x")).and_then(|hex| u32::from_str_radix(hex.trim(), 16).ok());
        if wanted != save_patch_check(&mut rom).ok() {
            return Err(invalid(
                "The save patch is written for the USA game, and the project's clean ROM has other code where the patch goes. It was not added.",
            ));
        }
        let ours = hooked(SAVE_PATCH);
        for directory in source_directories(open) {
            for entry in std::fs::read_dir(&directory).into_iter().flatten().flatten() {
                let path = entry.path();
                if !path.is_file() || path.file_name().is_some_and(|name| name == SAVE_FILE) {
                    continue;
                }
                // A source that is not text hooks nothing.
                let text = String::from_utf8(read_file(&path).unwrap_or_default()).unwrap_or_default();
                if let Some((address, _)) = hooked(&text).into_iter().find(|place| ours.contains(place)) {
                    return Err(invalid(format!(
                        "{} changes the game at {address:#010X}, where the save patch goes too. The two cannot both be built, so the patch was not added.",
                        path.display()
                    )));
                }
            }
        }
        write_file_atomically(&file, SAVE_PATCH.as_bytes())?;
        drop(state);
        self.log(LogLevel::Info, format!("Added the save patch to the world map module: {}", file.display()));
        Ok(Response::Done)
    }
}

/// Keeps the sources a save of the maps is about to overwrite with `text` or take away: `target`, and `left`, which
/// goes when `target` is written.
fn back_up_sources(project: &Path, target: &Path, left: Option<&Path>, text: Option<&str>) -> Result<()> {
    let mut sources = Vec::new();
    if target.is_file() && text.map(str::as_bytes) != Some(&read_file(target)?) {
        sources.push((target.to_owned(), Vec::new()));
    }
    sources.extend(left.filter(|_| text.is_some()).map(|left| (left.to_owned(), Vec::new())));
    back_up(project, "worldmaps", &sources)
}

/// `ncpatcher.yaml` with the world map module added to the end of `modules: enabled:`, when that is a list of one
/// item a line. Only that line is added: the file is the project's own, comments and all.
fn enable_module(text: &str) -> Option<String> {
    let mut lines: Vec<&str> = text.lines().collect();
    let modules = lines.iter().position(|line| line.trim_end() == "modules:")?;
    let section = lines.iter().skip(modules + 1).take_while(|line| line.is_empty() || line.starts_with([' ', '#'])).count();
    let enabled = modules + 1 + lines.iter().skip(modules + 1).take(section).position(|line| line.trim() == "enabled:")?;
    let items = lines.iter().skip(enabled + 1).take_while(|line| line.trim_start().starts_with("- ")).count();
    let last = *lines.get(enabled + items).filter(|_| items > 0)?;
    let indent = last.len() - last.trim_start().len();
    let line = format!("{}- {MODULE_KEY}", " ".repeat(indent));
    lines.insert(enabled + items + 1, &line);
    Some(lines.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_overrides_the_table_of_worlds_only_by_a_mark_that_is_built() {
        let table = 0x020E_79C4..0x020E_79C4 + 8 * 0x28;
        // An invented export in Goombatlas's manner: the lists, then the words of World 2's record.
        let export =
            "#include \"worldmap.h\"\nNode w2_nodes[] = { {0} };\nncp_over(0x020E79EC, 8) = (u32)w2_nodes;\nncp_over(0x020E7A0C, 8) = 0x000C000B;\n";
        assert!(overrides_table(export, &table));
        assert!(overrides_table("ncp_over(0x020E7B00)\n\t.word 0\nncp_endover()\n", &table));
        for built_elsewhere in [
            "// ncp_over(0x020E79EC, 8) = (u32)w2_nodes;\n",
            "/* ncp_over(0x020E79EC, 8) = 1;\n   ncp_over(0x020E79F0, 8) = 2; */\nint kept;\n",
            "ncp_over(0x020E79C0, 8) = 1; // the word before the table\n",
            "ncp_over(0x020E7B04, 8) = 1;\n",
            "ncp_over(0x020E79EC, 9) = 1;\n",
            "ncp_jump(0x02004000)\nvoid hook() {}\n",
        ] {
            assert!(!overrides_table(built_elsewhere, &table), "{built_elsewhere}");
        }
        // A patch inside one of the game's lists is found by where it is, and said for what it does.
        let lists = [0x020E_6000..0x020E_6018, 0x020E_6100..0x020E_6104];
        assert_eq!(
            patched_in("ncp_over(0x020E6004, 8) = 0x0102;\nncp_over(0x020E6018, 8) = 1;\n// ncp_over(0x020E6100, 8) = 1;\n", &lists),
            [0x020E_6004]
        );
        let also = [("modules/mine/source9/tweak.cpp".to_owned(), 0x020E_6004..0x020E_6018)];
        assert!(also_note(&also, false).unwrap().contains("tweak.cpp") && also_note(&also, false).unwrap().contains("refused"));
        assert!(also_note(&also, true).unwrap().contains("no longer has any effect") && also_note(&[], true).is_none());
        assert_eq!(uncommented("a/*b*/c//d\ne"), "a c \ne");
    }

    #[test]
    fn imported_maps_lose_the_route_steps_on_paths_they_do_not_have() {
        use bigstar_formats::{WorldMap, WorldMapPath, WorldMapStep};
        let step = |path| WorldMapStep { path, bits: 0 };
        let world = WorldMap {
            paths: vec![WorldMapPath { animation: 0, cost: 0, bits: 0 }; 3],
            routes: vec![vec![step(0), step(7), step(2)], vec![step(1)]],
            ..WorldMap::default()
        };
        let maps = WorldMaps { worlds: vec![WorldMap::default(), world], ..WorldMaps::default() };
        let (maps, notes) = imported(maps, true);
        assert_eq!(maps.worlds[1].routes, [vec![step(0), step(2)], vec![step(1)]]);
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("Goombatlas") && notes[1].starts_with("World 2, cutscene route 0: 1 step(s)"), "{notes:?}");
        // Maps with nothing amiss come with nothing to say.
        assert_eq!(imported(maps.clone(), false), (maps, Vec::new()));
    }

    #[test]
    fn a_patched_roms_memory_is_its_program_its_blocks_and_the_overlay_where_the_game_has_them() {
        let (arm9_address, overlay_address) = (0x0200_0000u32, 0x0200_00A0u32);
        let overlay = vec![7u8; 0x20];
        let words = |values: &[u32]| values.iter().flat_map(|value| value.to_le_bytes()).collect::<Vec<u8>>();
        let build = |compressed_end: u32| {
            let mut arm9 = vec![9u8; 0x20];
            // The parameters: the list of blocks, where their bytes start, and whether the binary is compressed.
            arm9.extend(words(&[arm9_address + 0x58, arm9_address + 0x70, arm9_address + 0x48, 0, 0, compressed_end, 0]));
            arm9.extend(words(&[0xDEC0_0621, 0x2106_C0DE, 0]));
            // Two blocks of eight bytes: one loaded below the program, one sixteen bytes after the overlay with
            // eight cleared.
            arm9.extend([1u8; 8]);
            arm9.extend([2u8; 8]);
            arm9.extend(words(&[0x01FF_8000, 8, 0, overlay_address + 0x30, 8, 8]));
            arm9
        };
        let patched = patched_memory(&overlay, overlay_address, &build(0), arm9_address).unwrap();
        assert_eq!((patched.base, patched.overlay.clone()), (arm9_address, 0xA0..0xC0));
        assert_eq!(patched.memory.get(..0x20), Some([9u8; 0x20].as_slice()));
        assert_eq!(patched.memory.get(0xA0..), Some([vec![7u8; 0x20], vec![0; 0x10], vec![2; 8], vec![0; 8]].concat().as_slice()));
        // Between the program, the overlay and the block nothing is known.
        assert_eq!(patched.holes, [0x48..0xA0, 0xC0..0xD0]);
        // A compressed binary is not a patched one.
        assert_eq!(patched_memory(&overlay, overlay_address, &build(arm9_address + 0x70), arm9_address), None);
    }

    #[test]
    fn a_patch_file_reads_back_as_the_changes_it_was_written_from() {
        let clean = vec![0u8; 64];
        let mut edited = clean.clone();
        edited[3] = 7;
        edited[20..40].copy_from_slice(&[0xAB; 20]);
        let text = write_patches(&clean, &edited, 0x020C_C2E0, &[]).unwrap();
        assert!(text.contains("ncp_over(0x020CC2E0, 8)\n\t.byte 0x00, 0x00, 0x00, 0x07\n"));
        let mut applied = clean.clone();
        for (address, run) in parse_patches(&text, 0).unwrap() {
            let start = (address - 0x020C_C2E0) as usize;
            applied[start..start + run.len()].copy_from_slice(&run);
        }
        assert_eq!(applied, edited);
        assert_eq!(write_patches(&clean, &clean, 0, &[]), None);
    }

    #[test]
    fn new_tables_are_written_by_name_and_read_back() {
        let (base, clean) = (0x020C_C2E0u32, vec![0u8; 16]);
        let mut edited = clean.clone();
        edited[4..8].copy_from_slice(&(base + 20).to_le_bytes());
        edited.extend([1, 2, 3, 4]);
        edited.extend((base + 16).to_le_bytes());
        let text = write_patches(&clean, &edited, base, &[4, 20]).unwrap();
        assert!(text.contains("bigstar_world_maps:\n\t.byte 0x01, 0x02, 0x03, 0x04\n\t.word bigstar_world_maps + 0x0\n"));
        assert!(text.contains("ncp_over(0x020CC2E4, 8)\n\t.word bigstar_world_maps + 0x4\nncp_endover()"));
        let patches = parse_patches(&text, base + 16).unwrap();
        assert_eq!(patches, [(base + 16, edited[16..].to_vec()), (base + 4, edited[4..8].to_vec())]);
    }

    #[test]
    fn the_places_a_source_hooks_are_found() {
        let text = "ncp_jump(0x020CEF84, 8)\nncp_call(0x02012F4C) int f() {}\nncp_set_call(0x020CFC9C, 8, load)\nncp_endover()\nncp_repl(0x02012EB4, \"B 0x02012EBC\")";
        assert_eq!(hooked(text), [(0x020C_EF84, Some(8)), (0x0201_2F4C, None), (0x020C_FC9C, Some(8)), (0x0201_2EB4, None)]);
        // The save patch names each place it changes once, and says what the game has there.
        let mut places = hooked(SAVE_PATCH);
        assert_eq!(places.len(), 120);
        places.sort();
        places.dedup();
        assert_eq!(places.len(), 120);
        assert!(SAVE_PATCH.lines().any(|line| line.starts_with("// check: 0x")));
    }

    /// Runs when `BIGSTAR_NSMB_ROM` names a ROM: the save patch fits the USA game and no other.
    #[test]
    fn the_save_patch_fits_the_usa_game_alone() {
        let Ok(rom) = std::env::var("BIGSTAR_NSMB_ROM") else { return };
        let mut rom = RomReader::open(rom).unwrap();
        let wanted = SAVE_PATCH.lines().find_map(|line| line.strip_prefix("// check: 0x")).map(|hex| u32::from_str_radix(hex, 16).unwrap());
        assert_eq!(save_patch_check(&mut rom).ok() == wanted, rom.header().game_code == "A2DE");
    }

    #[test]
    fn the_module_is_added_to_the_end_of_the_enabled_list() {
        let text = "version: 2\n\nmodules:\n  dir: modules\n  enabled:\n    - coop\n    - glue\n\nfiles:\n  A: b\n";
        assert_eq!(enable_module(text).unwrap(), text.replace("    - glue\n", "    - glue\n    - bigstar-world-maps\n"));
        assert_eq!(enable_module("modules:\n  enabled: [coop]\n"), None);
    }
}
