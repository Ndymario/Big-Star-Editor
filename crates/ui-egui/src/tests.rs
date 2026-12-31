use std::collections::VecDeque;

use bigstar_client::{Connection, ConnectionState, HostInfo, Incoming};
use bigstar_formats::{
    NsmbLevelEntrance, NsmbLevelObject, NsmbLevelPath, NsmbLevelPathNode, NsmbLevelStageObject, NsmbLevelView, NsmbLevelZone,
    OBJECT_LAYOUT_EMPTY_TILE, ObjectLayout, ObjectLayoutTile, RgbaImage,
};
use bigstar_level::{LevelEntityInsertions, SpriteInsertion};
use bigstar_protocol::{
    EntryKey, Event, GraphicsSubject, LevelEdit, LevelGraphics, LevelSnapshot, Request, RequestId, Response, ResponseResult, TextureData,
    TilesetGraphics,
};
use egui::{Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use crate::demo::{DemoConnection, DemoTileset};
use crate::history::Undoable as _;
use crate::level_view::{Backgrounds, Gesture, Handle, Item, Kind, LevelView, handle_centres};
use crate::properties::Tab;
use crate::tileset_editor::Tab as TilesetTab;
use crate::{BigStarApp, MemoryServices, Session};

fn settle(session: &mut Session) {
    for _ in 0..5 {
        session.poll();
    }
}

fn opened() -> Session {
    let mut session = Session::new(Box::new(DemoConnection::new()));
    settle(&mut session);
    session.open_project("demo");
    settle(&mut session);
    session.open_level("A01_1");
    settle(&mut session);
    session
}

#[test]
fn a_connected_host_lists_its_projects_then_the_levels_of_the_opened_one() {
    let mut session = Session::new(Box::new(DemoConnection::new()));
    assert!(session.connected());
    settle(&mut session);
    assert_eq!(session.projects.len(), 1);
    session.open_project("demo");
    settle(&mut session);
    assert_eq!(session.project.as_ref().map(|p| p.name.as_str()), Some("Demo"));
    assert_eq!(session.level_list.root.groups.len(), 1);
    assert!(session.level().is_none());
}

#[test]
fn opening_a_level_gives_a_snapshot_and_edits_come_back_with_a_new_revision() {
    let mut session = opened();
    let view = session.level_mut().unwrap();
    assert_eq!(view.snapshot.revision, 1);
    view.selection.push(Item::new(Kind::Sprite, 0));
    let edit = view.move_edit(Vec2::new(16.0, 0.0)).unwrap();
    view.gesture = Some(Gesture::Move { delta: Vec2::new(16.0, 0.0), submitted: true });
    let before = view.snapshot.course.sprites[0].x;
    session.edit(edit);
    settle(&mut session);
    let view = session.level().unwrap();
    assert_eq!(view.snapshot.course.sprites[0].x, before + 1);
    assert_eq!((view.snapshot.revision, view.snapshot.dirty, view.snapshot.can_undo), (2, true, true));
    assert_eq!(view.snapshot.undo_names, ["Move selection"]);
    assert_eq!(view.gesture, None, "the moved things stop being previews once the host has answered");
}

#[test]
fn undo_redo_and_save_follow_the_hosts_answers() {
    let mut session = opened();
    let remove = {
        let view = session.level_mut().unwrap();
        view.selection.push(Item::new(Kind::Object, 0));
        view.remove_edit().unwrap()
    };
    session.edit(remove);
    settle(&mut session);
    assert_eq!(session.level().unwrap().snapshot.objects.len(), 6);
    session.undo();
    settle(&mut session);
    assert_eq!(session.level().unwrap().snapshot.objects.len(), 7);
    session.redo();
    settle(&mut session);
    assert_eq!(session.level().unwrap().snapshot.objects.len(), 6);
    session.save();
    settle(&mut session);
    assert!(!session.level().unwrap().snapshot.dirty);
    assert_eq!(session.log.last().map(|l| l.text.as_str()), Some("Saved 1-1"));
}

#[test]
fn a_refused_edit_is_reported_and_the_level_is_fetched_again() {
    let mut session = opened();
    // An edit against a revision the host no longer has.
    if let Some(view) = session.level_mut() {
        view.snapshot.revision = 99;
    }
    session.edit(LevelEdit::Remove { selection: Default::default(), name: "Delete".to_owned() });
    settle(&mut session);
    assert!(session.notice.as_ref().is_some_and(|n| n.error));
    assert_eq!(session.level().unwrap().snapshot.revision, 1, "the host's revision replaced ours");
}

#[test]
fn a_demo_host_answers_requests_it_does_not_know_with_an_error() {
    let mut connection = DemoConnection::new();
    let id = connection.send(Request::ListProjects);
    let id2 = connection.send(Request::CloseLevel { level: 1 });
    let id3 = connection.send(Request::SetActiveModule { module: "x".to_owned() });
    let answers = connection.poll();
    assert_eq!(answers.len(), 3);
    assert!(matches!(&answers[0], Incoming::Response { id: first, result: Ok(Response::Projects(_)) } if *first == id));
    assert!(matches!(&answers[1], Incoming::Response { id: second, result: Ok(Response::Done) } if *second == id2));
    assert!(matches!(&answers[2], Incoming::Response { id: third, result: Err(_) } if *third == id3));
}

#[test]
fn an_opened_level_fetches_its_graphics_actors_and_textures() {
    let session = opened();
    let view = session.level().unwrap();
    let graphics = view.art.graphics.as_ref().expect("level graphics");
    assert_eq!(graphics.tilesets[0].blocks, 16);
    assert!(view.art.tilesets[0].is_some());
    assert!(!view.art.actors.catalog.actors.is_empty());
    // Every sprite has its draw list, and every texture named is here.
    assert_eq!(view.art.draws.len(), 4);
    assert!(view.art.requested.is_empty());
    for id in view.art.texture_ids() {
        assert!(session.textures.contains_key(&id), "{id}");
    }
    assert!(session.textures.contains_key("demo-walker"));
    // The ground object is laid out of blocks, so the tile array has cells.
    let mut view = view.clone();
    assert!(view.tilemap().cell_at(0, 20).draws());
}

/// What a host was asked, and what the test has it answer.
#[derive(Default)]
struct Scripted {
    sent: Vec<(RequestId, Request)>,
    inbox: VecDeque<Incoming>,
}

/// A host that answers what the test tells it to, when it says so.
struct Shared(std::sync::Arc<std::sync::Mutex<Scripted>>);

impl Connection for Shared {
    fn send(&mut self, request: Request) -> RequestId {
        let mut script = self.0.lock().unwrap();
        let id = script.sent.len() as RequestId + 1;
        script.sent.push((id, request));
        id
    }

    fn poll(&mut self) -> Vec<Incoming> {
        self.0.lock().unwrap().inbox.drain(..).collect()
    }

    fn state(&self) -> &ConnectionState {
        // The state never changes in these tests.
        &CONNECTED
    }
}

static CONNECTED: std::sync::LazyLock<ConnectionState> = std::sync::LazyLock::new(|| {
    ConnectionState::Connected(HostInfo { host_version: "test".to_owned(), workspace_name: "Test".to_owned(), has_workspace: true })
});

fn last_request(script: &std::sync::Arc<std::sync::Mutex<Scripted>>, matches: impl Fn(&Request) -> bool) -> RequestId {
    script.lock().unwrap().sent.iter().rev().find(|(_, r)| matches(r)).map(|(id, _)| *id).expect("request sent")
}

fn answer(script: &std::sync::Arc<std::sync::Mutex<Scripted>>, id: RequestId, result: ResponseResult) {
    script.lock().unwrap().inbox.push_back(Incoming::Response { id, result });
}

#[test]
fn graphics_from_before_a_change_on_disk_are_dropped() {
    let script = std::sync::Arc::new(std::sync::Mutex::new(Scripted::default()));
    let mut session = Session::new(Box::new(Shared(script.clone())));
    let snapshot = demo_snapshot();
    session.open_level("A01_1");
    let open = last_request(&script, |r| matches!(r, Request::OpenLevel { .. }));
    answer(&script, open, Ok(Response::Level(Box::new(snapshot))));
    session.poll();
    let first = last_request(&script, |r| matches!(r, Request::LevelGraphics { .. }));
    assert!(script.lock().unwrap().sent.iter().any(|(_, r)| matches!(r, Request::ActorCatalog)));
    assert!(script.lock().unwrap().sent.iter().any(|(_, r)| matches!(r, Request::RenderActors { inputs } if inputs.len() == 4)));

    // A file changed: generation 2. The answer to the request made before it is stale.
    script.lock().unwrap().inbox.push_back(Incoming::Event(Event::GraphicsChanged { generation: 2 }));
    session.poll();
    let second = last_request(&script, |r| matches!(r, Request::LevelGraphics { .. }));
    assert_ne!(first, second, "the change asks again");
    let graphics = |generation, blocks| LevelGraphics {
        level: 1,
        generation,
        tilesets: [TilesetGraphics { blocks, ..Default::default() }, TilesetGraphics::default(), TilesetGraphics::default()],
        ..Default::default()
    };
    answer(&script, first, Ok(Response::LevelGraphics(Box::new(graphics(1, 5)))));
    session.poll();
    assert!(session.level().unwrap().art.graphics.is_none(), "an answer from generation 1 is dropped");
    answer(&script, second, Ok(Response::LevelGraphics(Box::new(graphics(2, 7)))));
    session.poll();
    assert_eq!(session.level().unwrap().art.graphics.as_ref().map(|g| g.tilesets[0].blocks), Some(7));

    // Draw lists from before the change are asked for again, and a stale answer does not land.
    let draws = last_request(&script, |r| matches!(r, Request::RenderActors { .. }));
    answer(&script, draws, Ok(Response::ActorDraws { generation: 1, draws: vec![Default::default(); 4] }));
    session.poll();
    assert!(session.level().unwrap().art.draws.is_empty());
    let again = last_request(&script, |r| matches!(r, Request::RenderActors { .. }));
    assert_ne!(again, draws);
    // A refused one leaves the sprites as markers rather than waiting forever.
    answer(&script, again, Err(bigstar_core::Error::new(bigstar_core::ErrorCode::Unsupported, "no")));
    session.poll();
    let view = session.level().unwrap();
    assert_eq!(view.art.draws.len(), 4);
    assert!(view.art.draws.values().all(|d| !d.found));
    assert!(session.notice.is_none(), "graphics failures are logged, not put in front of the person");
}

#[test]
fn an_edit_that_changes_what_the_level_draws_from_asks_for_its_graphics_again() {
    let script = std::sync::Arc::new(std::sync::Mutex::new(Scripted::default()));
    let mut session = Session::new(Box::new(Shared(script.clone())));
    let snapshot = demo_snapshot();
    session.open_level("A01_1");
    let open = last_request(&script, |r| matches!(r, Request::OpenLevel { .. }));
    answer(&script, open, Ok(Response::Level(Box::new(snapshot.clone()))));
    session.poll();
    let first = last_request(&script, |r| matches!(r, Request::LevelGraphics { .. }));

    // An edit that leaves the tilesets, layers and palettes alone does not.
    let edited =
        |snapshot: &LevelSnapshot| Ok(Response::Edited { snapshot: Box::new(snapshot.clone()), outcome: bigstar_protocol::EditOutcome::None });
    let mut references = snapshot.tileset_references;
    session.edit_level(snapshot.level, LevelEdit::SetTilesetReferences { references });
    let edit = last_request(&script, |r| matches!(r, Request::EditLevel { .. }));
    answer(&script, edit, edited(&LevelSnapshot { revision: 2, ..snapshot.clone() }));
    session.poll();
    assert_eq!(last_request(&script, |r| matches!(r, Request::LevelGraphics { .. })), first);

    // A new background palette does: the picture on screen was made with the old one.
    references.background_palette_id += 1;
    session.edit_level(snapshot.level, LevelEdit::SetTilesetReferences { references });
    let edit = last_request(&script, |r| matches!(r, Request::EditLevel { .. }));
    answer(&script, edit, edited(&LevelSnapshot { revision: 3, tileset_references: references, ..snapshot }));
    session.poll();
    assert_ne!(last_request(&script, |r| matches!(r, Request::LevelGraphics { .. })), first);
}

#[test]
fn a_liquids_frames_are_fetched_with_its_draw_list() {
    let script = std::sync::Arc::new(std::sync::Mutex::new(Scripted::default()));
    let mut session = Session::new(Box::new(Shared(script.clone())));
    session.open_level("A01_1");
    let open = last_request(&script, |r| matches!(r, Request::OpenLevel { .. }));
    answer(&script, open, Ok(Response::Level(Box::new(demo_snapshot()))));
    session.poll();
    let draws = last_request(&script, |r| matches!(r, Request::RenderActors { .. }));
    let liquid = bigstar_protocol::DrawCommand {
        kind: bigstar_protocol::DrawKind::Liquid,
        liquid: Some(bigstar_protocol::LiquidSurface { frames: vec!["water-0".to_owned(), "water-1".to_owned()], ..Default::default() }),
        ..Default::default()
    };
    let draw = bigstar_protocol::ActorDraw { found: true, commands: vec![liquid], ..Default::default() };
    answer(&script, draws, Ok(Response::ActorDraws { generation: 0, draws: vec![draw; 4] }));
    session.poll();
    let asked: Vec<String> = script
        .lock()
        .unwrap()
        .sent
        .iter()
        .filter_map(|(_, r)| match r {
            Request::GetTextures { ids } => Some(ids.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(asked.contains(&"water-0".to_owned()) && asked.contains(&"water-1".to_owned()), "{asked:?}");
}

fn demo_snapshot() -> LevelSnapshot {
    let mut demo = DemoConnection::new();
    demo.send(Request::OpenLevel { area: "A01_1".to_owned() });
    match demo.poll().pop() {
        Some(Incoming::Response { result: Ok(Response::Level(snapshot)), .. }) => *snapshot,
        other => panic!("{other:?}"),
    }
}

#[test]
fn textures_are_asked_for_once_and_kept() {
    let mut session = opened();
    let count = session.textures.len();
    assert!(count >= 2);
    // Reopening the level asks for nothing it already holds.
    let level = session.active.unwrap();
    session.close_level(level);
    settle(&mut session);
    session.open_level("A01_1");
    settle(&mut session);
    assert_eq!(session.textures.len(), count);
    let texture: &TextureData = session.textures.values().next().unwrap();
    assert_eq!(texture.rgba.len(), (texture.width * texture.height * 4) as usize);
}

// --- the canvas, driven through the whole app ----------------------------------------------------------------------

fn harness_on(connection: DemoConnection, size: Vec2) -> Harness<'static, BigStarApp> {
    let app = BigStarApp::with_connection(Box::new(MemoryServices::default()), Box::new(connection));
    Harness::builder().with_size(size).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app)
}

fn harness() -> Harness<'static, BigStarApp> {
    harness_on(DemoConnection::new(), Vec2::new(1500.0, 800.0))
}

/// The app with the level open on its canvas.
fn canvas_on(connection: DemoConnection, size: Vec2) -> Harness<'static, BigStarApp> {
    let mut harness = harness_on(connection, size);
    harness.run();
    let session = harness.state_mut().session_mut().unwrap();
    session.open_project("demo");
    harness.run();
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run();
    harness
}

fn level_with(items: LevelEntityInsertions) -> Harness<'static, BigStarApp> {
    canvas_on(DemoConnection::with_level(items), Vec2::new(1500.0, 800.0))
}

fn view<'h>(harness: &'h Harness<'_, BigStarApp>) -> &'h LevelView {
    harness.state().session().unwrap().level().unwrap()
}

fn view_mut<'a>(harness: &'a mut Harness<'_, BigStarApp>) -> &'a mut LevelView {
    harness.state_mut().session_mut().unwrap().level_mut().unwrap()
}

fn screen(harness: &Harness<'_, BigStarApp>, world: Pos2) -> Pos2 {
    view(harness).to_screen(world)
}

fn button(harness: &Harness<'_, BigStarApp>, pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) {
    harness.event(egui::Event::PointerButton { pos, button, pressed, modifiers });
}

/// Press at `from`, move to `to` and release there, a frame for each.
fn drag(harness: &mut Harness<'_, BigStarApp>, from: Pos2, to: Pos2, modifiers: Modifiers) {
    harness.hover_at(from);
    harness.run();
    button(harness, from, PointerButton::Primary, true, modifiers);
    harness.run();
    harness.hover_at(to);
    harness.run();
    button(harness, to, PointerButton::Primary, false, modifiers);
    harness.run();
}

fn click(harness: &mut Harness<'_, BigStarApp>, at: Pos2, which: PointerButton, modifiers: Modifiers) {
    harness.hover_at(at);
    harness.run();
    button(harness, at, which, true, modifiers);
    button(harness, at, which, false, modifiers);
    harness.run();
}

fn select(harness: &mut Harness<'_, BigStarApp>, items: &[Item]) {
    view_mut(harness).selection = items.to_vec();
    harness.run();
}

fn object(object_id: u16, x: i16, y: i16, width: u16, height: u16) -> NsmbLevelObject {
    NsmbLevelObject { object_id, tileset_slot: 0, x, y, width, height }
}

fn view_at(x: u16, y: u16) -> NsmbLevelView {
    NsmbLevelView { x, y, width: 256, height: 192, ..Default::default() }
}

#[test]
fn the_screens_lead_from_projects_to_the_preview_to_a_document() {
    let mut harness = harness();
    harness.run();
    harness.get_by_label("Demo").click();
    harness.run();
    harness.get_by_label("World 1").click();
    harness.run();
    // Picking an area shows it in the Preview tab; nothing is editable yet.
    harness.get_all_by_label("Area 1").next().unwrap().click();
    harness.run();
    let session = harness.state().session().unwrap();
    assert_eq!(session.active, None);
    let previewed = harness.state().workspace.preview.unwrap();
    assert_eq!(session.levels[&previewed].snapshot.title, "1-1");
    harness.get_by_label("Objects 7   Sprites 4   Entrances 2   Views 1   Zones 1");
    // The editing row is already there, with nothing to act on, so opening a document does not shift the layout.
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&harness.get_by_label("Undo")).is_disabled());
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&harness.get_by_label("Save")).is_disabled());
    // Edit opens it as a document of its own, which is what the panels and menus act on. The first Edit is the menu's.
    harness.get_all_by_label("Edit").nth(1).unwrap().click();
    harness.run();
    let session = harness.state().session().unwrap();
    assert_eq!(session.active, Some(previewed), "the host hands back the same session");
    assert!(harness.state().workspace.is_document(previewed));
    harness.get_by_label("Save");
    harness.get_by_label("Fit");
}

#[test]
fn the_preview_keeps_the_level_before_until_the_next_one_is_drawn() {
    let mut harness = harness();
    harness.run();
    harness.get_by_label("Demo").click();
    harness.run();
    harness.get_by_label("World 1").click();
    harness.run();
    harness.get_all_by_label("Area 1").next().unwrap().click();
    harness.run();
    let first = harness.state().workspace.preview.unwrap();
    harness.get_all_by_label("Area 2").next().unwrap().click();
    // Frame by frame: whatever the tab shows has its graphics and its actors' draw lists, never a level half arrived.
    for _ in 0..8 {
        harness.step();
        let app = harness.state();
        let session = app.session().unwrap();
        let shown = &session.levels[&app.workspace.preview.unwrap()];
        assert!(shown.art.graphics.is_some() && shown.art.requested.is_empty(), "{} shown half drawn", shown.snapshot.area);
    }
    let app = harness.state();
    let session = app.session().unwrap();
    let second = app.workspace.preview.unwrap();
    assert_eq!(session.levels[&second].snapshot.area, "A01_2");
    assert!(!session.levels.contains_key(&first), "the level before is closed once it is replaced");
}

#[test]
fn dragging_a_sprite_moves_it_by_one_undoable_edit() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    let (centre, x_before, zoom) = {
        let view = view(&harness);
        (view.to_screen(view.bounds(Item::new(Kind::Sprite, 0)).unwrap().center()), view.snapshot.course.sprites[0].x, view.zoom)
    };
    drag(&mut harness, centre, centre + Vec2::new(64.0 * zoom, 0.0), Modifiers::NONE);
    let view = view(&harness);
    assert_eq!(view.selection, [Item::new(Kind::Sprite, 0)]);
    assert_eq!(view.snapshot.course.sprites[0].x, x_before + 4, "moved by 64 level pixels (four tiles) in one step");
    assert_eq!(view.snapshot.undo_names, ["Move selection"]);
}

#[test]
fn right_click_creates_the_current_kind_and_left_click_never_does() {
    let mut harness = level_with(LevelEntityInsertions::default());
    let at = view(&harness).canvas.center();
    // Left-click selects and marquees. It never creates, whatever kind is chosen.
    click(&mut harness, at, PointerButton::Primary, Modifiers::NONE);
    assert!(view(&harness).snapshot.objects.is_empty());

    // Right-click creates without anything armed: object 0 of tileset slot 0.
    click(&mut harness, at, PointerButton::Secondary, Modifiers::NONE);
    let snapshot = &view(&harness).snapshot;
    assert_eq!(snapshot.objects.len(), 1);
    assert_eq!((snapshot.objects[0].tileset_slot, snapshot.objects[0].object_id), (0, 0));
    assert_eq!(view(&harness).selection, [Item::new(Kind::Object, 0)]);

    // A different pick changes what is stamped, not whether stamping works.
    view_mut(&mut harness).placement.set_object(1, 12);
    assert_eq!(view(&harness).placement.kind, Kind::Object);
    click(&mut harness, at + Vec2::new(20.0, 20.0), PointerButton::Secondary, Modifiers::NONE);
    let snapshot = &view(&harness).snapshot;
    assert_eq!(snapshot.objects.len(), 2);
    assert_eq!((snapshot.objects[1].tileset_slot, snapshot.objects[1].object_id), (1, 12));

    // The kind alone decides what is created, views included.
    view_mut(&mut harness).placement.kind = Kind::View;
    click(&mut harness, at + Vec2::new(40.0, 40.0), PointerButton::Secondary, Modifiers::NONE);
    assert_eq!(view(&harness).snapshot.course.views.len(), 1);
    assert_eq!(view(&harness).snapshot.undo_names.first().map(String::as_str), Some("Add view"));
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(view(&harness).snapshot.course.views.len(), 0);
}

#[test]
fn a_right_drag_stretches_the_object_it_places() {
    let mut harness = level_with(LevelEntityInsertions::default());
    let (from, to) = (view(&harness).to_screen(Pos2::new(36.0, 36.0)), view(&harness).to_screen(Pos2::new(84.0, 52.0)));
    assert!(view(&harness).canvas.contains(from) && view(&harness).canvas.contains(to));
    harness.hover_at(from);
    harness.run();
    button(&harness, from, PointerButton::Secondary, true, Modifiers::NONE);
    harness.run();
    harness.hover_at(to);
    harness.run();
    // Nothing exists until the button comes up, though the canvas already shows it.
    assert!(view(&harness).snapshot.objects.is_empty());
    assert!(view(&harness).placing_rect().is_some());
    button(&harness, to, PointerButton::Secondary, false, Modifiers::NONE);
    harness.run();
    let view = view(&harness);
    assert_eq!(view.snapshot.objects, [object(0, 2, 2, 4, 2)]);
    assert_eq!(view.snapshot.undo_names, ["Add object"]);
    assert_eq!((view.gesture, view.selection.as_slice()), (None, [Item::new(Kind::Object, 0)].as_slice()));
}

#[test]
fn a_custom_placement_carries_its_hash() {
    let mut harness = level_with(LevelEntityInsertions::default());
    view_mut(&mut harness).placement.set_custom_sprite(0xf46a_44b9);
    let at = view(&harness).canvas.center();
    click(&mut harness, at, PointerButton::Secondary, Modifiers::NONE);
    let snapshot = &view(&harness).snapshot;
    assert_eq!(snapshot.course.sprites.len(), 1);
    assert_eq!(snapshot.sprite_hashes, [Some(0xf46a_44b9)]);
    assert_eq!(snapshot.course.sprites[0].id, 326);
}

#[test]
fn an_object_knob_resizes_and_escape_cancels() {
    let mut harness = level_with(LevelEntityInsertions { objects: vec![object(1, 10, 10, 2, 2)], ..Default::default() });
    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    let knob = screen(&harness, Pos2::new(12.0 * 16.0, 12.0 * 16.0));
    assert_eq!(view(&harness).handle_at(knob), Some(Handle::BottomRight));
    drag(&mut harness, knob, knob + Vec2::new(40.0, 40.0), Modifiers::NONE);
    let resized = &view(&harness).snapshot.objects[0];
    assert!(resized.width > 2 && resized.height > 2, "{resized:?}");
    assert_eq!(view(&harness).snapshot.undo_names.first().map(String::as_str), Some("Resize selection"));
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!((view(&harness).snapshot.objects[0].width, view(&harness).snapshot.objects[0].height), (2, 2));

    // Escape mid-drag abandons it: the release changes nothing.
    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    let knob = screen(&harness, Pos2::new(12.0 * 16.0, 12.0 * 16.0));
    harness.hover_at(knob);
    harness.run();
    button(&harness, knob, PointerButton::Primary, true, Modifiers::NONE);
    harness.run();
    harness.hover_at(knob + Vec2::new(40.0, 40.0));
    harness.run();
    assert!(matches!(view(&harness).gesture, Some(Gesture::Resize { .. })));
    harness.key_press(Key::Escape);
    harness.run();
    button(&harness, knob + Vec2::new(40.0, 40.0), PointerButton::Primary, false, Modifiers::NONE);
    harness.run();
    assert_eq!((view(&harness).snapshot.objects[0].width, view(&harness).snapshot.objects[0].height), (2, 2));
    assert!(!view(&harness).snapshot.can_redo || view(&harness).snapshot.undo_names.is_empty());
}

#[test]
fn every_resizable_kind_has_eight_knobs() {
    let mut harness = level_with(LevelEntityInsertions {
        objects: vec![object(1, 10, 10, 4, 4)],
        zones: vec![NsmbLevelZone { x: 320, y: 320, width: 256, height: 192, ..Default::default() }],
        views: vec![view_at(640, 640)],
        sprites: vec![SpriteInsertion { value: NsmbLevelStageObject { id: 7, x: 4, y: 4, ..Default::default() }, hash: None }],
        ..Default::default()
    });
    // Objects, zones and views all resize; sprites and entrances do not.
    for kind in [Kind::Object, Kind::Zone, Kind::View] {
        select(&mut harness, &[Item::new(kind, 0)]);
        let view = view(&harness);
        let rect = view.screen_rect(view.selected_resizable_rect().unwrap_or_else(|| panic!("{kind:?} has no knobs")));
        // All eight answer, each with its own corner or edge.
        for (handle, centre) in Handle::ALL.into_iter().zip(handle_centres(rect)) {
            assert_eq!(view.handle_at(centre), Some(handle), "{kind:?}");
        }
        assert_eq!(view.handle_at(rect.center()), None);
    }
    select(&mut harness, &[Item::new(Kind::Sprite, 0)]);
    assert_eq!(view(&harness).selected_resizable_rect(), None);
    // Only one selected thing has knobs.
    select(&mut harness, &[Item::new(Kind::Zone, 0), Item::new(Kind::View, 0)]);
    assert_eq!(view(&harness).selected_resizable_rect(), None);
}

#[test]
fn the_top_left_knob_moves_a_views_origin_rather_than_its_extent() {
    let mut harness = level_with(LevelEntityInsertions { views: vec![view_at(320, 320)], ..Default::default() });
    select(&mut harness, &[Item::new(Kind::View, 0)]);
    // The bottom-right knob grows the view away from its origin.
    let knob = view(&harness).screen_rect(view(&harness).selected_resizable_rect().unwrap()).right_bottom();
    drag(&mut harness, knob, knob + Vec2::new(48.0, 48.0), Modifiers::NONE);
    let grown = view(&harness).snapshot.course.views[0].clone();
    assert_eq!((grown.x, grown.y), (320, 320));
    assert!(grown.width > 256 && grown.height > 192);

    // The top-left knob moves the origin instead.
    select(&mut harness, &[Item::new(Kind::View, 0)]);
    let knob = view(&harness).screen_rect(view(&harness).selected_resizable_rect().unwrap()).left_top();
    drag(&mut harness, knob, knob + Vec2::new(32.0, 32.0), Modifiers::NONE);
    let moved = &view(&harness).snapshot.course.views[0];
    assert!(moved.x > 320 && moved.y > 320);
    assert!(moved.width < grown.width && moved.height < grown.height);
    // The far edge held still.
    assert_eq!(u32::from(moved.x) + u32::from(moved.width), u32::from(grown.x) + u32::from(grown.width));
}

#[test]
fn selection_ignores_the_create_kind() {
    let mut harness = level_with(LevelEntityInsertions {
        objects: vec![object(1, 1, 1, 1, 1)],
        sprites: vec![SpriteInsertion { value: NsmbLevelStageObject { id: 7, x: 10, y: 10, ..Default::default() }, hash: None }],
        ..Default::default()
    });
    select(&mut harness, &[Item::new(Kind::Object, 0), Item::new(Kind::Sprite, 0)]);
    // Deciding what to place next (the canvas toolbar) is not a reason to drop what is held, and nothing has to be
    // switched to before it can be grabbed.
    for kind in [Kind::Sprite, Kind::Object, Kind::Zone, Kind::View] {
        view_mut(&mut harness).placement.kind = kind;
        harness.run();
        let view = view(&harness);
        assert_eq!(view.selection.len(), 2);
        assert_eq!(view.panel.tab, Tab::Entity(kind), "the properties show what a right-click makes");
        assert_eq!(view.hit_test(Pos2::new(20.0, 20.0)).map(|i| i.kind), Some(Kind::Object));
        assert_eq!(view.hit_test(Pos2::new(160.0, 160.0)).map(|i| i.kind), Some(Kind::Sprite));
    }
    // A kind shortcut takes the properties to that kind's first item, as the Qt editor's does.
    harness.key_press(Key::S);
    harness.run();
    assert_eq!(view(&harness).selection, [Item::new(Kind::Sprite, 0)]);
    harness.key_press(Key::C);
    harness.run();
    assert_eq!((view(&harness).panel.tab, view(&harness).selection.len()), (Tab::Course, 0));
}

#[test]
fn containers_yield_the_click_to_what_they_enclose() {
    let mut harness = level_with(LevelEntityInsertions {
        objects: vec![object(1, 16, 16, 4, 4)],
        zones: vec![NsmbLevelZone { x: 0, y: 0, width: 1024, height: 768, ..Default::default() }],
        views: vec![NsmbLevelView { width: 1024, height: 768, ..Default::default() }],
        ..Default::default()
    });
    // Over the object all three overlap, and the object wins; clear of it neither container takes the click, since
    // each is taken only by its tab.
    assert_eq!(view(&harness).hit_test(Pos2::new(260.0, 260.0)).map(|i| i.kind), Some(Kind::Object));
    assert_eq!(view(&harness).hit_test(Pos2::new(700.0, 600.0)), None);
    // A view's tab is at its top-left corner, over the zone there.
    let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 768.0));
    let tab = view(&harness).tab(Kind::View, 0, area).unwrap();
    assert_eq!(tab.min, screen(&harness, Pos2::ZERO));
    click(&mut harness, tab.center(), PointerButton::Primary, Modifiers::NONE);
    assert_eq!(view(&harness).selection, [Item::new(Kind::View, 0)]);
    // A zone's is at the same corner, so it slides over to clear the view's.
    let zone_tab = view(&harness).tab(Kind::Zone, 0, area).unwrap();
    assert_eq!(zone_tab.left_top(), tab.right_top());
    click(&mut harness, zone_tab.center(), PointerButton::Primary, Modifiers::NONE);
    assert_eq!(view(&harness).selection, [Item::new(Kind::Zone, 0)]);
    // Scrolled away from those corners, the tabs keep to the canvas's edges for as long as the container is on it.
    view_mut(&mut harness).selection.clear();
    view_mut(&mut harness).pan = Vec2::new(300.0, 200.0);
    harness.run();
    let tab = view(&harness).tab(Kind::View, 0, area).unwrap();
    assert_eq!(tab.min, view(&harness).canvas.min);
    click(&mut harness, tab.center(), PointerButton::Primary, Modifiers::NONE);
    assert_eq!(view(&harness).selection, [Item::new(Kind::View, 0)]);
    let zone_tab = view(&harness).tab(Kind::Zone, 0, area).unwrap();
    assert_eq!(zone_tab.min.y, view(&harness).canvas.min.y);
    click(&mut harness, zone_tab.center(), PointerButton::Primary, Modifiers::NONE);
    assert_eq!(view(&harness).selection, [Item::new(Kind::Zone, 0)]);
    view_mut(&mut harness).pan = Vec2::new(2000.0, 200.0);
    assert_eq!(view(&harness).tab(Kind::View, 0, area), None, "nothing to hold a tab once the view is off the canvas");
    assert_eq!(view(&harness).tab(Kind::Zone, 0, area), None);
}

#[test]
fn shift_click_adds_and_removes_and_a_marquee_selects_what_it_touches() {
    let mut harness = level_with(LevelEntityInsertions {
        objects: vec![object(1, 4, 4, 1, 1), object(1, 8, 4, 1, 1), object(1, 30, 30, 1, 1)],
        ..Default::default()
    });
    let centre = |harness: &Harness<'_, BigStarApp>, x: f32, y: f32| screen(harness, Pos2::new(x * 16.0 + 8.0, y * 16.0 + 8.0));
    let first = centre(&harness, 4.0, 4.0);
    click(&mut harness, first, PointerButton::Primary, Modifiers::NONE);
    let second = centre(&harness, 8.0, 4.0);
    click(&mut harness, second, PointerButton::Primary, Modifiers::SHIFT);
    assert_eq!(view(&harness).selection, [Item::new(Kind::Object, 0), Item::new(Kind::Object, 1)]);
    click(&mut harness, first, PointerButton::Primary, Modifiers::SHIFT);
    assert_eq!(view(&harness).selection, [Item::new(Kind::Object, 1)]);
    // A click on nothing clears, and a drag from nothing is a rubber band.
    let empty = screen(&harness, Pos2::new(2.0 * 16.0, 2.0 * 16.0));
    let across = screen(&harness, Pos2::new(10.0 * 16.0, 6.0 * 16.0));
    drag(&mut harness, empty, across, Modifiers::NONE);
    assert_eq!(view(&harness).selection, [Item::new(Kind::Object, 0), Item::new(Kind::Object, 1)]);
    assert_eq!(view(&harness).gesture, None);
}

#[test]
fn a_sprite_missing_its_bank_says_so_and_a_button_loads_it() {
    let mut harness = level_with(LevelEntityInsertions {
        sprites: vec![SpriteInsertion { value: NsmbLevelStageObject { id: 20, x: 6, y: 6, ..Default::default() }, hash: None }],
        ..Default::default()
    });
    let mut catalog = (*view(&harness).art.actors.catalog).clone();
    catalog.sprite_banks = vec![[0, 0]; 30];
    catalog.sprite_banks[20] = [2, 5];
    view_mut(&mut harness).art.actors = crate::level_view::ActorIndex::new(std::sync::Arc::new(catalog));
    select(&mut harness, &[Item::new(Kind::Sprite, 0)]);
    assert_eq!(view(&harness).missing_bank(0), Some((2, 5)));
    harness.get_by_label("Load bank 5 in slot 2").click();
    harness.run();
    assert_eq!(view(&harness).snapshot.course.object_banks[2], 5);
    assert_eq!(view(&harness).missing_bank(0), None);
    assert!(harness.query_by_label("Load bank 5 in slot 2").is_none(), "nothing left to warn about");
}

#[test]
fn ctrl_a_selects_everything_and_a_alone_still_pans() {
    let mut harness = level_with(LevelEntityInsertions {
        objects: vec![object(1, 2, 3, 1, 1), object(2, 30, 30, 1, 1)],
        entrances: vec![NsmbLevelEntrance { x: 32, y: 48, ..Default::default() }],
        ..Default::default()
    });
    let pan = view(&harness).pan;
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.run();
    let selection = view(&harness).selection.clone();
    for item in [Item::new(Kind::Object, 0), Item::new(Kind::Object, 1), Item::new(Kind::Entrance, 0)] {
        assert!(selection.contains(&item), "{item:?} is selected");
    }
    assert_eq!(selection.len(), view(&harness).entity_rects().len());
    assert_eq!(view(&harness).pan, pan, "Ctrl+A does not scroll the way A does");
    // Everything selected moves together, as one step.
    harness.key_press(Key::ArrowRight);
    harness.run();
    assert_eq!((view(&harness).snapshot.objects[0].x, view(&harness).snapshot.objects[1].x), (3, 31));
}

#[test]
fn ctrl_drag_clones_and_ctrl_d_and_page_keys_are_one_step_each() {
    let mut harness = level_with(LevelEntityInsertions {
        objects: vec![object(1, 2, 3, 1, 1), object(2, 5, 6, 1, 1)],
        sprites: vec![SpriteInsertion {
            value: NsmbLevelStageObject { id: 326, x: 7, y: 8, settings: 9, ..Default::default() },
            hash: Some(0x1234_5678),
        }],
        ..Default::default()
    });
    // Ctrl+D copies the selection one tile along, as pasting it would.
    select(&mut harness, &[Item::new(Kind::Object, 0), Item::new(Kind::Sprite, 0)]);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::D);
    harness.run();
    let snapshot = view(&harness).snapshot.clone();
    assert_eq!((snapshot.objects.len(), snapshot.course.sprites.len()), (3, 2));
    assert_eq!((snapshot.objects[2].x, snapshot.objects[2].y), (3, 4));
    assert_eq!(snapshot.sprite_hashes[1], Some(0x1234_5678));
    assert_eq!(snapshot.undo_names[0], "Paste selection");
    assert_eq!(view(&harness).selection, [Item::new(Kind::Object, 2), Item::new(Kind::Sprite, 1)]);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(view(&harness).snapshot.objects.len(), 2);

    // Ctrl-drag drags a copy and leaves the original where it was.
    let grab = screen(&harness, Pos2::new(2.0 * 16.0 + 8.0, 3.0 * 16.0 + 8.0));
    let zoom = view(&harness).zoom;
    drag(&mut harness, grab, grab + Vec2::new(64.0 * zoom, 0.0), Modifiers::COMMAND);
    let snapshot = &view(&harness).snapshot;
    assert_eq!(snapshot.objects.len(), 3);
    assert_eq!((snapshot.objects[0].x, snapshot.objects[0].y), (2, 3));
    assert_eq!((snapshot.objects[2].x, snapshot.objects[2].y), (7, 4), "the copy, one tile along, then dragged four");
    assert_eq!(snapshot.undo_names[..2], ["Move selection", "Paste selection"]);

    // PageUp brings the one selected thing forward in draw order, and the selection follows it.
    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    harness.key_press(Key::PageUp);
    harness.run();
    assert_eq!(view(&harness).snapshot.objects[1].object_id, 1);
    assert_eq!(view(&harness).selection, [Item::new(Kind::Object, 1)]);
    assert_eq!(view(&harness).snapshot.undo_names[0], "Bring forward");
    harness.key_press(Key::PageDown);
    harness.run();
    assert_eq!(view(&harness).selection, [Item::new(Kind::Object, 0)]);
}

#[test]
fn arrows_nudge_by_the_snap_and_delete_removes() {
    let mut harness = level_with(LevelEntityInsertions {
        objects: vec![object(1, 2, 3, 1, 1)],
        entrances: vec![NsmbLevelEntrance { x: 32, y: 48, ..Default::default() }],
        ..Default::default()
    });
    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    harness.key_press(Key::ArrowRight);
    harness.run();
    assert_eq!(view(&harness).snapshot.objects[0].x, 3, "objects step by a tile");
    select(&mut harness, &[Item::new(Kind::Entrance, 0)]);
    harness.get_by_label("8 px").click();
    harness.run();
    harness.key_press(Key::ArrowDown);
    harness.run();
    assert_eq!(view(&harness).snapshot.course.entrances[0].y, 56, "everything else by the snap size");
    harness.key_press(Key::Delete);
    harness.run();
    assert!(view(&harness).snapshot.course.entrances.is_empty());
    assert!(view(&harness).selection.is_empty());
    assert_eq!(view(&harness).snapshot.undo_names[0], "Delete selection");
}

#[test]
fn panning_by_middle_button_space_alt_and_wasd() {
    let mut harness = level_with(LevelEntityInsertions { objects: vec![object(1, 2, 3, 1, 1)], ..Default::default() });
    let at = view(&harness).canvas.center();
    let pan = |harness: &Harness<'_, BigStarApp>| view(harness).pan;
    let zoom = view(&harness).zoom;

    let before = pan(&harness);
    harness.hover_at(at);
    harness.run();
    button(&harness, at, PointerButton::Middle, true, Modifiers::NONE);
    harness.run();
    harness.hover_at(at + Vec2::new(30.0, 0.0));
    harness.run();
    button(&harness, at + Vec2::new(30.0, 0.0), PointerButton::Middle, false, Modifiers::NONE);
    harness.run();
    assert!((pan(&harness).x - (before.x - 30.0 / zoom)).abs() < 0.01, "the level follows the pointer");

    // Alt pans even over an entity.
    let object = screen(&harness, Pos2::new(40.0, 56.0));
    let before = pan(&harness);
    drag(&mut harness, object, object + Vec2::new(0.0, 20.0), Modifiers::ALT);
    assert!((pan(&harness).y - (before.y - 20.0 / zoom)).abs() < 0.01);
    assert_eq!(view(&harness).snapshot.objects[0].y, 3, "nothing moved");

    // Space held pans too.
    let before = pan(&harness);
    harness.key_down(Key::Space);
    harness.run();
    drag(&mut harness, object, object + Vec2::new(-10.0, 0.0), Modifiers::NONE);
    harness.key_up(Key::Space);
    harness.run();
    assert!((pan(&harness).x - (before.x + 10.0 / zoom)).abs() < 0.01);

    // W, A and D scroll 32 points; S chooses sprites.
    let before = pan(&harness);
    harness.key_press(Key::A);
    harness.key_press(Key::W);
    harness.key_press(Key::S);
    harness.run();
    assert!((pan(&harness) - (before - Vec2::new(32.0, 32.0) / zoom)).length() < 0.01);
    assert_eq!(view(&harness).placement.kind, Kind::Sprite);
}

#[test]
fn zoom_presets_pin_the_zoom_and_fit_unpins_it() {
    let mut harness = level_with(LevelEntityInsertions { objects: vec![object(1, 2, 3, 1, 1)], ..Default::default() });
    let fitted = view(&harness).zoom;
    assert!(!view(&harness).zoom_pinned);
    harness.get_by_label("200%").click();
    harness.run();
    assert_eq!((view(&harness).zoom, view(&harness).zoom_pinned), (2.0, true));
    // The wheel zooms about the pointer: what is under it stays put.
    let at = view(&harness).canvas.center() + Vec2::new(40.0, 10.0);
    let under = view(&harness).to_world(at);
    harness.hover_at(at);
    harness.run();
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, 1.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
    });
    harness.run();
    assert!(view(&harness).zoom > 2.0);
    assert!((view(&harness).to_world(at) - under).length() < 0.01);
    harness.get_by_label("Fit").click();
    harness.run();
    assert_eq!((view(&harness).zoom, view(&harness).zoom_pinned), (fitted, false));
}

#[test]
fn unsigned_entities_snap_back_and_hold_the_same_bound() {
    let mut harness = level_with(LevelEntityInsertions {
        entrances: vec![NsmbLevelEntrance { x: 32, y: 48, ..Default::default() }],
        zones: vec![NsmbLevelZone { x: 64, y: 80, width: 256, height: 192, ..Default::default() }],
        views: vec![NsmbLevelView { x: 96, y: 112, width: 256, height: 192, ..Default::default() }],
        ..Default::default()
    });
    for kind in [Kind::Entrance, Kind::Zone, Kind::View] {
        select(&mut harness, &[Item::new(kind, 0)]);
        assert_eq!(view(&harness).move_edit(Vec2::new(-1024.0, -1024.0)), None, "{kind:?}");
    }
    // A near edge dragged past the origin moves nothing and keeps the size; one that stays in bounds lands.
    select(&mut harness, &[Item::new(Kind::Zone, 0)]);
    assert_eq!(view(&harness).resize_edit(Handle::TopLeft.edges(Vec2::new(-1024.0, -1024.0))), None);
    let edit = view(&harness).resize_edit(Handle::TopLeft.edges(Vec2::new(-64.0, -80.0))).unwrap();
    harness.state_mut().session_mut().unwrap().edit(edit);
    harness.run();
    let zone = &view(&harness).snapshot.course.zones[0];
    assert_eq!((zone.x, zone.y, zone.width, zone.height), (0, 0, 320, 272));
}

#[test]
fn a_signed_path_node_moves_past_the_origin() {
    let mut harness = level_with(LevelEntityInsertions {
        paths: vec![NsmbLevelPath { nodes: vec![NsmbLevelPathNode { x: -20, y: -30, ..Default::default() }], ..Default::default() }],
        ..Default::default()
    });
    select(&mut harness, &[Item::node(Kind::Path, 0, 0)]);
    let edit = view(&harness).move_edit(Vec2::new(-8.0, -8.0)).unwrap();
    harness.state_mut().session_mut().unwrap().edit(edit);
    harness.run();
    let node = &view(&harness).snapshot.course.paths[0].nodes[0];
    assert_eq!((node.x, node.y), (-28, -38));
}

// --- what the canvas draws -----------------------------------------------------------------------------------------

fn rendered(harness: &mut Harness<'_, BigStarApp>) -> image::RgbaImage {
    harness.run();
    harness.render().expect("render")
}

fn pixel(image: &image::RgbaImage, at: Pos2) -> [u8; 4] {
    image.get_pixel(at.x.round() as u32, at.y.round() as u32).0
}

fn lightness([r, g, b, _]: [u8; 4]) -> u32 {
    (u32::from(r.max(g).max(b)) + u32::from(r.min(g).min(b))) / 2
}

/// The middle lightness of the 5×5 pixels around `at`: the surface's own, whether or not a fine grid line runs through
/// the very pixel.
fn surface_lightness(image: &image::RgbaImage, at: Pos2) -> u32 {
    let mut around: Vec<u32> =
        (-2..=2).flat_map(|dy| (-2..=2).map(move |dx| at + Vec2::new(dx as f32, dy as f32))).map(|p| lightness(pixel(image, p))).collect();
    around.sort_unstable();
    around[around.len() / 2]
}

fn drawn(connection: DemoConnection, size: Vec2) -> Harness<'static, BigStarApp> {
    let app = BigStarApp::with_connection(Box::new(MemoryServices::default()), Box::new(connection));
    let mut harness = Harness::builder().with_size(size).with_max_steps(16).wgpu().build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run();
    harness
}

#[test]
fn the_canvas_follows_the_theme() {
    let mut harness = drawn(DemoConnection::with_level(LevelEntityInsertions::default()).without_background(), Vec2::new(1200.0, 500.0));
    let inside = view(&harness).canvas.min + Vec2::new(30.0, 30.0);
    harness.state_mut().set_dark(false);
    let light = rendered(&mut harness);
    harness.state_mut().set_dark(true);
    let dark = rendered(&mut harness);
    // The map surface follows the theme, and so does the minimap's; neither may stay light on a dark one. The fine grid
    // makes the surface a wash a few units off its flat colour, which the thresholds leave room for.
    let minimap = view(&harness).canvas.max - Vec2::new(100.0, 25.0);
    for at in [inside, minimap] {
        assert!(surface_lightness(&light, at) > 180, "{:?}", pixel(&light, at));
        assert!(surface_lightness(&dark, at) < 80, "{:?}", pixel(&dark, at));
    }
}

#[test]
fn the_out_of_bounds_quadrant_is_tinted() {
    let items = LevelEntityInsertions { objects: vec![object(1, 4, 4, 4, 4)], ..Default::default() };
    let mut harness = drawn(DemoConnection::with_level(items).without_background(), Vec2::new(1200.0, 500.0));
    harness.state_mut().set_dark(false);
    let image = rendered(&mut harness);
    // Either side of the origin, away from grid lines and the object, so only the tint separates them.
    let outside = pixel(&image, screen(&harness, Pos2::new(-40.0, -40.0)));
    let inside = pixel(&image, screen(&harness, Pos2::new(40.0, 150.0)));
    assert!(outside[1] < inside[1], "{outside:?} {inside:?}");
    assert!(i32::from(outside[0]) - i32::from(outside[1]) > i32::from(inside[0]) - i32::from(inside[1]));
}

#[test]
fn an_object_in_front_culls_the_one_behind() {
    // A level is one array of blocks, not a stack of objects: a cell keeps whichever object wrote it last, and the
    // eraser every tileset has clears what it is laid over.
    let blank = RgbaImage { width: 16, height: 16, pixels: vec![0; 16 * 16 * 4] };
    let red = RgbaImage { width: 16, height: 16, pixels: [230, 0, 0, 255].repeat(16 * 16) };
    let mut blocks = vec![blank; 7];
    blocks.push(red);
    let layout = |tile| ObjectLayout { rows: vec![vec![ObjectLayoutTile::new(tile, 0)]], ..Default::default() };
    let tileset = DemoTileset { blocks, objects: vec![layout(7), layout(OBJECT_LAYOUT_EMPTY_TILE)], behaviors: Vec::new() };
    let items = LevelEntityInsertions { objects: vec![object(0, 4, 4, 4, 4), object(1, 5, 5, 2, 2)], ..Default::default() };
    let connection = DemoConnection::with_level(items).without_background().with_tileset(0, Some(tileset));
    let mut harness = drawn(connection, Vec2::new(1300.0, 600.0));
    harness.state_mut().set_dark(false);
    view_mut(&mut harness).zoom = 1.0;
    view_mut(&mut harness).zoom_pinned = true;
    view_mut(&mut harness).pan = Vec2::ZERO;
    view_mut(&mut harness).options.show_grid = false;
    let image = rendered(&mut harness);
    let behind = pixel(&image, screen(&harness, Pos2::new(4.0 * 16.0 + 8.0, 4.0 * 16.0 + 8.0)));
    let erased = pixel(&image, screen(&harness, Pos2::new(5.0 * 16.0 + 8.0, 5.0 * 16.0 + 8.0)));
    assert!(i32::from(behind[0]) > i32::from(behind[1]) + 60, "{behind:?}");
    assert!(i32::from(erased[0]) < i32::from(erased[1]) + 30, "{erased:?}");
}

#[test]
fn actors_draw_their_own_art_and_the_rest_are_numbered_markers() {
    let items = LevelEntityInsertions {
        sprites: vec![
            SpriteInsertion { value: NsmbLevelStageObject { id: 21, x: 4, y: 4, ..Default::default() }, hash: None },
            SpriteInsertion { value: NsmbLevelStageObject { id: 55, x: 8, y: 4, ..Default::default() }, hash: None },
        ],
        ..Default::default()
    };
    let mut harness = drawn(DemoConnection::with_level(items).without_background(), Vec2::new(1300.0, 600.0));
    harness.state_mut().set_dark(false);
    view_mut(&mut harness).zoom = 2.0;
    view_mut(&mut harness).zoom_pinned = true;
    view_mut(&mut harness).pan = Vec2::ZERO;
    view_mut(&mut harness).options.show_grid = false;
    let image = rendered(&mut harness);
    // The walker's body is brown; the actor with no renderer is a grey box.
    let body = pixel(&image, screen(&harness, Pos2::new(4.0 * 16.0 + 4.0, 4.0 * 16.0 + 11.0)));
    assert!(i32::from(body[0]) > i32::from(body[2]) + 60, "{body:?}");
    let marker = pixel(&image, screen(&harness, Pos2::new(8.0 * 16.0 + 2.0, 4.0 * 16.0 + 2.0)));
    assert!(i32::from(marker[0]).abs_diff(i32::from(marker[2])) < 20 && marker[0] < 200, "{marker:?}");
}

#[test]
fn a_trackpad_pans_with_two_fingers_and_zooms_with_command() {
    let mut harness = level_with(LevelEntityInsertions { objects: vec![object(1, 2, 3, 1, 1)], ..Default::default() });
    let at = view(&harness).canvas.center();
    let (pan, zoom) = (view(&harness).pan, view(&harness).zoom);
    let scroll = |harness: &Harness<'_, BigStarApp>, delta: Vec2, modifiers: Modifiers| {
        harness.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers, phase: egui::TouchPhase::Move });
    };
    harness.hover_at(at);
    harness.run();
    // The level follows the fingers, both ways, and the zoom stays where it was.
    scroll(&harness, Vec2::new(30.0, -20.0), Modifiers::NONE);
    harness.run();
    assert!((view(&harness).pan - (pan - Vec2::new(30.0, -20.0) / zoom)).length() < 0.01);
    assert_eq!((view(&harness).zoom, view(&harness).zoom_pinned), (zoom, false));
    // With Cmd (Ctrl elsewhere) held it zooms about the pointer instead.
    let under = view(&harness).to_world(at);
    scroll(&harness, Vec2::new(0.0, 50.0), Modifiers::COMMAND);
    harness.run();
    assert!(view(&harness).zoom > zoom);
    assert!((view(&harness).to_world(at) - under).length() < 0.01);
}

// --- the side panels -----------------------------------------------------------------------------------------------

/// The demo level's walker (sprite 0), selected.
fn walker_selected() -> Harness<'static, BigStarApp> {
    // Tall enough that the actor's fields sit under the list without scrolling.
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 900.0));
    select(&mut harness, &[Item::new(Kind::Sprite, 0)]);
    harness.run();
    harness
}

#[test]
fn a_selected_actor_shows_its_name_and_its_own_fields() {
    let mut harness = walker_selected();
    assert_eq!(view(&harness).panel.tab, Tab::Entity(Kind::Sprite));
    harness.get_by_label("Walker");
    harness.get_by_label("Enemies · actor type 21");
    // A field that is on or off is a checkbox; clicking it writes only its bit.
    harness.get_by_label("Winged").click();
    harness.run();
    let snapshot = &view(&harness).snapshot;
    assert_eq!(snapshot.course.sprites[0].settings, 1 << 8);
    assert_eq!(snapshot.undo_names[0], "Edit sprite");
}

#[test]
fn the_panel_lists_every_item_of_its_kind_and_a_line_selects_it() {
    let node = |x| NsmbLevelPathNode { x, y: 64, ..Default::default() };
    let path = |id, nodes| NsmbLevelPath { id, nodes, unknown: 0 };
    let mut harness =
        level_with(LevelEntityInsertions { paths: vec![path(7, vec![node(32)]), path(3, vec![node(96), node(128)])], ..Default::default() });
    let first = view(&harness).snapshot.course.paths.len() - 2;
    harness.get_by_label("Paths").click();
    harness.run();
    // Picking a path selects all of it and opens it onto its nodes.
    harness.get_by_label("Path 3 · 2 nodes").click();
    harness.run();
    assert_eq!(view(&harness).selection, [Item::new(Kind::Path, first + 1)]);
    harness.get_by_label("Node 1 (128, 64)").click();
    harness.run();
    assert_eq!(view(&harness).selection, [Item::node(Kind::Path, first + 1, 1)]);
    // A selection made on the canvas lights its line the same way.
    select(&mut harness, &[Item::node(Kind::Path, first, 0)]);
    harness.get_by_label("Node 0 (32, 64)");
    assert!(harness.query_by_label("Node 1 (128, 64)").is_none());
}

#[test]
fn a_number_is_a_spin_box_whose_arrows_step_it_by_one_edit() {
    let mut harness = walker_selected();
    // The position's line comes first with arrows, and is laid out from the right: Y's arrows come before X's.
    let x = view(&harness).snapshot.course.sprites[0].x;
    harness.get_all_by_label("Increase").nth(1).unwrap().click();
    harness.run();
    assert_eq!(view(&harness).snapshot.course.sprites[0].x, x + 1);
    harness.get_all_by_label("Decrease").nth(1).unwrap().click();
    harness.run();
    let snapshot = &view(&harness).snapshot;
    assert_eq!((snapshot.course.sprites[0].x, snapshot.undo_names.len()), (x, 2));
}

#[test]
fn the_properties_panel_holds_its_width_over_an_actors_fields() {
    let mut harness = walker_selected();
    let edge = |harness: &Harness<'_, BigStarApp>| harness.get_by_label("Level Data").rect().left();
    let before = edge(&harness);
    harness.run_steps(8);
    assert_eq!(edge(&harness), before);
}

#[test]
fn the_panels_stay_put_when_another_document_comes_to_the_front() {
    let mut harness = level_with(LevelEntityInsertions::default());
    let edge = |harness: &Harness<'_, BigStarApp>| harness.get_by_label("Level Data").rect().left();
    let (before, canvas) = (edge(&harness), view(&harness).canvas);
    let level = harness.state().session().unwrap().active.unwrap();
    // The Preview tab in front: no level is active, and the panel says so rather than leaving.
    harness.state_mut().workspace.show_preview_tab();
    harness.run();
    assert_eq!(harness.state().session().unwrap().active, None);
    assert_eq!(edge(&harness), before);
    harness.get_by_label("Bring a level to the front to see and change its properties.");
    // And back: the level is where it was.
    harness.state_mut().workspace.show_document(level);
    harness.run();
    assert_eq!(edge(&harness), before);
    assert_eq!(view(&harness).canvas, canvas);
}

#[test]
fn a_long_notice_keeps_the_status_bar_one_line_and_dismiss_in_reach() {
    let mut harness = level_with(LevelEntityInsertions::default());
    let canvas = view(&harness).canvas;
    let width = harness.ctx.content_rect().width();
    let long = format!("{}\nand a second line", "A build step failed badly. ".repeat(20));
    harness.state_mut().session_mut().unwrap().report(long);
    harness.run();
    assert_eq!(view(&harness).canvas, canvas, "the bar keeps its height");
    let dismiss = harness.get_by_label("Dismiss").rect();
    assert!(dismiss.right() <= width, "{dismiss:?} is past the window's edge, {width}");
    harness.get_by_label("Dismiss").click();
    harness.run();
    assert!(harness.state().session().unwrap().notice.is_none());
}

#[test]
fn the_history_menus_take_several_steps_at_once() {
    let mut harness = walker_selected();
    for x in [1, 2, 3] {
        let edit = view(&harness).move_edit(Vec2::new(16.0 * x as f32, 0.0)).unwrap();
        harness.state_mut().session_mut().unwrap().edit(edit);
        harness.run();
    }
    let x = view(&harness).snapshot.course.sprites[0].x;
    assert_eq!(view(&harness).snapshot.undo_names.len(), 3);
    harness.get_by_label("Undo").click_secondary();
    harness.run();
    // The third entry is the oldest step: picking it undoes all three.
    harness.get_all_by_label("Move selection").nth(2).unwrap().click();
    harness.run();
    let view = view(&harness);
    assert_eq!((view.snapshot.course.sprites[0].x, view.snapshot.redo_names.len()), (x - 6, 3));
}

#[test]
fn copy_and_paste_go_through_the_system_clipboard() {
    let mut harness = walker_selected();
    harness.event(egui::Event::Copy);
    // The copy is in the output of the frame that handled it.
    harness.step();
    let copied = harness
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("copied");
    assert!(copied.starts_with("BigStar-Entities/1\n"));
    let sprites = view(&harness).snapshot.course.sprites.len();
    harness.event(egui::Event::Paste(copied));
    harness.run();
    let view_now = view(&harness);
    assert_eq!(view_now.snapshot.course.sprites.len(), sprites + 1);
    assert_eq!(view_now.snapshot.undo_names[0], "Paste selection");
    assert_eq!(view_now.selection, [Item::new(Kind::Sprite, sprites)], "what was pasted is selected");
    // Something else on the clipboard is reported, not pasted.
    harness.event(egui::Event::Paste("hello".to_owned()));
    harness.run();
    let session = harness.state().session().unwrap();
    assert_eq!(session.notice.as_ref().map(|n| n.text.as_str()), Some("The clipboard holds nothing copied from a Big Star level"));
    // Cut is a copy and a delete.
    select(&mut harness, &[Item::new(Kind::Sprite, 0)]);
    harness.event(egui::Event::Cut);
    harness.run();
    assert_eq!(view(&harness).snapshot.course.sprites.len(), sprites);
}

#[test]
fn level_data_flags_are_set_from_the_tab() {
    let mut harness = walker_selected();
    harness.get_by_label("Level Data").click();
    harness.run();
    harness.get_by_label("demo.lowGravity");
    let toggle = harness.query_all(egui_kittest::kittest::by().role(egui::accesskit::Role::CheckBox)).next().unwrap();
    toggle.click();
    harness.run();
    let snapshot = &view(&harness).snapshot;
    assert_eq!(snapshot.glue.flags, [bigstar_formats::fnv1a_32("demo.lowGravity")]);
    assert_eq!(snapshot.undo_names[0], "Edit level data");
}

#[test]
fn a_selection_points_the_placement_at_it_behind_the_level_data_tab() {
    let mut harness = walker_selected();
    harness.get_by_label("Level Data").click();
    harness.run();
    select(&mut harness, &[Item::new(Kind::Sprite, 1)]);
    let placement = &view(&harness).placement;
    assert_eq!((placement.kind, placement.sprite_type), (Kind::Sprite, 55));
    select(&mut harness, &[Item::new(Kind::Entrance, 0)]);
    assert_eq!(view(&harness).placement.kind, Kind::Entrance);
}

#[test]
fn the_picker_chooses_what_a_right_click_places() {
    let mut harness = walker_selected();
    harness.get_by_label("Palette").click();
    harness.run();
    harness.get_by_label("Object 0:2").click();
    harness.run();
    let placement = &view(&harness).placement;
    assert_eq!((placement.kind, placement.object_slot, placement.object_id), (Kind::Object, 0, 2));
    // The properties follow what a right-click makes.
    assert_eq!(view(&harness).panel.tab, Tab::Entity(Kind::Object));
    harness.get_by_label("Object 0:5 - eraser");

    // The picker's tabs come first; the properties have tabs of the same names.
    harness.get_all_by_label("Sprites").next().unwrap().click();
    harness.run();
    harness.get_by_label("Enemies (2)").click();
    harness.run();
    harness.get_by_label("Walker (21)").click();
    harness.run();
    let placement = &view(&harness).placement;
    assert_eq!((placement.kind, placement.sprite_type, placement.sprite_hash), (Kind::Sprite, 21, None));
    // The open category asked the host for its actors' stills.
    assert!(view(&harness).art.draws.keys().any(|k| k.sprite_type == 21 && k.x == 0 && k.y == 0));

    harness.get_by_label("Custom actors").click();
    harness.run();
    harness.get_by_label("Signpost  [object 400]").click();
    harness.run();
    assert_eq!(view(&harness).placement.sprite_hash, Some(crate::demo::SIGNPOST));

    // The filter narrows every page.
    harness.get_all_by_label("Objects").next().unwrap().click();
    harness.run();
    // The picker's filter is the first text field in the window.
    harness.query_all(egui_kittest::kittest::by().role(egui::accesskit::Role::TextInput)).next().unwrap().focus();
    harness.run();
    harness.query_all(egui_kittest::kittest::by().role(egui::accesskit::Role::TextInput)).next().unwrap().type_text("eraser");
    harness.run();
    assert_eq!(harness.state().picker.search, "eraser");
    assert_eq!(harness.query_all_by_label_contains("Object 0:").count(), 1);
}

// --- the workspace and the level tools ------------------------------------------------------------------------------

fn open_document(harness: &mut Harness<'_, BigStarApp>, area: &str) -> bigstar_protocol::LevelId {
    harness.state_mut().session_mut().unwrap().open_level(area);
    harness.run();
    harness.state().session().unwrap().active.expect("the opened document is active")
}

#[test]
fn each_level_is_a_document_and_the_focused_one_is_active() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    let first = harness.state().session().unwrap().active.unwrap();
    let second = open_document(&mut harness, "A01_2");
    assert_ne!(first, second);
    assert_eq!(harness.state().workspace.documents().len(), 2);
    // The properties and the top bar follow the tab in front.
    harness.get_by_label("1-1 Area 2 · 2 objects · 1 sprites · 1 entrances · revision 1");
    // Bringing the first tab forward makes it the active document.
    harness.state_mut().workspace.show_document(first);
    harness.run();
    assert_eq!(harness.state().session().unwrap().active, Some(first));
    // An edit goes to the document it was made in.
    let mut moved = view(&harness).clone();
    moved.selection = vec![Item::new(Kind::Object, 0)];
    harness.state_mut().session_mut().unwrap().edit(moved.move_edit(Vec2::new(16.0, 0.0)).unwrap());
    harness.run();
    let session = harness.state().session().unwrap();
    assert!(session.levels[&first].snapshot.dirty && !session.levels[&second].snapshot.dirty);
}

fn objects(count: usize) -> LevelEntityInsertions {
    LevelEntityInsertions { objects: vec![object(1, 0, 0, 1, 1); count], ..Default::default() }
}

#[test]
fn an_area_over_the_stock_object_limit_warns_until_it_fits_again() {
    const ONE_OVER: &str = "1 object over the stock limit";
    let warned = |harness: &Harness<'_, BigStarApp>| harness.query_by_label_contains("over the stock limit").is_some();
    let mut harness = level_with(objects(1638));
    assert!(!warned(&harness), "a full buffer still fits");

    // Paste one more, then take it back every way there is.
    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    harness.event(egui::Event::Copy);
    harness.step();
    let copied = harness
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("copied");
    harness.event(egui::Event::Paste(copied));
    harness.run();
    harness.get_by_label(ONE_OVER);
    harness.get_by_label("Undo").click();
    harness.run();
    assert!(!warned(&harness), "undone");
    harness.get_by_label("Redo").click();
    harness.run();
    harness.get_by_label(ONE_OVER);

    // Only the area in front counts.
    let first = harness.state().session().unwrap().active.unwrap();
    open_document(&mut harness, "A01_2");
    assert!(!warned(&harness), "the other area fits");
    harness.state_mut().workspace.show_document(first);
    harness.run();
    harness.get_by_label(ONE_OVER);

    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    harness.key_press(Key::Delete);
    harness.run();
    assert_eq!(view(&harness).snapshot.objects.len(), 1638);
    assert!(!warned(&harness), "deleted");
}

#[test]
fn areas_that_each_fit_the_stock_object_limit_do_not_add_up() {
    let mut harness = level_with(objects(1000));
    open_document(&mut harness, "A01_2");
    let edit = LevelEdit::Add { items: objects(998), name: "Add objects".to_owned() };
    harness.state_mut().session_mut().unwrap().edit(edit);
    harness.run();
    assert_eq!(view(&harness).snapshot.objects.len(), 1000);
    assert!(harness.query_by_label_contains("over the stock limit").is_none());
}

#[test]
fn the_object_warning_shares_a_narrow_toolbar_with_the_glue_error() {
    // The smallest the desktop window goes, where only the sign fits, and one with room for some of the words.
    for width in [640.0, 800.0] {
        let mut harness = canvas_on(DemoConnection::with_level(objects(1810)), Vec2::new(width, 400.0));
        view_mut(&mut harness).snapshot.glue_error = Some("the custom actor data ends too early".to_owned());
        harness.run();
        let summary = harness.get_by_label_contains("1810 objects").rect();
        let warning = harness.get_by_label("172 objects over the stock limit").rect();
        let glue = harness.get_by_label_contains("Custom actor data unreadable").rect();
        assert!(summary.right() <= warning.left() && warning.right() <= glue.left(), "{summary:?} {warning:?} {glue:?}");
        assert!(glue.right() <= width, "{glue:?} is past the window's edge, {width}");
        harness.hover_at(warning.center());
        harness.run();
        harness.get_by_label_contains("the area has 1,810 objects; that's 172 over the vanilla game's 1,638 object limit.");
    }
}

#[test]
fn closing_a_document_with_unsaved_edits_asks_first() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    let level = harness.state().session().unwrap().active.unwrap();
    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    harness.key_press(Key::Delete);
    harness.run();
    {
        let app = harness.state_mut();
        let (workspace, session) = (&mut app.workspace, app.session.as_mut().unwrap());
        workspace.close_document(session, level);
    }
    harness.run();
    harness.get_by_label("This level has changes that were not saved. Closing it loses them.");
    harness.get_by_label("Stay").click();
    harness.run();
    assert!(harness.state().workspace.is_document(level), "staying keeps it");
    {
        let app = harness.state_mut();
        let (workspace, session) = (&mut app.workspace, app.session.as_mut().unwrap());
        workspace.close_document(session, level);
    }
    harness.run();
    harness.get_by_label("Close without saving").click();
    harness.run();
    assert!(!harness.state().workspace.is_document(level));
    assert!(!harness.state().session().unwrap().levels.contains_key(&level), "the host session is closed");
}

#[test]
fn closing_a_document_without_saving_drops_its_edits_from_the_preview_too() {
    let mut harness = harness();
    harness.run();
    harness.get_by_label("Demo").click();
    harness.run();
    harness.get_by_label("World 1").click();
    harness.run();
    harness.get_all_by_label("Area 1").next().unwrap().click();
    harness.run();
    harness.get_all_by_label("Edit").nth(1).unwrap().click();
    harness.run();
    let level = harness.state().session().unwrap().active.unwrap();
    assert_eq!(harness.state().workspace.preview, Some(level), "the preview shares the document's session");
    select(&mut harness, &[Item::new(Kind::Object, 0)]);
    harness.key_press(Key::Delete);
    harness.run();
    {
        let app = harness.state_mut();
        let (workspace, session) = (&mut app.workspace, app.session.as_mut().unwrap());
        workspace.close_document(session, level);
    }
    harness.run();
    harness.get_by_label("Close without saving").click();
    harness.run();
    let app = harness.state();
    let session = app.session().unwrap();
    let shown = &session.levels[&app.workspace.preview.unwrap()];
    assert!(!shown.snapshot.dirty, "the preview shows the level as saved");
}

#[test]
fn the_canvas_switches_are_shared_by_every_level_and_remembered() {
    let services = MemoryServices::default();
    let later = services.sharing_values();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    let first = open_document(&mut harness, "A01_1");
    {
        let options = &mut harness.state_mut().session_mut().unwrap().levels.get_mut(&first).unwrap().options;
        (options.show_grid, options.show_minimap, options.snap_size) = (false, false, 8.0);
        options.backgrounds = Backgrounds::Hidden;
    }
    harness.run();
    // A level opened afterwards has them as they were left, and so does one that was already open.
    let second = open_document(&mut harness, "A01_2");
    let options = |harness: &Harness<'_, BigStarApp>, level| harness.state().session().unwrap().levels[&level].options;
    assert_eq!(options(&harness, second), options(&harness, first));
    assert!(!options(&harness, second).show_grid);
    harness.state_mut().session_mut().unwrap().levels.get_mut(&second).unwrap().options.show_grid = true;
    harness.run();
    assert!(options(&harness, first).show_grid && !options(&harness, first).show_minimap);
    drop(harness);

    // A later run starts with them.
    let app = BigStarApp::with_connection(Box::new(later), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    let level = open_document(&mut harness, "A01_1");
    let options = options(&harness, level);
    assert!((options.show_grid, options.show_minimap, options.snap_size) == (true, false, 8.0), "{options:?}");
    assert_eq!(options.backgrounds, Backgrounds::Hidden);
}

#[test]
fn open_documents_and_their_cameras_are_remembered_per_host_and_project() {
    let services = MemoryServices::default();
    let later = services.sharing_values();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    open_document(&mut harness, "A01_1");
    let second = open_document(&mut harness, "A01_2");
    harness.state_mut().session_mut().unwrap().levels.get_mut(&second).unwrap().zoom_about(2.0, Pos2::new(700.0, 400.0));
    let pan = harness.state().session().unwrap().levels[&second].pan;
    harness.state_mut().workspace.detach(second);
    harness.run();
    drop(harness);

    // A later run, against the same host and project, puts it all back.
    let app = BigStarApp::with_connection(Box::new(later), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.run();
    let app = harness.state();
    let session = app.session().unwrap();
    assert_eq!(app.workspace.documents().len(), 2);
    let restored = session.levels.values().find(|v| v.snapshot.area == "A01_2").unwrap();
    assert_eq!((restored.zoom, restored.pan, restored.zoom_pinned), (2.0, pan, true));
    assert!(app.workspace.detached.contains(&restored.snapshot.level), "it reopens in its own window");
}

#[test]
fn the_hex_editor_replaces_the_level_as_one_step() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("Hex Editor…").click();
    harness.run();
    let objects = view(&harness).snapshot.objects.len();
    {
        let editor = harness.state_mut().tools.hex.as_mut().expect("the hex editor is open");
        // One object fewer: each is ten bytes of the BGDat.
        editor.bgdat.select(0..10);
        editor.bgdat.delete(false);
    }
    harness.run();
    // The editor's Save, not the level's: the window is drawn last.
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    let snapshot = &view(&harness).snapshot;
    assert_eq!((snapshot.objects.len(), snapshot.undo_names[0].as_str()), (objects - 1, "Hex edit level"));
    assert!(harness.state().tools.hex.is_none());
}

#[test]
fn the_hex_editor_types_over_bytes_and_keeps_its_own_undo() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    harness.state_mut().session_mut().unwrap().request_level_bytes(crate::BytesFor::HexEditor);
    harness.run();
    let first = harness.state().tools.hex.as_ref().unwrap().course.bytes[0];
    // Two digits write over the first byte.
    let level_undo = view(&harness).snapshot.undo_names.len();
    {
        let course = &mut harness.state_mut().tools.hex.as_mut().unwrap().course;
        course.type_digit(0xa);
        course.type_digit(0x5);
    }
    harness.run();
    let editor = harness.state().tools.hex.as_ref().unwrap();
    assert_eq!((editor.course.bytes[0], editor.course.caret, editor.course.dirty()), (0xa5, 1, first != 0xa5));
    assert_eq!(view(&harness).snapshot.undo_names.len(), level_undo, "nothing reaches the level until Save");
    // Cancel leaves the level as it was.
    harness.get_all_by_label("Cancel").last().unwrap().click();
    harness.run();
    assert!(harness.state().tools.hex.is_none());
    assert_eq!(view(&harness).snapshot.undo_names.len(), level_undo);
}

#[test]
fn a_level_exports_and_imports_as_nml() {
    let services = MemoryServices::default();
    let shelf = services.shelf.clone();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    open_document(&mut harness, "A01_2");
    harness.state_mut().session_mut().unwrap().request_level_bytes(crate::BytesFor::Export);
    harness.run();
    let (name, bytes) = shelf.lock().unwrap().saved.pop().expect("exported");
    assert_eq!(name, "1-1 Area 2.nml");
    let package = bigstar_level::decode_nml(&bytes).unwrap();
    assert_eq!((package.course_file_id, package.bgdat_file_id), (300, 301));

    // Importing it into 1-1 makes 1-1 hold 1-1 Area 2.
    open_document(&mut harness, "A01_1");
    shelf.lock().unwrap().to_open.push_back(("1-1 Area 2.nml".to_owned(), bytes));
    harness.get_by_label("File").click();
    harness.run();
    harness.get_by_label("Import Level (.nml)…").click();
    harness.run();
    let snapshot = &view(&harness).snapshot;
    assert_eq!((snapshot.area.as_str(), snapshot.objects.len(), snapshot.undo_names[0].as_str()), ("A01_1", 2, "Import level"));
}

#[test]
fn the_finder_opens_the_level_and_selects_what_it_found() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    harness.get_by_label("Edit").click();
    harness.run();
    harness.get_by_label("Find Sprite…").click();
    harness.run();
    harness.state_mut().tools.finder.as_mut().unwrap().id = 21;
    harness.get_by_label("Find").click();
    harness.run();
    let found = harness.state().session().unwrap().found.clone().unwrap();
    assert_eq!(found.entities.iter().map(|e| (e.area.as_str(), e.index)).collect::<Vec<_>>(), [("A01_1", 0), ("A01_1", 3), ("A01_2", 0)]);
    // Picking the one in Area 2 opens it and selects the sprite.
    harness.get_by_label("1-1 Area 2").click();
    harness.run();
    let view = view(&harness);
    assert_eq!((view.snapshot.area.as_str(), view.selection.as_slice()), ("A01_2", &[Item::new(Kind::Sprite, 0)][..]));
}

#[test]
fn the_sprite_event_viewer_lists_every_event_a_sprite_names() {
    let items = LevelEntityInsertions {
        sprites: vec![
            SpriteInsertion { value: NsmbLevelStageObject { id: 21, events: [5, 0], ..Default::default() }, hash: None },
            SpriteInsertion { value: NsmbLevelStageObject { id: 64, events: [2, 5], ..Default::default() }, hash: None },
        ],
        ..Default::default()
    };
    let mut harness = level_with(items);
    harness.state_mut().tools.events = true;
    harness.run();
    // The window and its heading both carry the name.
    assert!(harness.query_all_by_label("Sprite Event Viewer").next().is_some());
    // Two rows name event 5 and one names event 2, which comes first.
    assert_eq!(harness.query_all_by_label("5").count(), 2);
    assert_eq!(harness.query_all_by_label("Coin").count(), 2, "one row for each event the coin names");
    harness.get_all_by_label("1").next().unwrap().click();
    harness.run();
    assert_eq!(view(&harness).selection, [Item::new(Kind::Sprite, 1)]);
}

#[test]
fn autosaves_an_interrupted_session_left_are_offered_back() {
    let mut harness = harness_on(DemoConnection::new().with_recovery(), Vec2::new(1500.0, 800.0));
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_by_label("Big Star found 1 autosaved level(s) from a session that ended without saving. Recover them?");
    harness.get_by_label("Recover").click();
    harness.run();
    harness.run();
    // The recovered level opens as a document holding the autosave, unsaved.
    let view = view(&harness);
    assert_eq!((view.snapshot.area.as_str(), view.snapshot.objects.len(), view.snapshot.dirty), ("A01_1", 6, true));
    assert_eq!(view.snapshot.undo_names[0], "Recover autosave");
}

// --- the filesystem dock ------------------------------------------------------------------------------------------------

/// The app with the demo project open and the Filesystem dock showing; the shelf is the test's file dialogs.
fn filesystem() -> (Harness<'static, BigStarApp>, std::sync::Arc<std::sync::Mutex<crate::FileShelf>>) {
    let services = MemoryServices::default();
    let shelf = services.shelf.clone();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    // Tall enough for the rows the tests pick to be in view above the dock's buttons.
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 1000.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_by_label("Filesystem").click();
    harness.run();
    (harness, shelf)
}

#[test]
fn the_dock_lists_the_rom_in_id_order_and_opens_archives_on_demand() {
    let (mut harness, _) = filesystem();
    // The root is open; its folders are rows, and open with their arrow (the order is `build_tree`'s, tested there).
    harness.get_by_label("course");
    harness.state_mut().files.expanded.insert("course".to_owned());
    harness.state_mut().files.expanded.insert("dat".to_owned());
    harness.run();
    harness.get_by_label("A01_1.bin");
    // An archive lists its members the first time it opens.
    assert!(harness.query_by_label("a.bin").is_none());
    harness.state_mut().files.expanded.insert("dat/demo.narc".to_owned());
    harness.state_mut().session_mut().unwrap().list_archive("dat/demo.narc");
    harness.run();
    harness.get_by_label("a.bin");
    // Picking a file says what it is and which editor opens it.
    harness.get_by_label("A01_1.bin").click();
    harness.run();
    harness.get_by_label_contains("course/A01_1.bin   ·   File ID: 100");
}

#[test]
fn files_are_added_under_z_new_replaced_and_removed_through_the_module() {
    let (mut harness, shelf) = filesystem();
    shelf.lock().unwrap().to_open.push_back(("hello.bin".to_owned(), vec![1, 2, 3]));
    harness.get_by_label("Add file").click();
    harness.run();
    // The destination is asked for, under z_new/ by default.
    harness.get_by_label("Add").click();
    harness.run();
    harness.run();
    let listing = harness.state().session().unwrap().filesystem.clone().unwrap();
    let added = listing.entries.iter().find(|e| e.path == "z_new/hello.bin").expect("added");
    assert_eq!((added.status, added.from_module, added.id_is_planned), (bigstar_protocol::FileStatus::Pending, true, true));
    assert!(listing.pending);
    harness.get_by_label_contains("Module files have changed since the last build");

    // Replacing a file the ROM holds writes the module's copy over it.
    harness.state_mut().files.expanded.insert("message".to_owned());
    harness.run();
    harness.get_by_label("msg.bmg").click();
    harness.run();
    shelf.lock().unwrap().to_open.push_back(("msg.bmg".to_owned(), b"MESGbmg1new".to_vec()));
    harness.get_by_label("Replace").click();
    harness.run();
    harness.run();
    let listing = harness.state().session().unwrap().filesystem.clone().unwrap();
    assert!(listing.entries.iter().any(|e| e.path == "message/msg.bmg" && e.from_module));

    // A module's file can be removed, after asking.
    harness.get_by_label("msg.bmg").click();
    harness.run();
    harness.get_by_label("Remove").click();
    harness.run();
    harness.get_by_label_contains("Move this module file to the project's trash");
    harness.get_all_by_label("Remove").last().unwrap().click();
    harness.run();
    harness.run();
    let listing = harness.state().session().unwrap().filesystem.clone().unwrap();
    assert!(listing.entries.iter().any(|e| e.path == "message/msg.bmg" && !e.from_module));
}

#[test]
fn a_file_extracts_and_opens_as_a_hex_document_that_saves_to_the_module() {
    let (mut harness, shelf) = filesystem();
    harness.state_mut().files.expanded.insert("message".to_owned());
    harness.run();
    harness.get_by_label("msg.bmg").click();
    harness.run();
    harness.get_by_label("Extract").click();
    harness.run();
    assert_eq!(shelf.lock().unwrap().saved.pop(), Some(("msg.bmg".to_owned(), crate::demo::demo_messages())));

    harness.get_by_label("Hex edit").click();
    harness.run();
    let (key, path) = {
        let files = &harness.state().workspace.files;
        let (key, doc) = files.iter().next().expect("a document");
        (*key, doc.path.clone())
    };
    assert_eq!(path, "message/msg.bmg");
    if let crate::workspace::FileView::Hex(hex) = &mut harness.state_mut().workspace.files.get_mut(&key).unwrap().view {
        hex.select(0..hex.bytes.len());
        hex.paste("AA BB");
    }
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    harness.state_mut().session_mut().unwrap().read_file("message/msg.bmg", crate::session::FileRead::Extract);
    harness.run();
    assert_eq!(shelf.lock().unwrap().saved.pop().map(|(_, bytes)| bytes), Some(vec![0xaa, 0xbb]));
}

#[test]
fn a_level_row_hands_the_person_over_to_its_file() {
    let (mut harness, _) = filesystem();
    harness.get_by_label("Levels").click();
    harness.run();
    harness.get_by_label("World 1").click();
    harness.run();
    // A level of several areas holds them; its areas name their files.
    harness.get_all_by_label("Area 1").next().unwrap().click_secondary();
    harness.run();
    harness.get_by_label("Show Course in Filesystem").click();
    harness.run();
    let files = &harness.state().files;
    assert_eq!(files.selected.as_deref(), Some("course/A01_1.bin"));
    assert!(files.expanded.contains("course"));
    harness.get_by_label("A01_1.bin");
}

#[test]
fn a_tile_sheet_opens_in_the_graphics_editor_pairs_its_palette_and_saves_painted_pixels() {
    let (mut harness, _) = filesystem();
    harness.state_mut().files.expanded.insert("BG_ncg".to_owned());
    harness.run();
    harness.get_by_label("demo_ncg.bin").click();
    harness.run();
    // It is picked up as graphics, and Open opens the graphics editor rather than hex.
    harness.get_by_label_contains("Opens in: Graphics");
    harness.get_by_label("Open").click();
    harness.run();
    let key = *harness.state().workspace.files.keys().next().unwrap();
    assert!(matches!(harness.state().workspace.files[&key].view, crate::workspace::FileView::Graphics(..)));

    // Never paired before, it is drawn in the palette of its name, read from the host.
    harness.run();
    harness.run();
    let crate::workspace::FileView::Graphics(doc, _) = &harness.state().workspace.files[&key].view else { panic!() };
    assert_eq!(doc.pairing.palettes, ["BG_ncg/demo_ncl.bin"]);
    assert!(!doc.render().info.contains("greys"));

    // A click on the first pixel paints it: the left button colour 1, the right colour 0, whichever changes it. Ctrl+Z
    // takes it back, as the editor's own step rather than the level's.
    let first = |harness: &mut Harness<'static, BigStarApp>| {
        let crate::workspace::FileView::Graphics(doc, _) = &mut harness.state_mut().workspace.files.get_mut(&key).unwrap().view else { panic!() };
        doc.with_sheet(|grid| grid.get(0, 0)).flatten().unwrap()
    };
    let before = first(&mut harness);
    let corner = harness.get_by_label("GraphicsCanvas").rect().min + Vec2::splat(1.0);
    let (which, painted) = if before == 1 { (PointerButton::Secondary, 0) } else { (PointerButton::Primary, 1) };
    click(&mut harness, corner, which, Modifiers::NONE);
    harness.run();
    assert_eq!(first(&mut harness), painted);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(first(&mut harness), before, "undone");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    harness.run();
    assert_eq!(first(&mut harness), painted, "redone");

    // Saving writes the painted sheet into the module.
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    let listing = harness.state().session().unwrap().filesystem.clone().unwrap();
    assert!(listing.entries.iter().any(|e| e.path == "BG_ncg/demo_ncg.bin" && e.from_module));
}

#[test]
fn opening_a_palette_asks_which_graphics_editor_it_goes_to() {
    let (mut harness, _) = filesystem();
    harness.state_mut().files.expanded.insert("BG_ncg".to_owned());
    harness.run();
    harness.get_by_label("demo_ncg.bin").click();
    harness.run();
    harness.get_by_label("Open").click();
    harness.run();
    let key = *harness.state().workspace.files.keys().next().unwrap();
    // It comes with the palette of its name; taken off, the sheet has none until one is attached.
    harness.run();
    harness.run();
    harness.get_by_label("Detach demo_ncl.bin").click();
    harness.run();
    harness.get_by_label("Greys (no palette file)");

    // Opening a palette while the sheet is open asks whether it is for the sheet.
    harness.get_by_label("demo_ncl.bin").click();
    harness.run();
    harness.get_by_label("Open").click();
    harness.run();
    harness.run();
    assert!(harness.state().workspace.asking_attach.is_some());
    harness.get_by_label("Attach to BG_ncg/demo_ncg.bin").click();
    harness.run();
    assert!(harness.state().workspace.asking_attach.is_none());
    assert_eq!(harness.state().workspace.files.len(), 1, "attached, not opened in its own editor");
    let crate::workspace::FileView::Graphics(doc, _) = &harness.state().workspace.files[&key].view else { panic!() };
    assert_eq!(doc.pairing.palettes, ["BG_ncg/demo_ncl.bin"]);
    assert!(!doc.render().info.contains("greys"));

    // Detaching it goes back to the greys.
    harness.get_by_label("Detach demo_ncl.bin").click();
    harness.run();
    let crate::workspace::FileView::Graphics(doc, _) = &harness.state().workspace.files[&key].view else { panic!() };
    assert!(doc.pairing.palettes.is_empty());

    // Asked again, it can still be opened on its own.
    harness.get_by_label("Open").click();
    harness.run();
    harness.run();
    harness.get_by_label("Open on its own").click();
    harness.run();
    assert_eq!(harness.state().workspace.files.len(), 2);
}

#[test]
fn a_sheet_lists_its_palettes_moves_through_pngs_and_saves_an_edited_palette_file() {
    let (mut harness, shelf) = filesystem();
    harness.state_mut().files.expanded.insert("BG_ncg".to_owned());
    harness.run();
    harness.get_by_label("demo_ncg.bin").click();
    harness.run();
    harness.get_by_label("Open").click();
    harness.run();
    let key = *harness.state().workspace.files.keys().next().unwrap();
    // As NSMB Editor's image manager: the bitmap beside its palettes, and the PNG buttons under them.
    harness.run();
    harness.run();
    harness.get_by_label("Bitmaps");
    harness.get_by_label("Detach demo_ncl.bin").click();
    harness.run();
    harness.get_by_label("Greys (no palette file)");
    let import = harness.get_by_label("Import this bitmap with existing palette…");
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&import).is_disabled(), "nothing to match colours to yet");
    {
        let doc = harness.state_mut().workspace.files.get_mut(&key).unwrap();
        doc.waiting.push(("BG_ncg/demo_ncl.bin".to_owned(), Some(true)));
    }
    harness.state_mut().session_mut().unwrap().read_file("BG_ncg/demo_ncl.bin", crate::session::FileRead::Companion);
    harness.run();
    harness.run();
    harness.get_by_label("Palette 0");

    // Exported, the sheet comes out in its palette; read back in with that palette, it is the same indices.
    harness.get_by_label("Export this bitmap…").click();
    harness.run();
    let (name, png) = shelf.lock().unwrap().saved.pop().expect("exported");
    assert_eq!(name, "demo_ncg.png");
    let image = crate::image_manager::decode_png(&png).unwrap();
    assert_eq!(&image.pixels[..4], &[0, 255, 0, 255], "index 2 is the palette's green");
    let sheet = |harness: &mut Harness<'static, BigStarApp>| {
        let crate::workspace::FileView::Graphics(doc, _) = &mut harness.state_mut().workspace.files.get_mut(&key).unwrap().view else { panic!() };
        doc.with_sheet(|grid| crate::image_manager::Bitmap::read(grid)).unwrap()
    };
    let before = sheet(&mut harness);
    let mut red = image.clone();
    red.pixels[..4].copy_from_slice(&[250, 0, 0, 255]);
    shelf.lock().unwrap().to_open.push_back(("red.png".to_owned(), crate::image_manager::encode_png(&red).unwrap()));
    harness.get_by_label("Import this bitmap with existing palette…").click();
    harness.run();
    let after = sheet(&mut harness);
    assert_eq!(after.pixels[0], 1, "the nearest colour, red, is index 1");
    assert_eq!(after.pixels[1..], before.pixels[1..]);

    // Recreating the palette writes the paired palette file, and Save writes both.
    let mut blue = image;
    blue.pixels[..4].copy_from_slice(&[0, 0, 255, 255]);
    shelf.lock().unwrap().to_open.push_back(("blue.png".to_owned(), crate::image_manager::encode_png(&blue).unwrap()));
    harness.get_by_label("Import this bitmap and recreate palette…").click();
    harness.run();
    {
        let crate::workspace::FileView::Graphics(doc, _) = &harness.state().workspace.files[&key].view else { panic!() };
        let outputs = doc.companion_outputs().unwrap();
        let [(palette, bytes)] = &outputs[..] else { panic!("the palette file changed") };
        assert_eq!(palette, "BG_ncg/demo_ncl.bin");
        let colours: Vec<u16> = bytes.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert!(colours.contains(&0x7c00) && colours.contains(&0x03e0), "blue and the sheet's green: {colours:x?}");
    }
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    let listing = harness.state().session().unwrap().filesystem.clone().unwrap();
    for path in ["BG_ncg/demo_ncg.bin", "BG_ncg/demo_ncl.bin"] {
        assert!(listing.entries.iter().any(|e| e.path == path && e.from_module), "{path} saved");
    }
}

/// The bytes the demo host holds for `path` now, read back the way Extract reads them.
fn file_bytes(harness: &mut Harness<'static, BigStarApp>, shelf: &std::sync::Arc<std::sync::Mutex<crate::FileShelf>>, path: &str) -> Vec<u8> {
    harness.state_mut().session_mut().unwrap().read_file(path, crate::session::FileRead::Extract);
    harness.run();
    shelf.lock().unwrap().saved.pop().map(|(_, bytes)| bytes).unwrap()
}

#[test]
fn a_message_file_opens_in_the_message_editor_and_saves_its_edits() {
    let (mut harness, shelf) = filesystem();
    harness.state_mut().files.expanded.insert("message".to_owned());
    harness.run();
    harness.get_by_label("msg.bmg").click();
    harness.run();
    harness.get_by_label_contains("Opens in: Messages");
    harness.get_by_label("Open").click();
    harness.run();
    let key = *harness.state().workspace.files.keys().next().unwrap();
    assert!(matches!(harness.state().workspace.files[&key].view, crate::workspace::FileView::Messages { .. }));
    harness.get_by_label_contains("3 message(s) · ");
    // The list previews plain text; the editor holds the escape.
    harness.get_by_label(" Luigi has appeared!");
    harness.get_by_label("Game over").click();
    harness.run();
    harness.get_by_label_contains("9 character(s) · 1 line(s) · 0 escape sequence(s)");

    // Added at the end with the next free ID, then saved into the module.
    harness.get_by_label("Add").click();
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    let saved = bigstar_formats::parse_bmg(&file_bytes(&mut harness, &shelf, "message/msg.bmg")).unwrap();
    assert_eq!(saved.messages.len(), 4);
    assert_eq!(saved.messages[3].id, Some(43));
    assert_eq!(saved.messages[0], bigstar_formats::parse_bmg(&crate::demo::demo_messages()).unwrap().messages[0]);
}

#[test]
fn a_runtime_module_opens_in_its_viewer_with_its_patches_exports_and_code() {
    let (mut harness, _) = filesystem();
    harness.state_mut().files.expanded.insert("z_new".to_owned());
    harness.state_mut().files.expanded.insert("z_new/ncprt".to_owned());
    harness.run();
    harness.get_by_label("demo.ncrt").click();
    harness.run();
    harness.get_by_label_contains("Opens in: Runtime module");
    harness.get_by_label("Open").click();
    harness.run();
    let key = *harness.state().workspace.files.keys().next().unwrap();
    assert!(matches!(harness.state().workspace.files[&key].view, crate::workspace::FileView::Module(..)));
    harness.get_by_label("Hook bridges");

    harness.get_by_label("Patches").click();
    harness.run();
    harness.get_by_label("0x02000C00");
    harness.get_by_label("ARM BL");

    harness.get_by_label("Exports").click();
    harness.run();
    harness.get_by_label("THUMB function at +0x0040");
    // A function in the exports is shown where it is in the listing.
    harness.get_by_label("THUMB function at +0x0040").click();
    harness.run();
    harness.get_by_label("Back");
}

#[test]
fn a_touch_layout_and_the_rom_metadata_open_as_pages_of_the_graphics_editor() {
    let (mut harness, shelf) = filesystem();
    harness.state_mut().files.expanded.insert("uiStudio".to_owned());
    harness.run();
    harness.get_by_label("demo.bnbl").click();
    harness.run();
    harness.get_by_label_contains("Opens in: Graphics");
    harness.get_by_label("Open").click();
    harness.run();
    harness.get_by_label_contains("JNBL touch rectangles.");
    harness.get_by_label("LayoutPreview");
    let key = *harness.state().workspace.files.keys().next().unwrap();
    let crate::workspace::FileView::Resource { doc, .. } = &harness.state().workspace.files[&key].view else { panic!("not a resource page") };
    assert_eq!(doc.rows, [["16", "32", "0", "0", "64", "48"], ["128", "144", "0", "0", "96", "32"]]);
    harness.get_by_label("Add").click();
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    assert_eq!(bigstar_formats::parse_bnbl(&file_bytes(&mut harness, &shelf, "uiStudio/demo.bnbl")).unwrap().entries.len(), 3);

    // File 131 opens as the metadata page from the Tools menu, whatever its name says.
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("ROM User Metadata…").click();
    harness.run();
    harness.run();
    harness.get_by_label_contains("Names and object notes for this ROM");
    let doc = harness.state().workspace.files.values().find(|doc| doc.path == "NSMBeUD").unwrap();
    let crate::workspace::FileView::Resource { doc, .. } = &doc.view else { panic!("not a resource page") };
    assert_eq!(doc.sections.len(), 2);
    assert_eq!(doc.sections[1].entries, [("3".to_owned(), "Pipe".to_owned())]);
}

#[test]
fn the_rom_banner_opens_from_the_tools_menu_and_saves_to_the_configured_file() {
    let (mut harness, _) = filesystem();
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("ROM Banner…").click();
    harness.run();
    harness.run();
    let (key, doc) = harness.state().workspace.files.iter().next().map(|(k, d)| (*k, d)).unwrap();
    assert_eq!(doc.destination, crate::workspace::Destination::Banner);
    assert_eq!(doc.path, "assets/banner.bin");
    harness.get_by_label("GraphicsCanvas");
    harness.get_by_label("Titles").click();
    harness.run();
    if let crate::workspace::FileView::Resource { doc, .. } = &mut harness.state_mut().workspace.files.get_mut(&key).unwrap().view {
        assert_eq!(doc.titles[1], "Big Star Demo\nNintendo");
        doc.titles[1] = "Edited".to_owned();
        doc.dirty = true;
    }
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    // Opened again, the banner is what was saved.
    harness.state_mut().workspace.files.clear();
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("ROM Banner…").click();
    harness.run();
    harness.run();
    let doc = harness.state().workspace.files.values().next().unwrap();
    let crate::workspace::FileView::Resource { doc, .. } = &doc.view else { panic!("not a resource page") };
    assert_eq!(doc.titles[1], "Edited");
    assert!(!doc.dirty);
}

const CLEAR_SEARCH: &str = "Clear search";
const TILESET_SLOT: &str = "Tileset slot";

/// Types `text` into the left panel's search field.
fn search_left(harness: &mut Harness<'static, BigStarApp>, text: &str) {
    let left = |node: &egui_kittest::Node<'_>| node.rect().left() < 300.0;
    let field = harness
        .query_all(egui_kittest::kittest::by().role(egui::accesskit::Role::TextInput))
        .find(left)
        .map(|node| node.rect())
        .expect("a search field in the left panel");
    click(harness, field.center(), PointerButton::Primary, Modifiers::NONE);
    harness.run();
    harness.query_all(egui_kittest::kittest::by().role(egui::accesskit::Role::TextInput)).find(left).unwrap().type_text(text);
    harness.run();
    harness.run();
}

/// Services whose speakers are the test: it asks for the sound itself, and there is none once the player lets go of it.
#[derive(Default)]
struct Speakers {
    files: MemoryServices,
    playing: std::sync::Arc<std::sync::Mutex<Option<crate::SoundFill>>>,
}

struct Playing(std::sync::Arc<std::sync::Mutex<Option<crate::SoundFill>>>);

impl crate::SoundOutput for Playing {
    fn error(&self) -> Option<String> {
        None
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}

impl crate::Services for Speakers {
    fn load(&self, key: &str) -> Option<String> {
        self.files.load(key)
    }

    fn store(&self, key: &str, value: &str) {
        self.files.store(key, value);
    }

    fn save_file(&self, title: &str, suggested: &str, extension: &str, bytes: &[u8]) -> Result<bool, String> {
        self.files.save_file(title, suggested, extension, bytes)
    }

    fn open_file(&self, title: &str, extensions: &[&str]) -> Option<Result<(String, Vec<u8>), String>> {
        self.files.open_file(title, extensions)
    }

    fn can_simulate(&self) -> bool {
        true
    }

    fn play_sound(&self, fill: crate::SoundFill) -> Result<Box<dyn crate::SoundOutput>, String> {
        let output = Playing(self.playing.clone());
        *self.playing.lock().unwrap() = Some(fill);
        Ok(Box::new(output))
    }
}

/// The Music & Sound tab lists the archive, and a sound opened from it plays, stops, loses a track and is exported.
#[test]
fn the_sound_tab_lists_and_plays_the_archive() {
    let services = Speakers::default();
    let (playing, shelf) = (services.playing.clone(), services.files.shelf.clone());
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 1000.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_by_label("Music & Sound").click();
    harness.run();
    // A piece of music by both its names. The minigames' archive is not there, which is said in its place alone.
    harness.get_by_label("2 – Starman (BGM_FANFARE)");
    harness.get_by_label_contains("mgvs_sound_data.sdat: ");
    assert!(harness.state().session().unwrap().notice.is_none());
    search_left(&mut harness, "coin");
    harness.get_by_label("1 – SE_DEMO_COIN");
    assert!(harness.query_by_label("2 – Starman (BGM_FANFARE)").is_none());
    harness.get_by_label(CLEAR_SEARCH).click();
    harness.run();

    // The loudest of the next tenth of a second, or nothing when nothing plays.
    let loudest = || {
        let mut frames = vec![[0.0f32; 2]; 4800];
        playing.lock().unwrap().as_mut().map(|fill| {
            fill(&mut frames, 48_000);
            frames.iter().flatten().fold(0.0f32, |most, side| most.max(side.abs()))
        })
    };
    harness.get_by_label("0 – MvsL Stage (BGM_DEMO)").click();
    harness.run_ok();
    harness.get_by_value("0 – BANK_DEMO");
    harness.get_by_label("0 – WAVE_DEMO");
    assert_eq!(loudest(), None, "opening a sound does not play it");
    harness.get_by_label("Play").click();
    harness.run_ok();
    assert!(loudest().unwrap() > 0.05);
    harness.get_by_label("Mute track 1").click();
    harness.run_ok();
    harness.get_by_label("Mute track 2").click();
    harness.run_ok();
    assert_eq!(loudest(), Some(0.0));
    harness.get_by_label("Solo track 2").click();
    harness.run_ok();
    assert!(loudest().unwrap() > 0.05, "a track on its own is heard though it is muted");
    harness.get_by_label("Pause").click();
    harness.run_ok();
    assert_eq!(loudest(), None);
    harness.get_by_label("0:00.3 / 0:01.0");
    harness.get_by_label("Export WAV…").click();
    harness.run_ok();
    let (name, wav) = shelf.lock().unwrap().saved.pop().unwrap();
    assert_eq!((name.as_str(), &wav[..4]), ("BGM_DEMO.wav", &b"RIFF"[..]));

    // Another sound opened while one plays takes its place, and one that ends goes back to its start.
    harness.get_by_label("Play").click();
    harness.run_ok();
    harness.get_by_label("2 – Starman (BGM_FANFARE)").click();
    harness.run_ok();
    assert!(loudest().unwrap() > 0.05);
    while loudest().is_some_and(|loudest| loudest > 0.0) {}
    harness.run_ok();
    assert_eq!(loudest(), None);
    harness.get_by_label("0:00.0 / 0:01.0");

    // Nothing plays on once its project is closed.
    harness.get_by_label("Play").click();
    harness.run_ok();
    assert!(loudest().is_some());
    harness.state_mut().session_mut().unwrap().close_project();
    harness.run_ok();
    assert_eq!((loudest(), harness.state().workspace.sounds.open()), (None, None));
}

/// A sample's place is taken by a WAV file, and a song's settings change: heard at once, undone and redone, marked as
/// unsaved, asked about on closing, and written with everything else in the archive as it was.
#[test]
fn the_sound_tab_edits_the_archive() {
    let services = Speakers::default();
    let (playing, shelf) = (services.playing.clone(), services.files.shelf.clone());
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 1300.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_by_label("Music & Sound").click();
    harness.run();
    let on_disk = |harness: &Harness<'_, BigStarApp>| harness.state().session().unwrap().sound_archive(0).unwrap().clone();
    let edited = |harness: &Harness<'_, BigStarApp>| harness.state().workspace.sounds.archive(0).unwrap().clone();
    let original = on_disk(&harness);
    let sample = |archive: &bigstar_formats::SoundArchive| bigstar_formats::parse_sample(archive.file(4).unwrap(), 0).unwrap();
    let press = |harness: &mut Harness<'_, BigStarApp>, label: &str| {
        harness.get_by_label(label).click();
        harness.run_ok();
        harness.run_ok();
    };

    press(&mut harness, "Samples (1)");
    press(&mut harness, "0 – WAVE_DEMO");
    press(&mut harness, "0 – 0.00 s, loops, 16740 Hz, PCM16");
    // A file that is no WAV says so and changes nothing.
    shelf.lock().unwrap().to_open.push_back(("song.mp3".to_owned(), b"ID3".to_vec()));
    press(&mut harness, "Replace with WAV…");
    harness.get_by_label_contains("song.mp3 cannot be used: it is not a WAV file.");
    // The sample itself exported, its first half silenced, comes back in its place.
    press(&mut harness, "Export WAV…");
    let (_, mut wav) = shelf.lock().unwrap().saved.pop().unwrap();
    let data = wav.len() - 128;
    wav[data..data + 64].fill(0);
    shelf.lock().unwrap().to_open.push_back(("half.wav".to_owned(), wav));
    press(&mut harness, "Replace with WAV…");
    harness.get_by_label("half.wav");
    harness.get_by_label("140 bytes, was 140 bytes");
    // Heard before it is applied, and not an edit until then.
    press(&mut harness, "Play");
    let heard = |frames: usize| {
        let mut sound = vec![[0.0f32; 2]; frames];
        playing.lock().unwrap().as_mut().unwrap()(&mut sound, 48_000);
        sound.iter().filter(|side| side[0] == 0.0).count()
    };
    assert!(heard(4800) > 1000, "half of it is silent");
    assert!(!harness.state().workspace.sounds.dirty());
    press(&mut harness, "Apply");
    assert_eq!(
        (sample(&edited(&harness)).samples[..32].to_vec(), sample(&original).samples[32..].to_vec()),
        (vec![0; 32], sample(&edited(&harness)).samples[32..].to_vec())
    );
    harness.get_by_label_contains("Everything fits.");
    press(&mut harness, "Pause");

    // A song's volume, typed.
    press(&mut harness, "2 – Starman (BGM_FANFARE)");
    let volume = |archive: &bigstar_formats::SoundArchive| archive.settings(bigstar_formats::SoundId::Sequence(2)).unwrap().volume;
    let boxes: Vec<_> = harness.query_all(egui_kittest::kittest::by().role(egui::accesskit::Role::SpinButton)).map(|node| node.rect()).collect();
    click(&mut harness, boxes[0].center(), PointerButton::Primary, Modifiers::NONE);
    harness.run_ok();
    harness.event(egui::Event::Text("90".to_owned()));
    harness.run_ok();
    harness.key_press(Key::Enter);
    harness.run_ok();
    harness.run_ok();
    assert_eq!((volume(&edited(&harness)), volume(&on_disk(&harness))), (90, 127));
    assert!(harness.state().workspace.sounds.dirty());
    // Each is one step to undo.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run_ok();
    assert_eq!((volume(&edited(&harness)), sample(&edited(&harness)).samples[0..2].to_vec()), (127, vec![0, 0]));
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run_ok();
    assert!(edited(&harness).bytes == original.bytes && !harness.state().workspace.sounds.dirty());
    for _ in 0..2 {
        harness.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
        harness.run_ok();
    }
    assert_eq!(volume(&edited(&harness)), 90);

    // Out as MIDI and back in, played by an instrument the bank does not have until one is chosen that it does.
    let commands = |archive: &bigstar_formats::SoundArchive| archive.file(archive.sequences[2].as_ref().unwrap().file).unwrap().to_vec();
    press(&mut harness, "Export MIDI…");
    let (name, midi) = shelf.lock().unwrap().saved.pop().unwrap();
    assert_eq!(name, "BGM_FANFARE.mid");
    shelf.lock().unwrap().to_open.push_back(("bad.mid".to_owned(), midi[..midi.len() - 9].to_vec()));
    press(&mut harness, "Replace with MIDI…");
    harness.get_by_label("bad.mid cannot be used: it is damaged or cut short.");
    let program = midi.windows(2).position(|pair| pair == [0xc0, 0]).unwrap();
    let mut other = midi.clone();
    other[program + 1] = 77;
    shelf.lock().unwrap().to_open.push_back(("other.mid".to_owned(), other));
    press(&mut harness, "Replace with MIDI…");
    harness.get_by_label("Not in this bank: silent");
    harness.get_by_label_contains("It has no bah points");
    press(&mut harness, "Cancel");
    shelf.lock().unwrap().to_open.push_back(("tune.mid".to_owned(), midi));
    press(&mut harness, "Replace with MIDI…");
    assert!(harness.query_by_label("Not in this bank: silent").is_none());
    assert_eq!(commands(&edited(&harness)), commands(&original), "not an edit until it is applied");
    press(&mut harness, "Apply");
    assert_ne!(commands(&edited(&harness)), commands(&original));
    assert_eq!(volume(&edited(&harness)), 90);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run_ok();
    assert_eq!((commands(&edited(&harness)), volume(&edited(&harness))), (commands(&original), 90));

    // The notes in the piano roll, by the pointer and the keys.
    let notes = |harness: &Harness<'_, BigStarApp>| edited(harness).song(bigstar_formats::SoundId::Sequence(2)).unwrap().notes();
    let was = notes(&harness);
    let note = was.notes.iter().find(|note| !note.fixed).copied().unwrap();
    let place = |harness: &Harness<'_, BigStarApp>, tick: u32, key: u8| {
        let roll = harness.get_by_label("Piano roll").rect();
        roll.min + Vec2::new(40.0 + tick as f32 + 4.0, 36.0 + (127.0 - f32::from(key)) * 10.0 + 5.0)
    };
    let drag = |harness: &mut Harness<'_, BigStarApp>, from: egui::Pos2, to: egui::Pos2| {
        harness.hover_at(from);
        harness.drag_at(from);
        harness.run_ok();
        harness.hover_at(from.lerp(to, 0.5));
        harness.run_ok();
        harness.hover_at(to);
        harness.run_ok();
        harness.drop_at(to);
        harness.run_ok();
        // The keys are for what the pointer is over.
        harness.hover_at(to);
        harness.run_ok();
    };
    let undo = |harness: &mut Harness<'_, BigStarApp>| {
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        harness.run_ok();
        harness.run_ok();
    };
    let (from, up) = (place(&harness, note.start, note.key), place(&harness, note.start, note.key + 2));
    drag(&mut harness, from, up);
    let mut wanted = was.clone();
    wanted.notes.iter_mut().filter(|other| other.command == note.command).for_each(|note| note.key += 2);
    assert_eq!(notes(&harness).notes, wanted.notes, "two keys higher and nothing else");
    harness.key_press(Key::ArrowDown);
    harness.run_ok();
    harness.run_ok();
    assert_eq!(notes(&harness).notes.iter().filter(|other| other.key == note.key + 1 && other.start == note.start).count(), 1, "still selected");
    harness.key_press(Key::Delete);
    harness.run_ok();
    harness.run_ok();
    assert!(notes(&harness).notes.len() < was.notes.len());
    (0..3).for_each(|_| undo(&mut harness));
    assert_eq!(notes(&harness), was);
    let end = from + Vec2::new(note.length as f32 - 6.0, 0.0);
    drag(&mut harness, end, end + Vec2::new(24.0, 0.0));
    let longer =
        notes(&harness).notes.iter().find(|other| (other.track, other.start, other.key) == (note.track, note.start, note.key)).unwrap().length;
    assert_eq!(longer, note.length + 24);
    undo(&mut harness);
    // A bah point: made where it is playing, taken along its row, and let go of with the rest of the edits.
    press(&mut harness, "Add bah point");
    assert_eq!(notes(&harness).bahs.iter().map(|bah| bah.tick).collect::<Vec<_>>(), [0]);
    let row = egui::pos2(harness.get_by_label("Piano roll").rect().left() + 40.0, harness.get_by_label("Add bah point").rect().bottom() + 34.0);
    drag(&mut harness, row, row + Vec2::new(12.0, 0.0));
    assert_eq!((notes(&harness).bahs[0].tick, notes(&harness).notes.len()), (12, was.notes.len()));
    undo(&mut harness);
    undo(&mut harness);
    // A double click adds a note, or a bah point in its row.
    // A frame here is a quarter of a second, too long for a double click.
    harness.ctx.options_mut(|options| options.input_options.max_double_click_delay = 5.0);
    let twice = |harness: &mut Harness<'_, BigStarApp>, at: egui::Pos2| {
        harness.hover_at(at);
        harness.run_ok();
        for pressed in [true, false, true, false] {
            harness.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        harness.run_ok();
        harness.run_ok();
    };
    let (free, key) = (24, note.key - 5);
    let at = place(&harness, free, key);
    twice(&mut harness, at);
    let added = |harness: &Harness<'_, BigStarApp>| notes(harness).notes.iter().filter(|note| (note.start, note.key) == (free, key)).count();
    assert_eq!((added(&harness), notes(&harness).notes.len()), (1, was.notes.len() + 1));
    // Apart from the last click, or it would be a third.
    (0..60).for_each(|_| harness.step());
    twice(&mut harness, row + Vec2::new(48.0, 0.0));
    assert_eq!(notes(&harness).bahs.iter().map(|bah| bah.tick).collect::<Vec<_>>(), [48]);
    undo(&mut harness);
    undo(&mut harness);
    assert_eq!((commands(&edited(&harness)), volume(&edited(&harness))), (commands(&original), 90));

    // Another instrument for the first track, picked in its row.
    let instruments = |harness: &Harness<'_, BigStarApp>| notes(harness).instruments.iter().map(|one| (one.track, one.number)).collect::<Vec<_>>();
    let picker = |harness: &Harness<'_, BigStarApp>, shown: &str| {
        let boxes = harness.query_all(egui_kittest::kittest::by().role(egui::accesskit::Role::ComboBox));
        boxes.filter(|node| node.value().as_deref() == Some(shown)).map(|node| node.rect().center()).next()
    };
    assert_eq!(instruments(&harness), [(0, 0)]);
    let at = picker(&harness, "0 – Square wave").expect("the track's instrument");
    click(&mut harness, at, PointerButton::Primary, Modifiers::NONE);
    harness.run_ok();
    press(&mut harness, "2 – By range of keys");
    assert_eq!((instruments(&harness), &notes(&harness).notes), (vec![(0, 2)], &was.notes));
    assert!(picker(&harness, "2 – By range of keys").is_some());
    undo(&mut harness);
    assert_eq!(commands(&edited(&harness)), commands(&original));

    // Closing asks; staying keeps it all.
    harness.state_mut().workspace.sounds.asking_close = true;
    harness.run_ok();
    harness.get_by_label_contains("The sounds have changes that were not saved.");
    press(&mut harness, "Stay");
    // Another tool writes the archive meanwhile: the edits are made to what it wrote.
    let quieter = bigstar_formats::SequenceSettings { volume: 11, ..original.settings(bigstar_formats::SoundId::Sequence(0)).unwrap() };
    let mut theirs = bigstar_formats::SoundEdits::default();
    theirs.set_settings(&original, bigstar_formats::SoundId::Sequence(0), quieter).unwrap();
    let theirs = original.edited(&theirs).unwrap();
    harness.state_mut().session_mut().unwrap().write_file("sound_data.sdat", theirs.bytes.clone());
    harness.run_ok();
    harness.run_ok();
    assert!(harness.state().session().unwrap().notice.as_ref().unwrap().text.contains("changed outside this tab"));
    assert_eq!((volume(&edited(&harness)), edited(&harness).settings(bigstar_formats::SoundId::Sequence(0))), (90, Some(quieter)));

    harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
    harness.run_ok();
    harness.run_ok();
    assert!(!harness.state().workspace.sounds.dirty());
    let saved = on_disk(&harness);
    assert!(saved.bytes == edited(&harness).bytes && volume(&saved) == 90 && sample(&saved).samples[..32] == [0; 32]);
    assert!((0..4).all(|file| saved.file(file).unwrap() == original.file(file).unwrap()), "only the samples' file changed");
    // What was saved can still be undone, and is then unsaved again; letting go of that brings the saved back.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run_ok();
    assert!(harness.state().workspace.sounds.dirty());
    harness.state_mut().workspace.sounds.asking_close = true;
    harness.run_ok();
    press(&mut harness, "Close without saving");
    assert_eq!((harness.state().workspace.sounds.open(), volume(&edited(&harness))), (None, 90));
}

/// The Layers tab lists every entry of the layer list, filters them, and opens each in a workspace of its own
/// that shows only what it has. Saving one writes its files and edits no level.
#[test]
fn the_layers_tab_opens_each_entry_on_its_own() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    let level = view(&harness).snapshot.level;
    let references = view(&harness).snapshot.tileset_references;
    // The left panel's Layers, not the level properties' tab of that name.
    let tab = harness.get_all_by_label("Layers").map(|node| node.rect()).find(|rect| rect.left() < 300.0).expect("the Layers tab");
    click(&mut harness, tab.center(), PointerButton::Primary, Modifiers::NONE);
    harness.run();
    for group in ["Tilesets (4)", "Backgrounds (1)", "Foregrounds (1)", "Scenes (1)"] {
        harness.get_by_label(group).click();
    }
    harness.run();
    harness.get_by_label("Shared (jyotyu)");
    // A slot of the tables with no files is listed, and cannot be opened.
    harness.get_by_label("1 – Castle (empty)");
    search_left(&mut harness, "grass");
    assert!(harness.query_by_label("Shared (jyotyu)").is_none());
    assert!(harness.query_by_label("Title screen").is_none());
    harness.get_by_label("0 – Grassland");
    harness.get_by_label("0 – Grassland (orange hills and clouds)");

    // Each row's Edit, beside its name, opens it.
    let edit = |harness: &mut Harness<'static, BigStarApp>, filter: &str, label: &str| {
        if harness.query_by_label(CLEAR_SEARCH).is_some() {
            harness.get_by_label(CLEAR_SEARCH).click();
            harness.run();
        }
        search_left(harness, filter);
        let row = harness.get_by_label(label).rect();
        let button = harness.get_all_by_label("Edit").map(|node| node.rect()).find(|rect| row.y_range().contains(rect.center().y));
        click(harness, button.expect("an Edit beside the row").center(), PointerButton::Primary, Modifiers::NONE);
        harness.run();
        harness.run();
    };
    edit(&mut harness, "grass", "0 – Grassland");
    let tileset = GraphicsSubject::Tileset(EntryKey::Table(0));
    let (doc, _) = harness.state().workspace.tileset(&tileset).expect("the tileset opens");
    assert_eq!(doc.tabs(), [TilesetTab::Graphics, TilesetTab::Map16, TilesetTab::Objects, TilesetTab::Behaviors]);
    assert_eq!(doc.title, "0 – Grassland");
    // One tileset of the list is edited in its own slot alone: no slot to choose, and only its graphics listed.
    assert_eq!((doc.slot, doc.sheets().len()), (1, 1));
    assert!(harness.query_by_label(TILESET_SLOT).is_none());

    edit(&mut harness, "jyotyu", "Shared (jyotyu)");
    let (doc, _) = harness.state_mut().workspace.tileset_mut(&GraphicsSubject::Tileset(EntryKey::Shared)).expect("the shared tileset opens");
    assert_eq!((doc.slot, doc.sheets().len()), (0, 1));
    doc.set_slot(1);
    assert_eq!(doc.slot, 0, "its slot stays");
    harness.run();
    assert!(harness.query_by_label(TILESET_SLOT).is_none());

    edit(&mut harness, "orange", "0 – Grassland (orange hills and clouds)");
    let background = GraphicsSubject::Background(EntryKey::Table(0));
    let (doc, _) = harness.state().workspace.tileset(&background).expect("the background opens");
    assert_eq!(doc.tabs(), [TilesetTab::Graphics, TilesetTab::Background]);
    assert_eq!(doc.tab, TilesetTab::Graphics);

    edit(&mut harness, "title", "Title screen");
    let scene = GraphicsSubject::Scene("Title screen".to_owned());
    let (doc, _) = harness.state().workspace.tileset(&scene).expect("the scene opens");
    assert_eq!(doc.tabs(), [TilesetTab::Graphics, TilesetTab::Background, TilesetTab::Foreground, TilesetTab::TilesetLayer]);
    assert_eq!(harness.state().workspace.tilesets.len(), 4, "one workspace for each");

    // The tileset layer is painted like the other two, and saving writes its own files alone.
    {
        let (doc, _) = harness.state_mut().workspace.tileset_mut(&scene).unwrap();
        doc.tab = TilesetTab::TilesetLayer;
        let mut value = doc.map_value(2).unwrap();
        value.horizontal_flip = !value.horizontal_flip;
        doc.edit("Flip", |doc| doc.set_map_value(2, value));
        assert!(!doc.references_changed(), "a scene has no level references");
    }
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    assert!(harness.state().workspace.tileset(&scene).is_none(), "a saved workspace closes");
    let listing = harness.state().session().unwrap().filesystem.clone().expect("a write fetches the listing again");
    assert!(listing.entries.iter().any(|e| e.path == "BG_nsc/demo_tl_nsc.bin" && e.from_module));
    assert!(listing.entries.iter().all(|e| e.path != "BG_nsc/demo_bg_nsc.bin" || !e.from_module), "the other layers stay the ROM's");
    let session = harness.state().session().unwrap();
    assert_eq!(session.levels[&level].snapshot.tileset_references, references, "no level was edited");
}

#[test]
fn the_tileset_workspace_opens_from_tools_and_saves_only_what_changed() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    let level = view(&harness).snapshot.level;
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("Level Layers…").click();
    harness.run();
    harness.run();
    assert!(harness.state().workspace.tileset(&GraphicsSubject::Level(level)).is_some());
    for tab in ["Graphics", "Map16", "Objects", "Behaviors", "Background", "Foreground"] {
        harness.get_all_by_label(tab).next().unwrap();
    }
    harness.get_by_label(TILESET_SLOT);
    harness.get_by_label("Map16").click();
    harness.run();
    harness.get_by_label("Show 3D tiles");
    assert_eq!(harness.get_all_by_label("GraphicsCanvas").count(), 2, "the Map16 sheet and the tile picker beside it");

    // A Map16 quadrant and the level tileset id change; Save writes the one file and edits the level.
    {
        let (doc, _) = harness.state_mut().workspace.tileset_mut(&GraphicsSubject::Level(level)).unwrap();
        doc.map16_entry = 8;
        let mut value = doc.map16_value().unwrap();
        value.horizontal_flip = true;
        doc.set_map16_value(value);
        doc.references.tileset_id = 9;
    }
    harness.run();
    // The workspace's Save, drawn after the level's toolbar.
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    assert!(harness.state().workspace.tileset(&GraphicsSubject::Level(level)).is_none(), "a saved workspace closes, as the dialog did");
    assert_eq!(view(&harness).snapshot.tileset_references.tileset_id, 9);
    let listing = harness.state().session().unwrap().filesystem.clone().expect("a write fetches the listing again");
    assert!(listing.entries.iter().any(|e| e.path == "BG_pnl/demo_t1_pnl.bin" && e.from_module));
    assert!(listing.entries.iter().all(|e| e.path != "BG_ncg/demo_t1_ncg.bin" || !e.from_module), "untouched files stay the ROM's");
    let log = &harness.state().session().unwrap().log;
    assert!(log.iter().any(|line| line.text == "Saved 1 edited graphics file(s) to the modules."));
}

#[test]
fn tileset_graphics_go_out_and_back_in_with_all_their_palettes() {
    let services = MemoryServices::default();
    let shelf = services.shelf.clone();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run();
    harness.run();
    let level = view(&harness).snapshot.level;
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("Level Layers…").click();
    harness.run();
    harness.run();
    harness.get_by_label("Graphics").click();
    harness.run();
    // Every tileset and layer is a bitmap; the chosen slot's tileset is the chosen one.
    harness.get_by_label("Bitmaps");
    harness.get_by_label("Palettes");
    assert_eq!(harness.get_all_by_label("Palette 0").count(), 2, "listed, and heading the palette it chose");
    harness.get_by_label("Export this bitmap with all palettes…").click();
    harness.run();
    let (_, png) = shelf.lock().unwrap().saved.pop().expect("exported");
    let drawn = |harness: &mut Harness<'static, BigStarApp>| {
        let (doc, _) = harness.state_mut().workspace.tileset_mut(&GraphicsSubject::Level(level)).unwrap();
        doc.sheet_image(crate::tileset_editor::Sheet::Current, 0).unwrap()
    };
    let before = drawn(&mut harness);
    assert_eq!(crate::image_manager::decode_png(&png).unwrap(), before, "one palette: the sheet as the tab draws it");

    // Read back in, the palette is made again from the PNG's colours and the sheet looks the same; one undo step.
    shelf.lock().unwrap().to_open.push_back(("sheet.png".to_owned(), png));
    harness.get_by_label("Import this bitmap with all palettes…").click();
    harness.run();
    assert_eq!(drawn(&mut harness), before);
    let (doc, _) = harness.state_mut().workspace.tileset_mut(&GraphicsSubject::Level(level)).unwrap();
    assert_eq!(doc.history_names().0.first().map(String::as_str), Some("Import graphics"));
}

#[test]
fn the_graphics_grids_are_shared_by_every_canvas_and_remembered() {
    let services = MemoryServices::default();
    let later = services.sharing_values();
    let open = |services: MemoryServices| {
        let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
        let mut harness =
            Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
        harness.run();
        harness.state_mut().session_mut().unwrap().open_project("demo");
        harness.run();
        harness.state_mut().session_mut().unwrap().open_level("A01_1");
        harness.run();
        harness.run();
        harness.get_by_label("Tools").click();
        harness.run();
        harness.get_by_label("Level Layers…").click();
        harness.run();
        harness.run();
        harness.get_by_label("Graphics").click();
        harness.run();
        harness
    };
    let mut harness = open(services);
    let grids = |harness: &Harness<'_, BigStarApp>| crate::zoom_canvas::Grids::current(&harness.ctx);
    assert!(grids(&harness).pixel, "on until turned off");
    harness.get_by_label("Pixel grid").click();
    harness.run();
    harness.run();
    assert!(!grids(&harness).pixel);
    // The Map16 tab's tile grid is the same switch as the graphics sheet's.
    harness.get_by_label("Map16").click();
    harness.run();
    harness.get_all_by_label("Tile grid").next().unwrap().click();
    harness.run();
    harness.run();
    assert!(!grids(&harness).tile);
    drop(harness);

    // A later run starts with them as they were left.
    let harness = open(later);
    assert_eq!(grids(&harness), crate::zoom_canvas::Grids { pixel: false, tile: false, block: true });
}

#[test]
fn a_background_is_painted_with_tiles_from_the_picker_beside_it() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    let level = view(&harness).snapshot.level;
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("Level Layers…").click();
    harness.run();
    harness.run();
    harness.get_all_by_label("Background").next().unwrap().click();
    harness.run();
    // The picker is docked on the right of the map.
    let mut canvases: Vec<Rect> = harness.get_all_by_label("GraphicsCanvas").map(|node| node.rect()).collect();
    canvases.sort_by(|a, b| a.left().total_cmp(&b.left()));
    let [map, picker] = canvases[..] else { panic!("expected the map and its picker, got {canvases:?}") };
    // The picker's second tile (it opens at twice the size, so 16 to 32 points across), painted at the map's first entry.
    click(&mut harness, picker.min + Vec2::new(20.0, 2.0), PointerButton::Primary, Modifiers::NONE);
    click(&mut harness, map.min + Vec2::splat(1.0), PointerButton::Primary, Modifiers::NONE);
    let (doc, _) = harness.state_mut().workspace.tileset_mut(&GraphicsSubject::Level(level)).unwrap();
    let painted = doc.map_value(0).unwrap();
    assert_ne!(painted.tile, 0, "the brush is the picked tile, not the first");
    let paths: Vec<String> = doc.writes().unwrap().into_iter().map(|w| w.path).collect();
    assert_eq!(paths.len(), 1, "only the background's screen changed: {paths:?}");
    assert!(paths[0].contains("nsc"), "{paths:?}");
    // Undo takes the stroke back.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    let (doc, _) = harness.state_mut().workspace.tileset_mut(&GraphicsSubject::Level(level)).unwrap();
    assert!(doc.writes().unwrap().is_empty());
}

#[test]
fn map16_blocks_are_painted_with_tiles_chosen_in_the_picker() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    let level = view(&harness).snapshot.level;
    harness.get_by_label("Tools").click();
    harness.run();
    harness.get_by_label("Level Layers…").click();
    harness.run();
    harness.run();
    harness.get_by_label("Map16").click();
    harness.run();
    let mut canvases: Vec<Rect> = harness.get_all_by_label("GraphicsCanvas").map(|node| node.rect()).collect();
    canvases.sort_by(|a, b| a.left().total_cmp(&b.left()));
    let [sheet, picker] = canvases[..] else { panic!("expected the sheet and its picker, got {canvases:?}") };
    let first = {
        let (doc, _) = harness.state().workspace.tileset(&GraphicsSubject::Level(level)).unwrap();
        doc.tileset().unwrap().tile_offset
    };
    // The picker opens on this tileset's first tile; the one after it is clicked, and stays chosen.
    let zoom = picker.width() / (crate::tileset_editor::GRAPHICS_COLUMNS * 8) as f32;
    let next = usize::from(first) + 1;
    let at = picker.min + Vec2::new(((next % 32) * 8) as f32 + 4.0, ((next / 32) * 8) as f32 + 4.0) * zoom;
    click(&mut harness, at, PointerButton::Primary, Modifiers::NONE);
    harness.run();
    // Painted at block 0's top-left quadrant.
    click(&mut harness, sheet.min + Vec2::splat(1.0), PointerButton::Primary, Modifiers::NONE);
    let (doc, _) = harness.state_mut().workspace.tileset_mut(&GraphicsSubject::Level(level)).unwrap();
    assert_eq!((doc.map16_entry, doc.quadrant), (0, 0));
    assert_eq!(doc.map16_value().unwrap().tile, 1, "the picked tile, in this tileset's own numbering");
}

#[test]
fn a_build_reports_into_the_output_panel_and_its_diagnostics_show_where() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    harness.get_by_label("Run Patcher").click();
    harness.run();
    harness.run();
    let state = &harness.state().session().unwrap().build;
    assert!(!state.running);
    assert_eq!(state.status, "Succeeded with 1 warning(s)");
    assert_eq!(state.diagnostics.len(), 1);
    assert!(harness.state().session().unwrap().notice.as_ref().is_some_and(|n| !n.error && n.text == "NCPatcher completed with 1 warning(s)."));
    // The Output panel opened: the diagnostic's headline, its location, and the build's own lines in the log.
    harness.get_by_label("NCP0204");
    harness.get_by_label("unused variable 'speed'");
    harness.get_by_label("[arm9] compiling source/main.cpp");
    harness.get_by_label("  -> arm9 (patched)");
    harness.get_by_label("source/main.cpp:3:9").click();
    harness.run();
    harness.get_by_label_contains("Line 3, column 9");
    harness.get_by_label("OK").click();
    harness.run();
    // The build applied: the open level was opened again from the new ROM.
    assert_eq!(harness.state().workspace.documents().len(), 1);
}

#[test]
fn the_variant_selector_switches_the_whole_window() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    harness.get_by_label("Variant:");
    // The selector shows the active variant, none yet.
    harness
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|node| egui_kittest::kittest::NodeT::accesskit_node(node).value().as_deref() == Some("(none)"))
        .expect("the variant selector")
        .click();
    harness.run();
    harness.get_by_label("fr").click();
    harness.run();
    harness.run();
    assert_eq!(harness.state().session().unwrap().settings.as_ref().unwrap().active_variant, "fr");
    assert_eq!(harness.state().workspace.documents().len(), 1, "the open level follows into the variant");
}

/// The frontend on the demo host with Preferences open, and the values it stores.
fn preferences_open(services: MemoryServices) -> (Harness<'static, BigStarApp>, MemoryServices) {
    let stored = services.sharing_values();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_by_label("File").click();
    harness.run();
    harness.get_by_label("Preferences…").click();
    harness.run();
    harness.get_by_label("Appearance").click();
    harness.run();
    (harness, stored)
}

#[test]
fn a_floating_window_opens_in_the_middle_of_the_screen() {
    let (harness, _) = preferences_open(MemoryServices::default());
    // egui names a window's area after its title, which it holds as an `Option`.
    let window = harness.ctx.memory(|memory| memory.area_rect(egui::Id::new(Some("Preferences")))).unwrap();
    let screen = harness.ctx.content_rect();
    assert!((window.center() - screen.center()).length() < 1.0, "{window:?} in {screen:?}");
}

#[test]
fn a_theme_chosen_in_preferences_shows_at_once_and_is_kept_only_when_saved() {
    use crate::theme::{Mode, Theme, Tokens};
    let (mut harness, stored) = preferences_open(MemoryServices::default());
    let default = Theme::default().tokens(&[], true, None);
    let ocean = Theme { dark: "ocean".to_owned(), ..Theme::default() }.tokens(&[], true, None);
    assert_eq!(*Tokens::get(&harness.ctx), default);
    harness.get_by_label("Ocean").click();
    harness.run();
    assert_eq!(*Tokens::get(&harness.ctx), ocean);
    harness.get_by_label("Cancel").click();
    harness.run();
    assert_eq!(*Tokens::get(&harness.ctx), default);
    assert_eq!(crate::Services::load(&stored, crate::THEME_KEY), None);

    harness.get_by_label("File").click();
    harness.run();
    harness.get_by_label("Preferences…").click();
    harness.run();
    harness.get_by_label("Ocean").click();
    harness.get_by_label("Light").click();
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    // The light mode has a theme of its own, so Ocean stays the dark mode's.
    let chosen = Theme { mode: Mode::Light, dark: "ocean".to_owned(), ..Theme::default() };
    assert_eq!(*Tokens::get(&harness.ctx), chosen.tokens(&[], false, None));
    assert_eq!(crate::Services::load(&stored, crate::THEME_KEY), Some(chosen.stored()));
}

#[test]
fn a_new_palette_fades_in_rather_than_jumping() {
    use crate::theme::{Theme, Tokens};
    let (mut harness, _) = preferences_open(MemoryServices::default());
    let (dark, light) = (Theme::default().tokens(&[], true, None), Theme::default().tokens(&[], false, None));
    harness.get_by_label("Light").click();
    // The first frame that shows a change shows neither palette.
    let mut between = dark.base;
    for _ in 0..4 {
        harness.step();
        between = Tokens::get(&harness.ctx).base;
        if between != dark.base {
            break;
        }
    }
    assert!(between != dark.base && between != light.base, "{between:?}");
    harness.run();
    assert_eq!(*Tokens::get(&harness.ctx), light);
}

#[test]
fn following_the_system_each_mode_keeps_the_theme_chosen_for_it() {
    use crate::theme::{Mode, Theme, Tokens};
    let (mut harness, stored) = preferences_open(MemoryServices::default());
    harness.get_by_label("System").click();
    harness.run();
    harness.get_by_label("Light mode").click();
    harness.run();
    harness.get_by_label("Sunset").click();
    harness.run();
    // What is being chosen shows, whatever mode the system is in.
    assert_eq!(*Tokens::get(&harness.ctx), Theme { light: "sunset".to_owned(), ..Theme::default() }.tokens(&[], false, None));
    harness.get_by_label("Dark mode").click();
    harness.run();
    harness.get_by_label("Midnight").click();
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    let chosen = Theme { mode: Mode::System, light: "sunset".to_owned(), dark: "midnight".to_owned(), ..Theme::default() };
    assert_eq!(crate::Services::load(&stored, crate::THEME_KEY), Some(chosen.stored()));
    // A system that does not say its mode is taken to be dark.
    assert_eq!(*Tokens::get(&harness.ctx), chosen.tokens(&[], true, None));

    // One that says it is light, as the desktop portal does on Linux, where winit cannot tell, is drawn light.
    let light = MemoryServices::with_dark_mode(false);
    crate::Services::store(&light, crate::THEME_KEY, &chosen.stored());
    let (harness, _) = preferences_open(light);
    assert_eq!(*Tokens::get(&harness.ctx), chosen.tokens(&[], false, None));
}

#[test]
fn the_systems_accent_colour_can_stand_in_for_the_themes() {
    use crate::theme::Tokens;
    let checkbox = "Use the system's accent colour";
    // A system that has no accent colour offers nothing to tick.
    let (harness, _) = preferences_open(MemoryServices::default());
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&harness.get_by_label(checkbox)).is_disabled());

    let purple = [111, 86, 168];
    let (mut harness, stored) = preferences_open(MemoryServices::with_accent(purple));
    // It is what a new installation starts with, until the theme's own is asked for.
    assert_eq!(Tokens::get(&harness.ctx).primary, egui::Color32::from_rgb(111, 86, 168));
    harness.get_by_label(checkbox).click();
    harness.run();
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    assert_ne!(Tokens::get(&harness.ctx).primary, egui::Color32::from_rgb(111, 86, 168));
    assert_eq!(crate::Services::load(&stored, crate::THEME_KEY).as_deref(), Some("dark light:default dark:default own-accent"));
}

/// The frontend with Preferences open, on the theme being edited.
fn draft<'a>(harness: &'a mut Harness<'static, BigStarApp>) -> &'a mut crate::theme_editor::ThemeDraft {
    harness.state_mut().preferences.as_mut().unwrap().draft.as_mut().unwrap()
}

/// Cancels the theme being edited: the button that is not waiting with the rest of Preferences.
fn cancel_draft(harness: &mut Harness<'static, BigStarApp>) {
    let cancels = harness.get_all_by_label("Cancel").collect::<Vec<_>>();
    let cancel = cancels.into_iter().find(|node| !egui_kittest::kittest::NodeT::accesskit_node(node).is_disabled()).unwrap();
    cancel.click();
    harness.run();
}

fn stored_themes(stored: &MemoryServices) -> Vec<crate::theme::CustomTheme> {
    crate::theme::parse_stored_themes(&crate::Services::load(stored, crate::CUSTOM_THEMES_KEY).unwrap_or_default())
}

#[test]
fn a_customized_theme_is_kept_and_chosen_and_a_later_run_finds_it() {
    use crate::theme::Tokens;
    let (mut harness, stored) = preferences_open(MemoryServices::default());
    harness.get_by_label("Ocean").click();
    harness.run();
    harness.get_by_label("Customize this theme").click();
    harness.run();
    assert_eq!(draft(&mut harness).name, "Ocean (Custom)");
    draft(&mut harness).name = "Mine".to_owned();
    draft(&mut harness).dark.base = egui::Color32::from_rgb(1, 2, 3);
    harness.run();
    harness.get_by_label("Save theme").click();
    harness.run();
    assert_eq!(stored_themes(&stored)[0].name, "Mine");
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    assert_eq!(Tokens::get(&harness.ctx).base, egui::Color32::from_rgb(1, 2, 3));

    let (harness, _) = preferences_open(stored.sharing_values());
    assert_eq!(Tokens::get(&harness.ctx).base, egui::Color32::from_rgb(1, 2, 3));
    harness.get_by_label("Mine");
    harness.get_by_label("Edit theme");
}

#[test]
fn a_colour_being_edited_shows_at_once_over_the_systems_accent_until_cancelled() {
    use crate::theme::Tokens;
    let purple = egui::Color32::from_rgb(111, 86, 168);
    let (mut harness, stored) = preferences_open(MemoryServices::with_accent([111, 86, 168]));
    assert_eq!(Tokens::get(&harness.ctx).primary, purple);
    let before = (*Tokens::get(&harness.ctx)).clone();
    harness.get_by_label("Customize this theme").click();
    harness.run();
    // It starts from what is on screen.
    assert_eq!(draft(&mut harness).dark, before);
    let red = egui::Color32::from_rgb(200, 0, 0);
    draft(&mut harness).dark.primary = red;
    harness.step();
    assert_eq!(Tokens::get(&harness.ctx).primary, red);
    cancel_draft(&mut harness);
    assert_eq!(*Tokens::get(&harness.ctx), before);
    assert!(stored_themes(&stored).is_empty());
}

#[test]
fn saving_a_theme_sets_the_systems_accent_aside_so_its_own_shows() {
    use crate::theme::Tokens;
    let (mut harness, _) = preferences_open(MemoryServices::with_accent([111, 86, 168]));
    harness.get_by_label("Customize this theme").click();
    harness.run();
    let red = egui::Color32::from_rgb(200, 0, 0);
    draft(&mut harness).dark.primary = red;
    harness.run();
    harness.get_by_label("Save theme").click();
    harness.run();
    assert!(harness.state_mut().preferences.as_ref().unwrap().draft.is_none());
    assert_eq!(Tokens::get(&harness.ctx).primary, red);
}

#[test]
fn the_theme_editor_opens_at_its_full_size() {
    let (mut harness, _) = preferences_open(MemoryServices::default());
    harness.get_by_label("Customize this theme").click();
    harness.run();
    let save =
        |harness: &Harness<'static, BigStarApp>| egui_kittest::kittest::NodeT::accesskit_node(&harness.get_by_label("Save theme")).bounding_box();
    let opened = save(&harness);
    for _ in 0..6 {
        harness.step();
    }
    assert_eq!(save(&harness), opened);
    let rect = |title| crate::dialogs::window_rect(&harness.ctx, title).unwrap();
    assert!(!rect("Edit theme").intersects(rect("Preferences")), "{:?} on {:?}", rect("Edit theme"), rect("Preferences"));
}

#[test]
fn the_other_modes_colours_can_be_edited_and_preferences_returns_to_its_own() {
    use crate::theme::Tokens;
    let (mut harness, _) = preferences_open(MemoryServices::default());
    harness.get_by_label("Customize this theme").click();
    harness.run();
    harness.get_by_label("Light colours").click();
    harness.run();
    assert!(!Tokens::get(&harness.ctx).dark);
    harness.get_by_label("Save theme").click();
    harness.run();
    assert!(Tokens::get(&harness.ctx).dark);
}

#[test]
fn going_from_one_tab_of_preferences_to_the_other_moves_nothing() {
    let (mut harness, _) = preferences_open(MemoryServices::default());
    let window = |harness: &Harness<'static, BigStarApp>| crate::dialogs::window_rect(&harness.ctx, "Preferences").unwrap();
    let appearance = window(&harness);
    harness.get_by_label("General").click();
    harness.run();
    assert_eq!(window(&harness), appearance);
    harness.get_by_label("This project: Demo");
}

#[test]
fn on_a_small_screen_preferences_keeps_its_buttons_with_the_import_box_open() {
    let app = BigStarApp::with_connection(Box::new(MemoryServices::default()), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1000.0, 600.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    for label in ["File", "Preferences…", "Appearance", "Import"] {
        harness.get_by_label(label).click();
        harness.run();
    }
    let screen = harness.ctx.content_rect();
    let window = crate::dialogs::window_rect(&harness.ctx, "Preferences").unwrap();
    assert!(screen.contains_rect(window), "{window:?} in {screen:?}");
    let cancel = harness.get_by_label("Cancel");
    let bounds = egui_kittest::kittest::NodeT::accesskit_node(&cancel).bounding_box().unwrap();
    assert!(bounds.y1 as f32 <= screen.bottom() && bounds.y1 as f32 <= window.bottom(), "{bounds:?} in {window:?}");
}

#[test]
fn preferences_can_be_saved_only_with_something_to_save() {
    let disabled = |harness: &Harness<'static, BigStarApp>| {
        egui_kittest::kittest::NodeT::accesskit_node(&harness.get_all_by_label("Save").last().unwrap()).is_disabled()
    };
    let (mut harness, _) = preferences_open(MemoryServices::default());
    assert!(disabled(&harness));
    harness.get_by_label("Ocean").click();
    harness.run();
    assert!(!disabled(&harness));
    harness.get_by_label("Default").click();
    harness.run();
    assert!(disabled(&harness));
}

#[test]
fn escape_cancels_preferences_or_only_the_theme_being_edited() {
    let (mut harness, stored) = preferences_open(MemoryServices::default());
    harness.get_by_label("Customize this theme").click();
    harness.run();
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.state().preferences.as_ref().is_some_and(|preferences| preferences.draft.is_none()));
    assert!(stored_themes(&stored).is_empty());

    harness.get_by_label("Ocean").click();
    harness.run();
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.state().preferences.is_none());
    assert_eq!(crate::Services::load(&stored, crate::THEME_KEY), None);
}

#[test]
fn escape_leaves_a_field_or_a_list_before_it_cancels_preferences() {
    let (mut harness, _) = preferences_open(MemoryServices::default());
    harness.get_by_label("Import").click();
    harness.run();
    harness.get_by_label("Theme JSON").click();
    harness.run();
    assert!(harness.ctx.text_edit_focused());
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.state().preferences.is_some());
    assert!(!harness.ctx.text_edit_focused());

    harness.get_by_label("General").click();
    harness.run();
    harness
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|node| egui_kittest::kittest::NodeT::accesskit_node(node).value().as_deref() == Some("English"))
        .expect("the language list")
        .click();
    harness.run();
    assert!(harness.query_by_label("Português (Portugal)").is_some());
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.query_by_label("Português (Portugal)").is_none());
    assert!(harness.state().preferences.is_some());
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.state().preferences.is_none());
}

#[test]
fn closing_preferences_waits_while_a_theme_is_being_edited() {
    let (mut harness, _) = preferences_open(MemoryServices::default());
    harness.get_by_label("Customize this theme").click();
    harness.run();
    draft(&mut harness).name = "Mine".to_owned();
    let window = crate::dialogs::window_rect(&harness.ctx, "Preferences").unwrap();
    harness
        .get_all_by_label("Close")
        .find(|node| {
            let bounds = egui_kittest::kittest::NodeT::accesskit_node(node).bounding_box().unwrap();
            window.contains(egui::pos2(bounds.x0 as f32, bounds.y0 as f32))
        })
        .expect("the window's close button")
        .click();
    harness.run();
    assert_eq!(draft(&mut harness).name, "Mine");
}

#[test]
fn a_custom_theme_can_be_edited_duplicated_and_deleted_and_a_built_in_one_only_customized() {
    let services = MemoryServices::default();
    let mine = r#"[{"id":"custom-1","name":"Mine","darkTokens":{"base":"1 2 3"}}]"#;
    crate::Services::store(&services, crate::CUSTOM_THEMES_KEY, mine);
    crate::Services::store(&services, crate::THEME_KEY, "dark light:custom-1 dark:custom-1 own-accent");
    let (mut harness, _) = preferences_open(services);
    assert!(harness.query_by_label("Customize this theme").is_none());
    harness.get_by_label("Edit theme");
    harness.get_by_label("Delete theme");
    harness.get_by_label("Duplicate theme").click();
    harness.run();
    assert_eq!(draft(&mut harness).name, "Mine (Copy)");
    assert_eq!(draft(&mut harness).editing, None);
    cancel_draft(&mut harness);

    harness.get_by_label("Ocean").click();
    harness.run();
    harness.get_by_label("Customize this theme");
    for absent in ["Edit theme", "Duplicate theme", "Delete theme"] {
        assert!(harness.query_by_label(absent).is_none(), "{absent}");
    }
}

#[test]
fn a_theme_is_exported_to_a_file_and_imported_from_one() {
    use crate::theme::Tokens;
    let services = MemoryServices::default();
    let shelf = services.shelf.clone();
    let (mut harness, stored) = preferences_open(services);
    harness.get_by_label("Midnight").click();
    harness.run();
    harness.get_by_label("Export").click();
    harness.run();
    harness.get_by_label("Save as file…").click();
    harness.run();
    let (name, bytes) = shelf.lock().unwrap().saved.pop().unwrap();
    assert_eq!(name, "bigstar-theme-midnight.json");
    let midnight = (*Tokens::get(&harness.ctx)).clone();

    harness.get_by_label("Ocean").click();
    harness.run();
    shelf.lock().unwrap().to_open.push_back((name, bytes));
    harness.get_by_label("Import").click();
    harness.run();
    harness.get_by_label("Choose file…").click();
    harness.run();
    // It goes by another name than the family it came from, and is what is now chosen.
    assert_eq!(stored_themes(&stored)[0].name, "Midnight (2)");
    harness.get_by_label("Midnight (2)");
    harness.get_by_label("Imported “Midnight (2)”.");
    assert_eq!(*Tokens::get(&harness.ctx), midnight);
}

#[test]
fn a_paste_that_is_no_theme_says_why_and_stays_to_be_corrected() {
    use crate::theme::Tokens;
    let (mut harness, stored) = preferences_open(MemoryServices::default());
    harness.get_by_label("Import").click();
    harness.run();
    harness.state_mut().preferences.as_mut().unwrap().import_text = r#"{"name":"Mine"}"#.to_owned();
    harness.run();
    harness.get_by_label("Import theme").click();
    harness.run();
    harness.get_by_label("Import failed: This theme has no colours.");
    assert_eq!(harness.state_mut().preferences.as_ref().unwrap().import_text, r#"{"name":"Mine"}"#);
    assert!(stored_themes(&stored).is_empty());

    harness.state_mut().preferences.as_mut().unwrap().import_text = r#"{"name":"Mine","darkTokens":{"base":"1 2 3"}}"#.to_owned();
    harness.run();
    harness.get_by_label("Import theme").click();
    harness.run();
    assert_eq!(Tokens::get(&harness.ctx).base, egui::Color32::from_rgb(1, 2, 3));
    assert_eq!(harness.state_mut().preferences.as_ref().unwrap().import_text, "");
}

#[test]
fn a_long_paste_scrolls_in_its_box_and_leaves_the_window_as_it_was() {
    let (mut harness, _) = preferences_open(MemoryServices::default());
    harness.get_by_label("Import").click();
    harness.run();
    let window = |harness: &Harness<'static, BigStarApp>| crate::dialogs::window_rect(&harness.ctx, "Preferences").unwrap();
    let empty = window(&harness);
    let file = crate::theme::theme_file(crate::theme::all_themes(&[]).next().unwrap()).unwrap();
    harness.state_mut().preferences.as_mut().unwrap().import_text = file;
    harness.run();
    for _ in 0..6 {
        harness.step();
    }
    assert_eq!(window(&harness), empty);
    assert!(harness.ctx.content_rect().contains_rect(window(&harness)));
}

#[test]
fn deleting_the_theme_in_use_asks_first_and_falls_back_on_the_default() {
    use crate::theme::{Theme, Tokens};
    let services = MemoryServices::default();
    let mine = r#"[{"id":"custom-1","name":"Mine","darkTokens":{"base":"1 2 3"}}]"#;
    crate::Services::store(&services, crate::CUSTOM_THEMES_KEY, mine);
    crate::Services::store(&services, crate::THEME_KEY, "dark light:custom-1 dark:custom-1 own-accent");
    let (mut harness, stored) = preferences_open(services);
    assert_eq!(Tokens::get(&harness.ctx).base, egui::Color32::from_rgb(1, 2, 3));
    harness.get_by_label("Delete theme").click();
    harness.run();
    harness.get_by_label("Keep").click();
    harness.run();
    assert_eq!(stored_themes(&stored).len(), 1);
    harness.get_by_label("Delete theme").click();
    harness.run();
    harness.get_by_label("Delete").click();
    harness.run();
    assert!(stored_themes(&stored).is_empty());
    let fallen_back = Theme { system_accent: false, ..Theme::default() };
    assert_eq!(*Tokens::get(&harness.ctx), fallen_back.tokens(&[], true, None));
    // The saved choice no longer names it, even if Preferences is cancelled.
    assert_eq!(crate::Services::load(&stored, crate::THEME_KEY), Some(fallen_back.stored()));
    assert!(harness.query_by_label("Edit theme").is_none());
}

#[test]
fn cancelling_preferences_keeps_a_saved_theme_but_not_the_choice_of_it() {
    use crate::theme::{Theme, Tokens};
    let (mut harness, stored) = preferences_open(MemoryServices::default());
    harness.get_by_label("Customize this theme").click();
    harness.run();
    draft(&mut harness).name = "Mine".to_owned();
    draft(&mut harness).dark.base = egui::Color32::from_rgb(1, 2, 3);
    harness.run();
    harness.get_by_label("Save theme").click();
    harness.run();
    harness.get_by_label("Cancel").click();
    harness.run();
    assert_eq!(*Tokens::get(&harness.ctx), Theme::default().tokens(&[], true, None));
    assert_eq!(crate::Services::load(&stored, crate::THEME_KEY), None);
    assert_eq!(stored_themes(&stored)[0].name, "Mine");
}

#[test]
fn preferences_choose_the_language_here_and_the_projects_autosave_and_backups_on_the_host() {
    let services = MemoryServices::default();
    let stored = services.sharing_values();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_by_label("File").click();
    harness.run();
    harness.get_by_label("Preferences…").click();
    harness.run();
    harness
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|node| egui_kittest::kittest::NodeT::accesskit_node(node).value().as_deref() == Some("English"))
        .expect("the language list")
        .click();
    harness.run();
    harness.get_by_label("Português (Portugal)").click();
    harness.run();
    if let Some(preferences) = harness.state_mut().preferences.as_mut() {
        preferences.autosave_minutes = 5;
        preferences.backups_kept = 3;
    }
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    // The menus read in Portuguese now, and the choice is kept for the next run.
    harness.get_by_label("Ferramentas");
    harness.get_by_label("Ver");
    harness.get_by_label("Sistema de ficheiros");
    assert_eq!(crate::Services::load(&stored, crate::LANGUAGE_KEY).as_deref(), Some("pt"));
    let settings = harness.state().session().unwrap().settings.clone().unwrap();
    assert_eq!((settings.autosave_minutes, settings.backups_kept), (5, 3));
    let again = BigStarApp::new(Box::new(stored.sharing_values()));
    assert_eq!(again.language, crate::Language::from_code("pt"));
}

/// The app on `connection`, with the shelf that stands for its file dialogs.
fn harness_with_shelf(connection: DemoConnection) -> (Harness<'static, BigStarApp>, std::sync::Arc<std::sync::Mutex<crate::services::FileShelf>>) {
    let services = MemoryServices::default();
    let shelf = services.shelf.clone();
    let app = BigStarApp::with_connection(Box::new(services), Box::new(connection));
    let harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    (harness, shelf)
}

#[test]
fn a_rom_opened_directly_has_no_builds_variants_or_glue() {
    let (mut harness, shelf) = harness_with_shelf(DemoConnection::without_workspace());
    harness.run();
    // As the desktop's Open ROM leaves it: a ROM on this machine, by the path the file dialog gave, on a host with no
    // workspace.
    harness.state_mut().session_mut().unwrap().open_rom("/roms/rom.nds");
    harness.run();
    harness.run();
    assert!(harness.state().session().unwrap().rom_mode());
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run();
    harness.run();

    // The ROM is the whole connection: one line of the File menu closes it, and there is no workspace to go back to.
    harness.get_by_label("File").click();
    harness.run();
    assert_eq!(harness.get_all_by_label("Close ROM").count(), 1);
    assert!(harness.query_by_label("Close project").is_none());
    harness.key_press(egui::Key::Escape);
    harness.run();
    for absent in ["Run Patcher", "Variant:", "Build", "Level Data", "Save to module", "Download ROM", "Close Workspace", "Disconnect"] {
        assert!(harness.query_by_label(absent).is_none(), "{absent} is shown for a ROM edited directly");
    }
    assert!(harness.get_all_by_label("Properties").next().is_some());

    // Save ROM As asks the file dialog where, and the title follows the new file.
    shelf.lock().unwrap().paths.push_back("/roms/copy.nds".to_owned());
    harness.get_by_label("Save ROM As…").click();
    harness.run();
    harness.run();
    assert_eq!(harness.state().session().unwrap().project.as_ref().map(|p| p.name.as_str()), Some("copy.nds"));

    // Closing the ROM ends the connection rather than leaving a page with nothing on it.
    harness.get_by_label("File").click();
    harness.run();
    harness.get_by_label("Close ROM").click();
    harness.run();
    assert!(harness.state().session().is_none());
}

#[test]
fn a_connection_without_a_workspace_uploads_a_rom_and_downloads_it_again() {
    let (mut harness, shelf) = harness_with_shelf(DemoConnection::without_workspace());
    harness.run();
    // No projects to list: the screen offers an upload, and there is nothing to close yet but the connection.
    harness.get_by_label("Disconnect");
    shelf.lock().unwrap().to_open.push_back(("My Game.nds".to_owned(), vec![7; 10]));
    harness.get_by_label("Upload ROM…").click();
    harness.run();
    harness.run();
    let session = harness.state().session().unwrap();
    assert!(session.uploaded() && session.upload.is_none());
    assert_eq!(session.project.as_ref().map(|p| p.name.as_str()), Some("My Game.nds"));
    // An uploaded ROM has no path on the host, but it is a ROM: its levels open.
    assert!(harness.query_by_label("This project has no ROM, so no level can be opened.").is_none());
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run();
    harness.run();
    for absent in ["Run Patcher", "Save ROM As…", "Save to module"] {
        assert!(harness.query_by_label(absent).is_none(), "{absent} is shown for an uploaded ROM");
    }

    // A save lives only in the host's memory until a download takes it.
    harness.state_mut().session_mut().unwrap().save_level(1);
    harness.run();
    harness.run();
    assert!(harness.state().session().unwrap().undownloaded);
    harness.get_by_label("Download ROM •").click();
    harness.run();
    harness.run();
    harness.run();
    assert_eq!(shelf.lock().unwrap().saved.pop(), Some(("rom.nds".to_owned(), b"DEMO ROM BYTES".to_vec())));
    assert!(!harness.state().session().unwrap().undownloaded);
    harness.get_by_label("Download ROM");
}

#[test]
fn an_ncpatcher_project_keeps_its_builds_and_variants() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    harness.get_by_label("File").click();
    harness.run();
    for present in ["Run Patcher", "Variant:", "Build", "Level Data", "Close Workspace", "Close project"] {
        harness.get_by_label(present);
    }
    for absent in ["Save ROM As…", "Close ROM", "Disconnect"] {
        assert!(harness.query_by_label(absent).is_none(), "{absent} is shown for an NCPatcher project");
    }
    // A project with a usable clean ROM does not ask for one.
    assert!(harness.query_by_label("Use This ROM").is_none());
}

#[test]
fn a_project_without_a_clean_rom_asks_for_one() {
    let mut harness = canvas_on(DemoConnection::without_clean_rom(), Vec2::new(1500.0, 800.0));
    harness.get_by_label("This project has no clean ROM to build from yet.");
    assert_eq!(harness.state().session().unwrap().project.as_ref().unwrap().rom_path, None);
    harness.get_by_label("clean.nds").click();
    harness.run();
    harness.get_by_label("Use This ROM").click();
    harness.run();
    harness.run();
    let settings = harness.state().session().unwrap().settings.clone().unwrap();
    assert_eq!((settings.clean_rom.as_str(), settings.clean_rom_problem), ("demo/clean.nds", None));
    assert!(harness.query_by_label("Use This ROM").is_none(), "the question closes once it is answered");
    // The project reads the ROM now, rather than going on as if none had been chosen.
    let project = harness.state().session().unwrap().project.clone().unwrap();
    assert_eq!(project.rom_path.as_deref(), Some("demo/clean.nds"));
    assert!(harness.query_by_label("This project has no ROM, so no level can be opened.").is_none());
}

#[test]
fn closing_every_tab_leaves_an_empty_well_that_takes_new_ones() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    harness.state_mut().session_mut().unwrap().open_level("A01_2");
    harness.run();
    let documents = harness.state().workspace.documents();
    assert_eq!(documents.len(), 2);
    for level in documents {
        let app = harness.state_mut();
        let (workspace, session) = (&mut app.workspace, app.session.as_mut().unwrap());
        workspace.close_document(session, level);
        harness.run();
    }
    // The Preview tab closes like any other, and with it the last tab: egui_dock empties its main surface then.
    let workspace = &mut harness.state_mut().workspace;
    let preview = workspace.dock.find_tab(&crate::workspace::DocTab::Preview).expect("the Preview tab");
    workspace.dock.remove_tab(preview);
    harness.run();
    harness.run();
    assert!(harness.state().workspace.documents().is_empty());
    // And a level opened afterwards finds somewhere to go.
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run();
    harness.run();
    assert_eq!(harness.state().workspace.documents().len(), 1);
}

#[test]
fn the_menu_bar_opens_its_menus_under_the_pointer() {
    let mut harness = canvas_on(DemoConnection::new(), Vec2::new(1200.0, 600.0));
    // Coming onto a title opens its menu, with no press, from the first point egui counts as on it: a pointer that
    // creeps up stays a frame or more in the margin just outside the button.
    let file = harness.get_by_label("File").rect();
    for x in [file.left() - 3.0, file.left() - 2.0, file.left() - 1.0, file.left() + 2.0] {
        harness.event(egui::Event::PointerMoved(egui::pos2(x, file.center().y)));
        harness.step();
    }
    harness.run();
    assert!(harness.query_by_label("Preferences…").is_some());
    // Going down into it keeps it.
    harness.get_by_label("Preferences…").hover();
    harness.run();
    assert!(harness.query_by_label("Preferences…").is_some());
    // Moving along the bar swaps it for the next one.
    harness.get_by_label("Edit").hover();
    harness.run();
    assert!(harness.query_by_label("Preferences…").is_none());
    assert!(harness.query_by_label("Find Sprite…").is_some());
    // A press on the title keeps the menu open rather than closing what the pointer opened.
    harness.get_by_label("Edit").click();
    harness.run();
    assert!(harness.query_by_label("Find Sprite…").is_some());
    // Escape closes it, and it stays closed under a pointer that has not moved.
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.query_by_label("Find Sprite…").is_none());
    // Coming back onto it opens it again, and leaving both the title and the menu closes it.
    harness.event(egui::Event::PointerMoved(egui::pos2(600.0, 400.0)));
    harness.run();
    harness.get_by_label("Edit").hover();
    harness.run();
    assert!(harness.query_by_label("Find Sprite…").is_some());
    harness.event(egui::Event::PointerMoved(egui::pos2(600.0, 400.0)));
    harness.run();
    assert!(harness.query_by_label("Find Sprite…").is_none());
}

/// Content that cannot shrink with a side panel kept the panel's width while it was drawn only as wide as it was dragged,
/// leaving a black bar between the two.
#[test]
fn side_panels_shrink_as_far_as_they_are_dragged_whatever_tab_is_in_front() {
    let mut harness = level_with(LevelEntityInsertions::default());
    // Names longer than the panel is dragged to, in a world opened to show its levels and their areas.
    let world = &mut harness.state_mut().session_mut().unwrap().level_list.root.groups[0];
    world.name = "Mario vs. Luigi Multicard Courses".to_owned();
    world.levels[0].display_name = "A level with a long name".to_owned();
    world.levels[0].areas[0].display_name = "An area with a long name".to_owned();
    harness.run();
    harness.get_by_label("Mario vs. Luigi Multicard Courses").click();
    harness.run();
    harness.get_by_label("An area with a long name");
    for (panel, tab) in [("left", "Levels"), ("left", "Palette"), ("left", "Filesystem"), ("properties", "Level Data"), ("properties", "Properties")]
    {
        harness.get_all_by_label(tab).next().unwrap().click();
        harness.run();
        let width =
            |harness: &Harness<'_, BigStarApp>| egui::containers::panel::PanelState::load(&harness.ctx, egui::Id::new(panel)).unwrap().size().x;
        let rect = egui::containers::panel::PanelState::load(&harness.ctx, egui::Id::new(panel)).unwrap().outer_rect;
        let (edge, inward) = if panel == "left" { (rect.right(), -1.0) } else { (rect.left(), 1.0) };
        let at = |step: f32| Pos2::new(edge + inward * step * 12.0, 400.0);
        harness.hover_at(at(0.0));
        harness.run();
        button(&harness, at(0.0), PointerButton::Primary, true, Modifiers::NONE);
        for step in 1..=24 {
            harness.hover_at(at(step as f32));
            harness.run();
        }
        button(&harness, at(24.0), PointerButton::Primary, false, Modifiers::NONE);
        harness.run();
        assert!(width(&harness) < 120.0, "{tab} keeps the {panel} panel {} wide", width(&harness));
    }
}

/// egui fits a panel to what it holds: with no level open the Palette tab is one line of text, and the panel's edge
/// came back to where that line wrapped rather than where it was dragged.
#[test]
fn a_side_panel_holding_only_text_stays_as_wide_as_it_is_dragged() {
    let mut harness = harness();
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_by_label("Palette").click();
    harness.run();
    let edge = egui::containers::panel::PanelState::load(&harness.ctx, egui::Id::new("left")).unwrap().outer_rect.right();
    let at = |x: f32| Pos2::new(x, 400.0);
    harness.hover_at(at(edge));
    harness.run();
    button(&harness, at(edge), PointerButton::Primary, true, Modifiers::NONE);
    for step in 1..=20 {
        harness.hover_at(at(edge + step as f32 * 10.0));
        harness.run();
    }
    button(&harness, at(edge + 200.0), PointerButton::Primary, false, Modifiers::NONE);
    harness.run();
    let right = egui::containers::panel::PanelState::load(&harness.ctx, egui::Id::new("left")).unwrap().outer_rect.right();
    assert!((right - (edge + 200.0)).abs() < 2.0, "dragged to {} but the panel ends at {right}", edge + 200.0);
}

/// The Filesystem dock as a project fills it: a warning, an error, a long module name, folders open and a file picked.
/// None of it may hold the dock wider than it is dragged.
#[test]
fn the_filesystem_dock_shrinks_as_far_as_it_is_dragged_however_full() {
    let (mut harness, _) = filesystem();
    {
        let app = harness.state_mut();
        let listing = app.session_mut().unwrap().filesystem.as_mut().unwrap();
        listing.pending = true;
        listing.error = Some("ncpatcher.json was not found in the project folder, so nothing can be planned".to_owned());
        listing.modules.push(bigstar_protocol::ModuleChoice { key: "long".to_owned(), name: "A module with a rather long name".to_owned() });
        listing.active_module = "long".to_owned();
        app.files.expanded.insert("course".to_owned());
        app.files.expanded.insert("dat".to_owned());
        app.files.selected = Some("course/A01_1.bin".to_owned());
    }
    harness.run();
    harness.get_by_label("Columns");
    let panel = |harness: &Harness<'_, BigStarApp>| egui::containers::panel::PanelState::load(&harness.ctx, egui::Id::new("left")).unwrap();
    let edge = panel(&harness).outer_rect.right();
    let at = |step: f32| Pos2::new(edge - step * 12.0, 400.0);
    harness.hover_at(at(0.0));
    harness.run();
    button(&harness, at(0.0), PointerButton::Primary, true, Modifiers::NONE);
    for step in 1..=24 {
        harness.hover_at(at(step as f32));
        harness.run();
    }
    button(&harness, at(24.0), PointerButton::Primary, false, Modifiers::NONE);
    harness.run();
    assert!(panel(&harness).size().x < 120.0, "the dock stays {} wide", panel(&harness).size().x);
}

/// An iQue DS ROM is an `.ids`, and keeps that name when it is saved again.
#[test]
fn ique_roms_are_roms_and_keep_their_extension() {
    use crate::services::{is_rom_name, rom_extension};
    assert!(is_rom_name("game.nds") && is_rom_name("New Super Mario Bros. (China).IDS"));
    assert!(!is_rom_name("notes.txt") && !is_rom_name("nds"));
    assert_eq!(rom_extension("China.ids"), "ids");
    assert_eq!(rom_extension("game.NDS"), "nds");
    assert_eq!(rom_extension("rom"), "nds");
}

/// Play on a world map plays the world's song with it, which is not heard when muted or when the map is not drawn,
/// and gives way to the Music & Sound tab's player.
#[test]
fn a_world_maps_song_plays_with_it() {
    let services = Speakers::default();
    let playing = services.playing.clone();
    // What an earlier version kept: Play is off all the same when the map opens.
    crate::Services::store(&services, "world_map_play", "on");
    let app = BigStarApp::with_connection(Box::new(services), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.get_all_by_label("World Maps").next().unwrap().click();
    harness.step();
    harness.get_all_by_label("World 2").next().unwrap().click();
    for _ in 0..4 {
        harness.step();
    }
    // The loudest of the next tenth of a second, or nothing when nothing plays.
    let loudest = || {
        let mut frames = vec![[0.0f32; 2]; 4800];
        playing.lock().unwrap().as_mut().map(|fill| {
            fill(&mut frames, 48_000);
            frames.iter().flatten().fold(0.0f32, |most, side| most.max(side.abs()))
        })
    };
    let view = |harness: &Harness<'static, BigStarApp>| harness.state().workspace.world_maps.as_ref().map(|(_, view)| (view.playing, view.sway()));
    assert_eq!((view(&harness), loudest()), (Some((false, None)), None));
    let panel = |harness: &Harness<'static, BigStarApp>| harness.query_by_label("Level Data").is_some();
    assert!(!panel(&harness), "a world map has no level's properties");
    harness.get_by_label("Play").click();
    for _ in 0..4 {
        harness.step();
    }
    // A quarter as loud as can be until the slider says otherwise.
    let quiet = loudest().unwrap();
    assert!(quiet > 0.0 && harness.state().workspace.world_maps.as_ref().unwrap().1.volume == Some(0.25));
    harness.get_by_label("25%");
    harness.state_mut().workspace.world_maps.as_mut().unwrap().1.volume = Some(1.0);
    harness.step();
    assert!(loudest().unwrap() > 0.02 && loudest().unwrap() > quiet * 4.0);
    harness.step();
    assert!(matches!(view(&harness), Some((true, Some(_)))), "the song times the scenery");
    assert!(harness.state().session().unwrap().notice.is_none());
    // Muted, the song goes on unheard.
    harness.get_by_label("Mute").click();
    harness.step();
    harness.step();
    assert_eq!(loudest(), Some(0.0));
    assert!(harness.query_by_label("100%").is_none(), "nothing to set while muted");
    harness.get_by_label("Mute").click();
    harness.step();
    harness.step();
    assert!(loudest().unwrap() > 0.02);
    // A map that is not drawn again falls silent within the second, and is heard again when it is.
    let heard: Vec<f32> = (0..8).map(|_| loudest().unwrap()).collect();
    assert!(heard[7] == 0.0 && heard[0] > 0.0, "{heard:?}");
    harness.step();
    assert!(loudest().unwrap() > 0.02);
    // The Music & Sound tab's player takes over, and the map's song does not come back by itself.
    harness.get_by_label("Music & Sound").click();
    harness.step();
    harness.get_by_label("0 – MvsL Stage (BGM_DEMO)").click();
    harness.step();
    harness.step();
    assert!(!panel(&harness), "nor has a sound");
    harness.get_by_label("Play").click();
    for _ in 0..3 {
        harness.step();
    }
    assert!(loudest().unwrap() > 0.02, "the tab's player is heard");
    harness.get_all_by_label("World Maps").next().unwrap().click();
    harness.step();
    harness.get_all_by_label("World 2").next().unwrap().click();
    for _ in 0..3 {
        harness.step();
    }
    assert!(matches!(view(&harness), Some((true, None))), "{:?}", view(&harness));
    // Pressing Play on the map again stops the tab's player and starts the song.
    harness.get_by_label("Play").click();
    harness.step();
    harness.get_by_label("Play").click();
    for _ in 0..4 {
        harness.step();
    }
    assert!(matches!(view(&harness), Some((true, Some(_)))) && loudest().unwrap() > 0.02);
    assert!(!harness.state().workspace.sounds.playing());

    // A game that is started is heard instead of either, and falls silent for as long as one of them is played.
    let speaks = |harness: &Harness<'static, BigStarApp>| {
        let simulation = harness.state().session().unwrap().simulation.as_ref().unwrap();
        matches!(simulation.speakers, Some(Ok(_)))
    };
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run_steps(6);
    harness.state_mut().session_mut().unwrap().simulate();
    harness.run_steps(3);
    assert!(speaks(&harness) && panel(&harness), "a level's properties are back with it");
    harness.get_all_by_label("World Maps").next().unwrap().click();
    harness.step();
    harness.get_all_by_label("World 2").next().unwrap().click();
    harness.run_steps(4);
    assert!(speaks(&harness) && matches!(view(&harness), Some((true, None))), "the song does not come back by itself");
    harness.get_by_label("Play").click();
    harness.step();
    harness.get_by_label("Play").click();
    harness.run_steps(4);
    assert!(!speaks(&harness) && matches!(view(&harness), Some((true, Some(_)))));
    harness.get_by_label("Mute").click();
    harness.run_steps(3);
    assert!(speaks(&harness), "a muted song leaves the speakers to the game");
}

#[test]
fn a_world_map_opens_from_its_tab_is_edited_undone_and_saved() {
    let app = BigStarApp::with_connection(Box::new(MemoryServices::default()), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    let open = |harness: &mut Harness<'static, BigStarApp>| {
        // The left panel's tab comes before the editor's own.
        harness.get_all_by_label("World Maps").next().unwrap().click();
        harness.run();
        harness.get_all_by_label("World 2").next().unwrap().click();
        harness.run();
        harness.run();
    };
    open(&mut harness);
    {
        let (doc, view) = harness.state_mut().workspace.world_maps.as_mut().expect("the editor opened");
        assert_eq!(view.world, 1);
        assert!(!doc.dirty());
        view.picked = Some(crate::world_map::Picked::Node(1));
    }
    harness.run();
    harness.get_by_label("Node 1 – Level 1");
    harness.get_by_label("Sets the bridge state").click();
    harness.run();
    use crate::history::Undoable;
    let bits = |harness: &Harness<'static, BigStarApp>| harness.state().workspace.world_maps.as_ref().unwrap().0.maps.worlds[1].nodes[1].bits;
    assert_eq!(bits(&harness), 0x89);
    let doc = &mut harness.state_mut().workspace.world_maps.as_mut().unwrap().0;
    assert!(doc.can_undo(), "a change in the panel is an undo step");
    doc.undo();
    assert_eq!(bits(&harness), 0x9);
    harness.state_mut().workspace.world_maps.as_mut().unwrap().0.redo();
    harness.run();
    assert!(harness.state().workspace.world_maps.as_ref().unwrap().0.dirty());
    // Closing the tab asks first, and staying keeps the edits.
    harness.state_mut().workspace.asking_close_world_maps = true;
    harness.run();
    harness.get_by_label_contains("The world maps have changes that were not saved.");
    harness.get_by_label("Stay").click();
    harness.run();
    assert!(harness.state().unsaved(), "nor is the app closed unasked");
    assert_eq!(bits(&harness), 0x89);
    // The toolbar's own buttons step back through every edit and forward again; an edit after a step back ends Redo.
    let press = |harness: &mut Harness<'static, BigStarApp>, label: &str| {
        harness.get_all_by_label(label).last().unwrap().click();
        harness.run();
    };
    press(&mut harness, "Cutscene 4");
    assert_eq!(bits(&harness), 0xc9);
    press(&mut harness, "Undo");
    assert_eq!(bits(&harness), 0x89);
    press(&mut harness, "Undo");
    assert_eq!(bits(&harness), 0x9, "a second Undo goes a step further back");
    press(&mut harness, "Redo");
    press(&mut harness, "Redo");
    assert_eq!(bits(&harness), 0xc9);
    press(&mut harness, "Undo");
    press(&mut harness, "Cutscene 3");
    assert_eq!(bits(&harness), 0xa9);
    assert!(!harness.state().workspace.world_maps.as_ref().unwrap().0.can_redo());
    press(&mut harness, "Undo");
    assert_eq!(bits(&harness), 0x89);
    // A node dragged on the map lands on the grid of four, and the whole drag is one undo step.
    let node = |harness: &Harness<'static, BigStarApp>| harness.state().workspace.world_maps.as_ref().unwrap().0.maps.worlds[1].nodes[0].position;
    assert_eq!(node(&harness), [-288, 0, 0]);
    let from = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-288, 0);
    // The view is tipped, so the node is dragged to where a point further up the ground is seen.
    let to = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-258, 17);
    // A drag that begins on a node not yet picked pans the map and leaves the node where it was.
    harness.state_mut().workspace.world_maps.as_mut().unwrap().1.picked = None;
    drag(&mut harness, from, to, Modifiers::NONE);
    assert_eq!(node(&harness), [-288, 0, 0]);
    let from = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-288, 0);
    assert!((from - to).length() < 1.0, "the map went with the pointer");
    let to = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-257, 17);
    click(&mut harness, from, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(harness.state().workspace.world_maps.as_ref().unwrap().1.picked, Some(crate::world_map::Picked::Node(0)));
    drag(&mut harness, from, to, Modifiers::NONE);
    assert_eq!(node(&harness), [-256, 0, 16]);
    harness.state_mut().workspace.world_maps.as_mut().unwrap().0.undo();
    assert_eq!(node(&harness), [-288, 0, 0]);
    // Turned a quarter, half way round, and seen from below, the node is still picked where it is seen and lands
    // where it is dragged to.
    for (tilt, turn) in [(55.0, 90.0), (40.0, 180.0), (-50.0, -120.0)] {
        harness.state_mut().workspace.world_maps.as_mut().unwrap().1.look(tilt, turn);
        harness.state_mut().workspace.world_maps.as_mut().unwrap().1.picked = None;
        harness.run();
        let from = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-288, 0);
        let to = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-257, 17);
        click(&mut harness, from, PointerButton::Primary, Modifiers::NONE);
        assert_eq!(harness.state().workspace.world_maps.as_ref().unwrap().1.picked, Some(crate::world_map::Picked::Node(0)), "{tilt} {turn}");
        drag(&mut harness, from, to, Modifiers::NONE);
        assert_eq!(node(&harness), [-256, 0, 16], "{tilt} {turn}");
        harness.state_mut().workspace.world_maps.as_mut().unwrap().0.undo();
    }
    // Seen from its edge the ground gives no place to drag to: the node stays.
    harness.state_mut().workspace.world_maps.as_mut().unwrap().1.look(0.0, 30.0);
    harness.run();
    let from = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-288, 0);
    click(&mut harness, from, PointerButton::Primary, Modifiers::NONE);
    drag(&mut harness, from, from + egui::vec2(40.0, 25.0), Modifiers::NONE);
    assert_eq!(node(&harness), [-288, 0, 0]);
    harness.state_mut().workspace.world_maps.as_mut().unwrap().1.look(55.0, 0.0);
    harness.run();
    // Playing what the game moves changes nothing of the maps, and a node is picked and dragged as before.
    let dirty = harness.state().workspace.world_maps.as_ref().unwrap().0.dirty();
    harness.get_by_label("Play").click();
    for _ in 0..5 {
        harness.step();
    }
    // These services have no speakers: that is said, and the scenery is counted off.
    let notice = harness.state().session().unwrap().notice.as_ref().map(|notice| notice.text.clone()).unwrap_or_default();
    assert!(notice.starts_with("The world's song cannot be played"), "{notice}");
    let (doc, view) = harness.state().workspace.world_maps.as_ref().unwrap();
    assert!(view.playing && doc.dirty() == dirty && view.sway().is_none());
    let from = view.screen_of(-288, 0);
    let to = view.screen_of(-257, 17);
    click(&mut harness, from, PointerButton::Primary, Modifiers::NONE);
    drag(&mut harness, from, to, Modifiers::NONE);
    assert_eq!(node(&harness), [-256, 0, 16]);
    harness.state_mut().workspace.world_maps.as_mut().unwrap().0.undo();
    harness.get_by_label("Play").click();
    harness.step();
    harness.step();
    assert!(!harness.state().workspace.world_maps.as_ref().unwrap().1.playing);
    harness.get_all_by_label("Save").last().unwrap().click();
    harness.run();
    harness.run();
    assert!(!harness.state().workspace.world_maps.as_ref().unwrap().0.dirty(), "the host wrote them");
    // Opened again, the maps are what was saved.
    harness.state_mut().workspace.world_maps = None;
    harness.run();
    open(&mut harness);
    assert_eq!(bits(&harness), 0x89);

    // The lists keep their lengths until the project's world map module is on; then a node can be added.
    harness.state_mut().workspace.world_maps.as_mut().unwrap().1.picked = None;
    harness.run();
    assert!(harness.query_by_label("Add node").is_none());
    // The whole world's panel names the two flags the game reads and shows the camera's two views; a flag set there is
    // an edit like any other.
    let flags = |harness: &Harness<'static, BigStarApp>| harness.state().workspace.world_maps.as_ref().unwrap().0.maps.worlds[1].flags;
    harness.get_by_label("Fog").click();
    harness.run();
    assert_eq!(flags(&harness), 2);
    harness.state_mut().workspace.world_maps.as_mut().unwrap().0.undo();
    harness.run();
    assert_eq!(flags(&harness), 0);
    // Maps the host says can only be looked at say why, and are not saved.
    let maps = |harness: &mut Harness<'static, BigStarApp>, read_only| {
        harness.state_mut().workspace.world_maps.as_mut().unwrap().0.maps.read_only = read_only;
    };
    maps(&mut harness, true);
    harness.run();
    assert!(harness.query_by_label_contains("made with Goombatlas").is_some());
    maps(&mut harness, false);
    harness.run();
    assert!(harness.query_by_label_contains("made with Goombatlas").is_none());
    // Imported files that would go over the project's own are asked about, and kept out without a yes.
    {
        let doc = &mut harness.state_mut().workspace.world_maps.as_mut().unwrap().0;
        let file = bigstar_protocol::FileWrite { path: "map/w1_move.nsbca".to_owned(), bytes: vec![1] };
        doc.import(doc.maps.clone(), vec![file], &["map/w1_move.nsbca".to_owned()]);
    }
    harness.run();
    assert!(harness.query_by_label("• map/w1_move.nsbca").is_some());
    harness.get_by_label("Keep the project's files").click();
    harness.run();
    assert!(harness.query_by_label("Replace the project's own files?").is_none());
    assert!(!harness.state().workspace.world_maps.as_ref().unwrap().0.dirty());
    for label in ["Camera", "As played", "Zoomed out", "Field of view"] {
        assert!(harness.query_all_by_label(label).next().is_some(), "{label}");
    }
    harness.get_by_label("Turn on the world map module").click();
    harness.run();
    harness.run();
    harness.run();
    let nodes = |harness: &Harness<'static, BigStarApp>| harness.state().workspace.world_maps.as_ref().unwrap().0.maps.worlds[1].nodes.len();
    let before = nodes(&harness);
    assert!(!harness.state().workspace.world_maps.as_ref().unwrap().0.dirty(), "turning the module on is not an edit");
    // The button is under the list of nodes, in a long panel.
    harness.get_by_label("Add node").scroll_to_me();
    harness.run();
    harness.get_by_label("Add node").click();
    harness.run();
    assert_eq!(nodes(&harness), before + 1);
    // The new node is marked on the lower screen's map a row below the last, and the mark can be moved.
    let marks = |harness: &Harness<'static, BigStarApp>| harness.state().workspace.world_maps.as_ref().unwrap().0.maps.worlds[1].marks.clone();
    assert_eq!((marks(&harness).len(), marks(&harness)[before]), (before + 1, [180, 75]));
    assert!(harness.query_by_label("From position").is_some());
    // The button is at the foot of a long panel.
    harness.get_by_label("Remove node").scroll_to_me();
    harness.run();
    harness.get_by_label("Remove node").click();
    harness.run();
    assert_eq!(nodes(&harness), before);
    assert_eq!(marks(&harness).len(), before);

    // The module's save patch makes room for more of both, and can be taken away again.
    harness.state_mut().workspace.world_maps.as_mut().unwrap().1.picked = None;
    harness.run();
    let most = |harness: &Harness<'static, BigStarApp>| harness.state().workspace.world_maps.as_ref().unwrap().0.maps.most();
    assert_eq!(most(&harness), (25, 30));
    harness.get_by_label("Allow 50 nodes and 60 paths (experimental)").scroll_to_me();
    harness.run();
    harness.get_by_label("Allow 50 nodes and 60 paths (experimental)").click();
    harness.run();
    harness.run();
    harness.run();
    assert_eq!(most(&harness), (50, 60));
    assert!(!harness.state().workspace.world_maps.as_ref().unwrap().0.dirty(), "the save patch is not an edit");
    harness.get_by_label("Go back to 25 nodes and 30 paths").click();
    harness.run();
    harness.run();
    harness.run();
    assert_eq!(most(&harness), (25, 30));

    // In the preview nothing on the map is picked by a click or moved by a drag.
    let at = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-288, 0);
    click(&mut harness, at, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(harness.state().workspace.world_maps.as_ref().unwrap().1.picked, Some(crate::world_map::Picked::Node(0)));
    harness.get_all_by_label("Show").last().unwrap().click();
    harness.run();
    harness.get_by_label("Preview").click();
    harness.run();
    assert_eq!(harness.state().workspace.world_maps.as_ref().unwrap().1.picked, None);
    let at = harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(-288, 0);
    let place = node(&harness);
    click(&mut harness, at, PointerButton::Primary, Modifiers::NONE);
    drag(&mut harness, at, at + Vec2::new(40.0, 0.0), Modifiers::NONE);
    assert_eq!(harness.state().workspace.world_maps.as_ref().unwrap().1.picked, None);
    assert_eq!(node(&harness), place);
    harness.state_mut().workspace.world_maps.as_mut().unwrap().1.preview = false;
    harness.run();

    // A trackpad's two fingers pan the map and leave its zoom; with Cmd (Ctrl elsewhere) they zoom about the pointer.
    let spot = |harness: &Harness<'_, BigStarApp>, x: i32| harness.state().workspace.world_maps.as_ref().unwrap().1.screen_of(x, 0);
    let scroll = |harness: &Harness<'_, BigStarApp>, delta: Vec2, modifiers: Modifiers| {
        harness.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers, phase: egui::TouchPhase::Move });
    };
    let (at, apart) = (spot(&harness, 0), spot(&harness, 100).x - spot(&harness, 0).x);
    harness.hover_at(at);
    harness.run();
    scroll(&harness, Vec2::new(30.0, -20.0), Modifiers::NONE);
    harness.run();
    assert!((spot(&harness, 0) - (at + Vec2::new(30.0, -20.0))).length() < 0.01);
    assert!((spot(&harness, 100).x - spot(&harness, 0).x - apart).abs() < 0.01);
    harness.hover_at(spot(&harness, 0));
    harness.run();
    scroll(&harness, Vec2::new(0.0, 50.0), Modifiers::COMMAND);
    harness.run();
    assert!(spot(&harness, 100).x - spot(&harness, 0).x > apart);
    assert!((spot(&harness, 0) - (at + Vec2::new(30.0, -20.0))).length() < 0.01);
}

/// Simulate is offered only where the host is this app's own, puts what is alive on the level it plays, is given
/// an edit as it plays, and ends with the document.
#[test]
fn a_simulated_level_shows_what_is_alive_until_it_is_closed() {
    let mut without = canvas_on(DemoConnection::new(), Vec2::new(1500.0, 800.0));
    without.state_mut().session_mut().unwrap().local_files = true;
    without.run();
    assert!(without.query_by_label("Simulate").is_none(), "nor does an app without the simulator");

    let app = BigStarApp::with_connection(Box::new(Speakers::default()), Box::new(DemoConnection::new()));
    let mut harness =
        Harness::builder().with_size(Vec2::new(1500.0, 800.0)).with_max_steps(16).build_ui_state(|ui, app: &mut BigStarApp| app.ui(ui), app);
    harness.run();
    harness.state_mut().session_mut().unwrap().open_project("demo");
    harness.run();
    harness.state_mut().session_mut().unwrap().open_level("A01_1");
    harness.run();
    assert!(harness.query_by_label("Simulate").is_none(), "a host elsewhere plays nothing");
    harness.state_mut().session_mut().unwrap().local_files = true;
    harness.run();
    harness.get_by_label("Simulate").click();
    // It repaints for as long as it plays, so the frames are counted out.
    harness.run_steps(6);
    harness.get_by_label("Game screen");
    let live = view(&harness).live.clone().expect("the open level is the one played");
    let first = view(&harness).snapshot.course.sprites[0].clone();
    assert_eq!(live.actors[0].sprite, Some((first.id, first.x, first.y)));

    let session = harness.state_mut().session_mut().unwrap();
    let started = session.simulation.as_ref().unwrap().started.clone();
    let edit = {
        let view = session.level_mut().unwrap();
        view.selection.push(Item::new(Kind::Sprite, 0));
        view.move_edit(Vec2::new(16.0, 0.0)).unwrap()
    };
    session.edit(edit);
    harness.run_steps(6);
    let session = harness.state_mut().session_mut().unwrap();
    let simulation = session.simulation.as_ref().unwrap();
    assert_ne!(simulation.started, started, "given the edit");
    assert_eq!(simulation.state, bigstar_protocol::SimulationState::Running, "and never stopped for it");

    // Pinned, the screen is where the camera is in the level, which keeps it in the middle while it is played.
    harness.get_by_label("Pin to level").click();
    harness.run_steps(6);
    let level = view(&harness);
    let screen = harness.get_by_label("Game screen").rect();
    let camera = level.live.as_ref().unwrap().camera_rect();
    assert_eq!(level.zoom, crate::simulation::SCALE, "a fitted level comes closer");
    assert!((screen.center() - level.canvas.center()).length() < 1.0, "{screen} in {}", level.canvas);
    assert!((screen.size() - camera.size() * level.zoom).length() < 1.0);
    // A click elsewhere is an edit's: the level stays where the person takes it, until the game is gone back to.
    let aside = level.canvas.left_bottom() + Vec2::new(20.0, -20.0);
    harness.hover_at(aside);
    harness.drag_at(aside);
    harness.drop_at(aside);
    harness.run_steps(3);
    harness.state_mut().session_mut().unwrap().level_mut().unwrap().pan.x += 500.0;
    harness.run_steps(3);
    let aside = harness.get_by_label("Game screen").rect();
    assert!(aside.center().x < screen.center().x - 500.0, "{aside} was {screen}");
    harness.get_by_label("Go to the game").click();
    harness.run_steps(4);
    assert!((harness.get_by_label("Game screen").rect().center() - screen.center()).length() < 1.0);
    harness.get_by_label("Pin to level").click();
    harness.run_steps(3);
    assert!(!harness.state_mut().session_mut().unwrap().simulation_options.pinned);
    // A key is chosen by pressing it, arrows included, and does nothing else.
    let count = view(&harness).snapshot.course.sprites.len();
    harness.get_by_label("Controls").click();
    harness.run_steps(3);
    harness.get_by_label("Z").click();
    harness.run_steps(3);
    harness.get_by_label("Press a key");
    harness.key_press(egui::Key::Delete);
    harness.run_steps(3);
    assert_eq!(harness.state().session().unwrap().simulation_options.keys[4], "Delete");
    assert_eq!(view(&harness).snapshot.course.sprites.len(), count);
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
    // The next area the game is in comes forward once, however it was left.
    let session = harness.state_mut().session_mut().unwrap();
    session.simulation_options.follow = true;
    session.simulation.as_mut().unwrap().shown = Some("elsewhere".into());
    harness.run_steps(4);
    let session = harness.state_mut().session_mut().unwrap();
    assert_eq!(session.simulation.as_ref().unwrap().shown, Some(session.level().unwrap().snapshot.area.clone()));
    assert_eq!(session.warped_to, None, "the workspace took it");
    harness.get_by_label("Game screen");

    let session = harness.state_mut().session_mut().unwrap();
    let level = session.active.unwrap();
    session.close_level(level);
    assert!(session.simulation.is_none());
    harness.run();
}
