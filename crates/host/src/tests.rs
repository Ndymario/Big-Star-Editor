use bigstar_core::{ErrorCode, Fx32};
use bigstar_formats::{AreaSounds, NSMB_LEVEL_BLOCK_COUNT, NsmbLevelObject};
use bigstar_level::{BackgroundLayer, EditableLevel, IndexedLevelValue, LevelEntityInsertions, LevelEntitySelection, LevelEntityUpdates};
use bigstar_project::test_support::{RomFile, TempDir, make_narc, make_rom, write_bytes};
use bigstar_protocol::{
    DirectoryEntryKind, EditOutcome, EntryKey, Event, FileIcon, FileStatus, GraphicsSubject, LevelEdit, LevelSnapshot, Request, Response, Service,
};

use crate::{Host, HostSession, Workspace};

fn put_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn append_block(course: &mut Vec<u8>, index: usize, block: &[u8]) {
    let (offset, size) = (course.len() as u32, block.len() as u32);
    put_u32(course, index * 8, offset);
    put_u32(course, index * 8 + 4, size);
    course.extend_from_slice(block);
}

fn object(id: u16, x: i16, y: i16) -> NsmbLevelObject {
    NsmbLevelObject { object_id: id, tileset_slot: 0, x, y, width: 2, height: 2 }
}

/// A level with two objects, as the pair of files the ROM holds.
fn level_files() -> (Vec<u8>, Vec<u8>) {
    let mut course = vec![0u8; NSMB_LEVEL_BLOCK_COUNT * 8];
    for i in 0..NSMB_LEVEL_BLOCK_COUNT {
        let size = course.len() as u32;
        put_u32(&mut course, i * 8, size);
    }
    append_block(&mut course, 0, &[0; 0x20]);
    append_block(&mut course, 2, &[0; 20]);
    let mut level = EditableLevel::load(&course, &[], None).unwrap();
    level.add_object(object(1, 0, 0)).unwrap();
    level.add_object(object(2, 10, 10)).unwrap();
    let _ = Fx32::default();
    (level.serialize_course().unwrap(), level.serialize_bgdat().unwrap())
}

/// An NCPatcher project at `root/name`: its `ncpatcher.yaml`, and `rom` as the clean ROM its settings name.
fn make_project(root: &std::path::Path, name: &str, rom: &[u8]) {
    let project = root.join(name);
    write_bytes(&project.join("ncpatcher.yaml"), b"version: 2\n");
    write_bytes(&project.join("rom.nds"), rom);
    write_bytes(&project.join(".bigstar/workspace.json"), br#"{"clean_rom": "rom.nds"}"#);
}

struct Fixture {
    root: TempDir,
}

impl Fixture {
    fn new(label: &str) -> Self {
        Self { root: TempDir::new(label) }
    }

    /// `proj/`, built from a clean ROM that holds 1-1 and the Field download-play area.
    fn with_project(label: &str) -> (Self, HostSession) {
        let fixture = Self::new(label);
        let (course, bgdat) = level_files();
        let narc = make_narc(&[("Dat/Field/J01_1.bin", &course), ("Dat/Field/J01_1_bgdat.bin", &bgdat)]);
        let rom = make_rom(
            &[
                RomFile::new("course/A01_1.bin", &course),
                RomFile::new("course/A01_1_bgdat.bin", &bgdat),
                RomFile::new("ARCHIVE/Dat_Field.narc", &narc),
            ],
            &[0; 32],
        );
        write_bytes(&fixture.root.path().join("roms/game.nds"), &rom);
        make_project(fixture.root.path(), "proj", &rom);
        let mut session = Host::new(fixture.root.path()).unwrap().session();
        session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
        (fixture, session)
    }

    fn session(&self) -> HostSession {
        Host::new(self.root.path()).unwrap().session()
    }
}

fn open_level(session: &mut HostSession, area: &str) -> LevelSnapshot {
    match session.handle(Request::OpenLevel { area: area.into() }).unwrap() {
        Response::Level(snapshot) => *snapshot,
        other => panic!("unexpected {other:?}"),
    }
}

fn edited(response: Response) -> (LevelSnapshot, EditOutcome) {
    match response {
        Response::Edited { snapshot, outcome } => (*snapshot, outcome),
        other => panic!("unexpected {other:?}"),
    }
}

fn move_first_object(session: &mut HostSession, snapshot: &LevelSnapshot, x: i16) -> LevelSnapshot {
    let moved = NsmbLevelObject { x, ..snapshot.objects[0].clone() };
    let updates = LevelEntityUpdates { objects: vec![IndexedLevelValue { index: 0, value: moved }], ..LevelEntityUpdates::default() };
    let request =
        Request::EditLevel { level: snapshot.level, base_revision: snapshot.revision, edit: LevelEdit::Update { updates, name: "Move".into() } };
    edited(session.handle(request).unwrap()).0
}

#[test]
fn workspace_refuses_paths_that_leave_the_root() {
    let fixture = Fixture::new("host-confine");
    let workspace = Workspace::new(fixture.root.path()).unwrap();
    for bad in ["..", "a/../b", "../x", "/etc/passwd", "a\\b", "C:/windows", "c:x", "a\0b"] {
        assert_eq!(workspace.resolve(bad).unwrap_err().code, ErrorCode::InvalidArgument, "{bad:?} should be refused");
    }
    assert_eq!(workspace.resolve("").unwrap(), workspace.root());
    assert_eq!(workspace.resolve("./a//b/").unwrap(), workspace.root().join("a/b"));
    assert_eq!(workspace.relative(&workspace.root().join("a/b")).as_deref(), Some("a/b"));
}

// NCPatcher joins `/`-separated names onto the project path it is handed, which Windows does not split after `\\?\`.
#[cfg(windows)]
#[test]
fn workspace_paths_carry_no_verbatim_prefix() {
    let fixture = Fixture::new("host-verbatim");
    let workspace = Workspace::new(fixture.root.path()).unwrap();
    std::fs::create_dir(fixture.root.path().join("project")).unwrap();
    for path in [workspace.root().to_path_buf(), workspace.resolve("project").unwrap(), workspace.resolve("project/new").unwrap()] {
        assert!(!path.to_string_lossy().starts_with(r"\\?\"), "{}", path.display());
        assert!(path.is_absolute());
    }
}

#[cfg(unix)]
#[test]
fn workspace_refuses_symlinks_that_lead_out() {
    let fixture = Fixture::new("host-symlink");
    let outside = TempDir::new("host-outside");
    write_bytes(&outside.path().join("secret.txt"), b"secret");
    std::os::unix::fs::symlink(outside.path(), fixture.root.path().join("link")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("missing"), fixture.root.path().join("dangling")).unwrap();
    std::fs::create_dir(fixture.root.path().join("inside")).unwrap();
    std::os::unix::fs::symlink(fixture.root.path().join("inside"), fixture.root.path().join("friendly")).unwrap();

    let workspace = Workspace::new(fixture.root.path()).unwrap();
    for bad in ["link", "link/secret.txt", "link/new/file", "dangling", "dangling/x"] {
        assert!(workspace.resolve(bad).is_err(), "{bad} should be refused");
    }
    // A link that stays inside is fine, and resolves to where it really points.
    assert_eq!(workspace.resolve("friendly/x").unwrap(), workspace.root().join("inside/x"));

    let mut session = Host::new(fixture.root.path()).unwrap().session();
    let Response::Directory(listing) = session.handle(Request::BrowseDirectory { path: String::new() }).unwrap() else { panic!() };
    let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"inside") && names.contains(&"friendly"));
    assert!(!names.contains(&"link") && !names.contains(&"dangling"), "{names:?}");
}

#[test]
fn requests_cannot_reach_outside_the_root() {
    let fixture = Fixture::new("host-escape");
    let mut session = fixture.session();
    for request in
        [Request::BrowseDirectory { path: "..".into() }, Request::OpenProject { path: "/tmp".into() }, Request::OpenProject { path: "../p".into() }]
    {
        assert_eq!(session.handle(request.clone()).unwrap_err().code, ErrorCode::InvalidArgument, "{request:?}");
    }
}

#[test]
fn browsing_lists_directories_first() {
    let fixture = Fixture::new("host-browse");
    write_bytes(&fixture.root.path().join("a.nds"), b"x");
    write_bytes(&fixture.root.path().join("sub/inner.nds"), b"xyz");
    write_bytes(&fixture.root.path().join(".hidden"), b"x");
    let mut session = fixture.session();
    let Response::Directory(listing) = session.handle(Request::BrowseDirectory { path: String::new() }).unwrap() else { panic!() };
    assert_eq!(listing.path, "");
    let rows: Vec<(&str, DirectoryEntryKind, u64)> = listing.entries.iter().map(|e| (e.name.as_str(), e.kind, e.size)).collect();
    assert_eq!(rows, [("sub", DirectoryEntryKind::Directory, 0), ("a.nds", DirectoryEntryKind::File, 1)]);
    let Response::Directory(inner) = session.handle(Request::BrowseDirectory { path: "sub".into() }).unwrap() else { panic!() };
    assert_eq!(inner.path, "sub");
    assert_eq!(inner.entries.len(), 1);
}

#[test]
fn ncpatcher_projects_are_listed_and_opened() {
    let (fixture, mut session) = Fixture::with_project("host-projects");
    // A legacy configuration is a project too, to be offered migration; a manifest of Big Star's own is not.
    write_bytes(&fixture.root.path().join("old/one/ncpatcher.json"), b"{}");
    write_bytes(&fixture.root.path().join("retired/big-star-project.yaml"), b"format: big-star-editor-project\nversion: 3\nname: \"Old\"\n");

    let Response::Projects(projects) = session.handle(Request::ListProjects).unwrap() else { panic!() };
    let listed: Vec<(&str, &str)> = projects.iter().map(|p| (p.path.as_str(), p.name.as_str())).collect();
    assert_eq!(listed, [("old/one", "one"), ("proj", "proj")]);
    assert_eq!(session.handle(Request::OpenProject { path: "retired".into() }).unwrap_err().code, ErrorCode::NotFound);

    let Response::Project(info) = session.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!((info.name.as_str(), info.rom_path.as_deref()), ("proj", Some("rom.nds")));
    assert_eq!(info.file_count, 3);
    assert_eq!(info.mode, bigstar_protocol::ProjectMode::NcPatcher);
    assert!(info.game_code.is_some());
    let Response::Settings(settings) = session.handle(Request::ProjectSettings).unwrap() else { panic!() };
    assert_eq!((settings.clean_rom.as_str(), settings.clean_rom_problem.as_deref()), ("rom.nds", None));

    // A project with no clean ROM opens, has no levels, and says what it lacks.
    session.handle(Request::OpenProject { path: "old/one".into() }).unwrap();
    let Response::Settings(settings) = session.handle(Request::ProjectSettings).unwrap() else { panic!() };
    assert!(settings.clean_rom_problem.unwrap().contains("no clean ROM"));
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    assert!(worlds.root.areas().iter().all(|a| !a.available));
    assert_eq!(session.handle(Request::OpenLevel { area: "course/A01_1".into() }).unwrap_err().code, ErrorCode::NotFound);
}

#[test]
fn the_clean_rom_is_asked_for_and_remembered() {
    let fixture = Fixture::new("host-clean-rom");
    let rom = make_rom(&[RomFile::new("course/A01_1.bin", b"x")], &[0; 32]);
    write_bytes(&fixture.root.path().join("roms/game.nds"), &rom);
    write_bytes(&fixture.root.path().join("roms/junk.nds"), b"not a ROM");
    write_bytes(&fixture.root.path().join("proj/ncpatcher.yaml"), b"version: 2\n");
    // Named, but not there: opening says so rather than refusing the project.
    write_bytes(&fixture.root.path().join("proj/.bigstar/workspace.json"), br#"{"clean_rom": "gone.nds"}"#);
    let mut session = fixture.session();
    let Response::Project(info) = session.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!(info.rom_path, None);
    let Response::Settings(settings) = session.handle(Request::ProjectSettings).unwrap() else { panic!() };
    assert!(settings.clean_rom_problem.unwrap().contains("gone.nds"));
    assert!(session.handle(Request::Build { verbose: false }).unwrap_err().message.contains("Choose one before building"));

    assert_eq!(session.handle(Request::SetCleanRom { path: "roms/junk.nds".into() }).unwrap_err().code, ErrorCode::InvalidArgument);
    assert_eq!(session.handle(Request::SetCleanRom { path: "../game.nds".into() }).unwrap_err().code, ErrorCode::InvalidArgument);
    let Response::Settings(settings) = session.handle(Request::SetCleanRom { path: "roms/game.nds".into() }).unwrap() else { panic!() };
    assert_eq!(settings.clean_rom_problem, None);
    // Outside the project it is kept as it is; inside, relative to the project.
    let stored = fixture.root.path().join("roms/game.nds").to_string_lossy().replace('\\', "/");
    assert_eq!(settings.clean_rom, stored);
    let events = session.drain_events();
    assert!(events.iter().any(|event| matches!(event, Event::SettingsChanged(s) if s.clean_rom == stored)));
    // Every frontend hears that the project reads a ROM now, not only the one that chose it.
    assert!(events.iter().any(|event| matches!(event, Event::ProjectChanged(info)
        if info.rom_path.as_deref() == Some(stored.as_str()) && info.file_count == 1)));
    // Before a first build it is what the editor reads.
    let Response::Project(info) = session.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!((info.rom_path.as_deref(), info.file_count), (Some(stored.as_str()), 1));

    // Remembered for the next session, which finds nothing wrong with it.
    let mut again = fixture.session();
    let Response::Project(info) = again.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!(info.game_code.as_deref(), Some("A2DE"));
    assert_eq!(crate::stored_clean_rom(&fixture.root.path().join("proj")), Some(fixture.root.path().join("roms/game.nds")));
}

#[test]
fn only_the_desktop_host_takes_a_clean_rom_outside_the_workspace() {
    let outside = TempDir::new("host-clean-rom-outside");
    let rom = outside.path().join("game.nds");
    write_bytes(&rom, &make_rom(&[RomFile::new("course/A01_1.bin", b"x")], &[0; 32]));
    let rom = rom.to_string_lossy().into_owned();
    let fixture = Fixture::new("host-clean-rom-desktop");
    write_bytes(&fixture.root.path().join("proj/ncpatcher.yaml"), b"version: 2\n");

    let mut served = fixture.session();
    served.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    assert_eq!(served.handle(Request::SetCleanRom { path: rom.clone() }).unwrap_err().code, ErrorCode::InvalidArgument);
    drop(served);

    let mut desktop = Host::for_desktop(fixture.root.path()).unwrap().session();
    desktop.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Settings(settings) = desktop.handle(Request::SetCleanRom { path: rom.clone() }).unwrap() else { panic!() };
    assert_eq!((settings.clean_rom.as_str(), settings.clean_rom_problem), (rom.replace('\\', "/").as_str(), None));
    // Even a served host builds from it once the settings name it.
    let mut again = fixture.session();
    let Response::Project(info) = again.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!(info.file_count, 1);
}

/// A project whose settings name no clean ROM takes the one ncpatcher.yaml names, and keeps it.
#[cfg(unix)]
#[test]
fn the_clean_rom_ncpatcher_yaml_names_is_taken() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new("host-clean-rom-yaml");
    let project = fixture.root.path().join("proj");
    write_bytes(&project.join("ncpatcher.yaml"), b"version: 2\nrom:\n  file: rom.nds\n");
    write_bytes(&project.join("rom.nds"), &make_rom(&[RomFile::new("course/A01_1.bin", b"x")], &[0; 32]));
    let answer = fixture.root.path().join("config.json");
    let config = format!(r#"{{"schema":"ncpatcher.config/1","version":2,"rom-file":"{}","variants":{{}}}}"#, project.join("rom.nds").display());
    write_bytes(&answer, config.as_bytes());
    let script = fixture.root.path().join("ncpatcher.sh");
    let text = format!("#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = config ] && exec cat '{}'; done\nexit 3\n", answer.display());
    write_bytes(&script, text.as_bytes());
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options = crate::HostOptions { ncpatcher: script, ..crate::HostOptions::default() };
    let mut session = Host::with_options(fixture.root.path(), options).unwrap().session();

    let Response::Project(info) = session.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!((info.rom_path.as_deref(), info.file_count), (Some("rom.nds"), 1));
    let Response::Settings(settings) = session.handle(Request::ProjectSettings).unwrap() else { panic!() };
    assert_eq!((settings.clean_rom.as_str(), settings.clean_rom_problem), ("rom.nds", None));
    assert_eq!(crate::stored_clean_rom(&project), Some(project.join("rom.nds")));
}

#[test]
fn level_requests_need_an_open_project() {
    let fixture = Fixture::new("host-noproject");
    let mut session = fixture.session();
    for request in [Request::ListLevels, Request::OpenLevel { area: "course/A01_1".into() }, Request::SaveLevel { level: 1 }] {
        assert_eq!(session.handle(request).unwrap_err().code, ErrorCode::InvalidArgument);
    }
}

#[test]
fn the_level_list_marks_the_areas_the_rom_holds() {
    let (_fixture, mut session) = Fixture::with_project("host-levels");
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    assert_eq!(worlds.root.groups[0].name, "World 1");
    assert_eq!(worlds.root.groups[0].levels[0].display_name, "1-1");
    assert_eq!(worlds.problem, None);
    let available: Vec<&str> = worlds.root.areas().into_iter().filter(|a| a.available).map(|a| a.token.as_str()).collect();
    // The Field area is held by the archive, while the multicard `J01_1` is a plain file the ROM lacks.
    assert_eq!(available, ["course/A01_1", "ARCHIVE/Dat_Field.narc/Dat/Field/J01_1"]);
    let versus = worlds.root.groups.iter().find(|group| group.name == "Mario vs. Luigi").unwrap();
    assert!(versus.groups[1].levels[0].areas[0].available, "under Download Play");
    // The American ROM is the only one without a third W6 Castle area.
    assert!(worlds.root.areas().iter().all(|a| a.token != "course/F11_3"));
}

#[test]
fn roms_other_than_the_american_one_list_its_missing_area() {
    let fixture = Fixture::new("host-levels-f11-3");
    let (course, bgdat) = level_files();
    let mut rom = make_rom(&[RomFile::new("course/F11_3.bin", &course), RomFile::new("course/F11_3_bgdat.bin", &bgdat)], &[0; 32]);
    rom[0x00C..0x010].copy_from_slice(b"A2DJ");
    make_project(fixture.root.path(), "proj", &rom);
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    let available: Vec<&str> = worlds.root.areas().into_iter().filter(|a| a.available).map(|a| a.token.as_str()).collect();
    assert_eq!(available, ["course/F11_3"]);
    assert_eq!(open_level(&mut session, "course/F11_3").title, "W6 Castle Area 3");
}

/// A project's `levels.yaml` takes the place of the editor's list: what it names is where it puts it, a module's own
/// level included, and only what no list names is a custom level. One that will not read leaves the editor's in force.
#[cfg(unix)]
#[test]
fn a_projects_level_list_replaces_the_editors() {
    let sources = [
        ("z_new/mine/Bonus.bin", 400, "modules/mine/nitrofs/z_new/mine/Bonus.bin"),
        ("z_new/mine/Bonus_bgdat.bin", 401, "modules/mine/nitrofs/z_new/mine/Bonus_bgdat.bin"),
        ("z_new/mine/Other.bin", 402, "modules/mine/nitrofs/z_new/mine/Other.bin"),
        ("z_new/mine/Other_bgdat.bin", 403, "modules/mine/nitrofs/z_new/mine/Other_bgdat.bin"),
    ];
    let (fixture, mut session) = with_plan("host-project-levels", &sources);
    let (course, bgdat) = level_files();
    let tree = fixture.root.path().join("proj/modules/mine/nitrofs");
    for name in ["Bonus", "Other"] {
        write_bytes(&tree.join(format!("z_new/mine/{name}.bin")), &course);
        write_bytes(&tree.join(format!("z_new/mine/{name}_bgdat.bin")), &bgdat);
    }
    let list = fixture.root.path().join("proj/levels.yaml");
    write_bytes(
        &list,
        b"levels:\n  - group:\n      name: \"World 9\"\n      levels:\n        - level:\n            name: \"9-1\"\n            areas: [course/A01_1, z_new/mine/Bonus]\n",
    );
    // Writing the file is a change of files, which the watcher reports in its own time; reopening reads it now.
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    assert_eq!(worlds.problem, None);
    let names: Vec<&str> = worlds.root.groups.iter().map(|group| group.name.as_str()).collect();
    assert_eq!(names, ["World 9", "Custom Levels"]);
    let tokens: Vec<(&str, bool)> = worlds.root.areas().into_iter().map(|a| (a.token.as_str(), a.available)).collect();
    assert_eq!(tokens, [("course/A01_1", true), ("z_new/mine/Bonus", true), ("z_new/mine/Other", true)]);
    assert_eq!(open_level(&mut session, "z_new/mine/Bonus").title, "9-1 Area 2");

    write_bytes(&list, b"levels:\n  - level: { name: x }\n");
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    assert!(worlds.problem.as_deref().is_some_and(|problem| problem.starts_with("levels.yaml was not used")), "{:?}", worlds.problem);
    assert_eq!(worlds.root.groups[0].name, "World 1");
}

#[test]
fn areas_named_the_old_way_still_open() {
    let (_fixture, mut session) = Fixture::with_project("host-legacy-tokens");
    assert_eq!(open_level(&mut session, "A01_1").area, "course/A01_1");
    assert_eq!(open_level(&mut session, "J01_1@Dat_Field").area, "ARCHIVE/Dat_Field.narc/Dat/Field/J01_1");
}

#[test]
fn edits_undo_redo_and_save() {
    let (fixture, mut session) = with_module("host-edit");
    let opened = open_level(&mut session, "course/A01_1");
    assert_eq!((opened.revision, opened.dirty, opened.title.as_str()), (1, false, "1-1 Area 1"));
    assert_eq!(opened.objects.len(), 2);
    assert_eq!(open_level(&mut session, "course/A01_1").level, opened.level, "reopening rejoins the session");

    let moved = move_first_object(&mut session, &opened, 40);
    assert_eq!((moved.revision, moved.dirty, moved.can_undo, moved.objects[0].x), (2, true, true, 40));
    assert_eq!(moved.undo_names, ["Move"]);

    let (undone, _) = edited(session.handle(Request::UndoLevel { level: opened.level }).unwrap());
    assert_eq!((undone.revision, undone.dirty, undone.objects[0].x, undone.can_redo), (3, false, 0, true));
    let (redone, _) = edited(session.handle(Request::RedoLevel { level: opened.level }).unwrap());
    assert_eq!((redone.revision, redone.objects[0].x), (4, 40));
    assert_eq!(session.handle(Request::RedoLevel { level: opened.level }).unwrap_err().code, ErrorCode::InvalidArgument);

    let (saved, _) = edited(session.handle(Request::SaveLevel { level: opened.level }).unwrap());
    assert_eq!((saved.revision, saved.dirty), (5, false));
    // Into the module, never the ROM: the ROM's copy is what it was. Only the file the edit changed is written; the
    // course still reads as the ROM has it, so the module is given no copy of it.
    let module = fixture.root.path().join("proj/modules/mine/nitrofs");
    assert!(!module.join("course/A01_1.bin").exists());
    assert!(module.join("course/A01_1_bgdat.bin").is_file());
    let Response::FileBytes { bytes, .. } = session.handle(Request::ReadFile { path: "course/A01_1.bin".into() }).unwrap() else { panic!() };
    assert_eq!(bytes, level_files().0, "without NCPatcher's plan, reads are the ROM's");
}

/// The files under a directory, relative to it, sorted.
fn files_under(dir: &std::path::Path) -> Vec<String> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn logged(session: &mut HostSession) -> Vec<String> {
    session.drain_events().into_iter().filter_map(|event| if let Event::Log { message, .. } = event { Some(message) } else { None }).collect()
}

#[test]
fn a_level_that_reads_as_the_layers_below_is_not_saved() {
    let (fixture, mut session) = with_module("host-save-unchanged");
    let module = fixture.root.path().join("proj/modules/mine/nitrofs");
    let opened = open_level(&mut session, "A01_1");
    session.drain_events();
    let (saved, _) = edited(session.handle(Request::SaveLevel { level: opened.level }).unwrap());
    assert!(!saved.dirty);
    assert!(files_under(&module).is_empty(), "{:?}", files_under(&module));
    assert!(logged(&mut session).iter().any(|line| line.contains("matches the layers below; nothing saved")));

    // An edit undone is no edit either.
    let moved = move_first_object(&mut session, &saved, 40);
    let (undone, _) = edited(session.handle(Request::UndoLevel { level: moved.level }).unwrap());
    session.handle(Request::SaveLevel { level: undone.level }).unwrap();
    assert!(files_under(&module).is_empty(), "{:?}", files_under(&module));
}

#[test]
fn a_level_edited_back_drops_the_modules_copy() {
    let (fixture, mut session) = with_module("host-save-revert");
    let project = fixture.root.path().join("proj");
    let module = project.join("modules/mine/nitrofs");
    let opened = open_level(&mut session, "A01_1");
    let moved = move_first_object(&mut session, &opened, 40);
    let (saved, _) = edited(session.handle(Request::SaveLevel { level: moved.level }).unwrap());
    assert_eq!(files_under(&module), ["course/A01_1_bgdat.bin"]);

    // Put back where it was and saved again, the module's copy is only a copy of what lies below, so it goes -- to
    // the trash, where it can be fetched back by hand.
    let back = move_first_object(&mut session, &saved, opened.objects[0].x);
    session.drain_events();
    session.handle(Request::SaveLevel { level: back.level }).unwrap();
    assert!(files_under(&module).is_empty(), "{:?}", files_under(&module));
    let trashed = files_under(&project.join(super::host::TRASH_DIR));
    assert_eq!(trashed.len(), 1);
    assert!(trashed[0].ends_with("/course/A01_1_bgdat.bin"), "{trashed:?}");
    assert!(logged(&mut session).iter().any(|line| line.contains("moved module mine's copy of course/A01_1_bgdat.bin")));
    // What reads now is the ROM's own level again.
    assert_eq!(open_level(&mut session, "A01_1").objects[0].x, opened.objects[0].x);
}

#[test]
fn a_file_written_as_the_layers_below_have_it_is_not_kept() {
    let (fixture, mut session) = with_module("host-write-unchanged");
    let module = fixture.root.path().join("proj/modules/mine/nitrofs");
    let (course, _) = level_files();
    session.drain_events();
    session.handle(Request::WriteFile { path: "course/A01_1.bin".into(), bytes: course.clone() }).unwrap();
    assert!(files_under(&module).is_empty());
    let lines = logged(&mut session);
    assert!(lines.iter().any(|line| line == "course/A01_1.bin matches the layers below; nothing written"), "{lines:?}");

    // Written differently, then back: the second write drops the first.
    session.handle(Request::WriteFile { path: "course/A01_1.bin".into(), bytes: vec![1, 2, 3] }).unwrap();
    assert_eq!(files_under(&module), ["course/A01_1.bin"]);
    session.drain_events();
    session.handle(Request::WriteFile { path: "course/A01_1.bin".into(), bytes: course }).unwrap();
    assert!(files_under(&module).is_empty());
    assert!(logged(&mut session).iter().any(|line| line.contains("moved module mine's copy to")));
}

#[test]
fn a_level_is_not_saved_without_a_module_to_save_into() {
    let (_fixture, mut session) = Fixture::with_project("host-edit-no-module");
    let opened = open_level(&mut session, "course/A01_1");
    let moved = move_first_object(&mut session, &opened, 40);
    let error = session.handle(Request::SaveLevel { level: moved.level }).unwrap_err();
    assert_eq!(error.message, "choose an active module in the Filesystem dock before saving");
    assert!(open_level(&mut session, "course/A01_1").dirty, "the edit is still there to save");
}

/// A level saved into the module reads back, in a fresh host, through the plan NCPatcher makes of it.
#[cfg(unix)]
#[test]
fn a_saved_level_reads_back_through_the_build_plan() {
    let sources = [
        ("course/A01_1.bin", 0, "modules/mine/nitrofs/course/A01_1.bin"),
        ("course/A01_1_bgdat.bin", 1, "modules/mine/nitrofs/course/A01_1_bgdat.bin"),
    ];
    let (fixture, mut session) = with_plan("host-edit-plan", &sources);
    let opened = open_level(&mut session, "course/A01_1");
    let moved = move_first_object(&mut session, &opened, 40);
    session.handle(Request::SaveLevel { level: moved.level }).unwrap();
    let options = crate::HostOptions { ncpatcher: fixture.root.path().join("ncpatcher.sh"), ..crate::HostOptions::default() };
    let mut other = Host::with_options(fixture.root.path(), options).unwrap().session();
    other.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let reopened = open_level(&mut other, "course/A01_1");
    assert_eq!((reopened.objects[0].x, reopened.dirty, reopened.revision), (40, false, 1));
}

/// A level a module adds under a name of its own is listed by its `_bgdat.bin`, under the module, and opens like any
/// other -- before a build has put it in the ROM. A module's copy of a vanilla level stays under its vanilla name.
#[cfg(unix)]
#[test]
fn a_modules_own_levels_are_listed_under_it() {
    let sources = [
        ("course/A01_1.bin", 0, "modules/mine/nitrofs/course/A01_1.bin"),
        ("course/A01_1_bgdat.bin", 1, "modules/mine/nitrofs/course/A01_1_bgdat.bin"),
        ("z_new/mine/Bonus.bin", 400, "modules/mine/nitrofs/z_new/mine/Bonus.bin"),
        ("z_new/mine/Bonus_bgdat.bin", 401, "modules/mine/nitrofs/z_new/mine/Bonus_bgdat.bin"),
        ("z_new/mine/Lonely_bgdat.bin", 402, "modules/mine/nitrofs/z_new/mine/Lonely_bgdat.bin"),
    ];
    let (fixture, mut session) = with_plan("host-custom-levels", &sources);
    let (course, bgdat) = level_files();
    let tree = fixture.root.path().join("proj/modules/mine/nitrofs");
    write_bytes(&tree.join("z_new/mine/Bonus.bin"), &course);
    write_bytes(&tree.join("z_new/mine/Bonus_bgdat.bin"), &bgdat);
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    let custom = worlds.root.groups.iter().find(|group| group.name == "Custom Levels").unwrap();
    assert!(custom.levels.is_empty(), "{custom:?}");
    let [mine] = custom.groups.as_slice() else { panic!("{custom:?}") };
    assert_eq!(mine.name, "mine");
    let [level] = mine.levels.as_slice() else { panic!("{custom:?}") };
    assert_eq!((level.display_name.as_str(), level.areas[0].token.as_str()), ("Bonus", "z_new/mine/Bonus"));
    assert_eq!(level.areas[0].bgdat_path, "z_new/mine/Bonus_bgdat.bin");
    let opened = open_level(&mut session, "z_new/mine/Bonus");
    assert_eq!(opened.title, "Bonus (mine)");
    assert!(!opened.objects.is_empty());
}

#[test]
fn stale_and_unknown_edits_are_refused() {
    let (_fixture, mut session) = Fixture::with_project("host-stale");
    let opened = open_level(&mut session, "course/A01_1");
    move_first_object(&mut session, &opened, 8);

    let stale = Request::EditLevel {
        level: opened.level,
        base_revision: opened.revision,
        edit: LevelEdit::Remove { selection: LevelEntitySelection::default(), name: "x".into() },
    };
    assert_eq!(session.handle(stale).unwrap_err().code, ErrorCode::InvalidArgument);
    let unknown = Request::EditLevel { level: 99, base_revision: 1, edit: LevelEdit::SetObjectBank { slot: 0, value: 1 } };
    assert_eq!(session.handle(unknown).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(session.handle(Request::UndoLevel { level: 99 }).unwrap_err().code, ErrorCode::NotFound);

    // An edit the level itself rejects leaves it untouched.
    let bad =
        LevelEntityUpdates { objects: vec![IndexedLevelValue { index: 50, value: NsmbLevelObject::default() }], ..LevelEntityUpdates::default() };
    let request = Request::EditLevel { level: opened.level, base_revision: 2, edit: LevelEdit::Update { updates: bad, name: "x".into() } };
    assert_eq!(session.handle(request).unwrap_err().code, ErrorCode::OutOfBounds);
    let again = open_level(&mut session, "course/A01_1");
    assert_eq!((again.revision, again.objects.len()), (2, 2));
}

#[test]
fn add_and_remove_report_what_changed() {
    let (_fixture, mut session) = Fixture::with_project("host-add");
    let opened = open_level(&mut session, "course/A01_1");
    let items = LevelEntityInsertions { objects: vec![object(7, 4, 4)], ..LevelEntityInsertions::default() };
    let request = Request::EditLevel { level: opened.level, base_revision: 1, edit: LevelEdit::Add { items, name: "Add object".into() } };
    let (added, outcome) = edited(session.handle(request).unwrap());
    assert_eq!(added.objects.len(), 3);
    let EditOutcome::Added(selection) = outcome else { panic!("{outcome:?}") };
    assert_eq!(selection.objects, [2]);

    let remove = LevelEntitySelection { objects: vec![0, 2], ..LevelEntitySelection::default() };
    let request = Request::EditLevel { level: opened.level, base_revision: 2, edit: LevelEdit::Remove { selection: remove, name: "Delete".into() } };
    let (removed, _) = edited(session.handle(request).unwrap());
    assert_eq!(removed.objects.iter().map(|o| o.object_id).collect::<Vec<_>>(), [2]);
}

#[test]
fn level_data_is_in_the_snapshot_and_edited_as_one_step() {
    let (_fixture, mut session) = Fixture::with_project("host-glue");
    let opened = open_level(&mut session, "course/A01_1");
    assert_eq!((opened.glue.clone(), opened.stage_object_id_base, opened.registration_hashes.clone()), (Default::default(), 326, vec![]));
    let glue = bigstar_formats::GlueBlock { flags: vec![0x1234_5678], values: vec![] };
    let request =
        Request::EditLevel { level: opened.level, base_revision: 1, edit: LevelEdit::SetGlue { glue: glue.clone(), name: "Edit level data".into() } };
    let (changed, _) = edited(session.handle(request).unwrap());
    assert_eq!(changed.glue, glue);
    assert_eq!(changed.undo_names, ["Edit level data"]);

    // A module sprite registers itself, and the snapshot says so.
    let sprite = bigstar_level::SpriteInsertion { value: Default::default(), hash: Some(0xabcd_0001) };
    let items = LevelEntityInsertions { sprites: vec![sprite], ..LevelEntityInsertions::default() };
    let request = Request::EditLevel { level: opened.level, base_revision: 2, edit: LevelEdit::Add { items, name: "Add custom sprite".into() } };
    let (added, _) = edited(session.handle(request).unwrap());
    assert_eq!(added.registration_hashes, [0xabcd_0001]);
    assert_eq!(added.course.sprites[0].id, 326);
}

#[test]
fn project_data_names_the_module_catalog() {
    let (_fixture, mut session) = Fixture::with_project("host-project-data");
    let Response::ProjectData(data) = session.handle(Request::ProjectData).unwrap() else { panic!() };
    assert_eq!(data.modules.stage_object_id_base, 326);
    // The synthetic ROM's ARM9 holds no bank table.
    assert_eq!(data.object_bank_overlays, None);
}

/// Against a real ROM, named by `BIGSTAR_NSMB_ROM`: the bank table is found in its ARM9. Skipped without one.
#[test]
fn a_real_rom_names_the_overlay_of_every_object_bank() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-banks");
    make_project(fixture.root.path(), "proj", &std::fs::read(rom).unwrap());
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::ProjectData(data) = session.handle(Request::ProjectData).unwrap() else { panic!() };
    let table = data.object_bank_overlays.expect("the clean ROM's bank table");
    assert_eq!((table[0][0], table[15][9]), (22, 21));
    assert_eq!(table[10], [u32::MAX; 10], "a slot with no banks");
}

#[test]
fn a_real_level_serves_its_tilesets_and_backgrounds_as_files() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-tilesets");
    make_project(fixture.root.path(), "proj", &std::fs::read(rom).unwrap());
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let snapshot = open_level(&mut session, "course/A01_1");
    let Response::TilesetResources(resources) =
        session.handle(Request::TilesetResources { subject: GraphicsSubject::Level(snapshot.level) }).unwrap()
    else {
        panic!()
    };
    assert_eq!(resources.tilesets.len(), 3);
    // Slot 0 is jyotyu, shared by every level; the level's own is in slot 1.
    assert_eq!(resources.tilesets[0].graphics.rom_path, "BG_ncg/d_2d_A_J_jyotyu_ncg.bin");
    assert!(resources.tilesets.iter().all(|slot| !slot.map16.bytes.is_empty()));
    assert!(!resources.background.screen.bytes.is_empty());
    assert_eq!(resources.references, snapshot.tileset_references);
    // 1-1 is grassland: its header names tileset 8, which the game's table makes the nohara set.
    assert_eq!(resources.tilesets[1].map16.rom_path, "BG_pnl/d_2d_PA_I_M_nohara.bin", "1-1's own tileset, in slot 1");
    assert_eq!(resources.tilesets[2].map16.rom_path, "BG_pnl/d_2d_PA_I_S_nohara.bin");
    assert_eq!(resources.tilesets[0].palette.rom_path, "BG_ncl/d_2d_A_J_jyotyu_ncl.bin", "grassland's blocks are the usual colours");
    let grassland_colours = resources.tilesets[1].palette.rom_path.clone();

    // A ghost house's graphics and background with the tileset block still naming grassland, as a level whose header
    // alone was changed has: the shared blocks turn ghost-house grey, the tileset keeps grassland's colours.
    let mut references = snapshot.tileset_references;
    (references.tileset_id, references.background_graphics_id, references.background_screen_id, references.background_palette_id) = (23, 23, 23, 23);
    let edit = LevelEdit::SetTilesetReferences { references };
    edited(session.handle(Request::EditLevel { level: snapshot.level, base_revision: snapshot.revision, edit }).unwrap());
    let Response::TilesetResources(resources) =
        session.handle(Request::TilesetResources { subject: GraphicsSubject::Level(snapshot.level) }).unwrap()
    else {
        panic!()
    };
    assert_eq!(resources.tilesets[0].palette.rom_path, "BG_ncl/d_2d_A_J_jyotyu_W_ncl.bin");
    assert_eq!(resources.tilesets[1].palette.rom_path, grassland_colours);
    assert_ne!(resources.tilesets[1].map16.rom_path, "BG_pnl/d_2d_PA_I_M_nohara.bin");
}

#[test]
fn a_real_rom_serves_each_entry_of_the_layer_list_alone() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-layer-list");
    make_project(fixture.root.path(), "proj", &std::fs::read(rom).unwrap());
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Layers(list) = session.handle(Request::ListLayers).unwrap() else { panic!() };
    assert_eq!((list.tilesets.len(), list.backgrounds.len(), list.foregrounds.len()), (2 + 76, 76 + 1, 76));
    assert_eq!(list.slot_name(None, 23), Some("Ghost house"));
    // Some slots of the retail tables hold no file, which the list marks rather than leaves out.
    assert!(list.foregrounds.iter().any(|entry| !entry.available));
    assert!(list.tilesets.iter().take(2 + 76).filter(|entry| entry.available).count() > 70);

    let resources = |session: &mut HostSession, subject: GraphicsSubject| {
        let Response::TilesetResources(resources) = session.handle(Request::TilesetResources { subject }).unwrap() else { panic!() };
        resources
    };
    let tileset = resources(&mut session, GraphicsSubject::Tileset(EntryKey::Table(8)));
    assert_eq!(tileset.tilesets[1].map16.rom_path, "BG_pnl/d_2d_PA_I_M_nohara.bin");
    assert!(tileset.background.screen.rom_path.is_empty() && tileset.foreground.screen.rom_path.is_empty());
    assert_eq!(tileset.references.tileset_id, 8);
    let shared = resources(&mut session, GraphicsSubject::Tileset(EntryKey::Shared));
    assert!(shared.tilesets[1].graphics.rom_path.is_empty(), "no level tileset beside the shared one");
    let background = resources(&mut session, GraphicsSubject::Background(EntryKey::Table(23)));
    assert!(background.tilesets.is_empty() && background.foreground.screen.rom_path.is_empty());
    assert!(!background.background.screen.bytes.is_empty());
    let jungle = resources(&mut session, GraphicsSubject::Background(EntryKey::File("Jungle 2 [unused]".into())));
    assert_eq!(jungle.background.graphics.rom_path, "BG_ncg/d_2d_W_M_back_jungle2_ncg.bin");
    let title = resources(&mut session, GraphicsSubject::Scene("Title screen".into()));
    assert!(title.tilesets.is_empty());
    for layer in [&title.background, &title.tileset_layer, &title.foreground] {
        assert!(!layer.graphics.bytes.is_empty() && !layer.palette.bytes.is_empty() && !layer.screen.bytes.is_empty());
    }
    assert!(session.handle(Request::TilesetResources { subject: GraphicsSubject::Scene("Nowhere".into()) }).is_err());
}

/// A project's `layers.yaml` is laid over the editor's list rather than taking its place. One that will not read
/// leaves the editor's in force, and says why.
#[test]
fn a_projects_layer_list_merges_into_the_editors() {
    let (fixture, mut session) = Fixture::with_project("host-project-layers");
    let Response::Layers(list) = session.handle(Request::ListLayers).unwrap() else { panic!() };
    assert_eq!(list.problem, None);
    assert_eq!(list.slot_name(Some(BackgroundLayer::Background), 23), Some("Ghost house"));
    assert_eq!(list.scenes[0].subject, GraphicsSubject::Scene("Title screen".into()));

    let file = fixture.root.path().join("proj/layers.yaml");
    write_bytes(&file, b"backgrounds:\n  - id: 23\n    name: Haunted mansion\n");
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Layers(list) = session.handle(Request::ListLayers).unwrap() else { panic!() };
    assert_eq!(list.problem, None);
    assert_eq!(list.slot_name(Some(BackgroundLayer::Background), 23), Some("Haunted mansion"));
    assert_eq!(list.slot_name(Some(BackgroundLayer::Background), 22).map(str::is_empty), Some(false));
    assert_eq!(list.backgrounds.len(), 77);

    write_bytes(&file, b"backgrounds:\n  - { id: 23 }\n");
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Layers(list) = session.handle(Request::ListLayers).unwrap() else { panic!() };
    assert!(list.problem.as_deref().is_some_and(|problem| problem.starts_with("layers.yaml was not used")), "{:?}", list.problem);
    assert_eq!(list.slot_name(Some(BackgroundLayer::Background), 23), Some("Ghost house"));
}

#[test]
fn a_level_round_trips_through_its_bytes_as_one_step() {
    let (_fixture, mut session) = Fixture::with_project("host-bytes");
    let opened = open_level(&mut session, "course/A01_1");
    let Response::LevelBytes(bytes) = session.handle(Request::LevelBytes { level: opened.level }).unwrap() else { panic!() };
    assert!(bytes.course_file_id.is_some() && bytes.bgdat_file_id.is_some(), "plain ROM files have ids");
    // One object fewer: the BGDat is ten bytes an object, then the terminator.
    let mut bgdat = bytes.bgdat.clone();
    bgdat.drain(..10);
    let edit = LevelEdit::ReplaceSerialized { course: bytes.course.clone(), bgdat, name: "Hex edit level".into() };
    let (replaced, _) = edited(session.handle(Request::EditLevel { level: opened.level, base_revision: 1, edit }).unwrap());
    assert_eq!((replaced.objects.len(), replaced.undo_names[0].as_str()), (opened.objects.len() - 1, "Hex edit level"));
    // Garbage is refused and changes nothing.
    let edit = LevelEdit::ReplaceSerialized { course: vec![1, 2, 3], bgdat: vec![], name: "x".into() };
    assert!(session.handle(Request::EditLevel { level: opened.level, base_revision: 2, edit }).is_err());
}

#[test]
fn finders_search_every_level_including_unsaved_edits() {
    let (_fixture, mut session) = Fixture::with_project("host-find");
    let Response::Found(found) = session.handle(Request::FindEntities { sprites: false, id: 2 }).unwrap() else { panic!() };
    let areas: Vec<&str> = found.iter().map(|f| f.area.as_str()).collect();
    assert!(areas.contains(&"course/A01_1") && areas.contains(&"ARCHIVE/Dat_Field.narc/Dat/Field/J01_1"), "{areas:?}");
    // An open session counts as it stands.
    let opened = open_level(&mut session, "course/A01_1");
    let remove = LevelEntitySelection { objects: (0..opened.objects.len()).collect(), ..LevelEntitySelection::default() };
    session
        .handle(Request::EditLevel { level: opened.level, base_revision: 1, edit: LevelEdit::Remove { selection: remove, name: "x".into() } })
        .unwrap();
    let Response::Found(found) = session.handle(Request::FindEntities { sprites: false, id: 2 }).unwrap() else { panic!() };
    assert!(found.iter().all(|f| f.area != "course/A01_1"));
    let Response::Found(none) = session.handle(Request::FindEntities { sprites: true, id: 9999 }).unwrap() else { panic!() };
    assert!(none.is_empty());
    let Response::LevelSounds(sounds) = session.handle(Request::LevelSounds).unwrap() else { panic!() };
    let open = AreaSounds::of(&opened.course).into_iter().collect::<Vec<_>>();
    assert!(sounds.len() > 1 && !open.is_empty() && sounds.iter().any(|level| level.title == opened.title && level.sounds == open));
}

/// Against a real USA ROM, named by `BIGSTAR_NSMB_ROM`: the game's own levels all have the memory for their sounds, or the
/// way it is counted is wrong. Skipped without one.
#[test]
fn a_real_roms_levels_fit_the_sound_memory() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let dir = TempDir::new("host-sound-memory");
    let path = dir.path().join("game.nds");
    std::fs::copy(rom, &path).unwrap();
    let mut session = Host::for_local_roms(crate::HostOptions::default()).session();
    session.handle(Request::OpenRom { path: path.to_string_lossy().into_owned() }).unwrap();
    let Response::FileBytes { bytes, .. } = session.handle(Request::ReadFile { path: "sound_data.sdat".into() }).unwrap() else { panic!() };
    let archive = bigstar_formats::parse_sound_archive(bytes).unwrap();
    let Response::LevelSounds(levels) = session.handle(Request::LevelSounds).unwrap() else { panic!() };
    let mut fullest = (0, String::new());
    for level in levels.iter().filter(|level| !level.area.contains("/J")) {
        for area in &level.sounds {
            let (all, song) = archive.area_memory(*area);
            assert!(all.fits() && song.is_none_or(|song| song.fits()), "{} {all:?} {song:?}", level.title);
            fullest = fullest.max((all.used, level.area.clone()));
        }
    }
    // As much as the game itself has in use there, in an emulator.
    assert_eq!(fullest, (782_744, "course/A08_2".to_owned()));
    let songs = (0..archive.sequences.len()).filter(|song| archive.sequences[*song].is_some());
    assert!(songs.into_iter().all(|song| archive.song_memory(song).fits()));
}

#[test]
fn unsaved_levels_are_autosaved_and_offered_to_the_next_session() {
    let (fixture, mut session) = with_module("host-recovery");
    let opened = open_level(&mut session, "course/A01_1");
    move_first_object(&mut session, &opened, 9);
    session.shared().write_recovery_snapshots();
    let autosaves = fixture.root.path().join("proj/.bigstar/autosave");
    assert_eq!(std::fs::read_dir(&autosaves).unwrap().count(), 1);
    // This session's own autosave is not offered back to it.
    let Response::Recovery(offered) = session.handle(Request::Recovery).unwrap() else { panic!() };
    assert!(offered.is_empty());

    // The next host finds it, and accepting it makes a dirty session holding the edit.
    drop(session);
    let mut next = fixture.session();
    next.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Recovery(offered) = next.handle(Request::Recovery).unwrap() else { panic!() };
    assert_eq!(offered, [bigstar_protocol::RecoverableLevel { area: "course/A01_1".into(), title: "1-1 Area 1".into() }]);
    let Response::Recovered(areas) = next.handle(Request::Recover { accept: true }).unwrap() else { panic!() };
    assert_eq!(areas, ["course/A01_1"]);
    let recovered = open_level(&mut next, "course/A01_1");
    assert_eq!((recovered.objects[0].x, recovered.dirty, recovered.undo_names[0].as_str()), (9, true, "Recover autosave"));

    // Saved, there is nothing left to recover; declined, the autosaves go.
    next.handle(Request::SaveLevel { level: recovered.level }).unwrap();
    next.shared().write_recovery_snapshots();
    assert_eq!(std::fs::read_dir(&autosaves).unwrap().count(), 0);
    std::fs::write(autosaves.join(super::host::recovery_name_for_tests("course/A01_1")), b"stale").unwrap();
    let Response::Recovered(none) = next.handle(Request::Recover { accept: false }).unwrap() else { panic!() };
    assert!(none.is_empty());
    assert_eq!(std::fs::read_dir(&autosaves).unwrap().count(), 0);
}

/// A project whose last build left a module graph naming module `mine` with a NitroFS tree.
fn with_module(label: &str) -> (Fixture, HostSession) {
    let (fixture, mut session) = Fixture::with_project(label);
    let project = fixture.root.path().join("proj");
    let modules = format!(
        r#"{{"schema":"ncpatcher.modules/1","dir":"{dir}/modules","modules":[{{"key":"mine","id":"Mine","name":"My module","enabled":true,
            "dir":"{dir}/modules/mine","nitrofs":{{"dir":"{dir}/modules/mine/nitrofs"}},"components":[]}}]}}"#,
        dir = project.display()
    );
    write_bytes(&project.join("build/generated/modules.json"), modules.as_bytes());
    std::fs::create_dir_all(project.join("modules/mine/nitrofs")).unwrap();
    // Opening a project asks NCPatcher about it, so it opens again to read the graph written here.
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    (fixture, session)
}

fn listing(session: &mut HostSession) -> bigstar_protocol::FilesystemListing {
    match session.handle(Request::Filesystem).unwrap() {
        Response::Filesystem(listing) => *listing,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_filesystem_lists_the_rom_with_ids_icons_and_archive_members_on_demand() {
    let (_fixture, mut session) = Fixture::with_project("host-fs");
    let listing = listing(&mut session);
    let find = |path: &str| listing.entries.iter().find(|e| e.path == path).cloned().unwrap_or_else(|| panic!("{path}"));
    let course = find("course/A01_1.bin");
    assert_eq!((course.status, course.icon, course.id.is_some(), course.from_module), (FileStatus::Vanilla, FileIcon::Level, true, false));
    assert_eq!(find("ARCHIVE/Dat_Field.narc").icon, FileIcon::Archive);
    assert!(!listing.pending);

    let Response::Files(members) = session.handle(Request::ListArchive { path: "ARCHIVE/Dat_Field.narc".into() }).unwrap() else { panic!() };
    assert_eq!(
        members.iter().map(|m| (m.path.as_str(), m.member_id)).collect::<Vec<_>>(),
        [("ARCHIVE/Dat_Field.narc!Dat/Field/J01_1.bin", Some(0)), ("ARCHIVE/Dat_Field.narc!Dat/Field/J01_1_bgdat.bin", Some(1))]
    );
    let Response::FileBytes { bytes, .. } =
        session.handle(Request::ReadFile { path: "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1_bgdat.bin".into() }).unwrap()
    else {
        panic!()
    };
    assert_eq!(bytes, level_files().1);

    // The level list names the files the way the dock does.
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    let areas: Vec<_> = worlds.root.areas().into_iter().filter(|a| a.available).collect();
    assert!(areas.iter().any(|a| a.course_path == "course/A01_1.bin" && a.bgdat_path == "course/A01_1_bgdat.bin"));
    assert!(areas.iter().any(|a| a.course_path == "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1.bin"));
}

#[test]
fn writes_go_to_the_module_and_new_files_under_z_new() {
    let (fixture, mut session) = with_module("host-fs-write");
    let project = fixture.root.path().join("proj");
    let listing = listing(&mut session);
    assert_eq!(listing.modules, [bigstar_protocol::ModuleChoice { key: "mine".into(), name: "My module".into() }]);
    assert_eq!(listing.active_module, "mine");

    session.handle(Request::WriteFile { path: "course/A01_1.bin".into(), bytes: vec![1, 2, 3] }).unwrap();
    assert_eq!(std::fs::read(project.join("modules/mine/nitrofs/course/A01_1.bin")).unwrap(), [1, 2, 3]);
    let Response::FileTargets(holding) = session.handle(Request::FileTargets { path: "course/A01_1.bin".into() }).unwrap() else { panic!() };
    assert_eq!(holding, [""], "the base layer holds it");
    // Reads go through NCPatcher's plan; with no NCPatcher to ask there is none, and the ROM's copy is what reads, as
    // in the Qt editor.
    let Response::FileBytes { bytes, .. } = session.handle(Request::ReadFile { path: "course/A01_1.bin".into() }).unwrap() else { panic!() };
    assert_eq!(bytes, level_files().0);

    let error = session.handle(Request::WriteFile { path: "elsewhere/new.bin".into(), bytes: vec![1] }).unwrap_err();
    assert_eq!(error.message, "New NitroFS files must be under z_new/.");
    session.handle(Request::WriteFile { path: "z_new/new.bin".into(), bytes: vec![9] }).unwrap();
    assert!(project.join("modules/mine/nitrofs/z_new/new.bin").is_file());
}

#[test]
fn several_files_are_written_at_once() {
    let (fixture, mut session) = with_module("host-fs-write-many");
    let project = fixture.root.path().join("proj");
    listing(&mut session);
    session.drain_events();
    let files = vec![
        bigstar_protocol::FileWrite { path: "course/A01_1.bin".into(), bytes: vec![1] },
        bigstar_protocol::FileWrite { path: "z_new/b.bin".into(), bytes: vec![2] },
    ];
    assert_eq!(session.handle(Request::WriteFiles { files }).unwrap(), Response::Done);
    assert_eq!(std::fs::read(project.join("modules/mine/nitrofs/course/A01_1.bin")).unwrap(), [1]);
    assert_eq!(std::fs::read(project.join("modules/mine/nitrofs/z_new/b.bin")).unwrap(), [2]);
    // The write announces the change itself; the project watcher may announce the new files again, later.
    assert!(session.drain_events().iter().any(|event| matches!(event, Event::GraphicsChanged { .. })));

    // The first file that cannot be written stops the rest, and says why.
    let files = vec![
        bigstar_protocol::FileWrite { path: "elsewhere/new.bin".into(), bytes: vec![1] },
        bigstar_protocol::FileWrite { path: "z_new/c.bin".into(), bytes: vec![3] },
    ];
    assert_eq!(session.handle(Request::WriteFiles { files }).unwrap_err().message, "New NitroFS files must be under z_new/.");
    assert!(!project.join("modules/mine/nitrofs/z_new/c.bin").exists());
}

#[test]
fn a_removed_module_file_goes_to_the_projects_trash() {
    let (fixture, mut session) = with_module("host-fs-remove");
    let project = fixture.root.path().join("proj");
    // A module file the view knows about (it reads the module trees through the plan, which needs NCPatcher; without
    // one the ROM's own file cannot be removed).
    let error = session.handle(Request::RemoveFile { path: "course/A01_1.bin".into() }).unwrap_err();
    assert_eq!(error.message, "only a file a module supplies can be removed");
    let error = session.handle(Request::RemoveFile { path: "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1.bin".into() }).unwrap_err();
    assert!(error.message.contains("there is no file") || error.message.contains("archive"), "{}", error.message);
    assert!(!project.join(super::host::TRASH_DIR).exists());
}

/// A host whose NCPatcher is a script printing `config` as `config dump`'s answer.
#[cfg(unix)]
fn with_config(label: &str, config: &str) -> (Fixture, HostSession) {
    use std::os::unix::fs::PermissionsExt;
    let (fixture, _) = Fixture::with_project(label);
    let answer = fixture.root.path().join("config.json");
    write_bytes(&answer, config.as_bytes());
    let script = fixture.root.path().join("ncpatcher.sh");
    let text = format!("#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = config ] && exec cat '{}'; done\nexit 3\n", answer.display());
    write_bytes(&script, text.as_bytes());
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options = crate::HostOptions { ncpatcher: script, ..crate::HostOptions::default() };
    let mut session = Host::with_options(fixture.root.path(), options).unwrap().session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    (fixture, session)
}

#[test]
fn the_banner_needs_a_configured_file_to_go_to() {
    // Without NCPatcher's configuration there is nowhere for an edit to go, so the banner is not offered.
    let (_fixture, mut session) = Fixture::with_project("host-banner-none");
    let error = session.handle(Request::Banner).unwrap_err();
    assert!(error.message.contains("nowhere for an edited banner to go"), "{}", error.message);
}

#[cfg(unix)]
#[test]
fn the_banner_is_read_from_the_rom_until_the_configured_file_exists() {
    let config = r#"{"schema":"ncpatcher.config/1","version":2,"rom-banner":"","variants":{}}"#;
    let (_fixture, mut session) = with_config("host-banner-unconfigured", config);
    let error = session.handle(Request::Banner).unwrap_err();
    assert!(error.message.contains("configures no rom.banner"), "{}", error.message);

    let config = r#"{"schema":"ncpatcher.config/1","version":2,"rom-banner":"assets/banner.bin","variants":{}}"#;
    let (fixture, mut session) = with_config("host-banner", config);
    let Response::Banner { bytes, target } = session.handle(Request::Banner).unwrap() else { panic!("not a banner") };
    assert_eq!(target, "assets/banner.bin");
    assert_eq!(bytes.get(..3), Some(&[1, 0, 0xAB][..]), "the ROM's own banner");

    let mut edited = bytes.clone();
    edited[0x20] = 0x55;
    assert_eq!(session.handle(Request::WriteBanner { bytes: edited.clone() }).unwrap(), Response::Done);
    assert_eq!(std::fs::read(fixture.root.path().join("proj/assets/banner.bin")).unwrap(), edited);
    let Response::Banner { bytes, .. } = session.handle(Request::Banner).unwrap() else { panic!("not a banner") };
    assert_eq!(bytes, edited, "the configured file once it exists");
}

#[test]
fn download_play_areas_are_read_from_their_archive() {
    let (fixture, mut session) = with_module("host-narc");
    let opened = open_level(&mut session, "ARCHIVE/Dat_Field.narc/Dat/Field/J01_1");
    assert_eq!(opened.objects.len(), 2);
    let moved = move_first_object(&mut session, &opened, 12);
    session.handle(Request::SaveLevel { level: moved.level }).unwrap();
    // A member is saved beside its archive, for the next build to sweep back into the container. Objects are in the
    // bgdat; the course is as the ROM has it, so it is not copied.
    let archive = fixture.root.path().join("proj/modules/mine/nitrofs/ARCHIVE/Dat_Field_narc/Dat/Field");
    assert!(archive.join("J01_1_bgdat.bin").is_file());
    assert!(!archive.join("J01_1.bin").exists());
    assert_eq!(session.handle(Request::OpenLevel { area: "J01_1".into() }).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(session.handle(Request::OpenLevel { area: "nope".into() }).unwrap_err().code, ErrorCode::NotFound);
}

#[test]
fn a_project_with_unsaved_levels_stays_open() {
    let (fixture, mut session) = Fixture::with_project("host-dirty");
    make_project(fixture.root.path(), "elsewhere", &std::fs::read(fixture.root.path().join("roms/game.nds")).unwrap());
    let opened = open_level(&mut session, "course/A01_1");
    let moved = move_first_object(&mut session, &opened, 3);
    assert_eq!(session.handle(Request::CloseProject).unwrap_err().code, ErrorCode::InvalidArgument);
    assert_eq!(session.handle(Request::OpenProject { path: "elsewhere".into() }).unwrap_err().code, ErrorCode::InvalidArgument);
    // Opening the open project joins it, as another frontend does: the unsaved edit is still there.
    assert!(matches!(session.handle(Request::OpenProject { path: "proj".into() }).unwrap(), Response::Project(_)));
    assert!(open_level(&mut session, "course/A01_1").dirty);
    session.handle(Request::CloseLevel { level: moved.level }).unwrap();
    assert_eq!(session.handle(Request::CloseLevel { level: moved.level }).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(session.handle(Request::CloseProject).unwrap(), Response::Done);
    assert_eq!(session.handle(Request::ListLevels).unwrap_err().code, ErrorCode::InvalidArgument);
}

#[test]
fn every_connection_hears_about_changes() {
    let (_fixture, mut first) = Fixture::with_project("host-events");
    let mut second = Host { shared: first_shared(&first) }.session();
    first.drain_events();
    let opened = open_level(&mut first, "course/A01_1");
    let moved = move_first_object(&mut first, &opened, 5);

    let heard = second.drain_events();
    assert!(heard.contains(&Event::LevelChanged { level: moved.level, revision: 2, dirty: true }), "{heard:?}");
    assert!(first.drain_events().contains(&Event::LevelChanged { level: moved.level, revision: 2, dirty: true }));
    assert!(second.drain_events().is_empty(), "events are delivered once");
}

fn first_shared(session: &HostSession) -> std::sync::Arc<crate::host::Shared> {
    session.shared()
}

mod graphics {
    use std::time::{Duration, Instant};

    use bigstar_protocol::{ActorInput, DrawKind, Event, Request, Response, Service};

    use super::{Fixture, open_level};
    use crate::HostSession;

    fn write(path: &std::path::Path, text: impl AsRef<[u8]>) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// An image already held frees its duplicate, and the allocator hands that address to the next image.
    #[test]
    fn a_texture_is_never_named_by_a_freed_images_address() {
        use std::sync::Arc;

        use bigstar_formats::RgbaImage;

        let image = |shade: u8| RgbaImage { width: 1, height: 1, pixels: vec![shade; 4] };
        let mut store = crate::graphics::TextureStore::default();
        let first = store.add_owned(image(1));
        for shade in 2..=64 {
            assert_eq!(store.add_owned(image(1)), first);
            assert_eq!(store.add(Arc::new(image(1))), first);
            let id = store.add_owned(image(shade));
            assert_ne!(id, first);
            assert_eq!(store.get(&id).unwrap().rgba, vec![shade; 4]);
            let id = store.add(Arc::new(image(shade)));
            assert_eq!(store.get(&id).unwrap().rgba, vec![shade; 4]);
        }
    }

    /// A 3x2 PNG the actor's `init` loads beside its script.
    fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    const ACTOR: &str = r##"
local still
return {
    hash = 0x1234,
    name = "Project Actor",
    category = "Tests",
    fields = { { key = "size", label = "Size", bitOffset = 0, bitWidth = 4 } },
    init = function(ctx) still = ctx.loadImage("images/still.png") end,
    grabBounds = function(actor) return { x = actor.pixelX, y = actor.pixelY, width = 16 + actor.fields.size, height = 16 } end,
    render = function(actor, renderer)
        renderer:draw(still, { x = actor.pixelX, y = actor.pixelY })
        renderer:fillRect({ x = actor.pixelX, y = actor.pixelY, width = 4, height = 4, color = "#ff000080" })
        return true
    end,
}"##;

    fn wait_for(session: &mut HostSession, wanted: impl Fn(&Event) -> bool) -> Vec<Event> {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            seen.extend(session.drain_events());
            if seen.iter().any(&wanted) {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the event never came; saw {seen:?}");
    }

    #[test]
    fn actors_render_through_the_host_and_their_stills_arrive_by_hash() {
        let (fixture, mut session) = Fixture::with_project("host-actors");
        let project = fixture.root.path().join("proj");
        write(&project.join("bigstar/actors/custom.lua"), ACTOR);
        write(&project.join("bigstar/actors/images/still.png"), png());

        let Response::ActorCatalog(catalog) = session.handle(Request::ActorCatalog).unwrap() else { panic!("not a catalog") };
        // Every shipped actor, and the project's own in front of them.
        assert_eq!(catalog.actors.len(), 306);
        let custom = catalog.actors.iter().find(|actor| actor.definition.hash == Some(0x1234)).unwrap();
        assert!(custom.has_renderer && custom.init_error.is_none(), "{:?}", custom.init_error);
        assert_eq!(custom.definition.category, "Tests");
        // The synthetic ROM has no class table, so vanilla sprites have nothing to map to.
        assert!(catalog.sprite_object_ids.is_empty());

        let input = ActorInput { sprite_type: 0, hash: Some(0x1234), x: 2, y: 3, pixel_x: 32.0, pixel_y: 48.0, settings: 5, events: [0, 0] };
        let missing = ActorInput { hash: None, ..input.clone() };
        let Response::ActorDraws { generation, draws } = session.handle(Request::RenderActors { inputs: vec![input, missing] }).unwrap() else {
            panic!("not draws")
        };
        assert!(generation >= 1);
        assert_eq!(draws.len(), 2);
        let draw = &draws[0];
        assert!(draw.found && draw.custom_rendered && draw.error.is_none(), "{:?}", draw.error);
        assert_eq!(draw.grab.unwrap().width, 21, "the declared field reaches the bounds function");
        assert_eq!(draw.commands.len(), 2);
        assert_eq!(draw.commands[1].kind, DrawKind::FillRect);
        assert_eq!(draw.commands[1].color, 0xff00_0080);
        assert!(!draws[1].found, "a vanilla sprite with no class table has no actor");

        // The still travels by content hash, once.
        let texture = draw.commands[0].texture.clone().unwrap();
        let Response::Textures(textures) = session.handle(Request::GetTextures { ids: vec![texture.clone(), "nonsense".into()] }).unwrap() else {
            panic!("not textures")
        };
        assert_eq!(textures.len(), 1);
        assert_eq!((textures[0].width, textures[0].height), (3, 2));
        assert_eq!(&textures[0].rgba[..4], &[10, 20, 30, 255]);
        assert_eq!(textures[0].id, texture);
    }

    #[test]
    fn a_declared_actor_without_a_script_is_still_in_the_catalog() {
        let (fixture, _) = Fixture::with_project("host-declared-actors");
        let project = fixture.root.path().join("proj");
        write(
            &project.join("build/generated/stageobjects.json"),
            r#"{"schema":"nsmbtool.stageobjects/1","stageObjectIdBase":326,"stageObjects":[
                {"name":"coop.CoopFlagActor.Default","hash":"0xf46a44b9","module":"coop","component":"CustomWorldUnlock","object":"CoopFlagActor","variant":"Default","objectId":387,"info":"CoopFlagActor::ObjectInfo_Default","header":"coop_flag.hpp"}
            ]}"#,
        );
        // The catalog is read when the project opens.
        let mut session = fixture.session();
        session.handle(Request::OpenProject { path: "proj".into() }).unwrap();

        let Response::ActorCatalog(catalog) = session.handle(Request::ActorCatalog).unwrap() else { panic!("not a catalog") };
        let declared = catalog.actors.iter().find(|actor| actor.definition.hash == Some(0xf46a_44b9)).expect("the declared actor is listed");
        assert_eq!(declared.definition.name, "coop.CoopFlagActor.Default");
        assert_eq!(declared.definition.object_id, 387);
        assert!(!declared.has_renderer, "nothing draws it, so it keeps the stock marker");
    }

    #[test]
    fn level_graphics_report_what_could_not_be_resolved() {
        let (_fixture, mut session) = Fixture::with_project("host-level-graphics");
        let snapshot = open_level(&mut session, "course/A01_1");
        assert_eq!(snapshot.sprite_hashes.len(), snapshot.course.sprites.len());
        let Response::LevelGraphics(graphics) = session.handle(Request::LevelGraphics { level: snapshot.level }).unwrap() else {
            panic!("not graphics")
        };
        // The synthetic ROM is not NSMB: the overlay holds no resource tables, which is an answer, not a failure.
        assert_eq!(graphics.level, snapshot.level);
        assert!(graphics.error.is_some());
        assert!(session.handle(Request::LevelGraphics { level: 999 }).is_err());
    }

    #[test]
    fn the_variant_persists_and_closes_level_sessions() {
        let (fixture, mut session) = Fixture::with_project("host-variant");
        let Response::Settings(settings) = session.handle(Request::ProjectSettings).unwrap() else { panic!("not settings") };
        assert!(settings.active_variant.is_empty());
        assert_eq!(settings.generated_path, "build/generated");
        assert!(settings.patcher_error.is_some(), "this project has no ncpatcher.yaml for NCPatcher to read");

        let snapshot = open_level(&mut session, "course/A01_1");
        session.drain_events();
        let Response::Settings(switched) = session.handle(Request::SetActiveVariant { variant: "fr".into() }).unwrap() else {
            panic!("not settings")
        };
        assert_eq!(switched.active_variant, "fr");
        let events = session.drain_events();
        assert!(events.iter().any(|event| matches!(event, Event::SettingsChanged(settings) if settings.active_variant == "fr")));
        assert!(events.iter().any(|event| matches!(event, Event::GraphicsChanged { .. })));
        // The old session read through the old variant's layers, so it is gone.
        assert!(session.handle(Request::CloseLevel { level: snapshot.level }).is_err());
        session.handle(Request::SetActiveModule { module: "coop".into() }).unwrap();

        // Another host on the same workspace finds the choice where it was left.
        let mut again = fixture.session();
        again.handle(Request::OpenProject { path: "proj".into() }).unwrap();
        let Response::Settings(restored) = again.handle(Request::ProjectSettings).unwrap() else { panic!("not settings") };
        assert_eq!((restored.active_variant.as_str(), restored.active_module.as_str()), ("fr", "coop"));
    }

    #[test]
    fn a_changed_script_makes_the_graphics_stale() {
        let (fixture, mut session) = Fixture::with_project("host-watch");
        let project = fixture.root.path().join("proj");
        let Response::ActorCatalog(before) = session.handle(Request::ActorCatalog).unwrap() else { panic!("not a catalog") };
        // The directory exists before the script does: a watch reaches a new directory only after it appears, so a file
        // written into one at once may be reported only as its directory.
        std::fs::create_dir_all(project.join("bigstar/actors")).unwrap();
        // Let the watcher settle so the import's own writes are not mistaken for this change.
        std::thread::sleep(Duration::from_millis(600));
        session.drain_events();

        write(&project.join("bigstar/actors/late.lua"), r#"return { hash = 0x99, name = "Late" }"#);
        let events = wait_for(&mut session, |event| matches!(event, Event::GraphicsChanged { .. }));
        assert!(events.iter().any(|event| matches!(event, Event::FilesChanged { paths } if paths.iter().any(|p| p.ends_with("late.lua")))));
        let generation =
            events.iter().find_map(|event| if let Event::GraphicsChanged { generation } = event { Some(*generation) } else { None }).unwrap();
        assert!(generation > before.generation);

        // The next answer is rebuilt from disk and carries the new generation.
        let Response::ActorCatalog(after) = session.handle(Request::ActorCatalog).unwrap() else { panic!("not a catalog") };
        assert!(after.generation >= generation);
        assert_eq!(after.actors.len(), before.actors.len() + 1);
    }
}

/// Events until one answers `done`, or none for five seconds.
fn events_until(session: &mut HostSession, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    let start = std::time::Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < std::time::Duration::from_secs(5) {
        let events = session.drain_events();
        let finished = events.iter().any(&done);
        seen.extend(events);
        if finished {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    seen
}

#[test]
fn a_build_needs_a_yaml_config_and_a_legacy_one_is_offered_for_migration() {
    let (fixture, mut session) = Fixture::with_project("host-build-config");
    assert_eq!(session.handle(Request::BuildConfig).unwrap(), Response::BuildConfig(bigstar_protocol::BuildConfigKind::Yaml));
    std::fs::remove_file(fixture.root.path().join("proj/ncpatcher.yaml")).unwrap();
    assert_eq!(session.handle(Request::BuildConfig).unwrap(), Response::BuildConfig(bigstar_protocol::BuildConfigKind::None));
    let error = session.handle(Request::Build { verbose: false }).unwrap_err();
    assert_eq!(error.message, "This project has no ncpatcher.yaml, so there is nothing for NCPatcher to build.");
    write_bytes(&fixture.root.path().join("proj/ncpatcher.json"), b"{}");
    assert_eq!(
        session.handle(Request::BuildConfig).unwrap(),
        Response::BuildConfig(bigstar_protocol::BuildConfigKind::Legacy("ncpatcher.json".into()))
    );
    assert!(session.handle(Request::Build { verbose: false }).unwrap_err().message.contains("legacy ncpatcher.json"));
    // Cancelling with nothing running is not an error.
    assert_eq!(session.handle(Request::CancelBuild).unwrap(), Response::Done);
}

#[cfg(unix)]
#[test]
fn a_build_streams_what_it_does_and_its_rom_becomes_the_projects() {
    use std::os::unix::fs::PermissionsExt;
    let (fixture, _) = with_module("host-build");
    let project = fixture.root.path().join("proj");
    // Says its builds go to `build/rom.nds`, and builds by copying the clean ROM it is handed to `--out`, after one
    // progress line, one diagnostic and one log line.
    let script = fixture.root.path().join("ncpatcher.sh");
    let text = format!(
        r#"#!/bin/sh
out=""; rom=""; prev=""; build=""; config=""
for a in "$@"; do
  [ "$prev" = --out ] && out="$a"; [ "$prev" = --rom ] && rom="$a"
  [ "$a" = build ] && build=1; [ "$a" = config ] && config=1; prev="$a"
done
if [ -n "$config" ]; then
  echo '{{"schema":"ncpatcher.config/1","version":2,"rom-file":"'"$rom"'","rom-output":"{output}","variants":{{}}}}'
  exit 0
fi
[ -z "$build" ] && exit 3
echo '{{"type":"progress","phase":"compile","current":1,"total":2,"item":"main.cpp"}}'
echo '{{"type":"diagnostic","level":"warning","code":"NCP0100","message":"unused variable","location":{{"file":"src/main.cpp","line":3,"col":5}}}}'
echo linking >&2
cp "$rom" "$out"
"#,
        output = project.join("build/rom.nds").display()
    );
    write_bytes(&script, text.as_bytes());
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options = crate::HostOptions { ncpatcher: script, ..crate::HostOptions::default() };
    let mut session = Host::with_options(fixture.root.path(), options).unwrap().session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let snapshot = open_level(&mut session, "course/A01_1");
    let moved = move_first_object(&mut session, &snapshot, 7);
    assert!(moved.dirty);
    session.drain_events();

    assert_eq!(session.handle(Request::Build { verbose: false }).unwrap(), Response::Done);
    let events = events_until(&mut session, |event| matches!(event, Event::Build(bigstar_protocol::BuildEvent::Finished(_))));
    let build: Vec<&bigstar_protocol::BuildEvent> =
        events.iter().filter_map(|event| if let Event::Build(build) = event { Some(build) } else { None }).collect();
    assert!(matches!(build.first(), Some(bigstar_protocol::BuildEvent::Started { .. })));
    assert!(build.iter().any(|e| matches!(e, bigstar_protocol::BuildEvent::Progress { phase, total: 2, .. } if phase == "compile")));
    assert!(build.iter().any(|e| matches!(e, bigstar_protocol::BuildEvent::Diagnostic(d)
        if d.code == "NCP0100" && d.file == "src/main.cpp" && d.line == 3 && d.level == bigstar_protocol::DiagnosticLevel::Warning)));
    assert!(build.iter().any(|e| matches!(e, bigstar_protocol::BuildEvent::Log(line) if line == "linking")));
    let Some(bigstar_protocol::BuildEvent::Finished(outcome)) = build.last() else { panic!("{build:?}") };
    assert!(outcome.ok && outcome.applied, "{outcome:?}");
    // The edit was saved first, the built ROM is where ncpatcher.yaml sends it, the project still reads its clean ROM,
    // and every level session closed to read what the build may have changed.
    assert!(project.join("build/rom.nds").is_file());
    let Response::Project(info) = session.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!(info.rom_path.as_deref(), Some("rom.nds"));
    assert!(events.iter().any(|event| matches!(event, Event::SettingsChanged(_))));
    assert!(session.handle(Request::CloseLevel { level: snapshot.level }).is_err());
    // The edit went into the module before the build; this stand-in does not build it in, NCPatcher does.
    assert_eq!(files_under(&project.join("modules/mine/nitrofs")), ["course/A01_1_bgdat.bin"]);
    assert!(!open_level(&mut session, "course/A01_1").dirty);
}

#[cfg(unix)]
#[test]
fn a_module_file_deleted_since_the_last_build_reads_as_the_clean_rom_has_it() {
    use std::os::unix::fs::PermissionsExt;
    let (fixture, _) = with_module("host-clean-under-build");
    let project = fixture.root.path().join("proj");
    // The last build put the module's 1-1, whose first object sits at 5, into `build/rom.nds`; the module's copy has
    // been deleted since, though the plan NCPatcher answers with still names it.
    let mut built = EditableLevel::load(&level_files().0, &level_files().1, None).unwrap();
    built
        .update_entities(
            LevelEntityUpdates { objects: vec![IndexedLevelValue { index: 0, value: object(1, 5, 0) }], ..LevelEntityUpdates::default() },
            "Move",
        )
        .unwrap();
    let rom = make_rom(
        &[
            RomFile::new("course/A01_1.bin", &built.serialize_course().unwrap()),
            RomFile::new("course/A01_1_bgdat.bin", &built.serialize_bgdat().unwrap()),
        ],
        &[0; 32],
    );
    write_bytes(&project.join("build/rom.nds"), &rom);
    let modules = std::fs::read_to_string(project.join("build/generated/modules.json")).unwrap();
    let plan = r#"{"schema":"ncpatcher.files/1","planned":true,"count":1,"files":[{"id":0,"path":"course/A01_1.bin","size":3,
        "action":"modified","source":"modules/mine/nitrofs/course/A01_1.bin","module":"mine","component":"Vanilla"}]}"#;
    let config =
        format!(r#"{{"schema":"ncpatcher.config/1","version":2,"rom-output":"{}","variants":{{}}}}"#, project.join("build/rom.nds").display());
    let answers = fixture.root.path().join("answers");
    for (name, text) in [("config", config.as_str()), ("modules", modules.as_str()), ("plan", plan)] {
        write_bytes(&answers.join(format!("{name}.json")), text.as_bytes());
    }
    let script = fixture.root.path().join("ncpatcher.sh");
    let text = format!(
        "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in config|modules|plan) exec cat '{}'/\"$a.json\";; esac; done\nexit 3\n",
        answers.display()
    );
    write_bytes(&script, text.as_bytes());
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options = crate::HostOptions { ncpatcher: script, mount_virtual_rom: false, ..crate::HostOptions::default() };
    let mut session = Host::with_options(fixture.root.path(), options).unwrap().session();
    let Response::Project(info) = session.handle(Request::OpenProject { path: "proj".into() }).unwrap() else { panic!() };
    assert_eq!(info.rom_path.as_deref(), Some("rom.nds"), "the clean ROM, not the build");
    assert_eq!(open_level(&mut session, "course/A01_1").objects[0].x, 0);
}

/// A project with module `mine` whose NCPatcher (a script) answers `config dump`, `modules dump` and `files plan`
/// with the documents given, the plan built from `planned` (path, id, module source) entries.
#[cfg(unix)]
fn with_plan(label: &str, planned: &[(&str, i64, &str)]) -> (Fixture, HostSession) {
    with_plans(label, planned, &Scoped::default())
}

/// What a script NCPatcher answers a scoped plan with: `files plan --below-module` and `--from-module`, each refused
/// as by an NCPatcher that does not know the option when absent. `desktop` opens the project in the desktop app's own
/// host.
#[derive(Default)]
struct Scoped<'a> {
    below: Option<&'a str>,
    from: Option<&'a str>,
    desktop: bool,
}

#[cfg(unix)]
fn with_plans(label: &str, planned: &[(&str, i64, &str)], scoped: &Scoped) -> (Fixture, HostSession) {
    use std::os::unix::fs::PermissionsExt;
    let (fixture, _) = Fixture::with_project(label);
    let project = fixture.root.path().join("proj");
    std::fs::create_dir_all(project.join("modules/mine/nitrofs")).unwrap();
    let modules = format!(
        r#"{{"schema":"ncpatcher.modules/1","dir":"{dir}/modules","modules":[{{"key":"mine","id":"Mine","name":"My module","enabled":true,
            "dir":"{dir}/modules/mine","nitrofs":{{"dir":"{dir}/modules/mine/nitrofs"}},"components":[]}}]}}"#,
        dir = project.display()
    );
    let files: Vec<String> = planned
        .iter()
        .map(|(path, id, source)| {
            format!(r#"{{"id":{id},"path":"{path}","size":3,"action":"modified","source":"{source}","module":"mine","component":"Vanilla"}}"#)
        })
        .collect();
    let plan = format!(r#"{{"schema":"ncpatcher.files/1","planned":true,"count":{},"files":[{}]}}"#, files.len(), files.join(","));
    let config = r#"{"schema":"ncpatcher.config/1","version":2,"variants":{}}"#;
    let answers = fixture.root.path().join("answers");
    for (name, text) in [("config", config.to_owned()), ("modules", modules), ("plan", plan)] {
        write_bytes(&answers.join(format!("{name}.json")), text.as_bytes());
    }
    for (name, text) in [("plan-below", scoped.below), ("plan-from", scoped.from)] {
        if let Some(text) = text {
            write_bytes(&answers.join(format!("{name}.json")), text.as_bytes());
        }
    }
    let script = fixture.root.path().join("ncpatcher.sh");
    let text = format!(
        "#!/bin/sh\nd='{}'\ns=''\nfor a in \"$@\"; do case \"$a\" in --below-module) s=-below;; --from-module) s=-from;; esac; done\n\
         for a in \"$@\"; do case \"$a\" in config|modules) exec cat \"$d/$a.json\";; \
         plan) [ -f \"$d/plan$s.json\" ] || {{ echo \"The following argument was not expected: --${{s#-}}-module\" >&2; exit 2; }}; exec cat \"$d/plan$s.json\";; \
         esac; done\nexit 3\n",
        answers.display()
    );
    write_bytes(&script, text.as_bytes());
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options = crate::HostOptions { ncpatcher: script, mount_virtual_rom: false, ..crate::HostOptions::default() };
    let host = match scoped.desktop {
        true => Host::for_desktop_with_options(fixture.root.path(), options).unwrap(),
        false => Host::with_options(fixture.root.path(), options).unwrap(),
    };
    let mut session = host.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    (fixture, session)
}

#[test]
fn preferences_persist_and_saves_keep_that_many_backups() {
    let (fixture, mut session) = with_module("host-preferences");
    let project = fixture.root.path().join("proj");
    let Response::Settings(settings) = session.handle(Request::ProjectSettings).unwrap() else { panic!() };
    assert_eq!((settings.autosave_minutes, settings.backups_kept), (1, 10), "the defaults");
    let Response::Settings(settings) = session.handle(Request::SetPreferences { autosave_minutes: 90, backups_kept: 2 }).unwrap() else { panic!() };
    assert_eq!((settings.autosave_minutes, settings.backups_kept), (60, 2), "clamped");

    // Each save after the first backs up what it overwrites; only the newest two backups of the kind stay.
    let mut snapshot = open_level(&mut session, "course/A01_1");
    for x in 1..=4 {
        snapshot = move_first_object(&mut session, &snapshot, x);
        let Response::Edited { snapshot: saved, .. } = session.handle(Request::SaveLevel { level: snapshot.level }).unwrap() else { panic!() };
        snapshot = *saved;
    }
    let backups: Vec<String> =
        std::fs::read_dir(project.join(".bigstar/backups")).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(backups.len(), 2, "{backups:?}");
    assert!(backups.iter().all(|name| name.starts_with("levels-")));

    // Another host on the project finds the preferences where they were left.
    let mut again = fixture.session();
    again.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Settings(restored) = again.handle(Request::ProjectSettings).unwrap() else { panic!() };
    assert_eq!((restored.autosave_minutes, restored.backups_kept), (60, 2));
}

/// What a save overwrites in a module is kept, one backup a save, as many as the project says, and each kind apart.
#[test]
fn files_are_backed_up_before_a_save_overwrites_them() {
    let (fixture, mut session) = with_module("host-file-backups");
    session.handle(Request::SetPreferences { autosave_minutes: 1, backups_kept: 2 }).unwrap();
    let sounds = |last: u8| [&include_bytes!("../../ui-egui/assets/demo/demo.sdat")[..], &[last]].concat();
    let mut save = |files: &[(&str, Vec<u8>)]| {
        let files = files.iter().map(|(path, bytes)| bigstar_protocol::FileWrite { path: format!("z_new/{path}"), bytes: bytes.clone() }).collect();
        assert_eq!(session.handle(Request::WriteFiles { files }).unwrap(), Response::Done);
    };
    let root = fixture.root.path().join("proj/.bigstar/backups");
    let kept = |kind: &str| {
        let mut found: Vec<_> = std::fs::read_dir(&root).into_iter().flatten().map(|entry| entry.unwrap().path()).collect();
        found.retain(|path| path.file_name().unwrap().to_string_lossy().starts_with(kind));
        found.sort();
        found
    };
    /// The files in a backup, by name.
    fn inside(at: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let entries = std::fs::read_dir(at).unwrap().map(|entry| entry.unwrap().path());
        let files = entries.flat_map(|path| match path.is_dir() {
            true => inside(&path),
            false => [(path.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap())].into(),
        });
        files.collect()
    }
    let (sound, tiles, message) = ("sounds.sdat", "tiles.bin", "text.bmg");
    save(&[(sound, sounds(1)), (tiles, vec![1]), (message, vec![1])]);
    assert!(!root.exists(), "there was nothing to overwrite");
    save(&[(sound, sounds(2)), (tiles, vec![2]), (message, vec![2])]);
    let together = kept("files-");
    assert_eq!((together.len(), kept("sounds-").len()), (1, 1));
    assert_eq!(inside(&together[0]), [(message.to_owned(), vec![1]), (tiles.to_owned(), vec![1])].into());
    assert_eq!(inside(&kept("sounds-")[0]), [(sound.to_owned(), sounds(1))].into());
    save(&[(tiles, vec![2])]);
    assert_eq!(kept("files-").len(), 1, "nothing changed");
    // Many small saves keep the newest two of their own kind, and the sounds' stays.
    (3..8).for_each(|byte| save(&[(tiles, vec![byte])]));
    let newest: Vec<_> = kept("files-").iter().map(|backup| inside(backup)[tiles].clone()).collect();
    assert_eq!((newest, kept("sounds-").len()), (vec![vec![5], vec![6]], 1));
}

/// Background and foreground screens name tiles and palette rows from where the game loads each layer; read from
/// zero, every lookup missed and both layers came out blank. A level without a foreground names it 0xFFFF.
#[test]
fn real_backgrounds_and_foregrounds_draw() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-backgrounds");
    make_project(fixture.root.path(), "proj", &std::fs::read(rom).unwrap());
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let drawn = |session: &mut HostSession, area: &str| {
        let level = open_level(session, area).level;
        let Response::LevelGraphics(graphics) = session.handle(Request::LevelGraphics { level }).unwrap() else { panic!() };
        let ids: Vec<String> = [&graphics.background, &graphics.foreground].iter().filter_map(|layer| layer.texture.clone()).collect();
        let Response::Textures(textures) = session.handle(Request::GetTextures { ids }).unwrap() else { panic!() };
        let opaque =
            |texture: &bigstar_protocol::TextureData| texture.rgba.chunks(4).filter(|pixel| pixel[3] != 0).count() * 100 / (texture.rgba.len() / 4);
        (graphics, textures.iter().map(opaque).collect::<Vec<_>>())
    };
    let (graphics, opaque) = drawn(&mut session, "course/A01_1");
    assert!(graphics.background.error.is_none() && graphics.foreground.error.is_none(), "{graphics:?}");
    // The shared tileset's question blocks say what they hold, so the canvas can show it.
    let held: std::collections::HashSet<u8> = graphics.tilesets[0]
        .behaviors
        .iter()
        .map(|&b| bigstar_formats::decode_tile_behavior(b))
        .filter(|parts| parts.flags & 4 != 0)
        .map(|parts| parts.parameter)
        .collect();
    // A mushroom or flower, a star and a coin.
    for parameter in [0, 1, 7] {
        assert!(held.contains(&parameter), "{parameter} in {held:?}");
    }
    assert_eq!(opaque.len(), 2);
    assert_eq!(opaque[0], 100, "the sky fills the background");
    assert!((10..100).contains(&opaque[1]), "the hills stand over a see-through foreground: {}%", opaque[1]);
    // 1-1's bonus room names no foreground: nothing is drawn for it, and nothing is wrong.
    let (graphics, _) = drawn(&mut session, "course/A01_3");
    assert!(graphics.background.texture.is_some());
    assert_eq!((graphics.foreground.texture.as_ref(), graphics.foreground.error.as_ref()), (None, None));
}

/// The shipped background scripts against a real ROM: every layer has a name, and the ones the game animates come
/// back as the frames it plays, each a picture the host can hand over.
#[test]
fn real_backgrounds_are_named_and_animated() {
    use bigstar_level::BackgroundLayer;
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-background-scripts");
    make_project(fixture.root.path(), "proj", &std::fs::read(rom).unwrap());
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    let areas: Vec<bigstar_protocol::AreaSummary> = worlds.root.areas().into_iter().cloned().collect();
    let (mut animated, mut seen) = (std::collections::BTreeMap::new(), 0);
    for area in areas.iter().filter(|area| area.available) {
        let Ok(Response::Level(snapshot)) = session.handle(Request::OpenLevel { area: area.token.clone() }) else { continue };
        let Response::LevelGraphics(graphics) = session.handle(Request::LevelGraphics { level: snapshot.level }).unwrap() else { panic!() };
        seen += 1;
        assert!(graphics.error.is_none(), "{}: {:?}", area.course_path, graphics.error);
        assert_eq!(graphics.backgrounds.definitions.len(), 152);
        let references = snapshot.tileset_references;
        for (layer, image, screen) in [
            (BackgroundLayer::Background, &graphics.background, references.background_screen_id),
            (BackgroundLayer::Foreground, &graphics.foreground, references.foreground_screen_id),
        ] {
            assert!(image.error.is_none(), "{} {layer:?}: {:?}", area.course_path, image.error);
            if image.texture.is_none() {
                continue;
            }
            assert!(
                graphics.backgrounds.name(layer, screen).is_some_and(|name| !name.starts_with("Empty")),
                "{} {layer:?} {screen}",
                area.course_path
            );
            if image.frames.is_empty() {
                continue;
            }
            // The first step of every animation the game ships is the picture the files already hold.
            assert_eq!(image.frames.first().map(|frame| &frame.texture), image.texture.as_ref(), "{} {layer:?} {screen}", area.course_path);
            let ids: Vec<String> = image.frames.iter().map(|frame| frame.texture.clone()).collect();
            let Response::Textures(textures) = session.handle(Request::GetTextures { ids: ids.clone() }).unwrap() else { panic!() };
            assert!(textures.iter().all(|texture| (texture.width, texture.height) == (512, 512)));
            let distinct: std::collections::BTreeSet<&String> = ids.iter().collect();
            let ticks: u32 = image.frames.iter().map(|frame| frame.ticks).sum();
            animated.entry((layer, screen)).or_insert((distinct.len(), image.frames.len(), ticks));
        }
        session.handle(Request::CloseLevel { level: snapshot.level }).unwrap();
    }
    assert!(seen > 150, "{seen}");
    println!("{animated:#?}");
    // A castle animates eight pictures of its foreground, five frames each. The volcano plays 40 steps over 448
    // frames, but its six source frames hold only two different pictures.
    assert_eq!(animated.get(&(BackgroundLayer::Foreground, 1)), Some(&(8, 8, 40)));
    assert_eq!(animated.get(&(BackgroundLayer::Foreground, 15)), Some(&(2, 40, 448)));
    assert_eq!(animated.get(&(BackgroundLayer::Background, 7)), Some(&(8, 8, 128)));
}

/// A ROM holding 1-1 and the Field download-play area.
fn small_rom() -> Vec<u8> {
    let (course, bgdat) = level_files();
    let narc = make_narc(&[("Dat/Field/J01_1.bin", &course), ("Dat/Field/J01_1_bgdat.bin", &bgdat)]);
    make_rom(
        &[RomFile::new("course/A01_1.bin", &course), RomFile::new("course/A01_1_bgdat.bin", &bgdat), RomFile::new("ARCHIVE/Dat_Field.narc", &narc)],
        &[0; 32],
    )
}

impl Fixture {
    /// The full path of `relative` under the fixture, as a file dialog would give it.
    fn full(&self, relative: &str) -> String {
        self.root.path().join(relative).to_string_lossy().into_owned()
    }

    /// A session on the desktop app's host for ROMs on this machine, which has no workspace.
    fn rom_session(&self) -> HostSession {
        Host::for_local_roms(crate::HostOptions::default()).session()
    }
}

/// `roms/game.nds`, the small ROM, opened to edit directly by its full path.
fn with_rom(label: &str) -> (Fixture, HostSession, Vec<u8>) {
    let fixture = Fixture::new(label);
    let rom = small_rom();
    write_bytes(&fixture.root.path().join("roms/game.nds"), &rom);
    let mut session = fixture.rom_session();
    match session.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap() {
        Response::Project(info) => {
            assert_eq!(info.mode, bigstar_protocol::ProjectMode::Rom);
            assert_eq!((info.path, info.name.as_str()), (fixture.full("roms/game.nds"), "game.nds"));
        }
        other => panic!("unexpected {other:?}"),
    }
    (fixture, session, rom)
}

fn rom_file(fixture: &Fixture, path: &str, inside: &str) -> Vec<u8> {
    rom_member(std::fs::read(fixture.root.path().join(path)).unwrap(), inside)
}

fn rom_member(rom: Vec<u8>, inside: &str) -> Vec<u8> {
    let mut reader = bigstar_project::RomReader::from_bytes("rom.nds", rom.into()).unwrap();
    match inside.split_once('!') {
        Some((container, member)) => reader.read_member(container, member).unwrap(),
        None => reader.read(inside).unwrap(),
    }
}

#[test]
fn a_rom_edited_directly_saves_levels_into_itself() {
    let (fixture, mut session, original) = with_rom("host-rom-level");
    let snapshot = open_level(&mut session, "course/A01_1");
    let moved = move_first_object(&mut session, &snapshot, 42);
    // Nothing touches the file until a save.
    assert_eq!(std::fs::read(fixture.root.path().join("roms/game.nds")).unwrap(), original);

    let (saved, _) = edited(session.handle(Request::SaveLevel { level: moved.level }).unwrap());
    assert!(!saved.dirty);
    let course = rom_file(&fixture, "roms/game.nds", "course/A01_1.bin");
    let bgdat = rom_file(&fixture, "roms/game.nds", "course/A01_1_bgdat.bin");
    assert_eq!(EditableLevel::load(&course, &bgdat, None).unwrap().objects()[0].x, 42);
    // The first save kept the ROM it overwrote, untouched.
    let backups: Vec<_> = std::fs::read_dir(fixture.root.path().join("roms/.bigstar/backups")).unwrap().flatten().collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read(backups[0].path().join("game.nds")).unwrap(), original);

    // A second save rebuilds from the original again, so the file does not grow with every save.
    let again = move_first_object(&mut session, &saved, 7);
    let (saved, _) = edited(session.handle(Request::SaveLevel { level: again.level }).unwrap());
    let size = std::fs::metadata(fixture.root.path().join("roms/game.nds")).unwrap().len();
    let third = move_first_object(&mut session, &saved, 9);
    session.handle(Request::SaveLevel { level: third.level }).unwrap();
    assert_eq!(std::fs::metadata(fixture.root.path().join("roms/game.nds")).unwrap().len(), size);
    assert_eq!(std::fs::read_dir(fixture.root.path().join("roms/.bigstar/backups")).unwrap().count(), 1);

    // Reopened from disk, the level is what was saved.
    let mut fresh = fixture.rom_session();
    fresh.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap();
    assert_eq!(open_level(&mut fresh, "course/A01_1").objects[0].x, 9);
}

#[test]
fn a_rom_edited_directly_replaces_files_and_members_but_adds_none() {
    let (fixture, mut session, _) = with_rom("host-rom-files");
    session.handle(Request::WriteFile { path: "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1_bgdat.bin".into(), bytes: b"MEMBER".to_vec() }).unwrap();
    assert_eq!(rom_file(&fixture, "roms/game.nds", "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1_bgdat.bin"), b"MEMBER");
    // The edit is what the host reads back, and what the ROM's other member still is.
    match session.handle(Request::ReadFile { path: "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1_bgdat.bin".into() }).unwrap() {
        Response::FileBytes { bytes, .. } => assert_eq!(bytes, b"MEMBER"),
        other => panic!("unexpected {other:?}"),
    }
    let (course, _) = level_files();
    assert_eq!(rom_file(&fixture, "roms/game.nds", "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1.bin"), course);

    let refused = session.handle(Request::WriteFile { path: "z_new/fresh.bin".into(), bytes: vec![1] }).unwrap_err();
    assert!(refused.message.contains("files can be replaced but not added"), "{}", refused.message);
    // A refused write leaves nothing behind to fail the next one.
    session.handle(Request::WriteFile { path: "course/A01_1.bin".into(), bytes: course.clone() }).unwrap();
}

#[test]
fn a_rom_edited_directly_refuses_what_needs_an_ncpatcher_project() {
    let (_fixture, mut session, _) = with_rom("host-rom-refusals");
    for request in [
        Request::Build { verbose: false },
        Request::SetActiveVariant { variant: "fr".into() },
        Request::SetActiveModule { module: "coop".into() },
        Request::RemoveFile { path: "course/A01_1.bin".into() },
    ] {
        let error = session.handle(request.clone()).unwrap_err();
        assert!(error.message.contains("editing a ROM directly"), "{request:?}: {}", error.message);
    }
    match session.handle(Request::ProjectSettings).unwrap() {
        Response::Settings(settings) => assert!(settings.variants.is_empty() && settings.modules.is_empty() && settings.patcher_error.is_none()),
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(session.handle(Request::FileTargets { path: "course/A01_1.bin".into() }).unwrap(), Response::FileTargets(t) if t.is_empty()));
    assert!(matches!(session.handle(Request::Filesystem).unwrap(), Response::Filesystem(listing) if !listing.entries.is_empty()));
    // There is no workspace behind a ROM on this machine.
    for request in [Request::ListProjects, Request::BrowseDirectory { path: String::new() }, Request::OpenProject { path: "proj".into() }] {
        let error = session.handle(request.clone()).unwrap_err();
        assert!(error.message.contains("no workspace"), "{request:?}: {}", error.message);
    }
}

#[test]
fn a_rom_saved_as_another_takes_later_saves_with_it() {
    let (fixture, mut session, original) = with_rom("host-rom-save-as");
    let snapshot = open_level(&mut session, "course/A01_1");
    let moved = move_first_object(&mut session, &snapshot, 5);
    session.handle(Request::SaveLevel { level: moved.level }).unwrap();
    match session.handle(Request::SaveRomAs { path: fixture.full("roms/copy.nds") }).unwrap() {
        Response::Project(info) => assert_eq!((info.path, info.name.as_str()), (fixture.full("roms/copy.nds"), "copy.nds")),
        other => panic!("unexpected {other:?}"),
    }
    let current = open_level(&mut session, "course/A01_1");
    let again = move_first_object(&mut session, &current, 11);
    session.handle(Request::SaveLevel { level: again.level }).unwrap();
    let x = |path: &str| {
        let course = rom_file(&fixture, path, "course/A01_1.bin");
        let bgdat = rom_file(&fixture, path, "course/A01_1_bgdat.bin");
        EditableLevel::load(&course, &bgdat, None).unwrap().objects()[0].x
    };
    assert_eq!((x("roms/game.nds"), x("roms/copy.nds")), (5, 11));
    assert_ne!(std::fs::read(fixture.root.path().join("roms/game.nds")).unwrap(), original);
}

#[test]
fn roms_are_opened_by_path_only_by_the_desktop_host() {
    let fixture = Fixture::new("host-rom-paths");
    write_bytes(&fixture.root.path().join("roms/game.nds"), &small_rom());
    // A workspace host, served or not, never opens a ROM by path: not inside its root, and not outside it.
    let mut session = fixture.session();
    for path in [fixture.full("roms/game.nds"), "roms/game.nds".to_owned()] {
        let error = session.handle(Request::OpenRom { path }).unwrap_err();
        assert!(error.message.contains("does not open ROMs by path"), "{}", error.message);
    }
    // The desktop host does, by the full path a file dialog gives.
    let mut local = fixture.rom_session();
    assert!(local.handle(Request::OpenRom { path: "roms/game.nds".into() }).unwrap_err().message.contains("full path"));
    write_bytes(&fixture.root.path().join("other.nds"), b"not a ROM at all");
    assert!(local.handle(Request::OpenRom { path: fixture.full("other.nds") }).is_err());
    let mut renamed = small_rom();
    renamed[0x0C..0x10].copy_from_slice(b"AMKE");
    write_bytes(&fixture.root.path().join("kart.nds"), &renamed);
    let error = local.handle(Request::OpenRom { path: fixture.full("kart.nds") }).unwrap_err();
    assert!(error.message.contains("not New Super Mario Bros."), "{}", error.message);
}

/// Sends `rom` to the host in pieces of `piece` bytes, and gives back what the last one answered.
fn upload(session: &mut HostSession, name: &str, rom: &[u8], piece: usize) -> bigstar_core::Result<Response> {
    let mut last = Err(bigstar_core::Error::new(ErrorCode::InvalidArgument, "nothing sent"));
    for (index, bytes) in rom.chunks(piece).enumerate() {
        let request = Request::UploadRom { name: name.into(), offset: (index * piece) as u64, total: rom.len() as u64, bytes: bytes.to_vec() };
        last = session.handle(request);
        if last.is_err() {
            break;
        }
    }
    last
}

/// The uploaded ROM with its edits, fetched a piece at a time as a frontend would.
fn download(session: &mut HostSession) -> (String, Vec<u8>) {
    let mut bytes = Vec::new();
    loop {
        match session.handle(Request::DownloadRom { offset: bytes.len() as u64 }).unwrap() {
            Response::RomChunk { name, total, offset, bytes: piece } => {
                assert_eq!(offset, bytes.len() as u64);
                bytes.extend_from_slice(&piece);
                if bytes.len() as u64 == total {
                    return (name, bytes);
                }
                assert!(!piece.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn entries(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        found.push(entry.path());
        if entry.path().is_dir() {
            found.extend(entries(&entry.path()));
        }
    }
    found.sort();
    found
}

#[test]
fn an_uploaded_rom_is_edited_in_memory_and_leaves_as_a_download() {
    let fixture = Fixture::new("host-upload");
    let rom = small_rom();
    let mut session = fixture.session();
    let before = entries(fixture.root.path());

    match upload(&mut session, "../My Game.nds", &rom, 1000).unwrap() {
        Response::Project(info) => {
            assert_eq!(info.mode, bigstar_protocol::ProjectMode::Uploaded);
            // A name is only ever a name: what an upload calls itself never names a place.
            assert_eq!((info.name.as_str(), info.rom_path), ("My Game.nds", None));
        }
        other => panic!("unexpected {other:?}"),
    }
    let snapshot = open_level(&mut session, "course/A01_1");
    let moved = move_first_object(&mut session, &snapshot, 33);
    let (saved, _) = edited(session.handle(Request::SaveLevel { level: moved.level }).unwrap());
    assert!(!saved.dirty);
    session.handle(Request::WriteFile { path: "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1_bgdat.bin".into(), bytes: b"MEMBER".to_vec() }).unwrap();
    assert!(matches!(session.handle(Request::Recovery).unwrap(), Response::Recovery(levels) if levels.is_empty()));
    session.shared().write_recovery_snapshots();

    let (name, downloaded) = download(&mut session);
    assert_eq!(name, "My Game.nds");
    let course = rom_member(downloaded.clone(), "course/A01_1.bin");
    let bgdat = rom_member(downloaded.clone(), "course/A01_1_bgdat.bin");
    assert_eq!(EditableLevel::load(&course, &bgdat, None).unwrap().objects()[0].x, 33);
    assert_eq!(rom_member(downloaded, "ARCHIVE/Dat_Field.narc!Dat/Field/J01_1_bgdat.bin"), b"MEMBER");
    // Not a byte of it went to disk: no save, no backup, no autosave.
    assert_eq!(entries(fixture.root.path()), before);
    // A path is nothing to an uploaded ROM.
    assert!(session.handle(Request::SaveRomAs { path: fixture.full("out.nds") }).is_err());
    assert!(!fixture.root.path().join("out.nds").exists());

    // Closing it puts it away, and the workspace is there again.
    session.handle(Request::CloseProject).unwrap();
    assert!(session.handle(Request::ListLevels).is_err());
    assert!(matches!(session.handle(Request::ListProjects).unwrap(), Response::Projects(_)));
}

#[test]
fn uploaded_roms_are_each_their_own_connections() {
    let fixture = Fixture::new("host-upload-private");
    let host = Host::new(fixture.root.path()).unwrap();
    let (mut first, mut second) = (host.session(), host.guest_session());
    upload(&mut first, "a.nds", &small_rom(), 4096).unwrap();
    assert!(second.handle(Request::ListLevels).is_err(), "the second connection has no ROM yet");
    upload(&mut second, "b.nds", &small_rom(), 4096).unwrap();
    first.drain_events();
    second.drain_events();

    let mine = open_level(&mut first, "course/A01_1");
    let theirs = open_level(&mut second, "course/A01_1");
    assert_eq!(mine.level, theirs.level, "each has its own numbering");
    let moved = move_first_object(&mut first, &mine, 70);
    first.handle(Request::SaveLevel { level: moved.level }).unwrap();
    assert!(first.drain_events().iter().any(|event| matches!(event, Event::LevelChanged { .. })));
    assert!(second.drain_events().is_empty(), "nothing of the first connection's reaches the second");
    assert_eq!(open_level(&mut second, "course/A01_1").objects[0].x, theirs.objects[0].x);
    assert_eq!(download(&mut second).0, "b.nds");
}

#[test]
fn a_guest_reaches_nothing_but_what_it_uploads() {
    let fixture = Fixture::new("host-guest");
    write_bytes(&fixture.root.path().join("roms/game.nds"), &small_rom());
    let host = Host::new(fixture.root.path()).unwrap();
    let mut member = host.session();
    let mut guest = host.guest_session();
    let workspace_requests = [
        Request::ListProjects,
        Request::BrowseDirectory { path: String::new() },
        Request::OpenProject { path: "p".into() },
        Request::SetCleanRom { path: "roms/game.nds".into() },
    ];
    for request in workspace_requests.iter().cloned().chain([Request::ListLevels, Request::CloseProject]) {
        assert!(guest.handle(request.clone()).unwrap_err().message.contains("only edit a ROM it uploads"), "{request:?}");
    }
    upload(&mut guest, "game.nds", &small_rom(), 50_000).unwrap();
    for request in workspace_requests {
        assert!(guest.handle(request.clone()).is_err(), "{request:?}");
    }
    // And the workspace's own events are not the guest's to hear.
    make_project(fixture.root.path(), "p", &small_rom());
    member.handle(Request::OpenProject { path: "p".into() }).unwrap();
    assert!(!guest.drain_events().iter().any(|event| matches!(event, Event::Log { message, .. } if message.contains("Opened project"))));
}

#[test]
fn uploads_are_bounded() {
    let rom = small_rom();
    let options = crate::HostOptions { max_rom_bytes: rom.len(), max_uploaded_roms: 1, ..crate::HostOptions::default() };
    let host = Host::for_uploads(options);
    assert!(!host.has_workspace());
    let mut first = host.guest_session();

    let mut too_big = rom.clone();
    too_big.push(0);
    assert!(upload(&mut first, "big.nds", &too_big, 4096).unwrap_err().message.contains("up to"));
    // Pieces out of order are refused, and the upload with them.
    let piece = |offset: usize, len: usize| Request::UploadRom {
        name: "g.nds".into(),
        offset: offset as u64,
        total: rom.len() as u64,
        bytes: rom[offset..offset + len].to_vec(),
    };
    assert!(matches!(first.handle(piece(0, 100)).unwrap(), Response::Uploaded { received: 100 }));
    assert!(first.handle(piece(200, 100)).is_err());
    assert!(first.handle(piece(100, 100)).unwrap_err().message.contains("starts at offset 0"));
    let mut kart = rom.clone();
    kart[0x0C..0x10].copy_from_slice(b"AMKE");
    assert_eq!(upload(&mut first, "kart.nds", &kart, 4096).unwrap_err().code, ErrorCode::Unsupported);

    // The host holds as many as it was told to, and a connection that ends gives its place back.
    upload(&mut first, "g.nds", &rom, 4096).unwrap();
    let mut second = host.guest_session();
    assert!(upload(&mut second, "g.nds", &rom, 4096).unwrap_err().message.contains("as many uploaded ROMs"));
    drop(first);
    upload(&mut second, "g.nds", &rom, 4096).unwrap();
    // A host with no workspace has nothing else to offer even a full session.
    let mut member = host.session();
    assert!(member.handle(Request::ListProjects).unwrap_err().message.contains("no workspace"));
}

/// A real ROM, named by `BIGSTAR_NSMB_ROM`: every area the editor's list for it names is there, with nothing left over
/// as a custom level. Skipped without one.
#[test]
fn a_real_rom_holds_every_area_its_list_names() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-rom-list");
    std::fs::create_dir_all(fixture.root.path().join("roms")).unwrap();
    std::fs::copy(&rom, fixture.root.path().join("roms/game.nds")).unwrap();
    let mut session = fixture.rom_session();
    session.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap();
    let Response::Levels(list) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    let missing: Vec<&str> = list.root.areas().into_iter().filter(|area| !area.available).map(|area| area.token.as_str()).collect();
    assert!(missing.is_empty(), "{missing:?}");
    assert!(list.root.groups.iter().all(|group| group.name != "Custom Levels"), "{:?}", list.root.groups.last());
    for area in ["ARCHIVE/Dat_Ice.narc/Dat/Ice/J03_1", "course/H12_3"] {
        assert!(!open_level(&mut session, area).objects.is_empty(), "{area}");
    }
}

/// A real ROM, named by `BIGSTAR_NSMB_ROM`, edited directly: its levels draw from the ROM in memory with the shipped
/// scripts -- tilesets, backgrounds and actors alike -- and a saved edit is in the file when it is opened again.
/// Skipped without one.
#[test]
fn a_real_rom_edited_directly_draws_and_saves() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-rom-mode");
    std::fs::create_dir_all(fixture.root.path().join("roms")).unwrap();
    std::fs::copy(&rom, fixture.root.path().join("roms/game.nds")).unwrap();
    let original = std::fs::read(&rom).unwrap();
    let mut session = fixture.rom_session();
    session.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap();

    let snapshot = open_level(&mut session, "course/A01_1");
    let Response::LevelGraphics(graphics) = session.handle(Request::LevelGraphics { level: snapshot.level }).unwrap() else { panic!() };
    assert!(graphics.error.is_none(), "{:?}", graphics.error);
    assert!(graphics.tilesets.iter().any(|tileset| tileset.error.is_none() && !tileset.objects.is_empty()));
    assert!(graphics.background.texture.is_some());
    let inputs: Vec<bigstar_protocol::ActorInput> = snapshot
        .course
        .sprites
        .iter()
        .map(|sprite| bigstar_protocol::ActorInput {
            sprite_type: sprite.id,
            x: i32::from(sprite.x),
            y: i32::from(sprite.y),
            pixel_x: f64::from(sprite.x) * 16.0,
            pixel_y: f64::from(sprite.y) * 16.0,
            settings: sprite.settings,
            ..Default::default()
        })
        .collect();
    let Response::ActorDraws { draws, .. } = session.handle(Request::RenderActors { inputs }).unwrap() else { panic!() };
    assert!(draws.iter().any(|draw| draw.found && draw.error.is_none() && !draw.commands.is_empty()), "no actor drew itself");

    let moved = move_first_object(&mut session, &snapshot, snapshot.objects[0].x + 3);
    session.handle(Request::SaveLevel { level: moved.level }).unwrap();
    let saved = std::fs::read(fixture.root.path().join("roms/game.nds")).unwrap();
    assert_ne!(saved, original);
    let mut fresh = fixture.rom_session();
    fresh.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap();
    assert_eq!(open_level(&mut fresh, "course/A01_1").objects[0].x, snapshot.objects[0].x + 3);
    // The other levels are untouched.
    assert_eq!(open_level(&mut fresh, "course/A01_2").objects, open_level(&mut session, "course/A01_2").objects);
}

/// A real ROM, named by `BIGSTAR_NSMB_ROM`, edited directly: its world maps are read out of the compressed overlay, and
/// a saved edit is in the file, still compressed and with everything else as it was, when it is opened again.
#[test]
fn a_real_roms_world_maps_are_read_and_saved() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-world-maps");
    std::fs::create_dir_all(fixture.root.path().join("roms")).unwrap();
    std::fs::copy(&rom, fixture.root.path().join("roms/game.nds")).unwrap();
    let mut session = fixture.rom_session();
    session.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap();
    let Response::WorldMaps(maps) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    let counts: Vec<(usize, usize)> = maps.worlds.iter().map(|world| (world.nodes.len(), world.paths.len())).collect();
    // Each world's song, from the game's own list: the original's are numbered in the order of its worlds.
    assert_eq!(maps.worlds.iter().map(|world| world.song).collect::<Vec<_>>(), (100..108).map(Some).collect::<Vec<_>>());
    assert_eq!(counts, [(19, 23), (20, 24), (18, 23), (19, 23), (24, 30), (21, 26), (18, 24), (19, 22)]);
    // The game's own table is eight worlds long, and no world is said to be damaged by a longer one.
    assert!(!logged(&mut session).iter().any(|line| line.contains("may be damaged")));
    let first = &maps.worlds[0];
    // 1-1: the first level, to the right of the start.
    assert_eq!((first.nodes[1].level, first.nodes[1].kind, first.nodes[1].position), (0, 1, [-0x120, 0, 0]));
    assert_eq!(first.nodes[0].exits.len(), 1);
    assert_eq!((first.signs.len(), first.buildings.len(), first.toad_houses.len()), (4, 2, 7));
    // What each world is drawn with is read from the game's own table: World 4 borrows World 2's tower.
    assert_eq!(first.files[..2], ["map/w1.nsbmd", "map/w1_move.nsbca"]);
    assert_eq!((maps.worlds[3].files[0].as_str(), maps.worlds[3].files[8].as_str()), ("map/w4.nsbmd", "map/w2_tower.nsbmd"));

    // The cutscene routes: three in most worlds, five in the last; the first ends by going into the tower.
    let routes: Vec<usize> = maps.worlds.iter().map(|world| world.routes.len()).collect();
    assert_eq!(routes, [3, 3, 3, 3, 3, 4, 3, 5]);
    let steps: Vec<(u8, u8)> = first.routes[0].iter().map(|step| (step.path, step.bits)).collect();
    assert_eq!(steps, [(0, 0), (1, 0x20), (2, 0), (3, 0), (4, 0), (19, 4)]);

    // The lower screen's marks: one a node, the start at the left of the middle row, and a second list for World 8.
    assert!(maps.worlds.iter().all(|world| world.marks.len() == world.nodes.len()));
    assert_eq!((first.marks[0], first.marks[1], maps.worlds[7].marks_late.len()), ([11, 55], [31, 55], 18));

    // The camera's two views are the same for every world: tipped 49 degrees as played, 60 zoomed out.
    let view = bigstar_formats::WorldMapCamera { height: 0x9000, distance: 0x15_0000, pitch: -0x2_3000, field_of_view: 0x1_2000 };
    assert!(maps.worlds.iter().all(|world| world.views.len() == 2 && world.views[0] == view));
    assert_eq!(first.views[1], bigstar_formats::WorldMapCamera { height: -0x1_9000, distance: 0x21_4000, pitch: -0x2_b000, field_of_view: 0x1_4000 });

    let mut edited = maps.clone();
    edited.worlds[0].views[0].set_tilt_degrees(75.0);
    edited.worlds[4].views[1].distance = 600 << 12;
    edited.worlds[0].marks[1] = [40, 35];
    edited.worlds[7].marks_late[3] = [100, 75];
    edited.worlds[5].routes[3][1] = bigstar_formats::WorldMapStep { path: 9, bits: 0x10 };
    edited.worlds[0].nodes[1].position = [-0x110, 0, 0x10];
    edited.worlds[0].nodes[1].level = 3;
    edited.worlds[7].paths[12].cost = 1;
    session.handle(Request::WriteWorldMaps { maps: edited.clone() }).unwrap();
    // The session that saved reads its own edit back.
    assert_eq!(session.handle(Request::WorldMaps).unwrap(), Response::WorldMaps(edited.clone()));

    let mut fresh = fixture.rom_session();
    fresh.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap();
    assert_eq!(fresh.handle(Request::WorldMaps).unwrap(), Response::WorldMaps(edited));
    assert_eq!(open_level(&mut fresh, "course/A01_1").objects, open_level(&mut session, "course/A01_1").objects);

    // The overlay is the size it was once loaded, and still compressed in the ROM.
    let mut before = bigstar_project::RomReader::open(&rom).unwrap();
    let mut after = bigstar_project::RomReader::open(fixture.root.path().join("roms/game.nds")).unwrap();
    assert_eq!(after.read_overlay(8).unwrap().len(), before.read_overlay(8).unwrap().len());
    let (before, after) = (before.overlay_entry(8).unwrap(), after.overlay_entry(8).unwrap());
    assert_eq!(after.reserved >> 24, before.reserved >> 24);
    assert_eq!((after.ram_address, after.ram_size, after.file_id), (before.ram_address, before.ram_size, before.file_id));
}

/// In a project the world maps are saved as a source file, and one that a save changes or takes away is kept first.
/// Skipped without a real ROM, named by `BIGSTAR_NSMB_ROM`.
#[test]
fn a_projects_world_maps_source_is_backed_up_before_it_is_overwritten() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-world-map-backups");
    make_project(fixture.root.path(), "proj", &std::fs::read(rom).unwrap());
    let project = fixture.root.path().join("proj");
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let source = project.join("modules/mine/source/main.cpp");
    write_bytes(&source, b"");
    let modules = serde_json::json!({"schema": "ncpatcher.modules/1", "dir": project.join("modules"), "modules": [{
        "key": "mine", "id": "Mine", "name": "My module", "enabled": true, "dir": project.join("modules/mine"),
        "components": [{"enabled": true, "target": {"proc": "arm9"}, "sources": [source]}],
    }]});
    write_bytes(&project.join("build/generated/modules.json"), modules.to_string().as_bytes());
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();

    let Response::WorldMaps(clean) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    let patches = source.with_file_name("bigstar_world_maps.s");
    let mut save = |cost: Option<u8>| {
        let mut maps = clean.clone();
        cost.into_iter().for_each(|cost| maps.worlds[7].paths[12].cost = cost);
        session.handle(Request::WriteWorldMaps { maps }).unwrap();
        std::fs::read(&patches).ok()
    };
    let kept = || {
        let mut found: Vec<_> =
            std::fs::read_dir(project.join(".bigstar/backups")).into_iter().flatten().map(|entry| entry.unwrap().path()).collect();
        found.sort();
        let read = |backup: &std::path::PathBuf| std::fs::read(backup.join("modules/mine/source/bigstar_world_maps.s")).unwrap();
        found.iter().map(read).collect::<Vec<_>>()
    };
    let first = save(Some(1)).unwrap();
    save(Some(1));
    assert!(kept().is_empty(), "there was nothing to overwrite, and then nothing changed");
    let second = save(Some(2)).unwrap();
    assert_eq!(kept(), std::slice::from_ref(&first));
    assert_eq!(save(None), None, "the clean ROM's maps need no patches");
    assert_eq!(kept(), [first, second]);
}

/// A ROM whose world maps were made with Goombatlas, named by `BIGSTAR_GOOMBATLAS_ROM` and copied first: the maps are
/// read from the overlay and the ARM9 binary, for looking at only, and a save is refused and changes nothing.
/// Skipped without one.
#[test]
fn a_roms_goombatlas_world_maps_are_read_and_not_saved() {
    let Some(rom) = std::env::var_os("BIGSTAR_GOOMBATLAS_ROM") else { return };
    let fixture = Fixture::new("host-goombatlas-world-maps");
    std::fs::create_dir_all(fixture.root.path().join("roms")).unwrap();
    let file = fixture.root.path().join("roms/game.nds");
    std::fs::copy(&rom, &file).unwrap();
    let original = std::fs::read(&file).unwrap();
    let mut session = fixture.rom_session();
    session.handle(Request::OpenRom { path: fixture.full("roms/game.nds") }).unwrap();
    let Response::WorldMaps(maps) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    println!("{:?}", maps.worlds.iter().map(|world| (world.nodes.len(), world.paths.len())).collect::<Vec<_>>());
    let said = logged(&mut session);
    println!("{:?}", said.iter().filter(|line| line.contains("may be damaged")).collect::<Vec<_>>());
    assert!(maps.read_only);
    for world in &maps.worlds {
        assert!(!world.nodes.is_empty() && !world.files.is_empty());
        // Every exit leads to a node and along a path the world has.
        assert!(
            world
                .nodes
                .iter()
                .flat_map(|node| &node.exits)
                .all(|exit| { usize::from(exit.destination) < world.nodes.len() && usize::from(exit.path) < world.paths.len() })
        );
    }
    let error = session.handle(Request::WriteWorldMaps { maps }).unwrap_err();
    assert!(error.message.contains("Goombatlas"), "{error:?}");
    assert!(std::fs::read(&file).unwrap() == original);
}

/// A real NCPatcher project whose own sources replace the table of worlds, named by `BIGSTAR_WORLD_MAP_OVERRIDDEN`:
/// its maps are not shown, and the module and an import are refused, each naming the sources; nothing of it changes.
#[test]
fn a_real_project_whose_code_replaces_the_world_maps_is_left_alone() {
    let Some(project) = std::env::var_os("BIGSTAR_WORLD_MAP_OVERRIDDEN").map(std::path::PathBuf::from) else { return };
    let options = crate::HostOptions { mount_virtual_rom: false, ..crate::HostOptions::default() };
    let mut session = Host::for_desktop_with_options(project.parent().unwrap(), options).unwrap().session();
    session.handle(Request::OpenProject { path: project.file_name().unwrap().to_string_lossy().into_owned() }).unwrap();
    let config = std::fs::read(project.join("ncpatcher.yaml")).unwrap();
    let rom = std::env::var("BIGSTAR_GOOMBATLAS_ROM").unwrap_or_default();
    for request in [Request::WorldMaps, Request::GrowWorldMaps, Request::ImportWorldMaps { path: rom, files: true }] {
        let refused = session.handle(request).unwrap_err();
        assert!(refused.message.contains("own code replaces the world maps"), "{}", refused.message);
        println!("{}", refused.message);
    }
    assert_eq!(std::fs::read(project.join("ncpatcher.yaml")).unwrap(), config);
    assert!(!project.join("modules/bigstar-world-maps").exists());
}

/// A real NCPatcher project, named by `BIGSTAR_WORLD_MAP_LIST_PATCH` and changed where it lies, so a scratch copy
/// with the world map module off, whose clean ROM is `BIGSTAR_NSMB_ROM`: a source of its own that patches a word of
/// World 1's nodes is named when the maps open, a save that changes that list is refused and one that does not is
/// taken, and with the module on the patch is said to do nothing. Skipped without both.
#[test]
fn a_real_projects_own_patches_inside_the_lists_are_named_and_not_patched_twice() {
    let (Some(project), Ok(rom)) =
        (std::env::var_os("BIGSTAR_WORLD_MAP_LIST_PATCH").map(std::path::PathBuf::from), std::env::var("BIGSTAR_NSMB_ROM"))
    else {
        return;
    };
    let mut clean = bigstar_project::RomReader::open(std::path::Path::new(&rom)).unwrap();
    let ram = clean.overlay_entry(8).unwrap().ram_address;
    // The first list is World 1's nodes; the second word of a node holds its level.
    let nodes = bigstar_formats::world_map_lists(&clean.read_overlay(8).unwrap(), ram).unwrap().remove(0);
    let source = project.join("modules/coop/source9/invented_tweak.cpp");
    // Maps saved there before may already change that list, which would itself be a patch on the same words.
    let _ = std::fs::remove_file(project.join("modules/coop/source9/bigstar_world_maps.s"));
    std::fs::write(&source, format!("#include \"nsmb.hpp\"\nncp_over({:#010x}, 8) = 0x000800B9;\n", nodes.start + 4)).unwrap();
    let options = crate::HostOptions { mount_virtual_rom: false, ..crate::HostOptions::default() };
    let mut session = Host::for_desktop_with_options(project.parent().unwrap(), options).unwrap().session();
    session.handle(Request::OpenProject { path: project.file_name().unwrap().to_string_lossy().into_owned() }).unwrap();
    let Response::WorldMaps(maps) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    let said = logged(&mut session);
    assert!(said.iter().any(|line| line.contains("invented_tweak.cpp") && line.contains("refused")), "{said:#?}");
    println!("{said:#?}");
    // Another node of that list: the patch may reach it, for all its mark says.
    let mut same = maps.clone();
    same.worlds[0].nodes[3].level ^= 1;
    let refused = session.handle(Request::WriteWorldMaps { maps: same }).unwrap_err();
    assert!(refused.message.contains("invented_tweak.cpp") && refused.message.contains("Nothing was saved"), "{}", refused.message);
    println!("{}", refused.message);
    let mut other = maps.clone();
    other.worlds[0].paths[2].cost ^= 1;
    session.handle(Request::WriteWorldMaps { maps: other.clone() }).unwrap();
    session.handle(Request::GrowWorldMaps).unwrap();
    logged(&mut session);
    session.handle(Request::WorldMaps).unwrap();
    let said = logged(&mut session);
    assert!(said.iter().any(|line| line.contains("invented_tweak.cpp") && line.contains("no longer has any effect")), "{said:#?}");
    let mut grown = other;
    grown.worlds[0].nodes[3].level ^= 1;
    grown.room = Some(true);
    session.handle(Request::WriteWorldMaps { maps: grown }).unwrap();
}

/// A ROM with Goombatlas maps, named by `BIGSTAR_GOOMBATLAS_ROM`, brought into a real NCPatcher project, named by
/// `BIGSTAR_WORLD_MAP_IMPORT_INTO` and changed where it lies, so a scratch copy: its world map module is turned on, the
/// ROM's maps are read, saved into the module and read back the same. The build is run by hand. Skipped without both.
#[test]
fn goombatlas_world_maps_are_imported_into_a_real_project() {
    let (Some(rom), Some(project)) = (std::env::var_os("BIGSTAR_GOOMBATLAS_ROM"), std::env::var_os("BIGSTAR_WORLD_MAP_IMPORT_INTO")) else { return };
    let project = std::path::PathBuf::from(project);
    let options = crate::HostOptions { mount_virtual_rom: false, ..crate::HostOptions::default() };
    let mut session = Host::for_desktop_with_options(project.parent().unwrap(), options).unwrap().session();
    session.handle(Request::OpenProject { path: project.file_name().unwrap().to_string_lossy().into_owned() }).unwrap();
    session.handle(Request::GrowWorldMaps).unwrap();
    let Response::WorldMaps(ours) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    let import = Request::ImportWorldMaps { path: rom.to_string_lossy().into_owned(), files: true };
    let Response::ImportedWorldMaps { maps: theirs, files, .. } = session.handle(import).unwrap() else { panic!() };
    let said = logged(&mut session);
    assert!(said.iter().any(|line| line.contains("made with Goombatlas")), "{said:#?}");
    println!("{said:#?}");
    let mut maps = ours.clone();
    for (world, theirs) in maps.worlds.iter_mut().zip(&theirs.worlds) {
        *world = bigstar_formats::WorldMap {
            files: world.files.clone(),
            marks: world.marks.clone(),
            marks_late: world.marks_late.clone(),
            ..theirs.clone()
        };
    }
    session.handle(Request::WriteWorldMaps { maps: maps.clone() }).unwrap();
    session.handle(Request::WriteFiles { files }).unwrap();
    assert_eq!(session.handle(Request::WorldMaps).unwrap(), Response::WorldMaps(maps));
}

/// A real NCPatcher project, named by `BIGSTAR_WORLD_MAP_PROJECT` and changed where it lies, so a scratch copy: its
/// world map module is turned on, the maps read the same after it, and a node, a path and a route step are added.
/// The build that proves the result is run by hand. Skipped without one.
#[test]
fn a_real_projects_world_maps_grow_with_the_module() {
    let Some(project) = std::env::var_os("BIGSTAR_WORLD_MAP_PROJECT").map(std::path::PathBuf::from) else { return };
    let options = crate::HostOptions { mount_virtual_rom: false, ..crate::HostOptions::default() };
    let mut session = Host::with_options(project.parent().unwrap(), options).unwrap().session();
    session.handle(Request::OpenProject { path: project.file_name().unwrap().to_string_lossy().into_owned() }).unwrap();
    let Response::WorldMaps(before) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    session.handle(Request::GrowWorldMaps).unwrap();
    let Response::WorldMaps(mut maps) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    assert_eq!(maps.room, Some(true));
    assert_eq!(maps.worlds, before.worlds);
    if std::env::var_os("BIGSTAR_WORLD_MAP_ADD").is_none() {
        return;
    }

    // A node above 1-1, reached by a new path that plays the walk of the path out of the start; when the app has
    // added a node already, its path instead. The path is open from the first: the start's list of paths says so.
    let world = &mut maps.worlds[0];
    if world.nodes.len() == 19 {
        let (node, path) = (world.nodes.len() as u8, world.paths.len() as u8);
        world.nodes.push(bigstar_formats::WorldMapNode { level: 0xB9, kind: 20, position: [-0x120, 0, -0x40], ..Default::default() });
        world.paths.push(bigstar_formats::WorldMapPath { animation: 0, cost: 0, bits: 0 });
        world.nodes[1].exits.push(bigstar_formats::WorldMapExit { destination: node, path, bits: 2 });
        world.nodes[node as usize].exits.push(bigstar_formats::WorldMapExit { destination: 1, path, bits: 0x40 });
        world.routes[0].push(bigstar_formats::WorldMapStep { path: 19, bits: 0x08 });
        world.marks.push(bigstar_formats::world_map_mark(world, &world.marks, [-0x120, 0, -0x40]));
    }
    let newest = world.paths.len() as u8 - 1;
    let open = &mut world.nodes[0].reveal_paths[0];
    if !open.contains(&newest) {
        *open.iter_mut().find(|path| **path == 0).unwrap() = newest;
    }
    session.handle(Request::WriteWorldMaps { maps: maps.clone() }).unwrap();
    assert_eq!(session.handle(Request::WorldMaps).unwrap(), Response::WorldMaps(maps));
    if std::env::var_os("BIGSTAR_WORLD_MAP_MORE").is_none() {
        return;
    }

    // The save patch, for a USA project: World 1 is filled to the save file's 25 nodes and 30 paths, then node 25
    // is joined to the start by path 30 and node 26 to that by path 31, both open from the first.
    session.handle(Request::SetWorldMapSavePatch { on: true }).unwrap();
    let Response::WorldMaps(mut maps) = session.handle(Request::WorldMaps).unwrap() else { panic!() };
    assert_eq!(maps.more, Some(true));
    let world = &mut maps.worlds[0];
    let [x, y, z] = world.nodes[0].position;
    let animation = world.paths.last().unwrap().animation;
    while world.nodes.len() < 25 {
        let along = world.nodes.len() as i32 * 0x20;
        world.nodes.push(bigstar_formats::WorldMapNode { level: 0xB9, kind: 20, position: [x + along, y, z + 0x80], ..Default::default() });
    }
    world.paths.resize(30, bigstar_formats::WorldMapPath { animation, cost: 0, bits: 0 });
    for from in [0, 25] {
        let (node, path) = (world.nodes.len() as u8, world.paths.len() as u8);
        world.nodes.push(bigstar_formats::WorldMapNode {
            level: 0xB9,
            kind: 20,
            position: [x - 0x40 * (i32::from(node) - 24), y, z],
            ..Default::default()
        });
        world.paths.push(bigstar_formats::WorldMapPath { animation, cost: 0, bits: 0 });
        world.nodes[from].exits.push(bigstar_formats::WorldMapExit { destination: node, path, bits: 3 });
        world.nodes[node as usize].exits.push(bigstar_formats::WorldMapExit { destination: from as u8, path, bits: 1 | 0x40 });
        *world.nodes[0].reveal_paths[0].iter_mut().find(|path| **path == 0).unwrap() = path;
    }
    // With BIGSTAR_WORLD_MAP_LEVEL the last node is a level, 1-1 again, whose clearing opens a path to one more node.
    if std::env::var_os("BIGSTAR_WORLD_MAP_LEVEL").is_some() {
        let (node, path) = (world.nodes.len() as u8, world.paths.len() as u8);
        let last = node as usize - 1;
        (world.nodes[last].level, world.nodes[last].kind, world.nodes[last].bits) = (world.nodes[1].level, world.nodes[1].kind, world.nodes[1].bits);
        world.nodes[last].reveal_paths[0][0] = path;
        world.nodes.push(bigstar_formats::WorldMapNode { level: 0xB9, kind: 20, position: [x - 0x40 * 4, y, z], ..Default::default() });
        world.paths.push(bigstar_formats::WorldMapPath { animation, cost: 0, bits: 1 });
        world.nodes[last].exits.push(bigstar_formats::WorldMapExit { destination: node, path, bits: 3 });
        world.nodes[node as usize].exits.push(bigstar_formats::WorldMapExit { destination: last as u8, path, bits: 1 | 0x40 });
    }
    // Each added node gets its mark on the lower screen from where it stands.
    for node in world.marks.len()..world.nodes.len() {
        world.marks.push(bigstar_formats::world_map_mark(world, &world.marks, world.nodes[node].position));
    }
    // Left of the start is off the picture, so the three nodes there are marked by hand, along its empty lower row.
    if std::env::var_os("BIGSTAR_WORLD_MAP_LEVEL").is_some() {
        world.marks[25..].copy_from_slice(&[[31, 75], [51, 75], [71, 75]]);
    }
    session.handle(Request::WriteWorldMaps { maps: maps.clone() }).unwrap();
    assert_eq!(session.handle(Request::WorldMaps).unwrap(), Response::WorldMaps(maps));
    // What only the patch makes room for keeps it on.
    assert!(session.handle(Request::SetWorldMapSavePatch { on: false }).is_err());
}

/// A real ROM, named by `BIGSTAR_NSMB_ROM`, uploaded and downloaded in pieces of the size frontends send: untouched, it
/// comes back byte for byte. Skipped without one.
#[test]
fn a_real_rom_uploads_and_downloads_in_pieces() {
    let Some(path) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let rom = std::fs::read(path).unwrap();
    assert!(rom.len() > bigstar_protocol::ROM_CHUNK_BYTES, "the ROM fits one piece, so this proves nothing");
    let mut session = Host::for_uploads(crate::HostOptions::default()).guest_session();
    assert!(matches!(upload(&mut session, "real.nds", &rom, bigstar_protocol::ROM_CHUNK_BYTES).unwrap(), Response::Project(_)));
    assert!(!open_level(&mut session, "course/A01_1").objects.is_empty());
    assert!(download(&mut session).1 == rom);
}

/// The table of which object bank each sprite needs, against a real ROM: the levels Nintendo shipped load what their
/// sprites need, so a right table finds nothing missing in them. The unused ones, left over from development, do not.
#[test]
fn real_levels_load_the_banks_their_sprites_need() {
    let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM") else { return };
    let fixture = Fixture::new("host-real-sprite-banks");
    make_project(fixture.root.path(), "proj", &std::fs::read(rom).unwrap());
    let mut session = fixture.session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    let Response::ActorCatalog(catalog) = session.handle(Request::ActorCatalog).unwrap() else { panic!("not a catalog") };
    assert_eq!(catalog.sprite_banks.len(), 326);
    assert!(catalog.sprite_banks.iter().any(|&[_, bank]| bank != 0), "some sprites need a bank");
    let Response::Levels(worlds) = session.handle(Request::ListLevels).unwrap() else { panic!() };
    let areas: Vec<bigstar_protocol::AreaSummary> = worlds.root.areas().into_iter().cloned().collect();
    let (mut sprites, mut missing) = (0, Vec::new());
    for area in areas.iter().filter(|area| area.available) {
        let Ok(Response::Level(snapshot)) = session.handle(Request::OpenLevel { area: area.token.clone() }) else { continue };
        for sprite in &snapshot.course.sprites {
            sprites += 1;
            let [slot, bank] = catalog.sprite_banks[usize::from(sprite.id)];
            if bank != 0 && snapshot.course.object_banks[usize::from(slot)] != bank {
                missing.push((area.course_path.clone(), sprite.id));
            }
        }
    }
    assert!(sprites > 1000, "{sprites}");
    let shipped: Vec<_> = missing.iter().filter(|(course, _)| !course.starts_with("course/J")).collect();
    assert!(shipped.is_empty(), "{shipped:?}");
    assert!(missing.iter().any(|(course, _)| course == "course/J06_1.bin"), "the unused grassland level is missing some");
}

/// The project with module `mine`, opened by a desktop host whose NCPatcher is nowhere to be found. The folder is
/// written out as plain files; [`mounted`] mounts it.
fn mirrored(label: &str) -> (Fixture, HostSession) {
    mirrored_as(label, false)
}

fn mirrored_as(label: &str, mount: bool) -> (Fixture, HostSession) {
    let (fixture, _) = with_module(label);
    let options =
        crate::HostOptions { ncpatcher: fixture.root.path().join("no-ncpatcher"), mount_virtual_rom: mount, ..crate::HostOptions::default() };
    let mut session = Host::for_desktop_with_options(fixture.root.path(), options).unwrap().session();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    (fixture, session)
}

fn expose(session: &mut HostSession) -> bigstar_protocol::FilesystemListing {
    match session.handle(Request::ExposeVirtualRom).unwrap() {
        Response::Filesystem(listing) => *listing,
        other => panic!("{other:?}"),
    }
}

/// Tells the host what the watcher would, without waiting for it.
fn changed(session: &HostSession, paths: &[&std::path::Path]) {
    session.shared().files_changed(paths.iter().map(|path| path.to_path_buf()).collect());
}

#[test]
fn the_rom_is_exposed_as_a_folder_with_archives_unpacked() {
    let (fixture, mut session) = mirrored("host-vrom-expose");
    let folder = fixture.root.path().join("proj/virtual-rom");
    let exposed = expose(&mut session);
    // Compared as resolved paths: on Windows the host reports the folder without the `\\?\` canonicalize adds.
    let reported = exposed.virtual_rom.as_deref().map(|path| std::path::Path::new(path).canonicalize().unwrap());
    assert_eq!(reported, Some(folder.canonicalize().unwrap()));
    assert_eq!(
        files_under(&folder),
        [
            "ARCHIVE/Dat_Field_narc/Dat/Field/J01_1.bin",
            "ARCHIVE/Dat_Field_narc/Dat/Field/J01_1_bgdat.bin",
            "course/A01_1.bin",
            "course/A01_1_bgdat.bin"
        ]
    );
    let (course, bgdat) = level_files();
    assert_eq!(std::fs::read(folder.join("course/A01_1.bin")).unwrap(), course);
    assert_eq!(std::fs::read(folder.join("ARCHIVE/Dat_Field_narc/Dat/Field/J01_1_bgdat.bin")).unwrap(), bgdat);

    // The project remembers it, and exposes the folder again when it next opens.
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    assert!(listing(&mut session).virtual_rom.is_some());

    // Stopping removes the folder and its record.
    let Response::Filesystem(hidden) = session.handle(Request::HideVirtualRom).unwrap() else { panic!() };
    assert_eq!(hidden.virtual_rom, None);
    assert!(!folder.exists());
    assert!(!fixture.root.path().join("proj/.bigstar/virtual-rom.json").exists());
    assert!(!fixture.root.path().join("proj/.bigstar/lost").exists());
    session.handle(Request::CloseProject).unwrap();
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    assert_eq!(listing(&mut session).virtual_rom, None);
}

#[test]
fn stopping_inserts_pending_edits_and_keeps_strays_in_lost() {
    let (fixture, mut session) = mirrored("host-vrom-hide");
    let project = fixture.root.path().join("proj");
    let (folder, module) = (project.join("virtual-rom"), project.join("modules/mine/nitrofs"));
    expose(&mut session);
    session.drain_events();

    // Neither has reached the watcher yet.
    write_bytes(&folder.join("course/A01_1.bin"), &[1, 2, 3]);
    write_bytes(&folder.join("notes.txt"), b"mine");
    session.handle(Request::HideVirtualRom).unwrap();

    assert!(!folder.exists());
    assert_eq!(std::fs::read(module.join("course/A01_1.bin")).unwrap(), [1, 2, 3]);
    assert_eq!(files_under(&project.join(".bigstar/lost")).iter().filter(|path| path.ends_with("/notes.txt")).count(), 1);
    assert_eq!(files_under(&project.join(".bigstar/lost")).len(), 1);
}

#[test]
fn a_file_edited_in_the_folder_goes_into_the_active_module() {
    let (fixture, mut session) = mirrored("host-vrom-edit");
    let project = fixture.root.path().join("proj");
    let (folder, module) = (project.join("virtual-rom"), project.join("modules/mine/nitrofs"));
    expose(&mut session);
    session.drain_events();

    let course = folder.join("course/A01_1.bin");
    write_bytes(&course, &[1, 2, 3]);
    changed(&session, &[&course]);
    assert_eq!(std::fs::read(module.join("course/A01_1.bin")).unwrap(), [1, 2, 3]);
    let lines = logged(&mut session);
    assert!(lines.iter().any(|line| line == "Inserted course/A01_1.bin into module mine"), "{lines:?}");
    // Reads go through the module now, as a build would.
    let Response::FileBytes { bytes, .. } = session.handle(Request::ReadFile { path: "course/A01_1.bin".into() }).unwrap() else { panic!() };
    assert_eq!(bytes, level_files().0, "without NCPatcher's plan, reads are the ROM's");

    // An archive member goes in beside its archive, as a module holds it.
    let member = folder.join("ARCHIVE/Dat_Field_narc/Dat/Field/J01_1.bin");
    write_bytes(&member, &[4]);
    changed(&session, &[&member]);
    assert_eq!(std::fs::read(module.join("ARCHIVE/Dat_Field_narc/Dat/Field/J01_1.bin")).unwrap(), [4]);

    // Put back as the ROM has it, the module's copy is only a copy, and goes to the trash.
    write_bytes(&course, &level_files().0);
    changed(&session, &[&course]);
    assert!(!module.join("course/A01_1.bin").exists());
    let trashed = files_under(&project.join(super::host::TRASH_DIR));
    assert!(trashed.iter().any(|path| path.ends_with("/course/A01_1.bin")), "{trashed:?}");
    assert!(logged(&mut session).iter().any(|line| line.contains("course/A01_1.bin matches the layers below; moved module mine's copy")));
    assert_eq!(std::fs::read(&course).unwrap(), level_files().0);

    // A report of the same bytes again is the host's own write, and inserts nothing.
    changed(&session, &[&member]);
    assert!(!logged(&mut session).iter().any(|line| line.starts_with("Inserted")));
}

#[test]
fn a_file_of_the_roms_own_deleted_from_the_folder_comes_back() {
    let (fixture, mut session) = mirrored("host-vrom-delete");
    let project = fixture.root.path().join("proj");
    let folder = project.join("virtual-rom");
    expose(&mut session);
    let bgdat = folder.join("course/A01_1_bgdat.bin");
    std::fs::remove_file(&bgdat).unwrap();
    changed(&session, &[&bgdat]);
    assert_eq!(std::fs::read(&bgdat).unwrap(), level_files().1);
    assert!(files_under(&project.join("modules/mine/nitrofs")).is_empty(), "deleting removes nothing from the module");
}

#[test]
fn deleting_a_file_from_the_folder_takes_it_out_of_the_module() {
    let (fixture, mut session) = mirrored("host-vrom-delete-own");
    let project = fixture.root.path().join("proj");
    let (folder, module) = (project.join("virtual-rom"), project.join("modules/mine/nitrofs"));
    expose(&mut session);

    // A new file goes, folder and all.
    let added = folder.join("z_new/sub/new.bin");
    write_bytes(&added, &[7]);
    changed(&session, &[&added]);
    assert!(module.join("z_new/sub/new.bin").exists());
    std::fs::remove_file(&added).unwrap();
    changed(&session, &[&added]);
    assert!(!module.join("z_new/sub/new.bin").exists());
    assert!(!added.exists());
    assert!(!folder.join("z_new").exists());
    session.drain_events();
    changed(&session, &[&added]);
    assert!(!added.exists(), "it stays gone");

    // An edited ROM file reads as the ROM has it again.
    let course = folder.join("course/A01_1.bin");
    write_bytes(&course, &[1, 2, 3]);
    changed(&session, &[&course]);
    std::fs::remove_file(&course).unwrap();
    changed(&session, &[&course]);
    assert!(!module.join("course/A01_1.bin").exists());
    assert_eq!(std::fs::read(&course).unwrap(), level_files().0);
    let trashed = files_under(&project.join(super::host::TRASH_DIR));
    assert!(trashed.iter().any(|path| path.ends_with("/z_new/sub/new.bin")), "{trashed:?}");
    assert!(trashed.iter().any(|path| path.ends_with("/course/A01_1.bin")), "{trashed:?}");
}

/// The project with module `mine`, its ROM folder mounted; `None` where FUSE cannot mount here.
#[cfg(target_os = "linux")]
fn mounted(label: &str) -> Option<(Fixture, HostSession, std::path::PathBuf)> {
    let (fixture, mut session) = mirrored_as(label, true);
    expose(&mut session);
    let folder = fixture.root.path().join("proj/virtual-rom");
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    if !mounts.lines().any(|line| line.split(' ').nth(1).is_some_and(|point| std::path::Path::new(point) == folder.canonicalize().unwrap())) {
        eprintln!("FUSE cannot mount here; skipping");
        return None;
    }
    Some((fixture, session, folder))
}

/// Waits a little for `holds` to be true: a file closed in the mount reaches the host just after `close` returns.
#[cfg(target_os = "linux")]
fn eventually(holds: impl Fn() -> bool) -> bool {
    (0..200).any(|_| {
        holds() || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            false
        }
    }) || holds()
}

#[cfg(target_os = "linux")]
#[test]
fn the_mounted_folder_reads_and_takes_edits_as_files_close() {
    let Some((fixture, mut session, folder)) = mounted("host-vrom-mount") else { return };
    let project = fixture.root.path().join("proj");
    let module = project.join("modules/mine/nitrofs");
    assert_eq!(
        files_under(&folder),
        [
            "ARCHIVE/Dat_Field_narc/Dat/Field/J01_1.bin",
            "ARCHIVE/Dat_Field_narc/Dat/Field/J01_1_bgdat.bin",
            "course/A01_1.bin",
            "course/A01_1_bgdat.bin"
        ]
    );
    assert_eq!(std::fs::read(folder.join("course/A01_1.bin")).unwrap(), level_files().0);
    session.drain_events();

    // Written and closed, it is in the module; no watcher is needed.
    std::fs::write(folder.join("course/A01_1.bin"), [1, 2, 3]).unwrap();
    assert!(eventually(|| std::fs::read(module.join("course/A01_1.bin")).is_ok_and(|bytes| bytes == [1, 2, 3])));
    assert_eq!(std::fs::read(folder.join("course/A01_1.bin")).unwrap(), [1, 2, 3]);
    assert!(logged(&mut session).iter().any(|line| line == "Inserted course/A01_1.bin into module mine"));

    // Saved as most editors save: a new file renamed over the old.
    let temporary = folder.join("ARCHIVE/Dat_Field_narc/Dat/Field/.J01_1.bin.tmp");
    std::fs::write(&temporary, [4]).unwrap();
    std::fs::rename(&temporary, folder.join("ARCHIVE/Dat_Field_narc/Dat/Field/J01_1.bin")).unwrap();
    assert_eq!(std::fs::read(module.join("ARCHIVE/Dat_Field_narc/Dat/Field/J01_1.bin")).unwrap(), [4]);
    assert!(!temporary.exists());

    // A change in the editor reaches the folder.
    session.handle(Request::WriteFile { path: "course/A01_1_bgdat.bin".into(), bytes: vec![5, 6] }).unwrap();
    assert_eq!(std::fs::read(folder.join("course/A01_1_bgdat.bin")).unwrap(), [5, 6]);

    // The folder goes with the mount when the project closes, and comes back with it.
    session.handle(Request::CloseProject).unwrap();
    assert!(!folder.exists());
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    assert_eq!(std::fs::read(folder.join("course/A01_1.bin")).unwrap(), [1, 2, 3]);

    // Nothing was written to the disk but the module's files.
    session.handle(Request::HideVirtualRom).unwrap();
    assert!(!folder.exists());
    assert!(!project.join(".bigstar/virtual-rom.json").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn files_deleted_from_the_mounted_folder_leave_the_module() {
    let Some((fixture, mut session, folder)) = mounted("host-vrom-mount-delete") else { return };
    let module = fixture.root.path().join("proj/modules/mine/nitrofs");

    // A file of the ROM's own cannot be deleted.
    let error = std::fs::remove_file(folder.join("course/A01_1_bgdat.bin")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::read(folder.join("course/A01_1_bgdat.bin")).unwrap(), level_files().1);

    // A new one goes into the module, and out again with its folder.
    std::fs::create_dir_all(folder.join("z_new/sub")).unwrap();
    std::fs::write(folder.join("z_new/sub/new.bin"), [7]).unwrap();
    assert!(eventually(|| std::fs::read(module.join("z_new/sub/new.bin")).is_ok_and(|bytes| bytes == [7])));
    std::fs::remove_file(folder.join("z_new/sub/new.bin")).unwrap();
    assert!(!module.join("z_new/sub/new.bin").exists());
    assert!(!folder.join("z_new/sub/new.bin").exists());
    std::fs::remove_dir(folder.join("z_new/sub")).unwrap();
    std::fs::remove_dir(folder.join("z_new")).unwrap();
    assert!(!folder.join("z_new").exists());

    // An edited ROM file goes back to what the ROM has.
    std::fs::write(folder.join("course/A01_1.bin"), [1]).unwrap();
    assert!(eventually(|| module.join("course/A01_1.bin").exists()));
    std::fs::remove_file(folder.join("course/A01_1.bin")).unwrap();
    assert!(!module.join("course/A01_1.bin").exists());
    assert_eq!(std::fs::read(folder.join("course/A01_1.bin")).unwrap(), level_files().0);

    // A file somewhere else is the tool's own until the folder goes, and then is kept in lost.
    std::fs::write(folder.join("notes.txt"), b"mine").unwrap();
    assert!(files_under(&module).is_empty(), "{:?}", files_under(&module));
    session.handle(Request::HideVirtualRom).unwrap();
    let lost = files_under(&fixture.root.path().join("proj/.bigstar/lost"));
    assert_eq!(lost.len(), 1);
    assert!(lost[0].ends_with("/notes.txt"), "{lost:?}");
}

#[test]
fn only_new_files_under_z_new_are_inserted_from_the_folder() {
    let (fixture, mut session) = mirrored("host-vrom-new");
    let project = fixture.root.path().join("proj");
    let (folder, module) = (project.join("virtual-rom"), project.join("modules/mine/nitrofs"));
    expose(&mut session);
    session.drain_events();
    let stray = folder.join("elsewhere/new.bin");
    write_bytes(&stray, &[1]);
    changed(&session, &[&stray]);
    assert!(files_under(&module).is_empty());
    assert!(logged(&mut session).iter().any(|line| line.contains("only new files under z_new/ are inserted")));

    let added = folder.join("z_new/new.bin");
    write_bytes(&added, &[7]);
    changed(&session, &[&added]);
    assert_eq!(std::fs::read(module.join("z_new/new.bin")).unwrap(), [7]);
}

#[test]
fn dot_files_in_the_folder_are_ignored() {
    let (fixture, mut session) = mirrored("host-vrom-dot");
    let project = fixture.root.path().join("proj");
    let (folder, module) = (project.join("virtual-rom"), project.join("modules/mine/nitrofs"));
    expose(&mut session);
    session.drain_events();
    let (swap, store, nested) = (folder.join("z_new/.new.bin.swp"), folder.join(".DS_Store"), folder.join(".git/config"));
    for path in [&swap, &store, &nested] {
        write_bytes(path, &[1]);
    }
    changed(&session, &[&swap, &store, &nested]);
    assert!(files_under(&module).is_empty(), "{:?}", files_under(&module));
    assert!(logged(&mut session).iter().all(|line| !line.contains("only new files under z_new/ are inserted")));

    session.handle(Request::HideVirtualRom).unwrap();
    assert!(!folder.exists());
    assert!(files_under(&project.join(".bigstar/lost")).is_empty());
}

#[test]
fn a_module_write_reaches_the_folder() {
    let (fixture, mut session) = mirrored("host-vrom-refresh");
    let project = fixture.root.path().join("proj");
    let folder = project.join("virtual-rom");
    expose(&mut session);
    session.handle(Request::WriteFile { path: "course/A01_1_bgdat.bin".into(), bytes: vec![5, 6] }).unwrap();
    assert_eq!(std::fs::read(folder.join("course/A01_1_bgdat.bin")).unwrap(), [5, 6]);
    // A level saved into the module reaches it too.
    let opened = open_level(&mut session, "J01_1@Dat_Field");
    let moved = move_first_object(&mut session, &opened, 12);
    session.handle(Request::SaveLevel { level: moved.level }).unwrap();
    let saved = std::fs::read(project.join("modules/mine/nitrofs/ARCHIVE/Dat_Field_narc/Dat/Field/J01_1_bgdat.bin")).unwrap();
    assert_eq!(std::fs::read(folder.join("ARCHIVE/Dat_Field_narc/Dat/Field/J01_1_bgdat.bin")).unwrap(), saved);

    // An edit made in the folder while the editor was closed goes in when the project opens again.
    session.handle(Request::CloseProject).unwrap();
    write_bytes(&folder.join("course/A01_1.bin"), &[8]);
    session.handle(Request::OpenProject { path: "proj".into() }).unwrap();
    assert_eq!(std::fs::read(project.join("modules/mine/nitrofs/course/A01_1.bin")).unwrap(), [8]);
}

#[test]
fn the_folder_is_only_for_a_project_on_the_desktop_hosts_machine() {
    let (_fixture, mut session) = with_module("host-vrom-served");
    let error = session.handle(Request::ExposeVirtualRom).unwrap_err();
    assert!(error.message.contains("desktop app's own host"), "{}", error.message);
    let (_fixture, mut session, _) = with_rom("host-vrom-rom");
    assert_eq!(session.handle(Request::ExposeVirtualRom).unwrap_err().code, ErrorCode::InvalidArgument);
}

/// What lies below a module that supplies a file is NCPatcher's `--below-module` answer, and the folder reads the
/// ROM through its `--from-module` one.
#[cfg(unix)]
#[test]
fn ncpatcher_says_what_lies_below_and_what_the_folder_shows() {
    let sources = [("course/A01_1.bin", 0, "modules/mine/nitrofs/course/A01_1.bin"), ("course/A01_1_bgdat.bin", 1, "elsewhere/bgdat.bin")];
    let below = r#"{"schema":"ncpatcher.files/1","planned":true,"count":0,"files":[]}"#;
    let from = r#"{"schema":"ncpatcher.files/1","planned":true,"count":1,"files":[{"id":1,"path":"course/A01_1_bgdat.bin","size":2,"action":"modified","source":"elsewhere/bgdat.bin","module":"mine"}]}"#;
    let (fixture, mut session) = with_plans("host-below-plan", &sources, &Scoped { below: Some(below), from: Some(from), desktop: true });
    let project = fixture.root.path().join("proj");
    let module = project.join("modules/mine/nitrofs");
    write_bytes(&module.join("course/A01_1.bin"), &[1, 2, 3]);
    write_bytes(&project.join("elsewhere/bgdat.bin"), &[9, 9]);
    listing(&mut session);

    // Module `mine` supplies the course, so whether the ROM's own bytes are an edit is NCPatcher's to say: below
    // `mine` there is nothing but the clean ROM, so they are not, and the copy goes.
    session.handle(Request::WriteFile { path: "course/A01_1.bin".into(), bytes: level_files().0 }).unwrap();
    assert!(!module.join("course/A01_1.bin").exists());

    // The folder shows what the plan from `mine` down reads.
    expose(&mut session);
    assert_eq!(std::fs::read(project.join("virtual-rom/course/A01_1_bgdat.bin")).unwrap(), [9, 9]);
}

#[cfg(target_os = "linux")]
#[test]
fn new_files_move_about_the_mounted_folder() {
    let Some((fixture, _session, folder)) = mounted("host-vrom-mount-rename") else { return };
    let module = fixture.root.path().join("proj/modules/mine/nitrofs");

    // Written as a partial file and renamed once complete, as file managers and browsers do.
    std::fs::create_dir_all(folder.join("z_new")).unwrap();
    std::fs::write(folder.join("z_new/notes.txt.part"), b"hi").unwrap();
    assert!(eventually(|| module.join("z_new/notes.txt.part").exists()));
    std::fs::rename(folder.join("z_new/notes.txt.part"), folder.join("z_new/notes.txt")).unwrap();
    assert_eq!(std::fs::read(module.join("z_new/notes.txt")).unwrap(), b"hi");
    assert!(!module.join("z_new/notes.txt.part").exists());
    assert_eq!(std::fs::read(folder.join("z_new/notes.txt")).unwrap(), b"hi");

    // A folder of new files moves with them.
    std::fs::create_dir_all(folder.join("z_new/a")).unwrap();
    std::fs::write(folder.join("z_new/a/one.bin"), [1]).unwrap();
    assert!(eventually(|| module.join("z_new/a/one.bin").exists()));
    std::fs::rename(folder.join("z_new/a"), folder.join("z_new/b")).unwrap();
    assert_eq!(std::fs::read(module.join("z_new/b/one.bin")).unwrap(), [1]);
    assert!(!module.join("z_new/a/one.bin").exists());

    // Moved out of z_new/, a file is no longer the module's.
    std::fs::rename(folder.join("z_new/notes.txt"), folder.join("notes.txt")).unwrap();
    assert!(!module.join("z_new/notes.txt").exists());
    assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), b"hi");

    // The ROM's own files stay where they are, and so does a folder that holds one.
    let refused = std::fs::rename(folder.join("course/A01_1.bin"), folder.join("course/moved.bin")).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::rename(folder.join("course"), folder.join("moved")).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
}
