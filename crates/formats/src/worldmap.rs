//! The world maps' tables in the world map overlay (overlay 8): for each of the eight worlds its nodes, the exits
//! between them, its paths, where the nodes stand, and where the star coin signs, towers and castles, and Toad houses
//! are drawn.
//!
//! The tables are found by their shape rather than by an address, so every region reads the same way. They are edited
//! in place: every record keeps its size and every list its length, because the game's code and the save file both
//! count on them. Layout learned from the game with the help of the nsmbds decompilation (see `docs/licenses.md`).

use bigstar_core::{Error, ErrorCode, LittleEndianReader, LittleEndianWriter, Result};
use serde::{Deserialize, Serialize};

pub const WORLD_MAP_COUNT: usize = 8;
/// The overlay the world map scene and its tables are in.
pub const WORLD_MAP_OVERLAY: u32 = 8;
/// The save file keeps this many node and path flags for a world, so no world has more without the save patch.
pub const WORLD_MAP_MAX_NODES: usize = 25;
pub const WORLD_MAP_MAX_PATHS: usize = 30;
/// What a world holds with the world map module's save patch, which keeps the flags past the save file's itself.
pub const WORLD_MAP_MORE_NODES: usize = 50;
pub const WORLD_MAP_MORE_PATHS: usize = 60;
/// A node's `level` when it opens no level: one past the game's last area.
pub const WORLD_MAP_NO_LEVEL: u16 = 0xB9;

const TABLE_RECORD: usize = 0x28;
const NODE_RECORD: usize = 0x0C;
const PLACE_RECORD: usize = 0x18;
const MARKER_RECORD: usize = 0x10;
const EXIT_END: u8 = 0xFF;
/// The lists of lower-screen marks: one a world, and the last world's second.
const MARK_LISTS: usize = WORLD_MAP_COUNT + 1;
const VIEW_RECORD: usize = 16;
/// What the game has room for in a world while it runs, and the most steps of a route that are read back.
pub const WORLD_MAP_MAX_EXITS: usize = 8;
pub const WORLD_MAP_MAX_SIGNS: usize = 5;
pub const WORLD_MAP_MAX_BUILDINGS: usize = 4;
pub const WORLD_MAP_MAX_TOAD_HOUSES: usize = 8;
pub const WORLD_MAP_MAX_ROUTES: usize = 5;
pub const WORLD_MAP_MAX_STEPS: usize = 32;

/// One way out of a node. Bits 0-1 of `bits` are the direction that takes it (0 down, 1 right, 2 up, 3 left), 0x10
/// takes it with A instead, and 0x40 walks the path's animation backwards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMapExit {
    pub destination: u8,
    pub path: u8,
    pub bits: u16,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMapNode {
    /// The level the node opens, counted in areas through the game's level table; [`WORLD_MAP_NO_LEVEL`] for none.
    pub level: u16,
    /// The node the camera centres on instead of this one, when not 0.
    pub camera_node: u8,
    /// What stands on the node: 1-8 a numbered level, 13 a tower, 15 a pipe, and so on.
    pub kind: u8,
    pub bits: u16,
    pub exits: Vec<WorldMapExit>,
    /// The paths that appear when the node's level is cleared by its normal exit, then by its secret exit; 0 ends a list.
    pub reveal_paths: [[u8; 4]; 2],
    /// The node the camera shows while each of those sets appears.
    pub reveal_focus: [u16; 2],
    /// In whole map units: x along the map, y up, z towards the camera.
    pub position: [i32; 3],
}

/// Bit 0x01 of `bits` hides the path until it is revealed, 0x02 puts a star coin sign of `cost` on it, 0x04 makes it a pipe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMapPath {
    /// Which animation of the world's `move` file the walk along it plays.
    pub animation: u8,
    pub cost: u8,
    pub bits: u8,
}

/// One step of a cutscene's route across the map: the path taken, and how. Bowser Jr. runs the routes; Mario jumps
/// into and out of a tower or castle by the first step of its route, and leaves the map by the rest.
/// Bit 0x10 of `bits` takes the path backwards. 0x04 has him shrink into the building whose number is the low two
/// bits, 0x08 has him grow out of one, and 0x20 has Peach call out as the step starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMapStep {
    pub path: u8,
    pub bits: u8,
}

/// Something drawn at a place of its own: a sign on path `index`, or a building or Toad house for node `index`.
/// The position is 20.12 fixed point.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMapMarker {
    pub index: i32,
    pub position: [i32; 3],
}

/// How the game's camera looks at a world, as the game keeps it: fixed point with 12 fraction bits. `height` is how
/// far above the ground the point it looks at is, `distance` how far back it stands, `pitch` how far it is tipped
/// down in sixteenths of an angle unit of which 65536 make a turn (negative looks down), and `field_of_view` whole
/// degrees. Use [`WorldMapCamera::tilt_degrees`] for the pitch as an angle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMapCamera {
    pub height: i32,
    pub distance: i32,
    pub pitch: i32,
    pub field_of_view: i32,
}

impl WorldMapCamera {
    /// The ranges the game's camera stays sound in, which are also what tells the table of views from other data:
    /// the point looked at within 1024 units of the ground, the camera 16 to 2047 units back (its far plane is at
    /// 2048), tipped down by no more than a quarter turn, seeing 1 to 89 whole degrees.
    pub fn fits(&self) -> bool {
        (-0x40_0000..=0x40_0000).contains(&self.height)
            && (0x1_0000..=0x7F_F000).contains(&self.distance)
            && (-0x4_0000..=0).contains(&self.pitch)
            && (0x1000..=0x5_9000).contains(&self.field_of_view)
            && self.field_of_view % 0x1000 == 0
    }

    /// How far the camera is tipped down, in degrees: 90 looks straight down.
    pub fn tilt_degrees(&self) -> f32 {
        -(self.pitch as f32) / 16.0 * 360.0 / 65536.0
    }

    /// Sets the tilt; the game drops the pitch's low four bits, so it is kept a multiple of sixteen.
    pub fn set_tilt_degrees(&mut self, degrees: f32) {
        self.pitch = -((degrees * 65536.0 / 360.0).round() as i32) * 16;
    }
}

/// The views the game has of each world: as it is played, and zoomed out.
pub const WORLD_MAP_VIEWS: usize = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMap {
    pub nodes: Vec<WorldMapNode>,
    pub paths: Vec<WorldMapPath>,
    pub signs: Vec<WorldMapMarker>,
    pub buildings: Vec<WorldMapMarker>,
    pub toad_houses: Vec<WorldMapMarker>,
    /// The two wandering enemies: the node each starts on, and its kind (0 a Hammer Bro, 1 a flying ? block).
    pub roaming: [[u8; 2]; 2],
    pub flags: u16,
    /// The cutscenes' routes: the first when the world is first entered, the next four when a node with the
    /// cutscene bit of that number is cleared. The game's worlds have three to five.
    #[serde(default)]
    pub routes: Vec<Vec<WorldMapStep>>,
    /// The files the game draws the world with, by the columns of [`world_map_files`]; empty when its table was not
    /// found. Read for the editor to draw by, and never written.
    #[serde(default)]
    pub files: Vec<String>,
    /// The number of the song the game plays on the world's map, when its list was found. Read, and never written.
    #[serde(default)]
    pub song: Option<u32>,
    /// Where each node is marked on the lower screen's map, in its pixels: x along the map, which scrolls, and y
    /// down. A node the picture does not show is kept off the screen at -9, -13. Empty when the lists were not found.
    #[serde(default)]
    pub marks: Vec<[i16; 2]>,
    /// The same for the picture the last world changes to once its second half opens; empty in the others.
    #[serde(default)]
    pub marks_late: Vec<[i16; 2]>,
    /// The camera's [`WORLD_MAP_VIEWS`] views of the world, the one it is played in first; empty where the table of
    /// them was not found.
    #[serde(default)]
    pub views: Vec<WorldMapCamera>,
}

/// Where a node at `position` would be marked on the lower screen's map, going by the marked node nearest to it:
/// the game's pictures draw the map's three rows 20 pixels apart, and about 15 pixels to 64 units along.
pub fn world_map_mark(world: &WorldMap, marks: &[[i16; 2]], position: [i32; 3]) -> [i16; 2] {
    let shown = world.nodes.iter().zip(marks).filter(|(_, mark)| mark[1] >= 0);
    let near = shown.min_by_key(|(node, _)| (i64::from(node.position[0]) - i64::from(position[0])).abs());
    let x = near.map_or(128, |(node, mark)| i32::from(mark[0]) + (position[0] - node.position[0]) * 15 / 64);
    [x.clamp(0, 511) as i16, (55 + position[2] * 20 / 64).clamp(0, 191) as i16]
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldMaps {
    pub worlds: Vec<WorldMap>,
    /// Whether the lists may change length: `None` in a ROM edited directly, which has no build to place new tables;
    /// in a project, whether its world map module is on. Told by the host, and never written.
    #[serde(default)]
    pub room: Option<bool>,
    /// Whether the module's save patch is on, so that a world holds more nodes and paths than the save file has
    /// flags for: `None` where there is no module to carry it. Told by the host, and never written.
    #[serde(default)]
    pub more: Option<bool>,
    /// Whether the maps can only be looked at: they are a code patch's own, as Goombatlas exports them, compiled into
    /// the game's code where no list's length is sure. Told by the host, and never written.
    #[serde(default)]
    pub read_only: bool,
}

impl WorldMaps {
    /// The most nodes and paths a world may have.
    pub fn most(&self) -> (usize, usize) {
        if self.more == Some(true) { (WORLD_MAP_MORE_NODES, WORLD_MAP_MORE_PATHS) } else { (WORLD_MAP_MAX_NODES, WORLD_MAP_MAX_PATHS) }
    }
}

fn parse_error(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::ParseError, message)
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// Where one world's tables are in the overlay, as offsets into it.
struct Layout {
    nodes: usize,
    paths: usize,
    roaming: usize,
    places: usize,
    signs: usize,
    buildings: usize,
    toad_houses: usize,
    routes: usize,
    node_count: usize,
    path_count: usize,
    flags: usize,
}

struct Overlay<'a> {
    reader: LittleEndianReader<'a>,
    length: usize,
    ram_address: u32,
    /// Parts of it that stand for memory nothing is known of, where no pointer may lead.
    holes: &'a [std::ops::Range<usize>],
    /// Whether the lists are a code patch's own, as Goombatlas exports them: their lengths are then told from the
    /// lists themselves, since the table of such a ROM may still give the original game's.
    patched: bool,
    /// The part of it that is the world map overlay itself, where the game's own tables are looked for.
    scan: std::ops::Range<usize>,
}

impl Overlay<'_> {
    /// The offset a pointer in the overlay names, when it names something inside the overlay.
    fn offset_of(&self, pointer: u32) -> Option<usize> {
        let offset = usize::try_from(pointer.checked_sub(self.ram_address)?).ok()?;
        (offset < self.length && !self.holes.iter().any(|hole| hole.contains(&offset))).then_some(offset)
    }

    fn pointer(&self, offset: usize) -> Result<usize> {
        self.offset_of(self.reader.u32(offset)?).ok_or_else(|| parse_error("a world map table points outside its overlay"))
    }

    fn i32(&self, offset: usize) -> Result<i32> {
        Ok(self.reader.u32(offset)? as i32)
    }

    fn vector(&self, offset: usize) -> Result<[i32; 3]> {
        Ok([self.i32(offset)?, self.i32(offset + 4)?, self.i32(offset + 8)?])
    }

    fn looks_like_table(&self, offset: usize) -> bool {
        (0..WORLD_MAP_COUNT).all(|world| self.looks_like_record(offset + world * TABLE_RECORD))
    }

    fn looks_like_record(&self, record: usize) -> bool {
        {
            let pointers = (0..8).all(|i| self.reader.u32(record + i * 4).is_ok_and(|pointer| self.offset_of(pointer).is_some()));
            let nodes = self.reader.u16(record + 0x20).unwrap_or(0) as usize;
            let paths = self.reader.u16(record + 0x22).unwrap_or(0) as usize;
            // A world with nodes and no paths is one a mod left unfinished.
            pointers && (1..=WORLD_MAP_MORE_NODES).contains(&nodes) && (usize::from(!self.patched)..=WORLD_MAP_MORE_PATHS).contains(&paths)
        }
    }

    /// Where the lists are that the world's record at `record` names, as far as they can be told: a list that does
    /// not read as one is left out, and one outside the overlay too.
    fn world_lists(&self, record: usize) -> Vec<std::ops::Range<usize>> {
        let list = |index: usize| self.reader.u32(record + index * 4).ok().and_then(|pointer| self.offset_of(pointer));
        let count = |at: usize| self.reader.u16(record + at).map_or(0, |count| (count as usize).min(WORLD_MAP_MORE_PATHS));
        let (nodes, paths) = (count(0x20), count(0x22));
        let mut lists = Vec::new();
        let mut sized = |start: Option<usize>, length: usize| lists.extend(start.map(|start| start..start + length));
        sized(list(0), nodes * NODE_RECORD);
        sized(list(1), paths * 4);
        sized(list(2), 4);
        sized(list(3), nodes * PLACE_RECORD);
        for (index, end, most) in [(4, 0, WORLD_MAP_MAX_SIGNS), (5, -1, WORLD_MAP_MAX_BUILDINGS), (6, -1, WORLD_MAP_MAX_TOAD_HOUSES)] {
            let markers = list(index).and_then(|at| self.markers(at, end, most).ok()).map_or(0, |markers| markers.len());
            // The record that ends the list is part of it.
            sized(list(index), (markers + 1).min(most) * MARKER_RECORD);
        }
        for node in 0..nodes {
            let exits = list(0).and_then(|at| self.exit_offsets(at + node * NODE_RECORD).ok().zip(self.pointer(at + node * NODE_RECORD).ok()));
            sized(exits.as_ref().map(|(_, first)| *first), exits.as_ref().map_or(0, |(exits, _)| (exits.len() + 1) * 4));
        }
        for route in
            (0..WORLD_MAP_MAX_ROUTES).map_while(|route| self.reader.u32(list(7)? + route * 4).ok().and_then(|pointer| self.offset_of(pointer)))
        {
            sized(Some(route), self.route(route).map_or(0, |steps| (steps.len() + 1) * 2));
        }
        lists
    }

    /// The worlds, counted from 1, that a table made longer than eight runs over: each record past the eighth that
    /// reads as a world's lies where the game has other things, and what it lies over of a world's lists is lost.
    fn run_over(&self) -> Vec<usize> {
        let Ok(table) = self.table() else { return Vec::new() };
        let end = table + WORLD_MAP_COUNT * TABLE_RECORD;
        let more = (0..).take_while(|extra| self.looks_like_record(end + extra * TABLE_RECORD)).count();
        let added = end..end + more * TABLE_RECORD;
        let hit = |world: &usize| self.world_lists(table + world * TABLE_RECORD).iter().any(|list| list.start < added.end && added.start < list.end);
        (0..WORLD_MAP_COUNT).filter(hit).map(|world| world + 1).collect()
    }

    /// Where the table of the eight worlds is.
    fn table(&self) -> Result<usize> {
        (self.scan.start..self.scan.end.saturating_sub(WORLD_MAP_COUNT * TABLE_RECORD))
            .step_by(4)
            .find(|offset| self.looks_like_table(*offset))
            .ok_or_else(|| match self.moved_table() {
                Some(address) => parse_error(format!(
                    "this ROM's world maps were moved out of overlay 8 by a code patch, to {address:#010x}; they cannot be opened from there yet"
                )),
                None => parse_error("the world map tables are not in this overlay"),
            })
    }

    /// Where a table of eight worlds points when its lists are elsewhere in the console's memory and not in the
    /// overlay, as a code patch that carries its own world maps leaves it.
    fn moved_table(&self) -> Option<u32> {
        let in_memory = |pointer: u32| (0x0200_0000..0x0240_0000).contains(&pointer);
        (self.scan.start..self.scan.end.saturating_sub(WORLD_MAP_COUNT * TABLE_RECORD)).step_by(4).find_map(|offset| {
            let word = |world: usize, index: usize| self.reader.u32(offset + world * TABLE_RECORD + index * 4).ok();
            let all = (0..WORLD_MAP_COUNT).all(|world| {
                let nodes = self.reader.u16(offset + world * TABLE_RECORD + 0x20).unwrap_or(0) as usize;
                (0..8).all(|index| word(world, index).is_some_and(in_memory)) && (1..=WORLD_MAP_MORE_NODES).contains(&nodes)
            });
            let outside = (0..WORLD_MAP_COUNT * 8).filter_map(|index| word(index / 8, index % 8)).find(|list| self.offset_of(*list).is_none());
            outside.filter(|_| all)
        })
    }

    /// One list of lower-screen marks, as the record at `offset` names it: where it is and how many it holds.
    fn mark_list(&self, offset: usize) -> Option<(usize, usize)> {
        let list = self.offset_of(self.reader.u32(offset).ok()?)?;
        let count = self.reader.u32(offset + 4).ok()? as usize;
        let on_the_map = |mark: usize| {
            let at = |i| self.reader.u16(list + mark * 4 + i).map(|value| value as i16);
            at(0).is_ok_and(|x| (-64..512).contains(&x)) && at(2).is_ok_and(|y| (-64..192).contains(&y))
        };
        ((1..=WORLD_MAP_MORE_NODES).contains(&count) && (0..count).all(on_the_map)).then_some((list, count))
    }

    /// Where the table of those lists is: nine records of a pointer and a count, with nothing else like it.
    fn marks_table(&self) -> Option<usize> {
        (self.scan.start..=self.scan.end.saturating_sub(MARK_LISTS * 8))
            .step_by(4)
            .find(|offset| (0..MARK_LISTS).all(|list| self.mark_list(offset + list * 8).is_some()))
    }

    fn view(&self, offset: usize) -> Option<WorldMapCamera> {
        let word = |index: usize| self.i32(offset + index * 4).ok();
        let view = WorldMapCamera { height: word(0)?, distance: word(1)?, pitch: word(2)?, field_of_view: word(3)? };
        view.fits().then_some(view)
    }

    /// Where the table of the camera's views is: two for each world, and nothing else in the overlay is sixteen
    /// such records in a row.
    fn views_table(&self) -> Option<usize> {
        let records = WORLD_MAP_COUNT * WORLD_MAP_VIEWS;
        (self.scan.start..=self.scan.end.saturating_sub(records * VIEW_RECORD))
            .step_by(4)
            .find(|offset| (0..records).all(|record| self.view(offset + record * VIEW_RECORD).is_some()))
    }

    fn marks(&self, record: usize) -> Vec<[i16; 2]> {
        let Some((list, count)) = self.mark_list(record) else { return Vec::new() };
        let at = |offset| self.reader.u16(offset).unwrap_or(0) as i16;
        (0..count).map(|mark| [at(list + mark * 4), at(list + mark * 4 + 2)]).collect()
    }

    fn layouts(&self) -> Result<Vec<Layout>> {
        let table = self.table()?;
        (0..WORLD_MAP_COUNT)
            .map(|world| {
                let record = table + world * TABLE_RECORD;
                let nodes = self.pointer(record)?;
                Ok(Layout {
                    nodes,
                    paths: self.pointer(record + 0x04)?,
                    roaming: self.pointer(record + 0x08)?,
                    places: self.pointer(record + 0x0C)?,
                    signs: self.pointer(record + 0x10)?,
                    buildings: self.pointer(record + 0x14)?,
                    toad_houses: self.pointer(record + 0x18)?,
                    routes: self.pointer(record + 0x1C)?,
                    node_count: self.reader.u16(record + 0x20)? as usize,
                    path_count: self.reader.u16(record + 0x22)? as usize,
                    flags: record + 0x24,
                })
            })
            .collect::<Result<Vec<_>>>()
            .map(|layouts| if self.patched { self.measured(layouts) } else { layouts })
    }

    /// A code patch's lists with the lengths they have, where the table says another: Goombatlas's export can leave
    /// the original game's counts there. Only a node starts with a pointer to a list of exits that ends, so the
    /// nodes are those, up to where another list starts. Nothing ends the list of paths. Where the next list of any
    /// world starts close after it and all between reads as paths, it reaches to there, as a compiler lays that
    /// export out. Otherwise it holds the paths the nodes name and those after them that read as paths, so paths
    /// nothing names may be missed, or memory that reads as a path taken for one.
    fn measured(&self, mut layouts: Vec<Layout>) -> Vec<Layout> {
        let lists = |layout: &Layout| {
            [layout.nodes, layout.paths, layout.roaming, layout.places, layout.signs, layout.buildings, layout.toad_houses, layout.routes]
        };
        let firsts: Vec<usize> = layouts.iter().flat_map(lists).collect();
        let nodes_of = |layout: &Layout| {
            let most = firsts.iter().filter(|start| **start > layout.nodes).map(|start| (start - layout.nodes) / NODE_RECORD).min();
            (0..most.unwrap_or(WORLD_MAP_MORE_NODES).min(WORLD_MAP_MORE_NODES))
                .take_while(|node| self.exit_offsets(layout.nodes + node * NODE_RECORD).is_ok())
                .count()
        };
        let mut starts: Vec<usize> = layouts
            .iter()
            .flat_map(|layout| {
                let exits = (0..nodes_of(layout)).filter_map(|node| self.pointer(layout.nodes + node * NODE_RECORD).ok());
                lists(layout).into_iter().chain(exits).collect::<Vec<_>>()
            })
            .collect();
        starts.sort_unstable();
        for layout in &mut layouts {
            // A world whose lists are still the overlay's own has the game's counts.
            if self.scan.contains(&layout.nodes) {
                continue;
            }
            let nodes = nodes_of(layout);
            if nodes != layout.node_count {
                let exits = (0..nodes).filter_map(|node| self.exit_offsets(layout.nodes + node * NODE_RECORD).ok()).flatten();
                let named = exits.filter_map(|exit| self.reader.u8(exit + 1).ok()).map(|path| usize::from(path) + 1).max().unwrap_or(0);
                let room = starts.iter().find(|start| **start > layout.paths).map_or(usize::MAX, |next| (next - layout.paths) / 4);
                let word = |path: usize| self.reader.u32(layout.paths + path * 4).ok();
                // A path's last byte is always zero.
                let reads = |path: &usize| word(*path).is_some_and(|word| word >> 24 == 0);
                layout.path_count = if room <= WORLD_MAP_MORE_PATHS && (named..room).all(|path| reads(&path)) {
                    room
                } else {
                    let after = (named..room.min(WORLD_MAP_MORE_PATHS)).take_while(|path| reads(path) && word(*path) != Some(0)).count();
                    (named + after).min(WORLD_MAP_MORE_PATHS)
                };
                layout.node_count = nodes;
            }
        }
        layouts
    }

    /// The offsets of a node's exits, which end at the first whose destination is [`EXIT_END`].
    fn exit_offsets(&self, node: usize) -> Result<Vec<usize>> {
        let first = self.pointer(node)?;
        let mut offsets = Vec::new();
        for offset in (first..).step_by(4).take(WORLD_MAP_MAX_EXITS + 1) {
            if self.reader.u8(offset)? == EXIT_END {
                return Ok(offsets);
            }
            offsets.push(offset);
        }
        Err(parse_error("a world map node's exits do not end"))
    }

    /// The markers at `offset`, which end at the first whose index is `end`, or after `maximum`.
    fn markers(&self, offset: usize, end: i32, maximum: usize) -> Result<Vec<WorldMapMarker>> {
        let mut markers = Vec::new();
        for record in (offset..).step_by(MARKER_RECORD).take(maximum) {
            let index = self.i32(record)?;
            if index == end {
                break;
            }
            markers.push(WorldMapMarker { index, position: self.vector(record + 4)? });
        }
        Ok(markers)
    }

    /// Where each route's steps start. The list of routes has no count: it ends where a word no longer points into the
    /// overlay, which is how the game's own data follows it, or at the five the game can ask for.
    fn route_offsets(&self, layout: &Layout) -> Vec<usize> {
        (0..WORLD_MAP_MAX_ROUTES)
            .map_while(|route| self.reader.u32(layout.routes + route * 4).ok().and_then(|pointer| self.offset_of(pointer)))
            .collect()
    }

    /// A route's steps, which end at the first whose path is [`EXIT_END`].
    fn route(&self, offset: usize) -> Result<Vec<WorldMapStep>> {
        let mut steps = Vec::new();
        while steps.len() < WORLD_MAP_MAX_STEPS && self.reader.u8(offset + steps.len() * 2)? != EXIT_END {
            steps.push(WorldMapStep { path: self.reader.u8(offset + steps.len() * 2)?, bits: self.reader.u8(offset + steps.len() * 2 + 1)? });
        }
        Ok(steps)
    }

    fn world(&self, layout: &Layout) -> Result<WorldMap> {
        let r = &self.reader;
        let mut world = WorldMap::default();
        for index in 0..layout.node_count {
            let node = layout.nodes + index * NODE_RECORD;
            let place = layout.places + index * PLACE_RECORD;
            let mut reveal_paths = [[0u8; 4]; 2];
            for (i, slot) in reveal_paths.iter_mut().flatten().enumerate() {
                *slot = r.u8(place + i)?;
            }
            let exits = self.exit_offsets(node)?;
            world.nodes.push(WorldMapNode {
                level: r.u16(node + 4)?,
                camera_node: r.u8(node + 6)?,
                kind: r.u8(node + 7)?,
                bits: r.u16(node + 8)?,
                exits: exits
                    .into_iter()
                    .map(|exit| Ok(WorldMapExit { destination: r.u8(exit)?, path: r.u8(exit + 1)?, bits: r.u16(exit + 2)? }))
                    .collect::<Result<_>>()?,
                reveal_paths,
                reveal_focus: [r.u16(place + 8)?, r.u16(place + 10)?],
                position: self.vector(place + 12)?,
            });
        }
        for index in 0..layout.path_count {
            let path = layout.paths + index * 4;
            world.paths.push(WorldMapPath { animation: r.u8(path)?, cost: r.u8(path + 1)?, bits: r.u8(path + 2)? });
        }
        world.signs = self.markers(layout.signs, 0, WORLD_MAP_MAX_SIGNS)?;
        world.buildings = self.markers(layout.buildings, -1, WORLD_MAP_MAX_BUILDINGS)?;
        world.toad_houses = self.markers(layout.toad_houses, -1, WORLD_MAP_MAX_TOAD_HOUSES)?;
        for (i, slot) in world.roaming.iter_mut().flatten().enumerate() {
            *slot = r.u8(layout.roaming + i)?;
        }
        world.flags = r.u16(layout.flags)?;
        world.routes = self.route_offsets(layout).into_iter().map(|offset| self.route(offset)).collect::<Result<_>>()?;
        Ok(world)
    }
}

/// Reads the eight world maps out of the decompressed world map overlay, which the game loads at `ram_address`.
pub fn parse_world_maps(overlay: &[u8], ram_address: u32) -> Result<WorldMaps> {
    read_world_maps(overlay, ram_address, &[], None)
}

/// Reads the world maps where a code patch moved their lists out of the overlay: `memory` is the console's memory
/// from `ram_address` as the game has it once loaded, `overlay` the part of it that is the world map overlay, and
/// `holes` the parts nothing is known of.
pub fn parse_world_maps_around(
    memory: &[u8],
    ram_address: u32,
    holes: &[std::ops::Range<usize>],
    overlay: std::ops::Range<usize>,
) -> Result<WorldMaps> {
    read_world_maps(memory, ram_address, holes, Some(overlay))
}

fn read_world_maps(memory: &[u8], ram_address: u32, holes: &[std::ops::Range<usize>], around: Option<std::ops::Range<usize>>) -> Result<WorldMaps> {
    let patched = around.is_some();
    let scan = around.unwrap_or(0..memory.len());
    let overlay = Overlay { reader: LittleEndianReader::new(memory), length: memory.len(), ram_address, holes, patched, scan };
    let mut worlds = overlay.layouts()?.iter().map(|layout| overlay.world(layout)).collect::<Result<Vec<_>>>()?;
    if let Some(table) = overlay.marks_table() {
        for (index, world) in worlds.iter_mut().enumerate() {
            world.marks = overlay.marks(table + index * 8);
        }
        if let Some(last) = worlds.last_mut() {
            last.marks_late = overlay.marks(table + WORLD_MAP_COUNT * 8);
        }
    }
    if let Some(table) = overlay.views_table() {
        for (index, world) in worlds.iter_mut().enumerate() {
            world.views = (0..WORLD_MAP_VIEWS).filter_map(|view| overlay.view(table + (index * WORLD_MAP_VIEWS + view) * VIEW_RECORD)).collect();
        }
    }
    Ok(WorldMaps { worlds, room: None, more: None, read_only: false })
}

/// How many files the game names for each world.
pub const WORLD_MAP_FILE_COLUMNS: usize = 16;
/// Columns of a world's files: its ground, the animations its paths are walked by, its scenery, its tower, its
/// castle, and the Toad houses (the Mega Mushroom's, the 1-Up's, their stand, and the item one).
pub const WORLD_MAP_FILE_GROUND: usize = 0;
pub const WORLD_MAP_FILE_MOVES: usize = 1;
/// What slides the ground's textures and what changes them, and what sways the scenery.
pub const WORLD_MAP_FILE_SLIDES: usize = 3;
pub const WORLD_MAP_FILE_PICTURES: usize = 4;
pub const WORLD_MAP_FILE_SCENERY: usize = 5;
pub const WORLD_MAP_FILE_SWAY: usize = 6;
pub const WORLD_MAP_FILE_TOWER: usize = 8;
pub const WORLD_MAP_FILE_CASTLE: usize = 10;
pub const WORLD_MAP_FILE_HOUSES: [usize; 3] = [15, 13, 12];
pub const WORLD_MAP_FILE_HOUSE_STAND: usize = 14;

/// The files each world is drawn with, as paths in the ROM: a table in the overlay of [`WORLD_MAP_FILE_COLUMNS`]
/// file numbers for each world. `path_of` names the file of a number. The table is found by its shape, as the others
/// are: every number names a file, and each world's first three kinds of file are a model, a joint animation and a
/// texture animation. A world that has no file of a kind names a placeholder there.
pub fn world_map_files(overlay: &[u8], path_of: impl Fn(u32) -> Option<String>) -> Option<Vec<Vec<String>>> {
    files_table(overlay, path_of).map(|(_, files)| files)
}

/// The song the game plays on each world's map: a list of numbers that lies a fixed way before the files, in the
/// USA game and the European one alike. `None` without the files, or where a number there could be no song's.
pub fn world_map_songs(overlay: &[u8], path_of: impl Fn(u32) -> Option<String>) -> Option<Vec<u32>> {
    let at = files_table(overlay, path_of)?.0.checked_sub(0x2288)?;
    let songs: Vec<u32> =
        overlay.get(at..)?.chunks_exact(4).take(WORLD_MAP_COUNT).filter_map(|word| Some(u32::from_le_bytes(word.try_into().ok()?))).collect();
    (songs.len() == WORLD_MAP_COUNT && songs.iter().all(|song| *song < 0x1_0000)).then_some(songs)
}

/// Where the table of files is in the overlay, and what it names.
fn files_table(overlay: &[u8], path_of: impl Fn(u32) -> Option<String>) -> Option<(usize, Vec<Vec<String>>)> {
    let words: Vec<u32> = overlay.chunks_exact(4).filter_map(|word| Some(u32::from_le_bytes(word.try_into().ok()?))).collect();
    let kinds = [(WORLD_MAP_FILE_GROUND, ".nsbmd"), (WORLD_MAP_FILE_MOVES, ".nsbca"), (WORLD_MAP_FILE_SLIDES, ".nsbta")];
    words.windows(WORLD_MAP_COUNT * WORLD_MAP_FILE_COLUMNS).enumerate().find_map(|(at, table)| {
        let mut worlds = Vec::new();
        for row in table.chunks(WORLD_MAP_FILE_COLUMNS) {
            for (column, ending) in kinds {
                if !path_of(*row.get(column)?)?.ends_with(ending) {
                    return None;
                }
            }
            worlds.push(row.iter().map(|number| path_of(*number)).collect::<Option<Vec<String>>>()?);
        }
        Some((at * 4, worlds))
    })
}

fn put(data: &mut [u8], offset: usize, bytes: &[u8]) -> Result<()> {
    let end = offset.checked_add(bytes.len());
    let slot = end
        .and_then(|end| data.get_mut(offset..end))
        .ok_or_else(|| Error::new(ErrorCode::OutOfBounds, "a world map record ends outside its overlay"))?;
    slot.copy_from_slice(bytes);
    Ok(())
}

fn put_vector(data: &mut [u8], offset: usize, vector: [i32; 3]) -> Result<()> {
    let mut writer = LittleEndianWriter::new(data);
    for (i, value) in vector.into_iter().enumerate() {
        writer.u32(offset + i * 4, value as u32)?;
    }
    Ok(())
}

fn put_markers(data: &mut [u8], offset: usize, markers: &[WorldMapMarker]) -> Result<()> {
    for (i, marker) in markers.iter().enumerate() {
        let record = offset + i * MARKER_RECORD;
        LittleEndianWriter::new(data).u32(record, marker.index as u32)?;
        put_vector(data, record + 4, marker.position)?;
    }
    Ok(())
}

/// Refuses a camera view the game's camera would not stay sound with, or that a later read would not find again.
fn check_views(maps: &WorldMaps) -> Result<()> {
    let sound = |world: &WorldMap| (world.views.is_empty() || world.views.len() == WORLD_MAP_VIEWS) && world.views.iter().all(WorldMapCamera::fits);
    if maps.worlds.iter().all(sound) {
        return Ok(());
    }
    Err(invalid("a world's camera view is out of range: height within 1024 units, distance 16 to 2047, tilt 0 to 90 degrees, field of view 1 to 89"))
}

/// Writes each world's camera views over the table of them at `table`. The table keeps its place and size, so this
/// is the same for a ROM and for a project's new tables.
fn put_views(image: &mut [u8], table: Option<usize>, maps: &WorldMaps) -> Result<()> {
    let Some(table) = table else { return Ok(()) };
    for (index, world) in maps.worlds.iter().enumerate() {
        for (number, view) in world.views.iter().enumerate() {
            let words = [view.height, view.distance, view.pitch, view.field_of_view];
            put(image, table + (index * WORLD_MAP_VIEWS + number) * VIEW_RECORD, &words.map(i32::to_le_bytes).concat())?;
        }
    }
    Ok(())
}

/// The lists of lower-screen marks in the order the game keeps them.
fn mark_lists(maps: &WorldMaps) -> impl Iterator<Item = &Vec<[i16; 2]>> {
    maps.worlds.iter().map(|world| &world.marks).chain(maps.worlds.last().map(|world| &world.marks_late))
}

/// Refuses a world that names a node or a path it does not have: the game reads its tables without checking.
/// Where the game's table of the eight worlds is in memory, in an overlay that holds it.
pub fn world_map_table(overlay: &[u8], ram_address: u32) -> Result<std::ops::Range<u32>> {
    let table =
        Overlay { reader: LittleEndianReader::new(overlay), length: overlay.len(), ram_address, holes: &[], patched: false, scan: 0..overlay.len() }
            .table()?;
    let start = ram_address + table as u32;
    Ok(start..start + (WORLD_MAP_COUNT * TABLE_RECORD) as u32)
}

/// Where the game has the lists the table of worlds names, the lower screen's marks and the camera's views: every
/// word of the clean overlay that a save of the maps may change, besides the table's own.
pub fn world_map_lists(overlay: &[u8], ram_address: u32) -> Result<Vec<std::ops::Range<u32>>> {
    let read =
        Overlay { reader: LittleEndianReader::new(overlay), length: overlay.len(), ram_address, holes: &[], patched: false, scan: 0..overlay.len() };
    let table = read.table()?;
    let mut lists: Vec<_> = (0..WORLD_MAP_COUNT).flat_map(|world| read.world_lists(table + world * TABLE_RECORD)).collect();
    if let Some(marks) = read.marks_table() {
        lists.extend((0..MARK_LISTS).filter_map(|list| read.mark_list(marks + list * 8)).map(|(list, count)| list..list + count * 4));
    }
    lists.extend(read.views_table().map(|views| views..views + WORLD_MAP_COUNT * WORLD_MAP_VIEWS * VIEW_RECORD));
    Ok(lists.into_iter().map(|list| ram_address + list.start as u32..ram_address + list.end as u32).collect())
}

/// The worlds, counted from 1, whose lists a table of worlds made longer than eight lies over: a code patch that
/// adds a ninth record writes it where the game keeps other lists, and those worlds then read wrong.
pub fn world_maps_run_over(overlay: &[u8], ram_address: u32) -> Vec<usize> {
    // The lists may be a code patch's own, outside the overlay: such a world is none the table can lie over.
    Overlay { reader: LittleEndianReader::new(overlay), length: overlay.len(), ram_address, holes: &[], patched: true, scan: 0..overlay.len() }
        .run_over()
}

/// What a world names that it does not have, if anything: a node, a path, or a sign on path 0.
pub fn world_map_fault(number: usize, world: &WorldMap) -> Option<String> {
    check_names(number, world).err().map(|fault| fault.message)
}

fn check_names(number: usize, world: &WorldMap) -> Result<()> {
    let node_in_range = |node: i64| (0..world.nodes.len() as i64).contains(&node);
    let path_in_range = |path: i64| (0..world.paths.len() as i64).contains(&path);
    for (index, node) in world.nodes.iter().enumerate() {
        let exits_fit = node.exits.iter().all(|exit| node_in_range(exit.destination.into()) && path_in_range(exit.path.into()));
        let reveals_fit = node.reveal_paths.iter().flatten().all(|path| path_in_range((*path).into()))
            && node.reveal_focus.iter().all(|node| node_in_range((*node).into()));
        if !exits_fit || !reveals_fit || !node_in_range(node.camera_node.into()) {
            return Err(invalid(format!("Node {index} of World {number} names a node or a path the world does not have")));
        }
    }
    // A sign on path 0 would end the list of signs, as the game reads it.
    let markers_fit = world.signs.iter().all(|sign| sign.index != 0 && path_in_range(sign.index.into()))
        && world.buildings.iter().chain(&world.toad_houses).all(|marker| node_in_range(marker.index.into()));
    // A step on a path the world does not have would play an animation that is not there.
    if !world.routes.iter().flatten().all(|step| path_in_range(step.path.into())) {
        return Err(invalid(format!("A route of World {number} names a path the world does not have")));
    }
    if !markers_fit {
        return Err(invalid(format!("A sign or building of World {number} names a node or a path the world does not have")));
    }
    Ok(())
}

/// Writes `maps` over the tables in `overlay`. Refused unless every list is as long as the one it replaces and no
/// value would end a list early or point past one: the tables cannot grow, and the game reads them without checking.
pub fn write_world_maps(overlay: &mut [u8], ram_address: u32, maps: &WorldMaps) -> Result<()> {
    let (layouts, exits, current, routes) = {
        let read = Overlay {
            reader: LittleEndianReader::new(overlay),
            length: overlay.len(),
            ram_address,
            holes: &[],
            patched: false,
            scan: 0..overlay.len(),
        };
        let layouts = read.layouts()?;
        let mut exits = Vec::new();
        for layout in &layouts {
            exits.push((0..layout.node_count).map(|node| read.exit_offsets(layout.nodes + node * NODE_RECORD)).collect::<Result<Vec<_>>>()?);
        }
        let current = layouts.iter().map(|layout| read.world(layout)).collect::<Result<Vec<_>>>()?;
        let routes: Vec<Vec<usize>> = layouts.iter().map(|layout| read.route_offsets(layout)).collect();
        (layouts, exits, current, routes)
    };
    if maps.worlds.len() != WORLD_MAP_COUNT {
        return Err(invalid("the game has eight world maps"));
    }
    if mark_lists(maps).flatten().any(|[x, y]| !(-64..512).contains(x) || !(-64..192).contains(y)) {
        return Err(invalid("a node's mark on the lower screen is off its map: x is -64 to 511, y -64 to 191"));
    }
    check_views(maps)?;
    for (number, ((((world, layout), exits), current), routes)) in maps.worlds.iter().zip(&layouts).zip(&exits).zip(&current).zip(&routes).enumerate()
    {
        let number = number + 1;
        let same_lengths = world.nodes.len() == current.nodes.len()
            && world.paths.len() == current.paths.len()
            && world.signs.len() == current.signs.len()
            && world.buildings.len() == current.buildings.len()
            && world.toad_houses.len() == current.toad_houses.len()
            && world.routes.len() == current.routes.len()
            && world.routes.iter().zip(&current.routes).all(|(route, current)| route.len() == current.len())
            && world.nodes.iter().zip(&current.nodes).all(|(node, current)| node.exits.len() == current.exits.len());
        if !same_lengths {
            return Err(invalid(format!(
                "World {number} cannot gain or lose nodes, paths, exits, signs, buildings or steps of a route: its tables keep their sizes"
            )));
        }
        check_names(number, world)?;

        for (index, (node, exits)) in world.nodes.iter().zip(exits).enumerate() {
            let record = layout.nodes + index * NODE_RECORD;
            let place = layout.places + index * PLACE_RECORD;
            put(overlay, record + 4, &node.level.to_le_bytes())?;
            put(overlay, record + 6, &[node.camera_node, node.kind])?;
            put(overlay, record + 8, &node.bits.to_le_bytes())?;
            for (exit, offset) in node.exits.iter().zip(exits) {
                put(overlay, *offset, &[exit.destination, exit.path])?;
                put(overlay, offset + 2, &exit.bits.to_le_bytes())?;
            }
            put(overlay, place, node.reveal_paths.as_flattened())?;
            put(overlay, place + 8, &node.reveal_focus[0].to_le_bytes())?;
            put(overlay, place + 10, &node.reveal_focus[1].to_le_bytes())?;
            put_vector(overlay, place + 12, node.position)?;
        }
        for (index, path) in world.paths.iter().enumerate() {
            put(overlay, layout.paths + index * 4, &[path.animation, path.cost, path.bits])?;
        }
        put_markers(overlay, layout.signs, &world.signs)?;
        put_markers(overlay, layout.buildings, &world.buildings)?;
        put_markers(overlay, layout.toad_houses, &world.toad_houses)?;
        put(overlay, layout.roaming, world.roaming.as_flattened())?;
        put(overlay, layout.flags, &world.flags.to_le_bytes())?;
        for (route, offset) in world.routes.iter().zip(routes) {
            for (index, step) in route.iter().enumerate() {
                put(overlay, offset + index * 2, &[step.path, step.bits])?;
            }
        }
    }
    // The lower screen's marks keep their lists: a mark past a list's end has nowhere to go.
    let lists = {
        let read = Overlay {
            reader: LittleEndianReader::new(overlay),
            length: overlay.len(),
            ram_address,
            holes: &[],
            patched: false,
            scan: 0..overlay.len(),
        };
        read.marks_table().map(|table| (0..MARK_LISTS).filter_map(|list| read.mark_list(table + list * 8)).collect::<Vec<_>>())
    };
    for ((list, count), marks) in lists.into_iter().flatten().zip(mark_lists(maps)) {
        for (mark, [x, y]) in marks.iter().take(count).enumerate() {
            put(overlay, list + mark * 4, &[x.to_le_bytes(), y.to_le_bytes()].concat())?;
        }
    }
    let views =
        Overlay { reader: LittleEndianReader::new(overlay), length: overlay.len(), ram_address, holes: &[], patched: false, scan: 0..overlay.len() }
            .views_table();
    put_views(overlay, views, maps)?;
    Ok(())
}

/// The world maps with their tables written anew after the overlay, where they have room to grow.
pub struct GrownWorldMaps {
    /// The overlay, its table of worlds pointing at the new tables, which follow it from `start`.
    pub image: Vec<u8>,
    pub start: usize,
    /// Where in `image` each word is that points at or after `start`: what a build has to place.
    pub pointers: Vec<usize>,
}

/// New tables being laid out after the overlay.
struct Growing {
    image: Vec<u8>,
    ram_address: u32,
    pointers: Vec<usize>,
}

impl Growing {
    /// Adds a table on a word boundary; `links` are the words of it that point at tables added before, by their
    /// place in `bytes` and where they point. Returns where the table is.
    fn table(&mut self, mut bytes: Vec<u8>, links: &[(usize, usize)]) -> Result<usize> {
        self.image.resize(self.image.len().next_multiple_of(4), 0);
        let at = self.image.len();
        for (word, target) in links {
            put(&mut bytes, *word, &(self.ram_address + *target as u32).to_le_bytes())?;
            self.pointers.push(at + word);
        }
        self.image.extend(bytes);
        Ok(at)
    }
}

fn marker_bytes(markers: &[WorldMapMarker], end: i32) -> Vec<u8> {
    let ended = markers.iter().copied().chain([WorldMapMarker { index: end, position: [0; 3] }]);
    ended.flat_map(|marker| [marker.index].into_iter().chain(marker.position)).flat_map(i32::to_le_bytes).collect()
}

/// Writes `maps` as new tables after `overlay`, the clean game's, and points its table of worlds at them. The lists
/// may be any length the game has room for while it runs and in its save file: 25 nodes and 30 paths, or what
/// [`WorldMaps::most`] says with the save patch, and 5 signs, 4 buildings, 8 Toad houses and 5 routes a world. A build has to place the new tables, so this is for a project.
pub fn grow_world_maps(overlay: &[u8], ram_address: u32, maps: &WorldMaps) -> Result<GrownWorldMaps> {
    let table =
        Overlay { reader: LittleEndianReader::new(overlay), length: overlay.len(), ram_address, holes: &[], patched: false, scan: 0..overlay.len() }
            .table()?;
    if maps.worlds.len() != WORLD_MAP_COUNT {
        return Err(invalid("the game has eight world maps"));
    }
    if mark_lists(maps).flatten().any(|[x, y]| !(-64..512).contains(x) || !(-64..192).contains(y)) {
        return Err(invalid("a node's mark on the lower screen is off its map: x is -64 to 511, y -64 to 191"));
    }
    check_views(maps)?;
    let mut image = overlay.to_vec();
    image.resize(image.len().next_multiple_of(4), 0);
    let start = image.len();
    let (most_nodes, most_paths) = maps.most();
    let mut growing = Growing { image, ram_address, pointers: Vec::new() };
    for (index, world) in maps.worlds.iter().enumerate() {
        let number = index + 1;
        let limits = [
            (world.nodes.len(), 1, most_nodes, "nodes"),
            (world.paths.len(), 1, most_paths, "paths"),
            (world.signs.len(), 0, WORLD_MAP_MAX_SIGNS, "signs"),
            (world.buildings.len(), 0, WORLD_MAP_MAX_BUILDINGS, "towers and castles"),
            (world.toad_houses.len(), 0, WORLD_MAP_MAX_TOAD_HOUSES, "Toad houses"),
            (world.routes.len(), 0, WORLD_MAP_MAX_ROUTES, "routes"),
            (world.nodes.iter().map(|node| node.exits.len()).max().unwrap_or(0), 0, WORLD_MAP_MAX_EXITS, "exits on a node"),
            (world.routes.iter().map(Vec::len).max().unwrap_or(0), 0, WORLD_MAP_MAX_STEPS, "steps in a route"),
        ];
        if let Some((count, least, most, what)) = limits.into_iter().find(|(count, least, most, _)| !(*least..=*most).contains(count)) {
            return Err(invalid(format!("World {number} has {count} {what}: the game has room for {least} to {most}")));
        }
        check_names(number, world)?;

        let mut nodes = Vec::new();
        let mut links = Vec::new();
        for node in &world.nodes {
            let ended = node.exits.iter().copied().chain([WorldMapExit { destination: EXIT_END, ..Default::default() }]);
            let exits = ended.flat_map(|exit| [[exit.destination, exit.path], exit.bits.to_le_bytes()]).flatten().collect();
            links.push((nodes.len(), growing.table(exits, &[])?));
            nodes.extend([0; 4]);
            nodes.extend(node.level.to_le_bytes());
            nodes.extend([node.camera_node, node.kind]);
            nodes.extend(node.bits.to_le_bytes());
            nodes.extend([0; 2]);
        }
        let nodes = growing.table(nodes, &links)?;
        let paths = growing.table(world.paths.iter().flat_map(|path| [path.animation, path.cost, path.bits, 0]).collect(), &[])?;
        let roaming = growing.table(world.roaming.as_flattened().to_vec(), &[])?;
        let mut places = Vec::new();
        for node in &world.nodes {
            places.extend(node.reveal_paths.as_flattened());
            places.extend(node.reveal_focus.into_iter().flat_map(u16::to_le_bytes));
            places.extend(node.position.into_iter().flat_map(i32::to_le_bytes));
        }
        let places = growing.table(places, &[])?;
        let signs = growing.table(marker_bytes(&world.signs, 0), &[])?;
        let buildings = growing.table(marker_bytes(&world.buildings, -1), &[])?;
        let toad_houses = growing.table(marker_bytes(&world.toad_houses, -1), &[])?;
        let mut links = Vec::new();
        for (route, steps) in world.routes.iter().enumerate() {
            let ended = steps.iter().copied().chain([WorldMapStep { path: EXIT_END, bits: 0 }]);
            links.push((route * 4, growing.table(ended.flat_map(|step| [step.path, step.bits]).collect(), &[])?));
        }
        // The list of routes ends at a word that points nowhere.
        let routes = growing.table(vec![0; links.len() * 4 + 4], &links)?;

        let record = table + index * TABLE_RECORD;
        for (word, target) in [nodes, paths, roaming, places, signs, buildings, toad_houses, routes].into_iter().enumerate() {
            put(&mut growing.image, record + word * 4, &(ram_address + target as u32).to_le_bytes())?;
            growing.pointers.push(record + word * 4);
        }
        put(&mut growing.image, record + 0x20, &(world.nodes.len() as u16).to_le_bytes())?;
        put(&mut growing.image, record + 0x22, &(world.paths.len() as u16).to_le_bytes())?;
        put(&mut growing.image, record + 0x24, &world.flags.to_le_bytes())?;
    }
    // The lower screen's marks: a list that was read is written anew, at the length it has now.
    let marks_table =
        Overlay { reader: LittleEndianReader::new(overlay), length: overlay.len(), ram_address, holes: &[], patched: false, scan: 0..overlay.len() }
            .marks_table();
    for (list, marks) in mark_lists(maps).enumerate().filter(|(_, marks)| !marks.is_empty()) {
        let Some(record) = marks_table.map(|table| table + list * 8) else { break };
        let at = growing.table(marks.iter().flatten().flat_map(|value| value.to_le_bytes()).collect(), &[])?;
        put(&mut growing.image, record, &(ram_address + at as u32).to_le_bytes())?;
        growing.pointers.push(record);
        put(&mut growing.image, record + 4, &(marks.len().min(WORLD_MAP_MORE_NODES) as u32).to_le_bytes())?;
    }
    let views =
        Overlay { reader: LittleEndianReader::new(overlay), length: overlay.len(), ram_address, holes: &[], patched: false, scan: 0..overlay.len() }
            .views_table();
    put_views(&mut growing.image, views, maps)?;
    growing.pointers.sort_unstable();
    Ok(GrownWorldMaps { image: growing.image, start, pointers: growing.pointers })
}
