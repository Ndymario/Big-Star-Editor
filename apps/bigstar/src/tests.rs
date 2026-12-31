//! The desktop app's frontend against a real host: what only shows with two frontends on one workspace.

use std::time::{Duration, Instant};

use bigstar_client::{HostInfo, InProcess};
use bigstar_formats::{NSMB_LEVEL_BLOCK_COUNT, NsmbLevelObject};
use bigstar_host::Host;
use bigstar_level::{EditableLevel, IndexedLevelValue, LevelEntityUpdates};
use bigstar_project::test_support::{RomFile, TempDir, make_rom, write_bytes};
use bigstar_protocol::LevelEdit;
use bigstar_ui_egui::Session;

/// A course with two objects and its BGDat.
fn level_files() -> (Vec<u8>, Vec<u8>) {
    let mut course = vec![0u8; NSMB_LEVEL_BLOCK_COUNT * 8];
    let put = |data: &mut Vec<u8>, at: usize, value: u32| data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    for i in 0..NSMB_LEVEL_BLOCK_COUNT {
        let size = course.len() as u32;
        put(&mut course, i * 8, size);
    }
    for (index, block) in [(0usize, vec![0u8; 0x20]), (2, vec![0; 20])] {
        let (offset, size) = (course.len() as u32, block.len() as u32);
        put(&mut course, index * 8, offset);
        put(&mut course, index * 8 + 4, size);
        course.extend_from_slice(&block);
    }
    let mut level = EditableLevel::load(&course, &[], None).unwrap();
    for (id, x) in [(1, 0), (2, 10)] {
        level.add_object(NsmbLevelObject { object_id: id, tileset_slot: 0, x, y: 0, width: 2, height: 2 }).unwrap();
    }
    (level.serialize_course().unwrap(), level.serialize_bgdat().unwrap())
}

fn frontend(host: &Host) -> Session {
    let info = HostInfo { host_version: "test".to_owned(), workspace_name: host.workspace_name(), has_workspace: true };
    Session::new(Box::new(InProcess::spawn(host.session(), info, None)))
}

/// Polls every frontend until `done`, or panics after five seconds.
fn until(sessions: &mut [&mut Session], done: impl Fn(&[&mut Session]) -> bool) {
    let start = Instant::now();
    while !done(sessions) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out: {:?}",
            sessions
                .iter()
                .map(|s| (
                    s.connected(),
                    s.project.is_some(),
                    s.level().map(|v| v.snapshot.revision),
                    s.notice.clone(),
                    s.log.iter().map(|l| l.text.clone()).collect::<Vec<_>>(),
                    s.busy()
                ))
                .collect::<Vec<_>>()
        );
        for session in sessions.iter_mut() {
            session.poll();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_edit_in_one_frontend_appears_in_another() {
    let root = TempDir::new("two-frontends");
    let (course, bgdat) = level_files();
    let rom = make_rom(&[RomFile::new("course/A01_1.bin", &course), RomFile::new("course/A01_1_bgdat.bin", &bgdat)], &[0; 32]);
    write_bytes(&root.path().join("proj/rom.nds"), &rom);
    write_bytes(&root.path().join("proj/ncpatcher.yaml"), b"version: 2\n");
    write_bytes(&root.path().join("proj/.bigstar/workspace.json"), br#"{"clean_rom": "rom.nds"}"#);
    let host = Host::new(root.path()).unwrap();

    let (mut one, mut two) = (frontend(&host), frontend(&host));
    for session in [&mut one, &mut two] {
        until(&mut [&mut *session], |s| s[0].connected());
        session.open_project("proj");
        until(&mut [&mut *session], |s| s[0].project.is_some());
        session.open_level("A01_1");
        until(&mut [&mut *session], |s| s[0].level().is_some_and(|view| !view.snapshot.objects.is_empty()));
    }

    // The first moves an object; the second, which did nothing, shows it moved and unsaved.
    let snapshot = one.level().unwrap().snapshot.clone();
    let moved = NsmbLevelObject { x: 42, ..snapshot.objects[0].clone() };
    let updates = LevelEntityUpdates { objects: vec![IndexedLevelValue { index: 0, value: moved }], ..LevelEntityUpdates::default() };
    one.edit(LevelEdit::Update { updates, name: "Move".into() });
    until(&mut [&mut one, &mut two], |s| s[1].level().is_some_and(|view| view.snapshot.objects[0].x == 42));
    let seen = &two.level().unwrap().snapshot;
    assert!(seen.dirty);
    assert_eq!(seen.revision, one.level().unwrap().snapshot.revision);

    // And an undo there comes back here.
    two.step_history(true, 1);
    until(&mut [&mut one, &mut two], |s| s[0].level().is_some_and(|view| view.snapshot.objects[0].x == 0 && !view.snapshot.dirty));
}

/// The world map editor on a real ROM, as the desktop app runs it: opened from the level list, a node's flag set in
/// the panel, saved, and read back by another host. Runs when `BIGSTAR_NSMB_ROM` names a clean ROM, on a copy of it;
/// `BIGSTAR_SHOT_DIR` also writes `world-map.png` there.
#[test]
fn a_world_map_is_edited_in_the_app_and_saved_into_a_real_rom() {
    use bigstar_ui_egui::{BigStarApp, MemoryServices};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    let Ok(rom) = std::env::var("BIGSTAR_NSMB_ROM") else { return };
    let root = TempDir::new("world-map");
    let file = root.path().join("nsmb.nds");
    std::fs::copy(&rom, &file).unwrap();
    let path = file.to_str().unwrap().to_owned();
    let local = || {
        let host = Host::for_local_roms(bigstar_host::HostOptions::default());
        let info = HostInfo { host_version: "test".to_owned(), workspace_name: host.workspace_name(), has_workspace: false };
        InProcess::spawn(host.session(), info, None)
    };

    let shots = std::env::var_os("BIGSTAR_SHOT_DIR").map(std::path::PathBuf::from);
    let services = MemoryServices::default();
    let shelf = services.shelf.clone();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(local()));
    // No wider: the map's picture has to fit the harness's largest texture, 2048 pixels, where the app's is 8192.
    let builder = Harness::builder().with_size(egui::Vec2::new(1570.0, 900.0)).with_pixels_per_point(1.5).with_max_steps(16);
    let builder = if shots.is_some() { builder.wgpu() } else { builder };
    let mut harness = builder.build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    let wait = |harness: &mut Harness<'_, BigStarApp>, what: &str, done: &dyn Fn(&mut Harness<'_, BigStarApp>) -> bool| {
        let start = Instant::now();
        while !done(harness) {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
            harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&mut harness, "the host", &|h| h.state().session().is_some_and(Session::connected));
    harness.state_mut().session_mut().unwrap().open_rom(&path);
    wait(&mut harness, "the level list", &|h| h.query_by_label("World Maps").is_some());
    harness.step();
    harness.get_by_label("World Maps").click();
    // The level list, which has worlds of its own, gives way to the tab's.
    wait(&mut harness, "the worlds", &|h| h.query_by_label("Toad Houses").is_none() && h.query_by_label("World 1").is_some());
    harness.get_all_by_label("World 1").next().unwrap().click();
    wait(&mut harness, "the editor", &|h| h.query_by_label("Roaming enemies").is_some());
    harness.get_by_label("1 – Level 1").click();
    wait(&mut harness, "the node's panel", &|h| h.query_by_label("Node 1 – Level 1").is_some());
    harness.get_by_label("Sets the bridge state").click();
    harness.step();
    harness.get_all_by_label("Save").last().unwrap().click();
    wait(&mut harness, "the save", &|h| h.query_by_label("Saved the world maps into the ROM").is_some());
    if let Some(dir) = &shots {
        harness.run_ok();
        harness.render().unwrap().save(dir.join("world-map.png")).unwrap();
    }
    let mut before = None;
    // Every world's own model and path curves are read from the ROM without complaint, and so is what moves them,
    // which is played meanwhile.
    harness.get_by_label("Play").click();
    // These services have no speakers, which is said once; the scenery is then counted off.
    wait(&mut harness, "word of the song", &|h| {
        h.state().session().unwrap().notice.as_ref().is_some_and(|notice| notice.text.contains("song cannot be played"))
    });
    harness.state_mut().session_mut().unwrap().dismiss_notice();
    for world in 2..=8 {
        harness.get_all_by_label(&format!("World {world}")).last().unwrap().click();
        for _ in 0..40 {
            harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        let session = harness.state().session().unwrap();
        assert_eq!(session.notice.as_ref().map(|notice| notice.text.clone()), None, "world {world}");
        assert!(!session.log.iter().any(|line| line.text.contains("without its model")), "world {world}");
        if let Some(dir) = &shots {
            harness.render().unwrap().save(dir.join(format!("world-map-{world}.png"))).unwrap();
        }
        // The world goes to Blender as a model file, the nodes and paths, and the two scripts.
        // The paths only cutscenes take are drawn, and the routes listed.
        harness.get_by_label("Cutscene routes");
        harness.get_by_label("Blender").click();
        harness.step();
        harness.get_by_label(if world == 3 { "Export .blend file" } else { "Open in Blender" }).click();
        harness.step();
        assert_eq!(harness.state().session().unwrap().notice.as_ref().map(|notice| notice.text.clone()), None, "world {world}");
        let sent = std::mem::take(&mut shelf.lock().unwrap().saved);
        let names: Vec<&str> = sent.iter().map(|(name, _)| name.rsplit('/').next().unwrap()).collect();
        assert_eq!(names, ["world.glb", "scene.json", "build.py", "read.py"], "world {world}");
        assert!(sent[0].1.starts_with(b"glTF") && sent[0].1.len() > 10_000, "world {world}");
        let scene: serde_json::Value = serde_json::from_slice(&sent[1].1).unwrap();
        assert_eq!(scene["world"], world);
        assert!(scene["nodes"].as_array().unwrap().len() > 5 && scene["moves"].as_array().unwrap().len() > 5, "world {world}");
        if let Some(dir) = &shots {
            for (name, bytes) in &sent {
                let file = dir.join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, bytes).unwrap();
            }
        }
        if world != 2 {
            continue;
        }
        // World 2's node 3 and its walk 2 are moved in Blender itself when `BIGSTAR_BLENDER` names its program, and
        // otherwise as its file would say they were; read back, they are saved with the maps.
        let moved = if let Some(blender) = std::env::var_os("BIGSTAR_BLENDER") {
            let folder = root.path().join("blender");
            std::fs::create_dir_all(&folder).unwrap();
            for (name, bytes) in &sent {
                std::fs::write(folder.join(name.rsplit('/').next().unwrap()), bytes).unwrap();
            }
            let script = "import bpy\n\
                bpy.data.objects['node_03'].location.x += 16\n\
                for point in bpy.data.objects['move_02'].data.splines[0].points:\n    point.co.y += 8\n\
                bpy.ops.wm.save_mainfile()\n";
            std::fs::write(folder.join("move.py"), script).unwrap();
            let run = |args: &[&std::ffi::OsStr]| {
                let ran = std::process::Command::new(&blender)
                    .args(["--background", "--factory-startup", "--disable-autoexec"])
                    .args(args)
                    .output()
                    .unwrap();
                assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
            };
            let file = |name: &str| folder.join(name).into_os_string();
            // Built again, the file made before is kept beside the new one, however often.
            let build = || crate::services::build_blender_file(blender.as_ref(), &folder).unwrap();
            let first = std::fs::read(build()).unwrap();
            assert_eq!((build(), build()), (folder.join("world.blend"), folder.join("world.blend")));
            assert!(std::fs::read(folder.join("world-1.blend")).unwrap() == first && folder.join("world-2.blend").is_file());
            run(&[&file("world.blend"), "--python".as_ref(), &file("move.py")]);
            run(&[&file("world.blend"), "--python".as_ref(), &file("read.py"), "--".as_ref(), &file("read.json")]);
            std::fs::read(folder.join("read.json")).unwrap()
        } else {
            let name = |list: &str, prefix: &str| {
                let named: serde_json::Map<String, serde_json::Value> = scene[list]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .map(|(index, value)| (format!("{prefix}_{index:02}"), value.clone()))
                    .collect();
                serde_json::Value::Object(named)
            };
            let (mut nodes, mut moves) = (name("nodes", "node"), name("moves", "move"));
            nodes["node_03"][0] = (nodes["node_03"][0].as_f64().unwrap() + 16.0).into();
            for point in moves["move_02"].as_array_mut().unwrap() {
                point[2] = (point[2].as_f64().unwrap() - 8.0).into();
            }
            serde_json::json!({ "format": "bigstar-world-map", "version": 1, "world": 2, "nodes": nodes, "moves": moves }).to_string().into_bytes()
        };
        shelf.lock().unwrap().to_open.push_back(("read.json".to_owned(), moved));
        harness.get_by_label("Blender").click();
        harness.step();
        harness.get_by_label("Read back from Blender").click();
        harness.step();
        // The node left the ends of its paths behind, and the walk its nodes: the editor says so.
        let notice = harness.state().session().unwrap().notice.as_ref().map(|notice| notice.text.clone()).unwrap();
        assert!(notice.starts_with("Read World 2 from Blender: 1 paths and 1 nodes moved. These paths no longer"), "{notice}");
        harness.state_mut().session_mut().unwrap().notice = None;
        harness.get_all_by_label("Save").last().unwrap().click();
        for _ in 0..80 {
            harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(harness.state().session().unwrap().notice.as_ref().map(|notice| notice.text.clone()), None);
        if let Some(dir) = &shots {
            harness.render().unwrap().save(dir.join("world-map-2-from-blender.png")).unwrap();
        }
        before = Some((scene["nodes"][3].clone(), scene["moves"][2].clone()));
    }
    drop(harness);

    let mut session = Session::new(Box::new(local()));
    until(&mut [&mut session], |s| s[0].connected());
    session.open_rom(&path);
    until(&mut [&mut session], |s| s[0].project.is_some());
    session.request_world_maps();
    until(&mut [&mut session], |s| s[0].world_maps.is_some());
    let node = &session.world_maps.as_ref().unwrap().worlds[0].nodes[1];
    assert_eq!((node.level, node.kind, node.position), (0, 1, [-0x120, 0, 0]));
    assert_ne!(node.bits & 0x80, 0, "the flag set in the panel is in the saved ROM");

    // What came back from Blender is in the saved ROM: the node 16 to the right, the walk 8 further from the viewer.
    let (node, walk) = before.unwrap();
    let at = |value: &serde_json::Value, axis: usize| value[axis].as_f64().unwrap() as f32;
    let second = &session.world_maps.as_ref().unwrap().worlds[1];
    assert_eq!(second.nodes[3].position, [at(&node, 0) as i32 + 16, at(&node, 1) as i32, at(&node, 2) as i32]);
    session.read_file("map/w2_move.nsbca", bigstar_ui_egui::FileRead::WorldMap);
    let mut reads = Vec::new();
    let start = Instant::now();
    while reads.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out reading the move file: {:?}", session.notice);
        session.poll();
        reads = session.take_file_reads(bigstar_ui_egui::FileRead::WorldMap);
        std::thread::sleep(Duration::from_millis(5));
    }
    let walks = bigstar_formats::parse_nsbca_paths(&reads[0].1).unwrap();
    let moved: Vec<[f32; 3]> = walk.as_array().unwrap().iter().map(|point| [at(point, 0), at(point, 1), at(point, 2) - 8.0]).collect();
    assert_eq!(walks[2], moved);
    assert_eq!(walks.len(), 24);
}

/// The world map module in a real NCPatcher project, as the desktop app runs it: turned on, then a node added to
/// World 1 and joined to the start by a new path, and saved. `BIGSTAR_WORLD_MAP_PROJECT` names the project, which
/// is changed where it lies, so a scratch copy; the build and the game that prove the result are run by hand.
#[test]
fn a_world_map_grows_in_the_app_in_a_real_project() {
    use bigstar_ui_egui::{BigStarApp, MemoryServices};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    let Some(project) = std::env::var_os("BIGSTAR_WORLD_MAP_PROJECT").map(std::path::PathBuf::from) else { return };
    let options = bigstar_host::HostOptions { mount_virtual_rom: false, ..Default::default() };
    let host = Host::with_options(project.parent().unwrap(), options).unwrap();
    let info = HostInfo { host_version: "test".to_owned(), workspace_name: host.workspace_name(), has_workspace: true };
    let app = BigStarApp::with_connection(Box::new(MemoryServices::default()), Box::new(InProcess::spawn(host.session(), info, None)));
    let mut harness =
        Harness::builder().with_size(egui::Vec2::new(1900.0, 1400.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    let wait = |harness: &mut Harness<'_, BigStarApp>, what: &str, done: &dyn Fn(&mut Harness<'_, BigStarApp>) -> bool| {
        let start = Instant::now();
        while !done(harness) {
            let said = harness.state().session().and_then(|session| session.notice.clone());
            assert!(start.elapsed() < Duration::from_secs(60), "timed out waiting for {what}: {said:?}");
            harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&mut harness, "the host", &|h| h.state().session().is_some_and(Session::connected));
    harness.state_mut().session_mut().unwrap().open_project(project.file_name().unwrap().to_str().unwrap());
    wait(&mut harness, "the level list", &|h| h.query_by_label("World Maps").is_some());
    harness.step();
    harness.get_by_label("World Maps").click();
    wait(&mut harness, "the worlds", &|h| h.query_by_label("Toad Houses").is_none() && h.query_by_label("World 1").is_some());
    harness.get_all_by_label("World 1").next().unwrap().click();
    wait(&mut harness, "the editor", &|h| h.query_by_label("Roaming enemies").is_some());
    if harness.query_by_label("Turn on the world map module").is_some() {
        harness.get_by_label("Turn on the world map module").click();
    }
    wait(&mut harness, "the module", &|h| h.query_by_label("Add node").is_some());
    harness.get_by_label("Add node").click();
    wait(&mut harness, "the new node's panel", &|h| h.query_by_label("Add path").is_some());
    // The path's walk goes into the world's move file, which has to be here first.
    wait(&mut harness, "the new path", &|h| {
        if let Some(button) = h.query_by_label("Add path") {
            button.click();
        }
        h.query_by_label("Remove path").is_some()
    });
    harness.get_all_by_label("Save").last().unwrap().click();
    wait(&mut harness, "the save", &|h| {
        h.state().session().is_some_and(|session| session.log.iter().any(|line| line.text.starts_with("Saved the world maps as")))
    });
    for _ in 0..40 {
        harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_output_panels_lines_go_to_the_terminal_and_a_librarys_only_from_a_warning() {
    let output = bigstar_ui_egui::OUTPUT_LOG;
    assert_eq!(crate::stream_of(output, log::Level::Info), Some(true));
    assert_eq!(crate::stream_of(output, log::Level::Warn), Some(false));
    assert_eq!(crate::stream_of(output, log::Level::Error), Some(false));
    assert_eq!(crate::stream_of("wgpu_core", log::Level::Info), None);
    assert_eq!(crate::stream_of("wgpu_core", log::Level::Warn), Some(false));
}

#[test]
fn what_is_selected_as_blender_is_run_only_when_it_is_blender() {
    use crate::services::blender_program;
    let root = TempDir::new("blender-program");
    let file = |name: &str| {
        let path = root.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
        path
    };
    let inside = file("Blender 4.5.app/Contents/MacOS/Blender");
    assert_eq!(blender_program(&root.path().join("Blender 4.5.app")), Some(inside));
    let (launcher, windows, linux) = (file("w/blender-launcher.exe"), file("w/blender.exe"), file("l/blender-4.5"));
    assert_eq!(blender_program(&launcher), Some(windows.clone()));
    assert_eq!(blender_program(&windows), Some(windows));
    assert_eq!(blender_program(&linux), Some(linux.clone()));
    assert_eq!(blender_program(&file("notes.txt")), None);
    assert_eq!(blender_program(&root.path().join("blender-gone")), None);
}
