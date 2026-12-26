//! The world maps, which are data in a code overlay rather than a file.
//!
//! A ROM edited directly gets the overlay rewritten, as any of its files would be. An NCPatcher project never writes
//! into a ROM, so there the maps are saved the way a project changes code: as a source file of `ncp_over` patches in a
//! module, one for each run of bytes that differs from the clean ROM's overlay, which the next build applies. The maps
//! are read back as the clean ROM's with that file laid over them, so an edit shows before the build that applies it.

use bigstar_formats::{WORLD_MAP_OVERLAY, WorldMaps, parse_world_maps, world_map_files, write_world_maps};
use bigstar_project::overlay_address;

use std::collections::HashMap;

use super::*;

/// The patch file, in a source directory of a module. Only this editor writes it.
const PATCH_FILE: &str = "bigstar_world_maps.s";
const PATCH_HEADER: &str = "// Written by Big Star Editor: the world maps, as changes to overlay 8 of the clean ROM.\n// Edit the maps in the editor; it rewrites this file whole.\n";

/// The patches of a file this editor wrote: where each run of bytes goes.
fn parse_patches(text: &str) -> Result<Vec<(u32, Vec<u8>)>> {
    let bad = || Error::new(ErrorCode::ParseError, format!("{PATCH_FILE} is not as Big Star Editor wrote it"));
    let hex = |text: &str| u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).map_err(|_| bad());
    let mut patches: Vec<(u32, Vec<u8>)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(arguments) = line.strip_prefix("ncp_over(") {
            let address = arguments.split(',').next().ok_or_else(bad)?;
            patches.push((hex(address)?, Vec::new()));
        } else if let Some(bytes) = line.strip_prefix(".byte") {
            let run = &mut patches.last_mut().ok_or_else(bad)?.1;
            for byte in bytes.split(',') {
                run.push(u8::try_from(hex(byte)?).map_err(|_| bad())?);
            }
        }
    }
    Ok(patches)
}

/// A source file that turns `clean` into `edited`, or `None` when they are the same. Patches are whole words at word
/// addresses: NCPatcher reads an odd address as one of THUMB code and patches the byte before it.
fn write_patches(clean: &[u8], edited: &[u8], ram_address: u32) -> Option<String> {
    let mut text = String::from(PATCH_HEADER);
    let differs = |word: &usize| clean.get(*word..word + 4) != edited.get(*word..word + 4);
    let mut words = (0..edited.len()).step_by(4).peekable();
    while let Some(start) = words.find(differs) {
        let mut end = start + 4;
        while words.next_if(differs).is_some() {
            end += 4;
        }
        text.push_str(&format!("\nncp_over(0x{:08X}, {WORLD_MAP_OVERLAY})\n", ram_address + start as u32));
        for row in edited.get(start..end.min(edited.len())).unwrap_or_default().chunks(16) {
            let bytes: Vec<String> = row.iter().map(|byte| format!("0x{byte:02X}")).collect();
            text.push_str(&format!("\t.byte {}\n", bytes.join(", ")));
        }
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
            return Ok(MapOverlay { bytes, ram_address: entry.ram_address, project: None, files: numbered_files(rom) });
        }
        self.ensure_patcher(open);
        let mut rom = layers::clean_rom(open).ok_or_else(|| not_found("the project has no clean ROM to read the world maps from"))?;
        let entry = rom.overlay_entry(WORLD_MAP_OVERLAY).ok_or_else(|| not_found("the ROM has no world map overlay"))?;
        let clean = rom.read_overlay(WORLD_MAP_OVERLAY)?;
        let directories = source_directories(open);
        let existing = directories.iter().map(|directory| directory.join(PATCH_FILE)).find(|file| file.is_file());
        let mut bytes = clean.clone();
        if let Some(file) = &existing {
            let text = String::from_utf8(read_file(file)?).map_err(|_| Error::new(ErrorCode::ParseError, format!("{PATCH_FILE} is not text")))?;
            for (address, run) in parse_patches(&text)? {
                let start = address.checked_sub(entry.ram_address).map(|offset| offset as usize);
                let slot = start.and_then(|start| bytes.get_mut(start..start + run.len()));
                slot.ok_or_else(|| Error::new(ErrorCode::OutOfBounds, format!("{PATCH_FILE} patches outside the world map overlay")))?
                    .copy_from_slice(&run);
            }
        }
        let target = existing.or_else(|| directories.first().map(|directory| directory.join(PATCH_FILE)));
        Ok(MapOverlay { bytes, ram_address: entry.ram_address, project: Some((clean, target.unwrap_or_default())), files: numbered_files(&rom) })
    }

    pub(super) fn world_maps(&self) -> Result<Response> {
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        let MapOverlay { bytes: overlay, ram_address, files, .. } = self.world_map_overlay(open)?;
        let mut maps = parse_world_maps(&overlay, ram_address)?;
        // What each world is drawn with; without the table the editor draws by the original game's.
        for (world, files) in maps.worlds.iter_mut().zip(world_map_files(&overlay, |number| files.get(&number).cloned()).unwrap_or_default()) {
            world.files = files;
        }
        Ok(Response::WorldMaps(Box::new(maps)))
    }

    pub(super) fn write_world_maps(&self, maps: &WorldMaps) -> Result<Response> {
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        let MapOverlay { bytes: mut overlay, ram_address, project, .. } = self.world_map_overlay(open)?;
        write_world_maps(&mut overlay, ram_address, maps)?;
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
        let message = match write_patches(&clean, &overlay, ram_address) {
            Some(text) => {
                write_file_atomically(&target, text.as_bytes())?;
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
        let text = write_patches(&clean, &edited, 0x020C_C2E0).unwrap();
        assert!(text.contains("ncp_over(0x020CC2E0, 8)\n\t.byte 0x00, 0x00, 0x00, 0x07\n"));
        let mut applied = clean.clone();
        for (address, run) in parse_patches(&text).unwrap() {
            let start = (address - 0x020C_C2E0) as usize;
            applied[start..start + run.len()].copy_from_slice(&run);
        }
        assert_eq!(applied, edited);
        assert_eq!(write_patches(&clean, &clean, 0), None);
    }
}
