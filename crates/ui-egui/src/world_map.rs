//! The world map editor: the eight worlds' nodes, the paths between them and what stands beside them, on a map seen
//! from above, with the picked thing's fields in a panel.
//!
//! The game's tables keep their sizes, so nothing here adds or removes a node, a path or an exit; every edit changes a
//! field of a record that is already there. The map is a diagram: nodes are where the game puts them, but a path is
//! drawn straight between its ends, since the curve walked along it is an animation in the world's model files.

use bigstar_formats::{ModelMesh, WORLD_MAP_NO_LEVEL, WorldMap, WorldMapMarker, WorldMapNode, WorldMaps};
use bigstar_protocol::LevelGroup;
use egui::{Align2, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};

use crate::controls::{self, Button, Row};
use crate::history::{History, Snapshots, Undoable};
use crate::i18n::{self, key, tr, tr_n};
use crate::icons;
use crate::pixel_editor::{HistoryButton, history_buttons};
use crate::theme::Tokens;
use crate::world_map_blender;
use crate::world_map_model::{self, Tilt};

/// Something on the map, by its place in its list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picked {
    Node(usize),
    Path(usize),
    Sign(usize),
    Building(usize),
    ToadHouse(usize),
}

pub struct WorldMapDoc {
    pub maps: WorldMaps,
    /// As the host last had them: what Save compares against.
    saved: WorldMaps,
    /// What Save sent, until the host says it is written.
    sent: Option<WorldMaps>,
    /// `move` files changed in Blender, by path, that Save writes with the maps. Undo does not reach them.
    files: std::collections::BTreeMap<String, Vec<u8>>,
    history: History<WorldMaps>,
}

impl WorldMapDoc {
    pub fn new(maps: WorldMaps) -> Self {
        Self { saved: maps.clone(), sent: None, files: Default::default(), maps, history: History::default() }
    }

    pub fn dirty(&self) -> bool {
        self.maps != self.saved || !self.files.is_empty()
    }

    /// The host wrote what Save sent.
    pub fn note_saved(&mut self) {
        if let Some(sent) = self.sent.take() {
            self.saved = sent;
        }
    }
}

impl Snapshots for WorldMapDoc {
    type State = WorldMaps;

    fn history(&self) -> &History<WorldMaps> {
        &self.history
    }

    fn history_mut(&mut self) -> &mut History<WorldMaps> {
        &mut self.history
    }

    fn snapshot(&self) -> WorldMaps {
        self.maps.clone()
    }

    fn restore(&mut self, state: WorldMaps) {
        self.maps = state;
    }
}

pub struct WorldMapView {
    /// The world shown, from 0.
    pub world: usize,
    pub picked: Option<Picked>,
    /// The map point at the middle of the canvas, and how many pixels a map unit is.
    center: Vec2,
    zoom: f32,
    /// The world the view was last fitted to and the canvas size then: another world is fitted when first shown, and
    /// the same one again when the canvas changes size, until the person pans or zooms.
    fitted: Option<(usize, Vec2)>,
    moved: bool,
    /// Where the map was last drawn.
    canvas: Rect,
    /// What a drag is moving, and where it was grabbed relative to its place.
    dragging: Option<(Picked, Vec2)>,
    /// What the undo step now being made is called.
    step: &'static str,
    /// How far the view is tipped, in degrees: 90 looks straight down.
    pub tilt: f32,
    /// Whether the world's own model is drawn under the nodes.
    pub show_model: bool,
    /// Whether the paths only Bowser Jr. takes are drawn.
    pub show_routes: bool,
    /// The files asked for, and by path the models that came of them and the curves paths are walked by, by
    /// animation number.
    asked: std::collections::HashSet<String>,
    models: std::collections::HashMap<String, ModelMesh>,
    curves: std::collections::HashMap<String, Vec<Vec<[f32; 3]>>>,
    /// The files of a model that is drawn posed, until both are here.
    posing: std::collections::HashMap<String, Vec<u8>>,
    /// Each `move` file as it is in the ROM, or as Blender's changes left it: what moved paths are written into.
    move_files: std::collections::HashMap<String, Vec<u8>>,
    /// The models as last drawn, and what they were drawn for.
    drawn: Option<(Drawn, egui::TextureHandle)>,
}

/// A model standing in the world: its file, how it is turned, and where it is.
type Placed = (String, world_map_model::Turn, [f32; 3]);

/// What a drawing of the models depends on: where each stands, the tilt, the plane point at its top left, the pixels
/// to a unit, and its size.
type Drawn = (Vec<Placed>, f32, Vec2, f32, [usize; 2]);

/// The model files a world is drawn with.
struct WorldFiles {
    ground: String,
    /// The animations its paths are walked by.
    moves: String,
    /// What stands on the ground and sways: trees, cacti, and the like.
    scenery: Option<String>,
    tower: String,
    castles: [String; 2],
    /// A Toad house's stand, then the houses of node kinds 17, 18 and 19.
    house_stand: String,
    houses: [String; 3],
}

/// Files the game draws in every world: the point under a node, the sign on a path that asks for Star Coins, and the
/// two that roam (the flying block has a shadow on the ground under it).
const MAP_POINT: &str = "map/map_point.nsbmd";
const SIGN: &str = "map/map_dragon.nsbmd";
const HAMMER_BRO: &str = "enemy/hammer_bros.nsbmd";
const FLYING_BLOCK: &str = "enemy/pata_block.nsbmd";
const SHADOW: &str = "map/map_shadow.nsbmd";
/// The last world's own: the bridge its first castle lowers, and Bowser's castle.
const BRIDGE: &str = "map/w8_bridge.nsbmd";
const BOWSERS_CASTLE: &str = "map/w8_koppaC.nsbmd";
const LAST_WORLD: usize = 7;
/// How an animation file changes a model that is not drawn as it rests: its joints as the first animation starts or
/// ends, or its textures on a frame of the first pattern animation.
#[derive(Clone, Copy)]
enum Pose {
    Start,
    End,
    Pattern(u16),
}

/// The models drawn so, each with its animation file: the Hammer Bro stands as it starts to walk, the bridge is
/// lowered, and the flying block is the pink one the map has, not a level's.
const POSED: [(&str, &str, Pose); 3] = [
    (HAMMER_BRO, "enemy/hammer_bros.nsbca", Pose::Start),
    (BRIDGE, "map/w8_bridge.nsbca", Pose::End),
    (FLYING_BLOCK, "enemy/pata_block.nsbtp", Pose::Pattern(1)),
];

/// The files of world `index`, from 0: those the game's own table names, when the host found it, so that a hack is
/// drawn with its own choices; else the original game's, where some worlds borrow another's tower, castle and houses.
fn world_files(world: &WorldMap, index: usize) -> WorldFiles {
    use bigstar_formats::{
        WORLD_MAP_FILE_CASTLE, WORLD_MAP_FILE_GROUND, WORLD_MAP_FILE_HOUSE_STAND, WORLD_MAP_FILE_HOUSES, WORLD_MAP_FILE_MOVES,
        WORLD_MAP_FILE_SCENERY, WORLD_MAP_FILE_TOWER,
    };
    let number = index + 1;
    let lent = if matches!(number, 4 | 6) { 2 } else { number };
    let named = |column: usize| world.files.get(column).cloned();
    let file = |column: usize, original: String| named(column).unwrap_or(original);
    let castle = file(WORLD_MAP_FILE_CASTLE, format!("map/w{}_castle.nsbmd", if number == 3 { 1 } else { lent }));
    let original_scenery = (number != 6).then(|| format!("map/w{number}_tree.nsbmd"));
    WorldFiles {
        ground: file(WORLD_MAP_FILE_GROUND, format!("map/w{number}.nsbmd")),
        moves: file(WORLD_MAP_FILE_MOVES, format!("map/w{number}_move.nsbca")),
        // A world without scenery names a placeholder that is no model.
        scenery: if world.files.is_empty() { original_scenery } else { named(WORLD_MAP_FILE_SCENERY).filter(|path| path.ends_with(".nsbmd")) },
        tower: file(WORLD_MAP_FILE_TOWER, format!("map/w{lent}_tower.nsbmd")),
        castles: [castle.clone(), if index == LAST_WORLD { BOWSERS_CASTLE.to_owned() } else { castle }],
        house_stand: file(WORLD_MAP_FILE_HOUSE_STAND, format!("map/w{lent}_kinoko_p.nsbmd")),
        houses: [(0, "r"), (1, "g"), (2, "b")].map(|(kind, color)| {
            let column = WORLD_MAP_FILE_HOUSES.get(kind).copied().unwrap_or_default();
            file(column, format!("map/w{lent}_kinoko_{color}.nsbmd"))
        }),
    }
}

/// Every model a world is drawn with and where it stands, as the game places them: the ground and its scenery, a map
/// point under each node that has one, the towers and castles, the Toad houses on their stands, the signs, and the
/// two that roam, on the nodes they start from. What the game shows or hides by the save is all shown.
fn placements(world: &WorldMap, index: usize, files: &WorldFiles) -> Vec<Placed> {
    use world_map_model::{UPRIGHT, quarter_turn, tipped_back};
    let mut placed = vec![(files.ground.clone(), UPRIGHT, [0.0; 3])];
    placed.extend(files.scenery.clone().map(|scenery| (scenery, UPRIGHT, [0.0; 3])));
    if index == LAST_WORLD {
        placed.push((BRIDGE.to_owned(), UPRIGHT, [316.0, 0.0, 0.0]));
    }
    let kind_at = |marker: &WorldMapMarker| usize::try_from(marker.index).ok().and_then(|node| world.nodes.get(node)).map(|node| node.kind);
    for node in world.nodes.iter().filter(|node| node.bits & 0x008 != 0) {
        placed.push((MAP_POINT.to_owned(), UPRIGHT, node.position.map(|part| part as f32)));
    }
    for marker in &world.buildings {
        let model = match kind_at(marker) {
            Some(13 | 21) => &files.tower,
            Some(14) => &files.castles[0],
            Some(22) => &files.castles[1],
            _ => continue,
        };
        placed.push((model.clone(), UPRIGHT, marker.position.map(fixed)));
    }
    for marker in &world.toad_houses {
        // Node 0 marks the house that comes and goes, of a kind the game picks: the first is shown.
        let house = match kind_at(marker) {
            Some(kind @ 17..=19) if marker.index != 0 => files.houses.get(usize::from(kind) - 17),
            _ if marker.index == 0 => files.houses.first(),
            _ => None,
        };
        placed.push((files.house_stand.clone(), UPRIGHT, marker.position.map(fixed)));
        placed.extend(house.map(|house| (house.clone(), UPRIGHT, marker.position.map(fixed))));
    }
    for marker in &world.signs {
        placed.push((SIGN.to_owned(), tipped_back(20.0), marker.position.map(fixed)));
    }
    for [start, kind] in world.roaming {
        let Some([x, y, z]) = world.nodes.get(usize::from(start)).map(|node| node.position.map(|part| part as f32)) else { continue };
        match kind {
            // The Hammer Bro stands in front of its node, turned to the right.
            0 => placed.push((HAMMER_BRO.to_owned(), quarter_turn(), [x, y, z + 20.0])),
            1 => {
                placed.push((SHADOW.to_owned(), UPRIGHT, [x, y, z]));
                placed.push((FLYING_BLOCK.to_owned(), UPRIGHT, [x, y + 18.625, z]));
            }
            _ => {}
        }
    }
    placed
}

impl Default for WorldMapView {
    fn default() -> Self {
        Self {
            world: 0,
            picked: None,
            center: Vec2::ZERO,
            zoom: 1.0,
            fitted: None,
            moved: false,
            canvas: Rect::NOTHING,
            dragging: None,
            step: "",
            tilt: 55.0,
            show_model: true,
            show_routes: true,
            asked: Default::default(),
            models: Default::default(),
            curves: Default::default(),
            posing: Default::default(),
            move_files: Default::default(),
            drawn: None,
        }
    }
}

impl WorldMapView {
    /// Where a map point is on the screen (tests).
    #[cfg(test)]
    pub fn screen_of(&self, x: i32, z: i32) -> Pos2 {
        self.canvas.center() + (Tilt::degrees(self.tilt).plane([x as f32, 0.0, z as f32]) - self.center) * self.zoom
    }

    /// The files `world`, the one shown, is drawn with that have not been asked for yet: its models, and the
    /// animations its paths are walked by.
    pub fn files_wanted(&mut self, world: &WorldMap) -> Vec<String> {
        let files = world_files(world, self.world);
        let mut wanted: Vec<String> = [MAP_POINT, SIGN, HAMMER_BRO, FLYING_BLOCK, SHADOW].map(str::to_owned).into();
        wanted.extend([files.ground, files.moves, files.tower, files.house_stand]);
        wanted.extend(files.scenery);
        wanted.extend(files.castles);
        wanted.extend(files.houses);
        wanted.extend((self.world == LAST_WORLD).then(|| BRIDGE.to_owned()));
        let poses: Vec<String> =
            POSED.iter().filter(|(model, ..)| wanted.iter().any(|path| path == model)).map(|(_, animation, ..)| (*animation).to_owned()).collect();
        wanted.extend(poses);
        wanted.retain(|path| self.asked.insert(path.clone()));
        wanted
    }

    /// Takes a file [`Self::files_wanted`] named. A file that cannot be read is left out of the picture.
    pub fn take_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        if let Some(&(model, animation, pose)) = POSED.iter().find(|(model, animation, _)| path == *model || path == *animation) {
            // Drawn once both its files are here.
            self.posing.insert(path.to_owned(), bytes.to_vec());
            if let (Some(mesh), Some(animation)) = (self.posing.get(model), self.posing.get(animation)) {
                let posed = match pose {
                    Pose::Pattern(frame) => bigstar_formats::parse_nsbmd_mesh_patterned(mesh, animation, 0, frame),
                    _ => bigstar_formats::parse_nsbmd_mesh_posed(mesh, animation, 0, matches!(pose, Pose::End)),
                }
                .map_err(|error| error.message)?;
                self.models.insert(model.to_owned(), posed);
            }
        } else if path.ends_with(".nsbmd") {
            self.models.insert(path.to_owned(), bigstar_formats::parse_nsbmd_mesh(bytes).map_err(|error| error.message)?);
        } else {
            self.curves.insert(path.to_owned(), bigstar_formats::parse_nsbca_paths(bytes).map_err(|error| error.message)?);
            self.move_files.insert(path.to_owned(), bytes.to_vec());
        }
        Ok(())
    }

    pub fn show_world(&mut self, world: usize) {
        if self.world != world {
            self.world = world;
            self.picked = None;
            self.fitted = None;
        }
    }
}

/// The node kinds the game knows, by number; 1 to 11 are a level's number or letter.
const KINDS: [(u8, &str); 13] = [
    (0, key!("world_map.kind.start")),
    (12, key!("world_map.kind.ghost_house")),
    (13, key!("world_map.kind.tower")),
    (14, key!("world_map.kind.castle")),
    (15, key!("world_map.kind.pipe")),
    (16, key!("world_map.kind.cannon")),
    (17, key!("world_map.kind.toad_house_red")),
    (18, key!("world_map.kind.toad_house_green")),
    (19, key!("world_map.kind.toad_house_orange")),
    (20, key!("world_map.kind.junction")),
    (21, key!("world_map.kind.second_tower")),
    (22, key!("world_map.kind.second_castle")),
    (23, key!("world_map.kind.toad_house_blue")),
];

const NODE_BITS: [(u16, &str); 9] = [
    (0x001, key!("world_map.node_bit.level")),
    (0x008, key!("world_map.node_bit.marker")),
    (0x100, key!("world_map.node_bit.walk_through")),
    (0x010, key!("world_map.node_bit.next_world")),
    (0x080, key!("world_map.node_bit.bridge")),
    (0x002, key!("world_map.node_bit.cutscene_1")),
    (0x004, key!("world_map.node_bit.cutscene_2")),
    (0x020, key!("world_map.node_bit.cutscene_3")),
    (0x040, key!("world_map.node_bit.cutscene_4")),
];

const PATH_BITS: [(u16, &str); 5] = [
    (0x01, key!("world_map.path_bit.hidden")),
    (0x02, key!("world_map.path_bit.sign")),
    (0x04, key!("world_map.path_bit.pipe")),
    (0x40, key!("world_map.path_bit.building")),
    (0x80, key!("world_map.path_bit.leftover")),
];

const EXIT_BITS: [(u16, &str); 2] = [(0x10, key!("world_map.exit_bit.with_a")), (0x40, key!("world_map.exit_bit.backwards"))];

const DIRECTIONS: [(u8, &str); 4] = [
    (0, key!("world_map.direction.down")),
    (1, key!("world_map.direction.right")),
    (2, key!("world_map.direction.up")),
    (3, key!("world_map.direction.left")),
];

/// The bit of a path that has no walk of its own: it names another path's, and joins a node nothing leads to. The
/// game's Worlds 3, 6 and 8 have such paths, whose own walks are missing from their `move` files.
const LEFTOVER: u8 = 0x80;

/// What Bowser Jr.'s own paths are drawn in: a purple no other path has.
const BOWSER_JR: egui::Color32 = egui::Color32::from_rgb(200, 120, 255);

/// What the bits of a route's step do, in words; the low two bits of one that enters a building are its number.
fn step_words(bits: u8) -> String {
    let mut words = Vec::new();
    if bits & 0x10 != 0 {
        words.push(tr!("world_map.step.backwards").to_owned());
    }
    if bits & 0x04 != 0 {
        words.push(tr!("world_map.step.into_building", building = bits & 3));
    }
    if bits & 0x08 != 0 {
        words.push(tr!("world_map.step.out_of_building").to_owned());
    }
    if bits & 0x20 != 0 {
        words.push(tr!("world_map.step.peach").to_owned());
    }
    words.join(", ")
}

const ROAMING: [(u8, &str); 2] = [(0, key!("world_map.roaming.hammer_bro")), (1, key!("world_map.roaming.flying_block"))];

/// What a level's icon shows for kinds 1 to 11: its number, then A, B and C.
fn level_mark(kind: u8) -> Option<String> {
    match kind {
        1..=8 => Some(kind.to_string()),
        9..=11 => Some(char::from(b'A' + kind - 9).to_string()),
        _ => None,
    }
}

fn kind_names() -> Vec<(u8, String)> {
    let mut names: Vec<(u8, String)> = KINDS.iter().map(|(kind, name)| (*kind, i18n::text(name).to_owned())).collect();
    names.extend((1..=11).filter_map(|kind| Some((kind, tr!("world_map.kind.level", mark = level_mark(kind)?)))));
    names.sort_by_key(|(kind, _)| *kind);
    names
}

fn kind_name(kind: u8) -> String {
    kind_names().into_iter().find(|(known, _)| *known == kind).map_or_else(|| tr!("world_map.kind.unknown", kind), |(_, name)| name)
}

/// The levels a node can open, by the number the game knows each by: its place among every area of the game's level
/// table, which lists them in the order of their file names. Read from the level list, so they carry its names.
pub fn level_choices(root: &LevelGroup) -> Vec<(u16, String)> {
    let mut tokens: Vec<&str> = root.areas().iter().map(|area| area.token.as_str()).filter(|token| token.starts_with("course/")).collect();
    tokens.sort_unstable();
    tokens.dedup();
    fn gather(group: &LevelGroup, tokens: &[&str], found: &mut Vec<(u16, String)>) {
        for child in &group.groups {
            gather(child, tokens, found);
        }
        for level in &group.levels {
            let first = level.areas.first().and_then(|area| tokens.binary_search(&area.token.as_str()).ok());
            if let Some(index) = first.and_then(|index| u16::try_from(index).ok()).filter(|index| *index < WORLD_MAP_NO_LEVEL) {
                found.push((index, crate::level_list::shown_name(&level.display_name)));
            }
        }
    }
    let mut found = Vec::new();
    gather(root, &tokens, &mut found);
    found.sort();
    found.dedup_by_key(|(index, _)| *index);
    found.push((WORLD_MAP_NO_LEVEL, tr!("world_map.no_level").to_owned()));
    found
}

fn fixed(value: i32) -> f32 {
    value as f32 / 4096.0
}

fn markers(world: &WorldMap, picked: Picked) -> Option<&Vec<WorldMapMarker>> {
    match picked {
        Picked::Sign(_) => Some(&world.signs),
        Picked::Building(_) => Some(&world.buildings),
        Picked::ToadHouse(_) => Some(&world.toad_houses),
        _ => None,
    }
}

fn marker_mut(world: &mut WorldMap, picked: Picked) -> Option<&mut WorldMapMarker> {
    match picked {
        Picked::Sign(index) => world.signs.get_mut(index),
        Picked::Building(index) => world.buildings.get_mut(index),
        Picked::ToadHouse(index) => world.toad_houses.get_mut(index),
        _ => None,
    }
}

fn index_of(picked: Picked) -> usize {
    match picked {
        Picked::Node(index) | Picked::Path(index) | Picked::Sign(index) | Picked::Building(index) | Picked::ToadHouse(index) => index,
    }
}

/// Where a node, sign or building is in the world, in its units.
fn position(world: &WorldMap, picked: Picked) -> Option<[f32; 3]> {
    match picked {
        Picked::Node(index) => world.nodes.get(index).map(|node| node.position.map(|part| part as f32)),
        Picked::Path(_) => None,
        _ => markers(world, picked)?.get(index_of(picked)).map(|marker| marker.position.map(fixed)),
    }
}

/// Where a node, sign or building is on the picture's plane: x across, and z (and, tipped, height) down the screen.
fn place(world: &WorldMap, picked: Picked, tilt: Tilt) -> Option<Vec2> {
    position(world, picked).map(|at| tilt.plane(at))
}

/// Each path once, as the line it is drawn by: the curve the game walks it by when that is known, else straight
/// between the nodes of the first exit that takes it.
/// Whether only Bowser Jr. takes `path`: a step of one of his routes does, and no node's exit.
fn only_bowser_jr(world: &WorldMap, path: usize) -> bool {
    let stepped = world.routes.iter().flatten().any(|step| usize::from(step.path) == path);
    stepped && !world.nodes.iter().flat_map(|node| &node.exits).any(|exit| usize::from(exit.path) == path)
}

/// The paths to draw, each with its line: those the nodes' exits take, and with `bowser_jr` the ones only he takes,
/// which have a line only once the world's walks are read.
fn routes(world: &WorldMap, tilt: Tilt, curves: &[Vec<[f32; 3]>], bowser_jr: bool) -> Vec<(usize, Vec<Vec2>)> {
    let mut found: Vec<(usize, Vec<Vec2>)> = Vec::new();
    for (index, node) in world.nodes.iter().enumerate() {
        for exit in &node.exits {
            let path = usize::from(exit.path);
            let ends = place(world, Picked::Node(index), tilt).zip(place(world, Picked::Node(exit.destination.into()), tilt));
            if let Some((from, to)) = ends
                && !found.iter().any(|(known, ..)| *known == path)
            {
                // A leftover path names another path's walk, which lies somewhere else: only its ends are known.
                let record = world.paths.get(path).filter(|record| record.bits & LEFTOVER == 0);
                let curve = record.and_then(|record| curves.get(usize::from(record.animation))).filter(|curve| curve.len() > 1);
                found.push((path, curve.map_or_else(|| vec![from, to], |curve| curve.iter().map(|&point| tilt.plane(point)).collect())));
            }
        }
    }
    for path in (0..world.paths.len()).filter(|path| bowser_jr && only_bowser_jr(world, *path)) {
        let curve = world.paths.get(path).and_then(|record| curves.get(usize::from(record.animation))).filter(|curve| curve.len() > 1);
        found.extend(curve.map(|curve| (path, curve.iter().map(|&point| tilt.plane(point)).collect())));
    }
    found
}

fn distance_to_segment(point: Pos2, a: Pos2, b: Pos2) -> f32 {
    let along = b - a;
    let t = if along.length_sq() == 0.0 { 0.0 } else { ((point - a).dot(along) / along.length_sq()).clamp(0.0, 1.0) };
    (point - (a + along * t)).length()
}

/// The canvas: draws the world and lets its nodes, signs and buildings be picked and dragged.
fn canvas(ui: &mut Ui, doc: &mut WorldMapDoc, view: &mut WorldMapView) {
    let t = Tokens::get(ui.ctx());
    let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
    let rect = response.rect;
    view.canvas = rect;
    painter.rect_filled(rect, 0.0, t.well);
    let Some(world) = doc.maps.worlds.get_mut(view.world) else { return };
    let tilt = Tilt::degrees(view.tilt);
    let files = world_files(world, view.world);
    let curves = view.curves.get(&files.moves).cloned().unwrap_or_default();

    let stale = view.fitted.is_none_or(|(world, size)| world != view.world || (size != rect.size() && !view.moved));
    if stale && rect.width() > 1.0 {
        let points: Vec<Vec2> = (0..world.nodes.len()).filter_map(|index| place(world, Picked::Node(index), tilt)).collect();
        let bounds = Rect::from_points(&points.iter().map(|point| point.to_pos2()).collect::<Vec<_>>()).expand(48.0);
        view.zoom = crate::level_view::fit_zoom(rect.size(), bounds).clamp(0.2, 6.0);
        view.center = bounds.center().to_vec2();
        view.fitted = Some((view.world, rect.size()));
        view.moved = false;
    }
    let (center, zoom) = (view.center, view.zoom);
    let to_screen = |point: Vec2| rect.center() + (point - center) * zoom;
    let to_world = |point: Pos2| center + (point - rect.center()) / zoom;

    // What is under the pointer: a node first, then what stands beside the nodes, then a path.
    let hit = |world: &WorldMap, pointer: Pos2| -> Option<Picked> {
        let near = |picked: Picked, reach: f32| place(world, picked, tilt).is_some_and(|at| (to_screen(at) - pointer).length() <= reach);
        let things = (0..world.nodes.len())
            .map(Picked::Node)
            .chain((0..world.signs.len()).map(Picked::Sign))
            .chain((0..world.buildings.len()).map(Picked::Building))
            .chain((0..world.toad_houses.len()).map(Picked::ToadHouse));
        things.into_iter().find(|picked| near(*picked, 11.0)).or_else(|| {
            let close = |(_, line): &(usize, Vec<Vec2>)| {
                line.windows(2).any(|ends| matches!(ends, [a, b] if distance_to_segment(pointer, to_screen(*a), to_screen(*b)) <= 5.0))
            };
            routes(world, tilt, &curves, view.show_routes).into_iter().find(close).map(|(path, _)| Picked::Path(path))
        })
    };

    let pointer = response.interact_pointer_pos().or_else(|| response.hover_pos());
    // What is grabbed is what the button went down on: by the time a drag is known to be one, the pointer has moved.
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(pointer) = ui.input(|input| input.pointer.press_origin())
    {
        let grabbed = hit(world, pointer).filter(|picked| !matches!(picked, Picked::Path(_)));
        view.dragging = grabbed.and_then(|picked| Some((picked, place(world, picked, tilt)? - to_world(pointer))));
        if let Some((picked, _)) = view.dragging {
            view.picked = Some(picked);
        }
    }
    if response.dragged() {
        match (view.dragging, pointer) {
            (Some((picked, grab)), Some(pointer)) if response.dragged_by(egui::PointerButton::Primary) => {
                // Nodes sit on a grid of four units, as most of the game's own do; Shift places them freely.
                let free = ui.input(|input| input.modifiers.shift);
                // It moves over the ground, at the height it has.
                let height = position(world, picked).map_or(0.0, |[_, y, _]| y);
                let at = tilt.ground(to_world(pointer) + grab, height);
                view.step = key!("world_map.step.move");
                if let Picked::Node(index) = picked {
                    let snap = |value: f32| if free { value.round() as i32 } else { (value / 4.0).round() as i32 * 4 };
                    if let Some(node) = world.nodes.get_mut(index) {
                        node.position = [snap(at.x), node.position[1], snap(at.y)];
                    }
                } else if let Some(marker) = marker_mut(world, picked) {
                    let snap = |value: f32| if free { (value * 4096.0).round() as i32 } else { value.round() as i32 * 4096 };
                    marker.position = [snap(at.x), marker.position[1], snap(at.y)];
                }
            }
            _ => {
                view.center -= response.drag_delta() / zoom;
                view.moved = true;
            }
        }
    }
    if response.drag_stopped() {
        view.dragging = None;
    }
    if response.clicked()
        && let Some(pointer) = pointer
    {
        view.picked = hit(world, pointer);
    }
    if let Some(pointer) = response.hover_pos() {
        // As on a level: a trackpad's two fingers pan the map, a mouse wheel zooms, and so do pinching and two fingers
        // with Cmd/Ctrl held.
        let (mut slide, mut factor) = (Vec2::ZERO, 1.0);
        ui.input(|input| {
            for event in &input.events {
                match event {
                    egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers, .. } if !modifiers.command => slide += *delta,
                    egui::Event::MouseWheel { unit, delta, .. } => {
                        let notches = match unit {
                            egui::MouseWheelUnit::Point => delta.y / 50.0,
                            egui::MouseWheelUnit::Line => delta.y,
                            egui::MouseWheelUnit::Page => delta.y * 3.0,
                        };
                        factor *= 1.2_f32.powf(notches);
                    }
                    egui::Event::Zoom(pinch) => factor *= pinch,
                    _ => {}
                }
            }
        });
        if factor != 1.0 {
            let before = to_world(pointer);
            view.zoom = (zoom * factor).clamp(0.2, 12.0);
            view.center = before - (pointer - rect.center()) / view.zoom;
            view.moved = true;
        }
        if slide != Vec2::ZERO {
            view.center -= slide / view.zoom;
            view.moved = true;
        }
        if view.dragging.is_none() && hit(world, pointer).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    let painter = painter.with_clip_rect(rect);
    // The world's own model, drawn again only when the view of it changes.
    let model = view.models.get(&files.ground).filter(|_| view.show_model && rect.width() >= 1.0 && rect.height() >= 1.0);
    if model.is_some() {
        // The view as it is after this frame's panning and zooming, and the models that have arrived.
        let density = ui.ctx().pixels_per_point().min(2.0);
        let size = [(rect.width() * density).round() as usize, (rect.height() * density).round() as usize];
        let origin = view.center - rect.size() / 2.0 / view.zoom;
        let mut placed = placements(world, view.world, &files);
        placed.retain(|(path, ..)| view.models.contains_key(path));
        let wanted: Drawn = (placed, view.tilt, origin, view.zoom * density, size);
        if view.drawn.as_ref().is_none_or(|(drawn, _)| *drawn != wanted) {
            let parts: Vec<world_map_model::Part<'_>> =
                wanted.0.iter().filter_map(|(path, turn, at)| Some((view.models.get(path)?, *turn, *at))).collect();
            let image = world_map_model::render(&parts, tilt, origin, view.zoom * density, size);
            view.drawn = Some((wanted, ui.ctx().load_texture("world-map-model", image, egui::TextureOptions::LINEAR)));
        }
        if let Some((_, texture)) = &view.drawn {
            let shown = Rect::from_center_size(rect.center() + (view.center - center) * zoom, rect.size() * zoom / view.zoom);
            painter.image(texture.id(), shown, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), egui::Color32::WHITE);
        }
    }
    // Without it, a grid of the 64 units the game's own nodes are spaced by, on the ground.
    let (first, last) = (tilt.ground(to_world(rect.min), 0.0), tilt.ground(to_world(rect.max), 0.0));
    let over_model = model.is_some();
    if !over_model && zoom * 64.0 >= 12.0 {
        let line = Stroke::new(1.0, t.border.gamma_multiply(0.5));
        for step in (first.x / 64.0).floor() as i32..=(last.x / 64.0).ceil() as i32 {
            let x = to_screen(tilt.plane([step as f32 * 64.0, 0.0, 0.0])).x;
            painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], line);
        }
        for step in (first.y / 64.0).floor() as i32..=(last.y / 64.0).ceil() as i32 {
            let y = to_screen(tilt.plane([0.0, 0.0, step as f32 * 64.0])).y;
            painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], line);
        }
    }

    let small = egui::FontId::proportional(10.0);
    // Over the model, lines and words are told apart from the ground by a dark edge.
    let shade = egui::Color32::from_black_alpha(170);
    let words = |at: Pos2, text: String, font: egui::FontId, color: egui::Color32| {
        if over_model {
            for nudge in [vec2(1.0, 1.0), vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(-1.0, -1.0)] {
                painter.text(at + nudge, Align2::CENTER_CENTER, &text, font.clone(), shade);
            }
        }
        painter.text(at, Align2::CENTER_CENTER, text, font, color);
    };
    for (path, line) in routes(world, tilt, &curves, view.show_routes) {
        let bits = world.paths.get(path).map_or(0, |record| record.bits);
        let his = only_bowser_jr(world, path);
        let color = match bits {
            _ if his => BOWSER_JR,
            bits if bits & LEFTOVER != 0 => t.subtle,
            bits if bits & 0x02 != 0 => t.warning,
            bits if bits & 0x04 != 0 => t.success,
            bits if bits & 0x01 != 0 => t.subtle,
            _ => t.muted,
        };
        let lit = view.picked == Some(Picked::Path(path));
        let line: Vec<Pos2> = line.into_iter().map(to_screen).collect();
        // His paths keep their purple over the models: paled, they would pass for walked ones.
        let color = if over_model && !lit && !his { egui::Color32::WHITE.lerp_to_gamma(color, 0.35) } else { color };
        // A pipe is not walked: the line through the air between its ends is where the view travels, so it is drawn
        // thin and broken, and named.
        let leftover = bits & LEFTOVER != 0;
        let pipe = bits & 0x04 != 0 || leftover;
        let stroke = Stroke::new(
            if lit {
                5.0
            } else if pipe {
                1.5
            } else {
                3.0
            },
            if lit { t.primary } else { color },
        );
        if over_model && !pipe {
            painter.line(line.clone(), Stroke::new(stroke.width + 2.0, shade));
        }
        if pipe {
            painter.extend(egui::Shape::dashed_line(&line, stroke, 3.0, 5.0));
        } else if his {
            painter.extend(egui::Shape::dashed_line(&line, stroke, 10.0, 3.0));
        } else if bits & 0x01 != 0 {
            painter.extend(egui::Shape::dashed_line(&line, stroke, 6.0, 4.0));
        } else {
            painter.line(line.clone(), stroke);
        }
        let Some(&middle) = line.get(line.len() / 2) else { continue };
        let middle = if let [a, b] = line.as_slice() { *a + (*b - *a) / 2.0 } else { middle };
        let name = match (pipe, his) {
            _ if leftover => tr!("world_map.leftover_path", path = path),
            (true, _) => tr!("world_map.pipe_path", path = path),
            (_, true) => tr!("world_map.bowser_jr_path", path = path),
            _ => path.to_string(),
        };
        words(middle + vec2(0.0, -8.0), name, small.clone(), if over_model { egui::Color32::WHITE } else { t.muted });
    }

    // Over the models, what can be picked is ringed and not covered.
    let outline = |picked: Picked| match (view.picked == Some(picked), over_model) {
        (true, _) => Stroke::new(2.5, t.primary),
        (false, true) => Stroke::new(1.5, egui::Color32::from_white_alpha(170)),
        (false, false) => Stroke::new(1.0, t.border_strong),
    };
    let filled = |color: egui::Color32| if over_model { egui::Color32::TRANSPARENT } else { color };
    for (list, color, picked) in [
        (&world.signs, t.warning, Picked::Sign as fn(usize) -> Picked),
        (&world.buildings, t.danger, Picked::Building),
        (&world.toad_houses, t.success, Picked::ToadHouse),
    ] {
        for index in 0..list.len() {
            let Some(at) = place(world, picked(index), tilt) else { continue };
            let square = Rect::from_center_size(to_screen(at), Vec2::splat(11.0));
            painter.rect(square, 2.0, filled(color.gamma_multiply(0.35)), outline(picked(index)), egui::StrokeKind::Outside);
        }
    }
    for (index, node) in world.nodes.iter().enumerate() {
        let Some(at) = place(world, Picked::Node(index), tilt) else { continue };
        let at = to_screen(at);
        let (radius, fill) = match node.kind {
            0 => (9.0, t.surface_raised),
            1..=12 => (10.0, t.primary),
            13 | 14 | 21 | 22 => (11.0, t.danger),
            15 | 16 => (9.0, t.warning),
            17..=19 | 23 => (9.0, t.success),
            _ => (5.0, t.muted),
        };
        painter.circle(at, radius, filled(fill), outline(Picked::Node(index)));
        match level_mark(node.kind) {
            Some(mark) if over_model => words(at - vec2(0.0, radius + 8.0), mark, egui::FontId::proportional(12.0), egui::Color32::WHITE),
            Some(mark) => drop(painter.text(at, Align2::CENTER_CENTER, mark, egui::FontId::proportional(12.0), t.inverted)),
            None => {}
        }
        words(at + vec2(0.0, radius + 8.0), index.to_string(), small.clone(), if over_model { egui::Color32::WHITE } else { t.foreground });
    }
}

/// A field of the panel: its name, then the control.
fn field(ui: &mut Ui, name: &str, control: impl FnOnce(&mut Ui)) {
    ui.label(name);
    ui.horizontal(control);
    ui.end_row();
}

fn fields(ui: &mut Ui, id: &str, body: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id).num_columns(2).spacing([10.0, 6.0]).show(ui, body);
}

/// A number from 0 that names one of `count` things.
fn index_field<N: egui::emath::Numeric>(ui: &mut Ui, value: &mut N, count: usize) {
    ui.add(controls::number(value).range(0.0..=count.saturating_sub(1) as f64));
}

/// The bits of `bits` that have names, as checkboxes, then the whole value in hexadecimal.
fn bit_fields(ui: &mut Ui, bits: &mut u16, names: &[(u16, &'static str)]) {
    for (mask, name) in names {
        let mut on = *bits & mask != 0;
        if controls::checkbox(ui, &mut on, i18n::text(name)).changed() {
            *bits = if on { *bits | mask } else { *bits & !mask };
        }
    }
    ui.horizontal(|ui| {
        ui.label(tr!("world_map.all_bits"));
        ui.add(controls::number(bits).hexadecimal(4, false, true));
    });
}

fn position_fields(ui: &mut Ui, position: &mut [i32; 3], fixed_point: bool) {
    for value in position {
        if fixed_point {
            let mut units = fixed(*value);
            if ui.add(controls::number(&mut units).speed(0.25).max_decimals(3)).changed() {
                *value = (units * 4096.0).round() as i32;
            }
        } else {
            ui.add(controls::number(value));
        }
    }
}

fn node_panel(ui: &mut Ui, world: &mut WorldMap, index: usize, levels: &[(u16, String)]) {
    let (nodes, paths) = (world.nodes.len(), world.paths.len());
    let Some(node) = world.nodes.get_mut(index) else { return };
    controls::title(ui, &tr!("world_map.node_title", index, kind = kind_name(node.kind)));
    fields(ui, "world-map-node", |ui| {
        field(ui, tr!("world_map.kind"), |ui| {
            if let Some(kind) = controls::numbered_choice("world-map-kind", &kind_names()).width(190.0).show(ui, Some(node.kind.into())) {
                node.kind = kind;
            }
        });
        field(ui, tr!("world_map.level"), |ui| {
            let choice = controls::filtered_choice("world-map-level", levels, tr!("world_map.find_a_level")).width(190.0);
            if let Some(level) = choice.show(ui, Some(node.level.into())) {
                node.level = level;
            }
        });
        field(ui, tr!("world_map.position"), |ui| position_fields(ui, &mut node.position, false));
        field(ui, tr!("world_map.camera_node"), |ui| {
            index_field(ui, &mut node.camera_node, nodes);
            controls::hint(ui, tr!("world_map.camera_node_tip"));
        });
    });
    ui.add_space(6.0);
    controls::section(ui, tr!("world_map.flags"), |ui| bit_fields(ui, &mut node.bits, &NODE_BITS));
    ui.add_space(6.0);
    controls::section(ui, tr!("world_map.exits"), |ui| {
        if node.exits.is_empty() {
            ui.weak(tr!("world_map.no_exits"));
        }
        for (number, exit) in node.exits.iter_mut().enumerate() {
            ui.push_id(number, |ui| {
                fields(ui, "world-map-exit", |ui| {
                    field(ui, tr!("world_map.exit_to_node"), |ui| index_field(ui, &mut exit.destination, nodes));
                    field(ui, tr!("world_map.exit_by_path"), |ui| index_field(ui, &mut exit.path, paths));
                    field(ui, tr!("world_map.exit_direction"), |ui| {
                        let names: Vec<(u8, &str)> = DIRECTIONS.iter().map(|(value, name)| (*value, i18n::text(name))).collect();
                        if let Some(direction) = controls::numbered_choice("world-map-direction", &names).show(ui, Some((exit.bits & 3).into())) {
                            exit.bits = exit.bits & !3 | u16::from(direction);
                        }
                    });
                });
                bit_fields(ui, &mut exit.bits, &EXIT_BITS);
                ui.separator();
            });
        }
    });
    ui.add_space(6.0);
    controls::section(ui, tr!("world_map.reveals"), |ui| {
        ui.weak(tr!("world_map.reveals_tip"));
        let sets = node.reveal_paths.iter_mut().zip(&mut node.reveal_focus);
        for ((set, focus), name) in sets.zip([tr!("world_map.reveal_normal"), tr!("world_map.reveal_secret")]) {
            ui.label(RichText::new(name).strong());
            ui.horizontal(|ui| {
                ui.label(tr!("world_map.reveal_paths"));
                for path in set {
                    index_field(ui, path, paths);
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr!("world_map.reveal_focus"));
                index_field(ui, focus, nodes);
            });
        }
    });
}

fn path_panel(ui: &mut Ui, world: &mut WorldMap, index: usize) {
    let users: Vec<String> = world
        .nodes
        .iter()
        .enumerate()
        .flat_map(|(node, record)| record.exits.iter().filter(|exit| usize::from(exit.path) == index).map(move |exit| (node, exit.destination)))
        .map(|(from, to)| tr!("world_map.path_used_by", from, to))
        .collect();
    let steps =
        world.routes.iter().enumerate().flat_map(|(route, steps)| steps.iter().enumerate().map(move |(step, record)| (route, step, record.path)));
    let users: Vec<String> = users
        .into_iter()
        .chain(steps.filter(|(.., path)| usize::from(*path) == index).map(|(route, step, _)| tr!("world_map.path_used_by_route", route, step)))
        .collect();
    let Some(path) = world.paths.get_mut(index) else { return };
    controls::title(ui, &tr!("world_map.path_title", index));
    fields(ui, "world-map-path", |ui| {
        field(ui, tr!("world_map.path_animation"), |ui| {
            ui.add(controls::number(&mut path.animation));
            controls::hint(ui, tr!("world_map.path_animation_tip"));
        });
        field(ui, tr!("world_map.path_cost"), |ui| {
            ui.add(controls::number(&mut path.cost));
        });
    });
    ui.add_space(6.0);
    controls::section(ui, tr!("world_map.flags"), |ui| {
        let mut bits = u16::from(path.bits);
        bit_fields(ui, &mut bits, &PATH_BITS);
        path.bits = (bits & 0xFF) as u8;
    });
    ui.add_space(6.0);
    controls::section(ui, tr!("world_map.path_users"), |ui| {
        if users.is_empty() {
            ui.weak(tr!("world_map.path_unused"));
        }
        for user in users {
            ui.label(user);
        }
    });
}

fn marker_panel(ui: &mut Ui, world: &mut WorldMap, picked: Picked) {
    let (nodes, paths) = (world.nodes.len(), world.paths.len());
    let Some(marker) = marker_mut(world, picked) else { return };
    let (title, of, count, first) = match picked {
        Picked::Sign(_) => (tr!("world_map.sign_title"), tr!("world_map.sign_path"), paths, 1),
        Picked::Building(_) => (tr!("world_map.building_title"), tr!("world_map.marker_node"), nodes, 0),
        _ => (tr!("world_map.toad_house_title"), tr!("world_map.marker_node"), nodes, 0),
    };
    controls::title(ui, title);
    fields(ui, "world-map-marker", |ui| {
        field(ui, of, |ui| {
            // A sign cannot stand on path 0: that number ends the game's list of signs.
            ui.add(controls::number(&mut marker.index).range(first..=count.saturating_sub(1) as i32));
        });
        field(ui, tr!("world_map.position"), |ui| position_fields(ui, &mut marker.position, true));
    });
    if matches!(picked, Picked::Building(_)) {
        ui.weak(tr!("world_map.building_tip"));
    }
}

/// The panel with nothing picked: what belongs to the whole world, and every node and path by number, since a path no
/// exit takes cannot be picked on the map.
fn world_panel(ui: &mut Ui, world: &mut WorldMap, picked: &mut Option<Picked>) {
    let nodes = world.nodes.len();
    controls::section(ui, tr!("world_map.roaming"), |ui| {
        for (number, enemy) in world.roaming.iter_mut().enumerate() {
            let [node, kind] = enemy;
            ui.push_id(number, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr!("world_map.roaming_node"));
                    index_field(ui, node, nodes);
                    let names: Vec<(u8, &str)> = ROAMING.iter().map(|(value, name)| (*value, i18n::text(name))).collect();
                    if let Some(chosen) = controls::numbered_choice("world-map-roaming", &names).show(ui, Some((*kind).into())) {
                        *kind = chosen;
                    }
                });
            });
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(tr!("world_map.world_flags"));
        ui.add(controls::number(&mut world.flags).hexadecimal(4, false, true));
    });
    ui.add_space(6.0);
    controls::group(ui, "world-map-nodes", tr_n!("world_map.nodes", nodes), true, |ui| {
        for (index, node) in world.nodes.iter().enumerate() {
            if Row::new(format!("{index} – {}", kind_name(node.kind))).show(ui).clicked() {
                *picked = Some(Picked::Node(index));
            }
        }
    });
    controls::group(ui, "world-map-paths", tr_n!("world_map.paths", world.paths.len()), false, |ui| {
        for index in 0..world.paths.len() {
            if Row::new(tr!("world_map.path_title", index)).show(ui).clicked() {
                *picked = Some(Picked::Path(index));
            }
        }
    });
    // Each route is a list of paths taken one after another. A list keeps its length: the game's table has no room.
    let paths = world.paths.len();
    controls::group(ui, "world-map-routes", tr!("world_map.routes"), false, |ui| {
        for (number, route) in world.routes.iter_mut().enumerate() {
            ui.label(if number == 0 { tr!("world_map.route_first").to_owned() } else { tr!("world_map.route_after", number) });
            for (index, step) in route.iter_mut().enumerate() {
                ui.push_id((number, index), |ui| {
                    ui.horizontal(|ui| {
                        if Button::new(tr!("world_map.step.path")).show(ui).on_hover_text(tr!("world_map.step.show_tip")).clicked() {
                            *picked = Some(Picked::Path(step.path.into()));
                        }
                        index_field(ui, &mut step.path, paths);
                        ui.add(controls::number(&mut step.bits).hexadecimal(2, false, true)).on_hover_text(tr!("world_map.step.bits_tip"));
                        ui.weak(step_words(step.bits));
                    });
                });
            }
            ui.add_space(4.0);
        }
    });
}

/// The editor. `levels` are the levels a node can open, from [`level_choices`]. Returns whether Save was pressed.
/// The world shown, for Blender: the models the game draws, where they stand, and the nodes and paths to move.
/// `None` until the world's files are here.
fn blender_files(doc: &WorldMapDoc, view: &WorldMapView) -> Option<(Vec<u8>, String)> {
    let world = doc.maps.worlds.get(view.world)?;
    let files = world_files(world, view.world);
    let moves = view.curves.get(&files.moves)?;
    view.models.get(&files.ground)?;
    let placed = placements(world, view.world, &files);
    let mut models: Vec<(&str, &ModelMesh)> = Vec::new();
    let mut stood = Vec::new();
    for (path, turn, at) in &placed {
        let Some(mesh) = view.models.get(path) else { continue };
        let known = models.iter().position(|(name, _)| name == path);
        let model = known.unwrap_or_else(|| {
            models.push((path, mesh));
            models.len() - 1
        });
        stood.push((model, *turn, *at));
    }
    let nodes: Vec<[i32; 3]> = world.nodes.iter().map(|node| node.position).collect();
    Some((world_map_blender::glb(&models, &stood), world_map_blender::scene(view.world, &nodes, moves)))
}

/// The paths whose walk does not start and end on the two nodes it joins, to within two map units across the ground.
fn loose_paths(world: &WorldMap, curves: &[Vec<[f32; 3]>]) -> Vec<usize> {
    let mut loose = Vec::new();
    for node in &world.nodes {
        for exit in &node.exits {
            let path = usize::from(exit.path);
            let curve =
                world.paths.get(path).filter(|record| record.bits & LEFTOVER == 0).and_then(|record| curves.get(usize::from(record.animation)));
            let ends = curve.and_then(|curve| curve.first().zip(curve.last()));
            let (Some((first, last)), Some(other)) = (ends, world.nodes.get(usize::from(exit.destination))) else { continue };
            let apart = |point: &[f32; 3], node: &WorldMapNode| {
                let [x, _, z] = node.position;
                let [px, _, pz] = point;
                (px - x as f32).hypot(pz - z as f32)
            };
            let met = |from: &WorldMapNode, to: &WorldMapNode| apart(first, from) <= 2.0 && apart(last, to) <= 2.0;
            if !met(node, other) && !met(other, node) && !loose.contains(&path) {
                loose.push(path);
            }
        }
    }
    loose.sort_unstable();
    loose
}

/// Takes what Blender's file says of the world shown: nodes move as an edit that can be undone, and moved paths are
/// written into the world's `move` file, which Save sends with the maps. Says what changed, and which paths no longer
/// end on their nodes, since the game would show the walker jump there.
fn take_from_blender(doc: &mut WorldMapDoc, view: &mut WorldMapView, text: &str) -> Result<String, String> {
    let not_ready = || tr!("world_map.blender.not_ready").to_owned();
    let world = doc.maps.worlds.get_mut(view.world).ok_or_else(not_ready)?;
    let path = world_files(world, view.world).moves;
    let (old_moves, file) = view.curves.get(&path).zip(view.move_files.get(&path)).ok_or_else(not_ready)?;
    let (nodes, moves) = world_map_blender::read_scene(text, view.world, world.nodes.len(), old_moves.len())?;
    let written = bigstar_formats::write_nsbca_paths(file, &moves).map_err(|error| error.message)?;
    // As the game will read them: places are kept to 1/4096 of a unit.
    let moves = bigstar_formats::parse_nsbca_paths(&written).map_err(|error| error.message)?;
    let loose_before = loose_paths(world, old_moves);
    let moved_paths = moves.iter().zip(old_moves).filter(|(new, old)| new != old).count();
    let mut moved_nodes = 0;
    for (node, position) in world.nodes.iter_mut().zip(nodes) {
        moved_nodes += usize::from(node.position != position);
        node.position = position;
    }
    let loose: Vec<String> = loose_paths(world, &moves).iter().filter(|path| !loose_before.contains(path)).map(|path| path.to_string()).collect();
    if moved_paths > 0 {
        doc.files.insert(path.clone(), written.clone());
        view.move_files.insert(path.clone(), written);
        view.curves.insert(path, moves);
    }
    let done = tr!("world_map.blender.read_done", world = view.world + 1, paths = moved_paths, nodes = moved_nodes);
    if loose.is_empty() { Ok(done) } else { Err(format!("{done} {}", tr!("world_map.blender.loose_ends", paths = loose.join(", ")))) }
}

#[derive(Clone, Copy, PartialEq)]
enum Blender {
    Open,
    Read,
    StartOver,
}

/// What a frame of the editor asks of its owner.
#[derive(Default)]
pub struct Shown {
    /// The maps are to be saved, and these files (a path and its bytes) written with them.
    pub save: bool,
    pub files: Vec<(String, Vec<u8>)>,
    /// Something to tell the person: how it went, or what went wrong.
    pub said: Option<Result<String, String>>,
}

/// `key` names the open ROM or project where files for it are kept.
pub fn show(
    ui: &mut Ui,
    doc: &mut WorldMapDoc,
    view: &mut WorldMapView,
    levels: &[(u16, String)],
    services: &dyn crate::Services,
    key: &str,
) -> Shown {
    let before = doc.maps.clone();
    let mut save = false;
    let mut blender = None;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let button = Button::new(tr!("common.save")).with_icon(icons::SAVE).enabled(doc.dirty());
            save = (if doc.dirty() { button.primary() } else { button }).show(ui).on_hover_text(tr!("world_map.save_tip")).clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                match history_buttons(ui, doc.can_undo(), doc.can_redo()) {
                    Some(HistoryButton::Undo) => doc.undo(),
                    Some(HistoryButton::Redo) => doc.redo(),
                    None => {}
                }
                if Button::new(tr!("world_map.fit")).show(ui).clicked() {
                    view.fitted = None;
                }
                controls::toggle(ui, &mut view.show_model, tr!("world_map.model")).on_hover_text(tr!("world_map.model_tip"));
                controls::toggle(ui, &mut view.show_routes, tr!("world_map.bowser_jr")).on_hover_text(tr!("world_map.bowser_jr_tip"));
                ui.label(tr!("world_map.tilt"));
                let tilt = ui.add(controls::number(&mut view.tilt).range(20.0..=90.0).speed(0.5).max_decimals(0).suffix("°"));
                // A view the person has not moved stays fitted as it tips.
                if tilt.on_hover_text(tr!("world_map.tilt_tip")).changed() && !view.moved {
                    view.fitted = None;
                }
                // In Blender a path's points are moved with Blender's own tools. Only the desktop app can start it.
                if services.can_use_blender() {
                    controls::menu_button(ui, tr!("world_map.blender"), |ui| {
                        for (action, name, tip) in [
                            (Blender::Open, tr!("world_map.blender.open"), tr!("world_map.blender.open_tip")),
                            (Blender::Read, tr!("world_map.blender.read"), tr!("world_map.blender.read_tip")),
                            (Blender::StartOver, tr!("world_map.blender.start_over"), tr!("world_map.blender.start_over_tip")),
                        ] {
                            if Button::menu(name).show(ui).on_hover_text(tip).clicked() {
                                blender = Some(action);
                                ui.close();
                            }
                        }
                    });
                }
                controls::hint(ui, tr!("world_map.help"));
            });
        });
    });
    let names: Vec<String> = (1..=doc.maps.worlds.len()).map(|number| crate::level_list::shown_name(&format!("World {number}"))).collect();
    let tabs: Vec<(usize, &str)> = names.iter().map(String::as_str).enumerate().collect();
    let mut world = view.world;
    if controls::tabs(ui, "world-map-worlds", &mut world, &tabs) {
        view.show_world(world);
    }
    ui.add_space(2.0);

    controls::side_panel(ui, egui::Panel::right("world-map-properties"), 340.0).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let Some(world) = doc.maps.worlds.get_mut(view.world) else { return };
            if view.picked.is_some() && Button::new(tr!("world_map.back_to_world")).small().quiet().show(ui).clicked() {
                view.picked = None;
            }
            match view.picked {
                Some(Picked::Node(index)) => node_panel(ui, world, index, levels),
                Some(Picked::Path(index)) => path_panel(ui, world, index),
                Some(picked) => marker_panel(ui, world, picked),
                None => world_panel(ui, world, &mut view.picked),
            }
        });
    });
    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| canvas(ui, doc, view));

    // Everything a frame changed is one undo step, which stays open while the pointer is held: a drag, on the map or
    // of a number, is undone whole.
    if doc.maps != before && !doc.history.is_open() {
        let name = if view.dragging.is_some() { view.step } else { key!("world_map.step.change") };
        doc.history.begin(i18n::text(name), &before);
    }
    if doc.history.is_open() && !ui.input(|input| input.pointer.any_down()) {
        doc.history.commit(&doc.maps);
    }
    // Each world opened in Blender has a folder of its own, kept for this ROM or project.
    let folder = format!("{key}-world{}", view.world + 1);
    let said = blender.map(|action| match action {
        Blender::Read => services.read_from_blender(&folder).and_then(|text| take_from_blender(doc, view, &text)),
        Blender::Open | Blender::StartOver => {
            let (glb, scene) = blender_files(doc, view).ok_or_else(|| tr!("world_map.blender.not_ready").to_owned())?;
            let files: [(&str, &[u8]); 4] = [
                ("world.glb", &glb),
                ("scene.json", scene.as_bytes()),
                ("build.py", world_map_blender::BUILD_SCRIPT.as_bytes()),
                ("read.py", world_map_blender::READ_SCRIPT.as_bytes()),
            ];
            let file = services.open_in_blender(&folder, &files, action == Blender::StartOver)?;
            Ok(tr!("world_map.blender.opened", world = view.world + 1, file = file))
        }
    });
    if save {
        doc.sent = Some(doc.maps.clone());
    }
    let files = if save { std::mem::take(&mut doc.files).into_iter().collect() } else { Vec::new() };
    Shown { save, files, said }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigstar_protocol::{AreaSummary, LevelSummary};

    #[test]
    fn levels_are_numbered_by_their_areas_in_file_order() {
        let level = |name: &str, tokens: &[&str]| LevelSummary {
            display_name: name.to_owned(),
            areas: tokens
                .iter()
                .map(|token| AreaSummary {
                    token: (*token).to_owned(),
                    display_name: String::new(),
                    available: true,
                    course_path: String::new(),
                    bgdat_path: String::new(),
                })
                .collect(),
        };
        // The list shows the tower before 1-2, but the game counts by file name; an archive's area is not counted.
        let world = LevelGroup {
            name: "World 1".to_owned(),
            groups: Vec::new(),
            levels: vec![
                level("1-1", &["course/A01_1", "course/A01_2"]),
                level("Tower", &["course/A07_1"]),
                level("1-2", &["course/A02_1"]),
                level("Field", &["ARCHIVE/Dat_Field.narc/Dat/Field/J01_1"]),
            ],
        };
        let root = LevelGroup { name: String::new(), groups: vec![world], levels: Vec::new() };
        let choices = level_choices(&root);
        let numbers: Vec<(u16, &str)> = choices.iter().map(|(number, name)| (*number, name.as_str())).collect();
        assert_eq!(&numbers[..3], [(0, "1-1"), (2, "1-2"), (3, "Tower")]);
        assert_eq!(numbers.last().map(|(number, _)| *number), Some(WORLD_MAP_NO_LEVEL));
    }
}
