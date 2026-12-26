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

use bigstar_formats::{WORLD_MAP_OVERLAY, WorldMaps, grow_world_maps, parse_world_maps, world_map_files, write_world_maps};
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
    /// The ROM's files by the number the game knows each by: it counts them from the first that has a name.
    files: HashMap<u32, String>,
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
            return Ok(MapOverlay { bytes, ram_address: entry.ram_address, project: None, left: None, grown: false, files: numbered_files(rom) });
        }
        self.ensure_patcher(open);
        let mut rom = layers::clean_rom(open).ok_or_else(|| not_found("the project has no clean ROM to read the world maps from"))?;
        let entry = rom.overlay_entry(WORLD_MAP_OVERLAY).ok_or_else(|| not_found("the ROM has no world map overlay"))?;
        let clean = rom.read_overlay(WORLD_MAP_OVERLAY)?;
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
        let target = own.or(existing).or_else(|| directories.first().map(|directory| directory.join(PATCH_FILE)));
        let left = elsewhere.filter(|_| grown);
        Ok(MapOverlay {
            bytes,
            ram_address: entry.ram_address,
            project: Some((clean, target.unwrap_or_default())),
            left,
            grown,
            files: numbered_files(&rom),
        })
    }

    pub(super) fn world_maps(&self) -> Result<Response> {
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        let MapOverlay { bytes: overlay, ram_address, files, project, grown, .. } = self.world_map_overlay(open)?;
        let mut maps = parse_world_maps(&overlay, ram_address)?;
        maps.room = project.map(|_| grown);
        // What each world is drawn with; without the table the editor draws by the original game's.
        for (world, files) in maps.worlds.iter_mut().zip(world_map_files(&overlay, |number| files.get(&number).cloned()).unwrap_or_default()) {
            world.files = files;
        }
        Ok(Response::WorldMaps(Box::new(maps)))
    }

    pub(super) fn write_world_maps(&self, maps: &WorldMaps) -> Result<Response> {
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        let MapOverlay { bytes: mut overlay, ram_address, project, left, grown, .. } = self.world_map_overlay(open)?;
        let mut pointers = Vec::new();
        match &project {
            Some((clean, _)) if grown => {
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
        if target.as_os_str().is_empty() {
            return Err(invalid(
                "The world maps are saved as a source file, and no enabled module compiles ARM9 sources. Add a module with an arm9 target first.",
            ));
        }
        let message = match write_patches(&clean, &overlay, ram_address, &pointers) {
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
            self.ensure_patcher(open);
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
    fn the_module_is_added_to_the_end_of_the_enabled_list() {
        let text = "version: 2\n\nmodules:\n  dir: modules\n  enabled:\n    - coop\n    - glue\n\nfiles:\n  A: b\n";
        assert_eq!(enable_module(text).unwrap(), text.replace("    - glue\n", "    - glue\n    - bigstar-world-maps\n"));
        assert_eq!(enable_module("modules:\n  enabled: [coop]\n"), None);
    }
}
