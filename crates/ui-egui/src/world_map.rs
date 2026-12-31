//! The world map editor: the eight worlds' nodes, the paths between them and what stands beside them, on a map seen
//! from above, with the picked thing's fields in a panel.
//!
//! The game's tables keep their sizes, so in a ROM every edit changes a field of a record that is already there. A
//! project that turns on its world map module has the tables written anew by its build, and there nodes, paths,
//! exits, signs, buildings and the steps of a route are added and removed too, up to what the game has room for.

use bigstar_formats::{
    ModelMesh, WORLD_MAP_MAX_BUILDINGS, WORLD_MAP_MAX_EXITS, WORLD_MAP_MAX_ROUTES, WORLD_MAP_MAX_SIGNS, WORLD_MAP_MAX_STEPS,
    WORLD_MAP_MAX_TOAD_HOUSES, WORLD_MAP_NO_LEVEL, WorldMap, WorldMapCamera, WorldMapExit, WorldMapMarker, WorldMapNode, WorldMapPath, WorldMapStep,
    WorldMaps, world_map_mark,
};
use bigstar_protocol::LevelGroup;
use egui::{Align2, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};

use crate::canvas;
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
    /// Imported files that would be written over the project's own, until the person says whether they may.
    asking: Vec<(String, Vec<u8>)>,
    history: History<WorldMaps>,
}

impl WorldMapDoc {
    pub fn new(maps: WorldMaps) -> Self {
        Self { saved: maps.clone(), sent: None, files: Default::default(), asking: Vec::new(), maps, history: History::default() }
    }

    pub fn dirty(&self) -> bool {
        self.maps != self.saved || !self.files.is_empty()
    }

    /// Another ROM's worlds take the place of these, as one step that Undo takes back. What the host says of this
    /// project stays: whether it has room, and the files each world is drawn with. `files` are that ROM's own, which
    /// Save writes with the maps; those in `replaced` would go over files of the project's, and wait to be allowed.
    pub fn import(&mut self, maps: WorldMaps, files: Vec<bigstar_protocol::FileWrite>, replaced: &[String]) {
        let (asking, free): (Vec<_>, Vec<_>) = files.into_iter().map(|file| (file.path, file.bytes)).partition(|(path, _)| replaced.contains(path));
        self.files.extend(free);
        self.asking = asking;
        let before = self.maps.clone();
        for (world, theirs) in self.maps.worlds.iter_mut().zip(maps.worlds) {
            *world = WorldMap { files: std::mem::take(&mut world.files), ..theirs };
        }
        self.history.begin(tr!("world_map.step.import"), &before);
        self.history.commit(&self.maps);
    }

    /// The answer to whether imported files may be written over the project's own: without a yes they are dropped.
    fn answer_replace(&mut self, yes: bool) {
        let asked = std::mem::take(&mut self.asking);
        if yes {
            self.files.extend(asked);
        }
    }

    /// The host turned the project's world map module on: the lists can change length.
    pub fn note_room(&mut self) {
        self.maps.room = Some(true);
        self.saved.room = Some(true);
        // A module just made has no save patch yet.
        self.maps.more.get_or_insert(false);
        self.saved.more.get_or_insert(false);
    }

    /// The host added the module's save patch, or took it away: how much a world may hold changed.
    pub fn note_more(&mut self, on: bool) {
        self.maps.more = Some(on);
        self.saved.more = Some(on);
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

/// The lines between nodes. A connection is what an exit says: from this node, that direction leads to that node. A
/// walk is the curve Mario follows on the way, from the world's movement file. An exit names both, and they are
/// set apart: a connection may be one-way, or have a walk that goes somewhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    Both,
    Connections,
    Walks,
}

/// What connections are drawn in: a blue no path has.
const CONNECTION: egui::Color32 = egui::Color32::from_rgb(90, 200, 255);

/// Each pair of nodes an exit joins, once: from, to, the path the first exit between them takes, and whether there is
/// no exit back.
fn connections(world: &WorldMap) -> Vec<(usize, usize, usize, bool)> {
    let leads = |from: usize, to: usize| world.nodes.get(from).is_some_and(|node| node.exits.iter().any(|exit| usize::from(exit.destination) == to));
    let mut found: Vec<(usize, usize, usize, bool)> = Vec::new();
    for (from, node) in world.nodes.iter().enumerate() {
        for exit in &node.exits {
            let to = usize::from(exit.destination);
            if !found.iter().any(|&(a, b, ..)| (a, b) == (from, to) || (a, b) == (to, from)) {
                found.push((from, to, exit.path.into(), !leads(to, from)));
            }
        }
    }
    found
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
    /// How solid the models are drawn, 0 to 100: paler, the nodes and paths stand out; at 0 they are not drawn.
    pub model_opacity: f32,
    /// Whether only the models are drawn, as the game shows the map: no numbers, names, rings or lines, and nothing
    /// to pick or move by mistake.
    pub preview: bool,
    /// Which of the lines between nodes are drawn.
    pub lines: Lines,
    /// Whether the paths only cutscenes take are drawn.
    pub show_routes: bool,
    /// The node the picked node's panel offers to join it to.
    join_to: u8,
    /// Whether the view's gizmo is shown, as the View menu has it.
    pub gizmo: bool,
    /// How far the view is turned around the upright, in degrees. The game never turns its own.
    pub turn: f32,
    /// Whether the view is kept to the game's: not turned, and tipped as far as the game's camera goes.
    pub limited: bool,
    /// The gizmo is being dragged: the models are drawn at half detail until it is let go.
    orbiting: bool,
    /// Whether an import brings the other ROM's model and animation files along.
    import_files: bool,
    /// The files asked for, and by path the models that came of them and the curves paths are walked by, by
    /// animation number.
    asked: std::collections::HashSet<String>,
    models: std::collections::HashMap<String, ModelMesh>,
    curves: std::collections::HashMap<String, Vec<Vec<[f32; 3]>>>,
    /// The files of a model that is drawn posed, until both are here.
    posing: std::collections::HashMap<String, Vec<u8>>,
    /// Each `move` file as it is in the ROM, or as Blender's changes left it: what moved paths are written into.
    move_files: std::collections::HashMap<String, Vec<u8>>,
    /// Every file as it came.
    files: std::collections::HashMap<String, Vec<u8>>,
    /// The files paths are walked by, of those asked for.
    walked: std::collections::HashSet<String>,
    /// Whether what the game moves on the map by itself is shown moving, as the toolbar has it.
    pub playing: bool,
    /// Whether the world's song is played with them: only once Play has been pressed in this run, so that the app
    /// never starts making sound by itself. `started` is that press, until the workspace has seen it.
    armed: bool,
    started: bool,
    /// Whether the song is not heard; it still times the scenery.
    pub muted: bool,
    /// How loud the song is, from 0 to 1, once read from what is kept between runs.
    pub volume: Option<f32>,
    music: Option<Music>,
    /// Whether the song was heard as the map was last drawn, until the app has seen it: a map not drawn is silent.
    heard: bool,
    /// The world whose song could not be played, so that it is not tried again, and whether that has been said since
    /// Play was pressed: it is said once.
    silent: Option<usize>,
    told: bool,
    /// How the scenery is timed: counted off, without the song; else by the song, from the tick of its last beat,
    /// once it has had one.
    sway: Option<Option<u64>>,
    /// By model, what moves it, and the animation files that was read from. `built` counts the times one was read.
    motions: std::collections::HashMap<String, (Vec<String>, Motion)>,
    built: u64,
    /// The models as last drawn, what they were drawn for, and how near they are.
    drawn: Option<(Drawn, egui::TextureHandle, world_map_model::Depths)>,
    /// What moves, as last drawn over them: the tick it shows, the picture it lies over, where its top left is on
    /// the plane, and its size.
    moving: Option<Moving>,
    /// When the view was last zoomed or slid, in the frame clock's seconds.
    stirred: f64,
}

/// A model standing in the world: its file, how it is turned, and where it is.
type Placed = (String, world_map_model::Turn, [f32; 3]);

/// What a drawing of the models depends on: where each stands, the tilt and the turn, the plane point at its top left, the pixels
/// to a unit, its size, and, when what moves is left out of it, which reading of the animations that was.
type Drawn = (Vec<Placed>, [f32; 2], Vec2, f32, [usize; 2], Option<u64>);

type Moving = ((u64, Picture), Vec2, [usize; 2], egui::TextureHandle);

/// A picture of the models: the plane point at its top left, its pixels to a unit, and its size in pixels.
type Picture = (Vec2, f32, [usize; 2]);

/// How long after the last zoom or slide the view counts as still moving, in seconds.
const SETTLE: f64 = 0.15;

/// The picture to draw so that `need`, the part of the plane in view, is covered; `None` while the one there is, `have`,
/// still serves. `sharp` is the pixels to a unit of a picture at full detail. While the view is `moving` a picture at
/// half that serves too, and is what gets drawn: a quarter of the work. A picture is drawn wider than the view, so
/// that panning only slides it, unless every frame needs a new one anyway (`every_frame`: a zoom, or a model dragged).
fn picture_for(need: Rect, sharp: f32, moving: bool, every_frame: bool, have: Option<Picture>) -> Option<Picture> {
    let scale = if moving { sharp / 2.0 } else { sharp };
    if let Some((origin, had, [width, height])) = have {
        let covered = Rect::from_min_size(origin.to_pos2(), vec2(width as f32, height as f32) / had).expand(0.01);
        if (had == sharp || had == scale) && covered.contains_rect(need) {
            return None;
        }
    }
    let margin = match (every_frame, moving) {
        (true, _) => 0.0,
        (false, true) => 0.25,
        (false, false) => 0.125,
    };
    let wide = need.expand2(need.size() * margin);
    // In whole steps, so that one picture after another is mostly the same size and `put_picture` writes over it.
    let pixels = |units: f32| ((units * scale / PICTURE_STEP).ceil() * PICTURE_STEP) as usize;
    Some((wide.min.to_vec2(), scale, [pixels(wide.width()), pixels(wide.height())]))
}

/// The fine grid's step: the 64 units the game's own nodes are spaced by.
const FINE_GRID: f32 = 64.0;

/// The step a picture's size is a multiple of, in pixels.
const PICTURE_STEP: f32 = 64.0;

/// Puts a new picture in the one texture the models are drawn from, over the old one where it is the same size. A new
/// texture for every picture is one made and one destroyed every frame of a zoom or a drag, the old one while the
/// graphics card may still be drawing from it; on Windows the background was seen to flash while that went on.
fn put_picture(ctx: &egui::Context, texture: Option<egui::TextureHandle>, image: egui::ColorImage) -> egui::TextureHandle {
    let options = egui::TextureOptions::LINEAR;
    match texture {
        Some(mut texture) if texture.size() == image.size => {
            texture.set_partial([0, 0], image, options);
            texture
        }
        Some(mut texture) => {
            texture.set(image, options);
            texture
        }
        None => ctx.load_texture("world-map-model", image, options),
    }
}

/// The model files a world is drawn with.
struct WorldFiles {
    ground: String,
    /// The animations its paths are walked by.
    moves: String,
    /// What slides the ground's textures, and what changes them for others.
    slides: Option<String>,
    pictures: Option<String>,
    /// What stands on the ground and sways: trees, cacti, and the like. Then what sways it.
    scenery: Option<String>,
    sway: Option<String>,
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
/// The first world's own: the blue Toad house. The game has it in no other world, and its table of files leaves it out.
const BLUE_HOUSE: &str = "map/w1_kinoko_a.nsbmd";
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

/// How far to the side of its place the Hammer Bro is at `tick`, and how it is turned, in degrees from facing the
/// viewer: 40 ticks across at three quarters of a unit a tick, then 32 turning round, and back.
fn hammer_bro_walk(tick: u64) -> (f32, f32) {
    let at = (tick % 144) as f32;
    match at {
        _ if at < 40.0 => (-15.0 + 0.75 * at, 90.0),
        _ if at < 72.0 => (15.0, 90.0 - (at - 40.0) * 5.625),
        _ if at < 112.0 => (15.0 - 0.75 * (at - 72.0), -90.0),
        _ => (-15.0, -90.0 + (at - 112.0) * 5.625),
    }
}

/// How the game plays an animation that runs by itself: round and round a frame a tick, a frame every other tick,
/// or once from the start at each of the music's beats, which come these numbers of ticks apart, holding its last
/// frame until the next.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Pace {
    #[default]
    Loop,
    Half,
    Beats(&'static [u64]),
}

/// The ticks between the beats of each world's music that start its scenery swaying again, as its song has them.
/// The game takes them from the music as it plays; here they are counted off. No beat in the sixth world's song
/// does so, and it has no scenery.
const SWAY_BEATS: [&[u64]; 8] = [&[40], &[144], &[80], &[60], &[72], &[], &[36, 108], &[63]];

/// The frame an animation of `frames` shows at `tick`. Here and nowhere else, so that the music could drive the
/// beats one day.
///
/// `sway` is how the song being played times what goes by its beats: see [`WorldMapView::sway`]. Until its first
/// beat such an animation goes round, as the game leaves it.
fn frame_at(pace: Pace, frames: usize, tick: u64, sway: Option<Option<u64>>) -> usize {
    let frames = frames.max(1) as u64;
    let frame = match pace {
        Pace::Loop => tick % frames,
        Pace::Half => tick / 2 % frames,
        Pace::Beats(_) if sway == Some(None) => tick % frames,
        Pace::Beats(_) if sway.is_some() => tick.saturating_sub(sway.flatten().unwrap_or(tick)).min(frames - 1),
        Pace::Beats([]) => tick % frames,
        Pace::Beats(beats) => {
            let mut since = tick % beats.iter().sum::<u64>().max(1);
            for beat in beats {
                if since < *beat {
                    break;
                }
                since -= beat;
            }
            since.min(frames - 1)
        }
    };
    frame as usize
}

/// A world's song as it plays with its map. Its own, apart from the Music & Sound tab's player: the two are never
/// heard at once.
struct Music {
    world: usize,
    state: std::sync::Arc<std::sync::Mutex<MusicState>>,
    /// Heard for as long as this is kept.
    _output: Box<dyn crate::SoundOutput>,
    /// The ticks of the song at which it sets the scenery swaying again, and the ticks it goes round between.
    beats: Vec<u32>,
    looped: Option<(u32, u32)>,
    /// The tick the song was at when last looked at.
    at: u32,
}

struct MusicState {
    playback: bigstar_formats::SoundPlayback,
    gain: f32,
    /// The map was drawn since the sound device last asked, and the frames of sound still to give before the song
    /// waits for it to be drawn again: a map that is hidden, or behind another tab, falls silent by itself.
    drawn: bool,
    left: usize,
}

/// Whether a song that was at tick `from` and is now at `to`, going round between `looped`, passed one of `beats`
/// on the way: from `from`, to just before `to`.
fn beat_between(beats: &[u32], looped: Option<(u32, u32)>, from: u32, to: u32) -> bool {
    let within = |from: u32, to: u32| beats.iter().any(|beat| (from..to).contains(beat));
    match looped {
        Some((start, end)) if to < from => within(from, end) || within(start, to),
        _ => within(from, to),
    }
}

impl Music {
    fn start(archive: &bigstar_formats::SoundArchive, song: u32, world: usize, services: &dyn crate::Services) -> Result<Self, String> {
        let song = archive.song(bigstar_formats::SoundId::Sequence(song as usize)).map_err(|error| error.message)?;
        let notes = song.clone().notes();
        let mut playback = bigstar_formats::SoundPlayback::new(std::sync::Arc::new(song));
        playback.set_repeat(true);
        // Silent until the map is drawn, which says how loud.
        let state = MusicState { playback, gain: 0.0, drawn: true, left: 0 };
        let state = std::sync::Arc::new(std::sync::Mutex::new(state));
        let theirs = state.clone();
        let fill = Box::new(move |frames: &mut [[f32; 2]], rate: u32| {
            let mut state = theirs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if std::mem::take(&mut state.drawn) {
                state.left = rate as usize / 2;
            }
            let give = frames.len().min(state.left);
            state.left -= give;
            let (now, later) = frames.split_at_mut(give);
            state.playback.fill(now, rate);
            let gain = state.gain;
            now.iter_mut().flatten().for_each(|side| *side *= gain);
            later.fill([0.0; 2]);
        });
        let output = services.play_sound(fill)?;
        Ok(Self { world, state, _output: output, beats: notes.bahs.iter().map(|beat| beat.tick).collect(), looped: notes.looped, at: 0 })
    }

    /// Called as the map is drawn: keeps the song going, as loud as `volume`, and says whether it has passed a beat
    /// since the last time.
    fn heard(&mut self, volume: f32) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.drawn, state.gain) = (true, volume * volume);
        let now = state.playback.tick(self.looped);
        beat_between(&self.beats, self.looped, std::mem::replace(&mut self.at, now), now)
    }
}

/// The models of a world that the game moves by itself, each with the files that move it (its joints, what slides
/// its textures, and what changes them) and how those are played.
fn moved_by(files: &WorldFiles, index: usize) -> Vec<(String, [Option<String>; 3], Pace)> {
    let joints = |path: &str| [Some(path.to_owned()), None, None];
    let mut moved = vec![
        (files.ground.clone(), [None, files.slides.clone(), files.pictures.clone()], Pace::Loop),
        (FLYING_BLOCK.to_owned(), joints("map/map_swing.nsbca"), Pace::Half),
        (SHADOW.to_owned(), joints("map/map_shadow.nsbca"), Pace::Half),
        (HAMMER_BRO.to_owned(), joints("enemy/hammer_bros.nsbca"), Pace::Half),
    ];
    if let (Some(scenery), Some(sway)) = (&files.scenery, &files.sway) {
        moved.push((scenery.clone(), joints(sway), Pace::Beats(SWAY_BEATS.get(index).copied().unwrap_or_default())));
    }
    moved
}

/// A model the game moves by itself: the part of it nothing moves, the part something does, as its last frame
/// left it, and what moves that.
#[derive(Default)]
struct Motion {
    still: ModelMesh,
    moving: ModelMesh,
    pace: Pace,
    /// Each frame's corners, for every corner of `moving`.
    poses: Vec<Vec<[f32; 3]>>,
    /// By material, how far its texture is slid on each frame, and which of `images` it shows.
    slides: Vec<(usize, Vec<[f32; 2]>)>,
    pictures: Vec<(usize, Vec<usize>)>,
    images: Vec<bigstar_formats::RgbaImage>,
}

impl Motion {
    /// `mesh` is the model as it is drawn still and `model` its file; `files` are those of [`moved_by`] that are
    /// here, with their paths. One that cannot be read moves nothing, and is named in the errors returned.
    fn read(mesh: &ModelMesh, model: &[u8], files: [Option<(&str, &[u8])>; 3], pace: Pace) -> (Self, Vec<String>) {
        let mut errors = Vec::new();
        let mut read =
            |file: Option<(&str, &[u8])>, error: Option<String>| errors.extend(file.zip(error).map(|((path, _), error)| format!("{path}: {error}")));
        let [joints, slides, pictures] = files;
        let mut motion = Self { pace, ..Self::default() };
        let material = |name: &str| mesh.materials.iter().position(|material| material.name == name);
        if let Some((_, bytes)) = joints {
            match bigstar_formats::parse_nsbmd_poses(model, bytes, 0) {
                Ok(poses) if poses.iter().all(|pose| pose.len() == mesh.triangles.len() * 3) => motion.poses = poses,
                Ok(_) => read(joints, Some("it is not this model's".to_owned())),
                Err(error) => read(joints, Some(error.message)),
            }
        }
        if let Some((_, bytes)) = slides {
            match bigstar_formats::parse_nsbta_slides(bytes, 0) {
                Ok(slides) => motion.slides = slides.tracks.into_iter().filter_map(|(name, slides)| Some((material(&name)?, slides))).collect(),
                Err(error) => read(slides, Some(error.message)),
            }
        }
        if let Some((_, bytes)) = pictures {
            match bigstar_formats::parse_nsbtp_pictures(model, bytes, 0) {
                Ok((pictures, images)) => {
                    motion.pictures = pictures.tracks.into_iter().filter_map(|(name, shown)| Some((material(&name)?, shown))).collect();
                    motion.images = images;
                }
                Err(error) => read(pictures, Some(error.message)),
            }
        }
        let textured: Vec<usize> =
            motion.slides.iter().map(|(material, _)| *material).chain(motion.pictures.iter().map(|(material, _)| *material)).collect();
        let (moving, still) = mesh.triangles.iter().partition(|triangle| !motion.poses.is_empty() || textured.contains(&triangle.material));
        motion.still = ModelMesh { materials: mesh.materials.clone(), triangles: still };
        motion.moving = ModelMesh { materials: mesh.materials.clone(), triangles: moving };
        (motion, errors)
    }

    /// Leaves the moving part as it is at `tick`.
    fn show(&mut self, tick: u64, sway: Option<Option<u64>>) {
        if let Some(pose) = self.poses.get(frame_at(self.pace, self.poses.len(), tick, sway)) {
            for (vertex, at) in self.moving.triangles.iter_mut().flat_map(|triangle| triangle.vertices.iter_mut()).zip(pose) {
                vertex.position = *at;
            }
        }
        for (material, slides) in &self.slides {
            if let (Some(material), Some(slide)) =
                (self.moving.materials.get_mut(*material), slides.get(frame_at(self.pace, slides.len(), tick, sway)))
            {
                material.slide = *slide;
            }
        }
        for (material, shown) in &self.pictures {
            let image = shown.get(frame_at(self.pace, shown.len(), tick, sway)).and_then(|image| self.images.get(*image));
            if let (Some(material), Some(image)) = (self.moving.materials.get_mut(*material), image) {
                material.texture = Some(image.clone());
            }
        }
    }
}

/// The files of world `index`, from 0: those the game's own table names, when the host found it, so that a hack is
/// drawn with its own choices; else the original game's, where some worlds borrow another's tower, castle and houses.
fn world_files(world: &WorldMap, index: usize) -> WorldFiles {
    use bigstar_formats::{
        WORLD_MAP_FILE_CASTLE, WORLD_MAP_FILE_GROUND, WORLD_MAP_FILE_HOUSE_STAND, WORLD_MAP_FILE_HOUSES, WORLD_MAP_FILE_MOVES,
        WORLD_MAP_FILE_PICTURES, WORLD_MAP_FILE_SCENERY, WORLD_MAP_FILE_SLIDES, WORLD_MAP_FILE_SWAY, WORLD_MAP_FILE_TOWER,
    };
    let number = index + 1;
    let lent = if matches!(number, 4 | 6) { 2 } else { number };
    let named = |column: usize| world.files.get(column).cloned();
    let file = |column: usize, original: String| named(column).unwrap_or(original);
    let castle = file(WORLD_MAP_FILE_CASTLE, format!("map/w{}_castle.nsbmd", if number == 3 { 1 } else { lent }));
    // A world without a file of a kind names a placeholder there; the original game's sixth has no scenery, and
    // its fifth and eighth nothing that changes the ground's textures.
    let optional = |column: usize, ending: &str, original: Option<String>| {
        if world.files.is_empty() { original } else { named(column).filter(|path| path.ends_with(ending)) }
    };
    WorldFiles {
        ground: file(WORLD_MAP_FILE_GROUND, format!("map/w{number}.nsbmd")),
        moves: file(WORLD_MAP_FILE_MOVES, format!("map/w{number}_move.nsbca")),
        slides: optional(WORLD_MAP_FILE_SLIDES, ".nsbta", Some(format!("map/w{number}.nsbta"))),
        pictures: optional(WORLD_MAP_FILE_PICTURES, ".nsbtp", (!matches!(number, 5 | 8)).then(|| format!("map/w{number}.nsbtp"))),
        scenery: optional(WORLD_MAP_FILE_SCENERY, ".nsbmd", (number != 6).then(|| format!("map/w{number}_tree.nsbmd"))),
        sway: optional(WORLD_MAP_FILE_SWAY, ".nsbca", (number != 6).then(|| format!("map/w{number}_tree.nsbca"))),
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
///
/// At `tick`, sixtieths of a second into the animations, the two that roam are where the game has them then: the
/// flying block circles its node, once in 128 ticks, and the Hammer Bro walks 15 units to each side of its own and
/// turns round at each end.
fn placements(world: &WorldMap, index: usize, files: &WorldFiles, tick: Option<u64>) -> Vec<Placed> {
    use world_map_model::{UPRIGHT, facing, tipped_back};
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
            Some(kind @ 17..=19) if marker.index != 0 => files.houses.get(usize::from(kind) - 17).map(String::as_str),
            Some(23) if marker.index != 0 && index == 0 => Some(BLUE_HOUSE),
            _ if marker.index == 0 => files.houses.first().map(String::as_str),
            _ => None,
        };
        placed.push((files.house_stand.clone(), UPRIGHT, marker.position.map(fixed)));
        placed.extend(house.map(|house| (house.to_owned(), UPRIGHT, marker.position.map(fixed))));
    }
    for marker in &world.signs {
        placed.push((SIGN.to_owned(), tipped_back(20.0), marker.position.map(fixed)));
    }
    for [start, kind] in world.roaming {
        let Some([x, y, z]) = world.nodes.get(usize::from(start)).map(|node| node.position.map(|part| part as f32)) else { continue };
        match kind {
            // The Hammer Bro stands in front of its node, turned to the right.
            0 => {
                let (aside, turned) = tick.map_or((0.0, 90.0), hammer_bro_walk);
                placed.push((HAMMER_BRO.to_owned(), facing(turned), [x + aside, y, z + 20.0]));
            }
            1 => {
                let (sin, cos) = tick.map_or((0.0, 0.0), |tick| ((tick % 128) as f32 / 128.0 * std::f32::consts::TAU).sin_cos());
                let (x, z) = (x + 20.0 * cos, z + 10.0 * sin);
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
            tilt: DEFAULT_TILT,
            show_model: true,
            model_opacity: 100.0,
            preview: false,
            lines: Lines::Both,
            show_routes: true,
            join_to: 0,
            gizmo: true,
            turn: 0.0,
            limited: false,
            orbiting: false,
            import_files: true,
            asked: Default::default(),
            models: Default::default(),
            curves: Default::default(),
            posing: Default::default(),
            move_files: Default::default(),
            files: Default::default(),
            walked: Default::default(),
            playing: false,
            armed: false,
            started: false,
            muted: false,
            volume: None,
            music: None,
            heard: false,
            silent: None,
            told: false,
            sway: None,
            motions: Default::default(),
            built: 0,
            drawn: None,
            moving: None,
            stirred: f64::NEG_INFINITY,
        }
    }
}

impl WorldMapView {
    /// How the view looks at the world. A limited view is brought back inside the game's own first.
    fn camera(&mut self) -> Tilt {
        let before = (self.tilt, self.turn);
        if self.limited {
            (self.tilt, self.turn) = (self.tilt.clamp(TILT_LIMITS.0, TILT_LIMITS.1), 0.0);
        }
        self.tilt = self.tilt.clamp(-90.0, 90.0);
        self.turned_from(before);
        Tilt::turned(self.tilt, self.turn)
    }

    /// The view was tipped and turned as `before` and is now as its fields say: one the person has not moved is
    /// fitted again, and one they have keeps the place on the ground at its middle there.
    fn turned_from(&mut self, before: (f32, f32)) {
        let was = Tilt::turned(before.0, before.1);
        if before == (self.tilt, self.turn) {
        } else if !self.moved {
            self.fitted = None;
        } else if !was.edge_on() {
            let middle = was.ground(self.center, 0.0);
            self.center = Tilt::turned(self.tilt, self.turn).plane([middle.x, 0.0, middle.y]);
        }
    }

    /// Tips and turns the view (tests).
    #[cfg(test)]
    pub fn look(&mut self, tilt: f32, turn: f32) {
        let before = (self.tilt, self.turn);
        (self.tilt, self.turn) = (tilt, turn);
        self.turned_from(before);
    }

    /// Where a map point is on the screen (tests).
    #[cfg(test)]
    pub fn screen_of(&self, x: i32, z: i32) -> Pos2 {
        self.canvas.center() + (Tilt::turned(self.tilt, self.turn).plane([x as f32, 0.0, z as f32]) - self.center) * self.zoom
    }

    /// The files `world`, the one shown, is drawn with that have not been asked for yet: its models, and the
    /// animations its paths are walked by.
    pub fn files_wanted(&mut self, world: &WorldMap) -> Vec<String> {
        let files = world_files(world, self.world);
        let mut wanted: Vec<String> = [MAP_POINT, SIGN, HAMMER_BRO, FLYING_BLOCK, SHADOW].map(str::to_owned).into();
        self.walked.insert(files.moves.clone());
        // What moves them is asked for with them, so that playing starts at once.
        wanted.extend(moved_by(&files, self.world).into_iter().flat_map(|(_, files, _)| files).flatten());
        wanted.extend([files.ground, files.moves, files.tower, files.house_stand]);
        wanted.extend(files.scenery);
        wanted.extend(files.castles);
        wanted.extend(files.houses);
        wanted.extend((self.world == LAST_WORLD).then(|| BRIDGE.to_owned()));
        wanted.extend((self.world == 0).then(|| BLUE_HOUSE.to_owned()));
        let poses: Vec<String> =
            POSED.iter().filter(|(model, ..)| wanted.iter().any(|path| path == model)).map(|(_, animation, ..)| (*animation).to_owned()).collect();
        wanted.extend(poses);
        wanted.retain(|path| self.asked.insert(path.clone()));
        wanted
    }

    /// Takes a file [`Self::files_wanted`] named. A file that cannot be read is left out of the picture.
    pub fn take_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.files.insert(path.to_owned(), bytes.to_vec());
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
        } else if self.walked.contains(path) {
            self.curves.insert(path.to_owned(), bigstar_formats::parse_nsbca_paths(bytes).map_err(|error| error.message)?);
            self.move_files.insert(path.to_owned(), bytes.to_vec());
        }
        Ok(())
    }

    /// How the scenery is timed (tests): see the field.
    #[cfg(test)]
    pub fn sway(&self) -> Option<Option<u64>> {
        self.sway
    }

    /// Whether Play was pressed since this was last asked: what else is heard is to stop.
    pub fn take_started(&mut self) -> bool {
        std::mem::take(&mut self.started)
    }

    pub fn take_heard(&mut self) -> bool {
        std::mem::take(&mut self.heard)
    }

    /// Lets go of the song, which does not come back until Play is pressed.
    pub fn quiet(&mut self) {
        (self.armed, self.music, self.heard) = (false, None, false);
    }

    /// Keeps the song of the world shown playing while its map plays, from `archive`, the game's sounds once they
    /// are here, or why they cannot be read. `song` is the one the game's own list gives the world. Nothing is
    /// played while `other` sound of the app is heard, nor again after it until Play is pressed. Returns what to
    /// say when the song cannot be played: the scenery is then counted off.
    pub fn play_music(
        &mut self,
        song: Option<u32>,
        archive: Option<Result<&bigstar_formats::SoundArchive, &str>>,
        other: bool,
        services: &dyn crate::Services,
    ) -> Option<String> {
        self.armed &= self.playing && !other;
        if !self.armed {
            (self.music, self.silent, self.told) = (None, None, false);
            return None;
        }
        self.heard = self.music.is_some() && !self.muted;
        if self.music.as_ref().is_some_and(|music| music.world == self.world) || self.silent == Some(self.world) {
            return None;
        }
        self.music = None;
        // The original game's songs are numbered from 100 in the order of its worlds.
        let song = song.unwrap_or(100 + self.world as u32);
        match archive?.map_err(str::to_owned).and_then(|archive| Music::start(archive, song, self.world, services)) {
            Ok(music) => self.music = Some(music),
            Err(error) => {
                self.silent = Some(self.world);
                return (!std::mem::replace(&mut self.told, true)).then(|| tr!("world_map.no_music").replacen("{}", &error, 1));
            }
        }
        None
    }

    /// While playing, reads what moves the models of `world`, the one shown, from the files that have come, and
    /// again when more have. Returns what could not be read, by file.
    pub fn read_motions(&mut self, world: &WorldMap) -> Vec<String> {
        let mut errors = Vec::new();
        for (model, files, pace) in moved_by(&world_files(world, self.world), self.world).into_iter().filter(|_| self.playing) {
            let here: Vec<String> = files.iter().flatten().filter(|path| self.files.contains_key(*path)).cloned().collect();
            let (Some(mesh), Some(bytes)) = (self.models.get(&model), self.files.get(&model)) else { continue };
            if here.is_empty() || self.motions.get(&model).is_some_and(|(from, _)| *from == here) {
                continue;
            }
            let files = files.each_ref().map(|path| path.as_ref().and_then(|path| Some((path.as_str(), self.files.get(path)?.as_slice()))));
            let (motion, failed) = Motion::read(mesh, bytes, files, pace);
            errors.extend(failed);
            self.motions.insert(model, (here, motion));
            self.built += 1;
        }
        errors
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

/// The two bits of a world's flags the game reads.
const WORLD_BITS: [(u16, &str); 2] = [(0x2, key!("world_map.world_bit.fog")), (0x4, key!("world_map.world_bit.upright"))];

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

/// What the paths only cutscenes take are drawn in: a purple no other path has.
const CUTSCENE: egui::Color32 = egui::Color32::from_rgb(200, 120, 255);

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

/// What a panel asks for that changes how long a list is.
enum Change {
    /// A new path between two nodes, with an exit at each end.
    Join(usize, usize),
    RemoveNode(usize),
    RemovePath(usize),
    RemoveMarker(Picked),
}

/// A number that named one of a list, after entry `removed` left it; `None` when it named that entry.
fn renumbered<N: Copy + Into<i64> + TryFrom<i64>>(value: N, removed: usize) -> Option<N> {
    let (value, removed) = (value.into(), removed as i64);
    N::try_from(value - i64::from(value > removed)).ok().filter(|_| value != removed)
}

/// Takes node `index` out of the world, with the exits that led to it and what stood on it. Every later node moves
/// down a number, so whatever names a node is renumbered; what named this one names the start instead.
fn remove_node(world: &mut WorldMap, index: usize) {
    if index == 0 || index >= world.nodes.len() {
        return;
    }
    world.nodes.remove(index);
    // Its mark on the lower screen goes with it, where the world has marks.
    for marks in [&mut world.marks, &mut world.marks_late] {
        if index < marks.len() {
            marks.remove(index);
        }
    }
    for node in &mut world.nodes {
        node.exits.retain_mut(|exit| renumbered(exit.destination, index).map(|to| exit.destination = to).is_some());
        node.camera_node = renumbered(node.camera_node, index).unwrap_or(0);
        for focus in &mut node.reveal_focus {
            *focus = renumbered(*focus, index).unwrap_or(0);
        }
    }
    for [node, _] in &mut world.roaming {
        *node = renumbered(*node, index).unwrap_or(0);
    }
    for markers in [&mut world.buildings, &mut world.toad_houses] {
        markers.retain_mut(|marker| renumbered(marker.index, index).map(|node| marker.index = node).is_some());
    }
}

/// Takes path `index` out of the world, with the exits, signs and route steps that used it. Its walk stays in the
/// world's `move` file, played by nothing.
fn remove_path(world: &mut WorldMap, index: usize) {
    if index == 0 || index >= world.paths.len() {
        return;
    }
    world.paths.remove(index);
    for node in &mut world.nodes {
        node.exits.retain_mut(|exit| renumbered(exit.path, index).map(|path| exit.path = path).is_some());
        for set in &mut node.reveal_paths {
            // A set ends at its first 0, so what is left closes up.
            let mut kept: Vec<u8> = set.iter().filter(|path| **path != 0).filter_map(|path| renumbered(*path, index)).collect();
            kept.resize(set.len(), 0);
            set.copy_from_slice(&kept);
        }
    }
    world.signs.retain_mut(|sign| renumbered(sign.index, index).map(|path| sign.index = path).is_some());
    for route in &mut world.routes {
        route.retain_mut(|step| renumbered(step.path, index).map(|path| step.path = path).is_some());
    }
}

/// The straight walk from one node to another: a place for every frame, at the pace the game's own walks keep and
/// the height `above` the ground they keep.
fn straight_walk(from: [i32; 3], to: [i32; 3], above: f32) -> Vec<[f32; 3]> {
    let [across, along] = [(to[0] - from[0]) as f32, (to[2] - from[2]) as f32];
    // The game's walks cover 64 units in 25 frames.
    let frames = ((across.hypot(along) * 25.0 / 64.0).round() as usize).clamp(2, bigstar_formats::NSBCA_MAX_FRAMES);
    (0..frames)
        .map(|frame| {
            let part = frame as f32 / (frames - 1) as f32;
            [from[0] as f32 + across * part, from[1] as f32 + above + (to[1] - from[1]) as f32 * part, from[2] as f32 + along * part]
        })
        .collect()
}

/// Joins nodes `from` and `to` by a new path that plays walk `animation`, with an exit at each end: the one at
/// `from` by the direction `to` lies in, the one back the other way along the same walk. Returns the path's number.
fn join(world: &mut WorldMap, from: usize, to: usize, animation: u8, most_paths: usize) -> Option<usize> {
    let (a, b) = (world.nodes.get(from)?.position, world.nodes.get(to)?.position);
    let room = |node: usize| world.nodes.get(node).is_some_and(|node| node.exits.len() < WORLD_MAP_MAX_EXITS);
    if from == to || world.paths.len() >= most_paths || !room(from) || !room(to) {
        return None;
    }
    // 0 down (towards the viewer), 1 right, 2 up, 3 left: the way the other node lies, or when an exit of the node
    // already goes that way, the way it lies along the other axis.
    let direction = |world: &WorldMap, node: usize, across: i32, along: i32| -> u16 {
        let sideways = if across > 0 { 1 } else { 3 };
        let lengthways = if along > 0 { 0 } else { 2 };
        let ways = if across.abs() >= along.abs() { [sideways, lengthways] } else { [lengthways, sideways] };
        let taken = |way: &u16| world.nodes.get(node).is_some_and(|node| node.exits.iter().any(|exit| exit.bits & 0x13 == *way));
        ways.into_iter().find(|way| !taken(way)).unwrap_or(ways[0])
    };
    let (across, along) = (b[0] - a[0], b[2] - a[2]);
    let (there, back) = (direction(world, from, across, along), direction(world, to, -across, -along));
    let path = world.paths.len();
    world.paths.push(WorldMapPath { animation, cost: 0, bits: 0 });
    world.nodes.get_mut(from)?.exits.push(WorldMapExit { destination: to as u8, path: path as u8, bits: there });
    world.nodes.get_mut(to)?.exits.push(WorldMapExit { destination: from as u8, path: path as u8, bits: back | 0x40 });
    Some(path)
}

/// A node added beside the last one: a junction that opens no level, to be moved and joined.
fn add_node(world: &mut WorldMap) -> usize {
    let [x, y, z] = world.nodes.last().map_or([0; 3], |node| node.position);
    // A world whose nodes are all marked on the lower screen gets a mark for the new one, by where it stands.
    if world.marks.len() == world.nodes.len() {
        world.marks.push(world_map_mark(world, &world.marks, [x, y, z + 64]));
    }
    if !world.marks_late.is_empty() && world.marks_late.len() == world.nodes.len() {
        world.marks_late.push(world_map_mark(world, &world.marks_late, [x, y, z + 64]));
    }
    world.nodes.push(WorldMapNode { level: WORLD_MAP_NO_LEVEL, kind: 20, position: [x, y, z + 64], ..Default::default() });
    world.nodes.len() - 1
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
/// Whether only a cutscene takes `path`: a step of a route does, and no node's exit. Mario jumps into and out of
/// towers and castles by such paths and leaves the map by one; Bowser Jr. runs them too.
fn only_cutscene(world: &WorldMap, path: usize) -> bool {
    let stepped = world.routes.iter().flatten().any(|step| usize::from(step.path) == path);
    stepped && !world.nodes.iter().flat_map(|node| &node.exits).any(|exit| usize::from(exit.path) == path)
}

/// The paths to draw, each with its line: those the nodes' exits take, and with `cutscene` the ones only cutscenes take,
/// which have a line only once the world's walks are read.
fn routes(world: &WorldMap, tilt: Tilt, curves: &[Vec<[f32; 3]>], cutscene: bool) -> Vec<(usize, Vec<Vec2>)> {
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
    for path in (0..world.paths.len()).filter(|path| cutscene && only_cutscene(world, *path)) {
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

/// What the models' picture is drawn through at `opacity`, 0 to 100; `None` where that leaves nothing to draw.
fn model_tint(opacity: f32) -> Option<egui::Color32> {
    (opacity > 0.0).then(|| egui::Color32::WHITE.gamma_multiply(opacity.min(100.0) / 100.0))
}

/// Where a drag puts one coordinate of what it moves, in map units: on a grid of four units, as most of the game's own
/// nodes are, whatever is dragged; with `free` (Shift) wherever the pointer is. The nearest line of the grid is never
/// more than two units from the pointer, so nothing leaps when a thing that was off the grid starts to move.
fn dragged_to(units: f32, free: bool) -> f32 {
    if free { units } else { (units / 4.0).round() * 4.0 }
}

/// How far the view is tipped when a map opens.
const DEFAULT_TILT: f32 = 55.0;
/// How far a view kept to the game's is tipped at the least and the most: what the editor's view went between before
/// it could be turned, which holds every tilt the game's own camera is given.
const TILT_LIMITS: (f32, f32) = (20.0, 90.0);
/// Where the View menu's switches for the gizmo, and for keeping the view to the game's, are kept between runs.
pub const GIZMO_KEY: &str = "world_map_gizmo";
pub const LIMIT_KEY: &str = "world_map_limit_view";

/// A switch of the View menu that is kept between runs, by the name it is kept under; `default` until it is flipped.
pub const MUTE_KEY: &str = "world_map_mute";
/// Where the song's volume is kept between runs, and what it is until it is set.
const VOLUME_KEY: &str = "world_map_volume";
const DEFAULT_VOLUME: f32 = 0.25;

pub fn view_switch(ctx: &egui::Context, services: &dyn crate::Services, key: &'static str, default: bool) -> bool {
    let stored = || services.load(key).map_or(default, |stored| stored == "on");
    ctx.data_mut(|data| *data.get_temp_mut_or_insert_with(egui::Id::new(key), stored))
}

pub fn set_view_switch(ctx: &egui::Context, services: &dyn crate::Services, key: &'static str, on: bool) {
    services.store(key, if on { "on" } else { "off" });
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(key), on));
}

/// The gizmo's three axes as the view shows them: the letter, where the axis points on the screen (a unit long
/// when it lies across the view), how near the viewer its end is, and Blender's colour for that letter. The game's
/// y is height.
fn gizmo_axes(tilt: Tilt) -> [(&'static str, Vec2, f32, egui::Color32); 3] {
    let axis = |name, along: [f32; 3], colour| (name, tilt.plane(along), tilt.depth(along), colour);
    [
        axis("X", [1.0, 0.0, 0.0], egui::Color32::from_rgb(232, 62, 83)),
        axis("Y", [0.0, 1.0, 0.0], egui::Color32::from_rgb(125, 183, 30)),
        axis("Z", [0.0, 0.0, 1.0], egui::Color32::from_rgb(51, 128, 232)),
    ]
}

/// A turn as an angle from -180° up to 180°.
fn wrapped(turn: f32) -> f32 {
    (turn + 180.0).rem_euclid(360.0) - 180.0
}

/// The tilt and turn after the gizmo is dragged by `by` points, half a degree a point: down tips the view toward
/// straight overhead, and across turns it the way the near side is pulled. A limited view only tips, as far as the
/// game's does.
fn gizmo_dragged((tilt, turn): (f32, f32), by: Vec2, limited: bool) -> (f32, f32) {
    if limited {
        ((tilt + by.y * 0.5).clamp(TILT_LIMITS.0, TILT_LIMITS.1), 0.0)
    } else {
        ((tilt + by.y * 0.5).clamp(-90.0, 90.0), wrapped(turn - by.x * 0.5))
    }
}

/// The tilt and turn that bring an end of an axis to face the viewer: `axis` 0 to 2 for x, y and z, its `positive`
/// end or the other. A view that has that end facing it already goes round to the far one. A limited view has only
/// straight down, and from there the tilt a map opens with.
fn gizmo_snapped(axis: usize, positive: bool, (tilt, turn): (f32, f32), limited: bool) -> Option<(f32, f32)> {
    if limited {
        return (axis == 1 && positive).then_some((if tilt >= 90.0 { DEFAULT_TILT } else { 90.0 }, 0.0));
    }
    let facing = |positive: bool| match (axis, positive) {
        (0, true) => (0.0, 90.0),
        (0, false) => (0.0, -90.0),
        // Looking down or up, the view keeps the turn it has.
        (1, true) => (90.0, turn),
        (1, false) => (-90.0, turn),
        (_, true) => (0.0, 0.0),
        (_, false) => (0.0, -180.0),
    };
    let wanted = facing(positive);
    let there = (wanted.0 - tilt).abs() < 0.01 && wrapped(wanted.1 - turn).abs() < 0.01;
    Some(if there { facing(!positive) } else { wanted })
}

/// The end of an axis of the gizmo that is at `pointer`, the nearest to the viewer where two lie over each other:
/// the axis and whether it is the positive end.
fn gizmo_end(center: Pos2, tilt: Tilt, pointer: Pos2) -> Option<(usize, bool)> {
    let ends =
        gizmo_axes(tilt).into_iter().enumerate().flat_map(|(axis, (_, along, depth, _))| [(axis, true, along, depth), (axis, false, -along, -depth)]);
    let hit = ends.filter(|(_, _, along, _)| (center + *along * GIZMO_REACH - pointer).length() <= GIZMO_BALL + 2.0);
    hit.max_by(|a, b| a.3.total_cmp(&b.3)).map(|(axis, positive, ..)| (axis, positive))
}

const GIZMO_REACH: f32 = 30.0;
const GIZMO_BALL: f32 = 9.0;

fn draw_gizmo(painter: &egui::Painter, area: Rect, tilt: Tilt, hovered: bool) {
    let center = area.center();
    if hovered {
        painter.circle_filled(center, area.width() / 2.0, egui::Color32::from_white_alpha(24));
    }
    let mut axes = gizmo_axes(tilt);
    // The farthest first, so the nearest lies over the rest.
    axes.sort_by(|a, b| a.2.total_cmp(&b.2));
    for (_, along, _, colour) in axes {
        painter.circle(center - along * GIZMO_REACH, GIZMO_BALL - 2.0, colour.gamma_multiply(0.25), Stroke::new(1.5, colour.gamma_multiply(0.7)));
    }
    for (name, along, _, colour) in axes {
        let end = center + along * GIZMO_REACH;
        painter.line_segment([center, end], Stroke::new(2.0, colour));
        painter.circle_filled(end, GIZMO_BALL, colour);
        painter.text(end, Align2::CENTER_CENTER, name, egui::FontId::proportional(11.0), egui::Color32::BLACK);
    }
}

/// The canvas: draws the world and lets its nodes, signs and buildings be picked and, once picked, dragged.
fn canvas(ui: &mut Ui, doc: &mut WorldMapDoc, view: &mut WorldMapView) {
    let t = Tokens::get(ui.ctx());
    let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
    let rect = response.rect;
    view.canvas = rect;
    // The gizmo is over the map's corner, and takes what is clicked or dragged there. A small view has no room.
    let gizmo = (view.gizmo && !view.preview && rect.width() >= 360.0 && rect.height() >= 260.0)
        .then(|| Rect::from_center_size(egui::pos2(rect.right() - 56.0, rect.top() + 56.0), Vec2::splat(96.0)));
    let mut gizmo_hovered = false;
    if let Some(area) = gizmo {
        let handle = ui.interact(area, ui.id().with("world-map-gizmo"), Sense::click_and_drag()).on_hover_text(tr!("world_map.gizmo_tip"));
        gizmo_hovered = handle.hovered() || handle.dragged();
        let before = (view.tilt, view.turn);
        let camera = view.camera();
        view.orbiting = handle.dragged();
        if handle.dragged() {
            (view.tilt, view.turn) = gizmo_dragged(before, handle.drag_delta(), view.limited);
        } else if handle.double_clicked() {
            (view.tilt, view.turn) = (DEFAULT_TILT, 0.0);
        } else if handle.clicked()
            && let Some((axis, positive)) = handle.interact_pointer_pos().and_then(|at| gizmo_end(area.center(), camera, at))
            && let Some(snapped) = gizmo_snapped(axis, positive, before, view.limited)
        {
            (view.tilt, view.turn) = snapped;
        }
        view.turned_from(before);
    } else {
        view.orbiting = false;
    }
    let backdrop = canvas::Colors::of(ui.visuals());
    painter.rect_filled(rect, 0.0, backdrop.surface);
    let Some(world) = doc.maps.worlds.get_mut(view.world) else { return };
    let tilt = view.camera();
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
        // In the preview nothing that could be picked is drawn, so nothing is.
        if view.preview {
            return None;
        }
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
            let walks = if view.lines == Lines::Connections { Vec::new() } else { routes(world, tilt, &curves, view.show_routes) };
            let joined = connections(world)
                .into_iter()
                .filter(|_| view.lines != Lines::Walks)
                .filter_map(|(from, to, path, _)| Some((path, vec![place(world, Picked::Node(from), tilt)?, place(world, Picked::Node(to), tilt)?])));
            walks.into_iter().chain(joined).find(close).map(|(path, _)| Picked::Path(path))
        })
    };

    let pointer = response.interact_pointer_pos().or_else(|| response.hover_pos());
    // What is grabbed is what the button went down on: by the time a drag is known to be one, the pointer has moved.
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(pointer) = ui.input(|input| input.pointer.press_origin())
    {
        // Only what is already picked moves, so that a drag meant for the map does not carry off what it began on.
        // Nor does anything move over a ground seen from its edge, where a place on it cannot be told.
        let grabbed = hit(world, pointer).filter(|picked| view.picked == Some(*picked) && !matches!(picked, Picked::Path(_)) && !tilt.edge_on());
        view.dragging = grabbed.and_then(|picked| Some((picked, place(world, picked, tilt)? - to_world(pointer))));
    }
    if response.dragged() {
        match (view.dragging, pointer) {
            (Some((picked, grab)), Some(pointer)) if response.dragged_by(egui::PointerButton::Primary) => {
                let free = ui.input(|input| input.modifiers.shift);
                // It moves over the ground, at the height it has.
                let height = position(world, picked).map_or(0.0, |[_, y, _]| y);
                let at = tilt.ground(to_world(pointer) + grab, height);
                let (x, z) = (dragged_to(at.x, free), dragged_to(at.y, free));
                view.step = key!("world_map.step.move");
                if let Picked::Node(index) = picked {
                    // A node's place is in whole units.
                    if let Some(node) = world.nodes.get_mut(index) {
                        node.position = [x.round() as i32, node.position[1], z.round() as i32];
                    }
                } else if let Some(marker) = marker_mut(world, picked) {
                    marker.position = [(x * 4096.0).round() as i32, marker.position[1], (z * 4096.0).round() as i32];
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
        if factor != 1.0 || slide != Vec2::ZERO {
            view.stirred = ui.input(|input| input.time);
        }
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
    // The level editor's own backdrop, lying on the ground under everything: its grid of screens here every 256
    // units, its fine grid every 64, the step the game's own nodes are spaced by.
    // The ground in view, turned as it may be: what holds the view's four corners. Seen from its edge it has no grid.
    let corners =
        [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()].map(|corner| tilt.ground(to_world(corner), 0.0).to_pos2());
    let ground = Rect::from_points(&corners);
    let on_ground = |at: Pos2| to_screen(tilt.plane([at.x, 0.0, at.y]));
    if tilt.edge_on() {
        let hint = egui::FontId::proportional(12.0);
        painter.text(rect.left_bottom() + vec2(10.0, -10.0), Align2::LEFT_BOTTOM, tr!("world_map.edge_on"), hint, t.muted);
    } else {
        if zoom * FINE_GRID >= 8.0 {
            canvas::grid_lines(&painter, ground, FINE_GRID, Stroke::new(1.0, backdrop.fine_grid), on_ground);
        }
        canvas::grid_lines(&painter, ground, 256.0, Stroke::new(1.0, backdrop.coarse_grid), on_ground);
    }
    // The game moves sixty times a second; thirty pictures of it are enough to watch. The song goes on for as long
    // as the map is drawn, with its models or without, and its beats start the scenery swaying again.
    let tick = (ui.input(|input| input.time) * 30.0) as u64 * 2;
    let volume = if view.muted { 0.0 } else { view.volume.unwrap_or(DEFAULT_VOLUME) };
    view.sway = match view.music.as_mut().filter(|_| view.playing).map(|music| music.heard(volume)) {
        Some(true) => Some(Some(tick)),
        Some(false) => view.sway.or(Some(None)),
        None => None,
    };
    if view.sway.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(1.0 / 30.0));
    }
    // The world's own model, drawn again only when the view of it changes.
    let tint = model_tint(view.model_opacity).filter(|_| view.show_model && rect.width() >= 1.0 && rect.height() >= 1.0);
    let model = view.models.get(&files.ground).zip(tint);
    if let Some((_, tint)) = model {
        // What must be covered: the view as this frame draws it and as its panning and zooming left it.
        let density = ui.ctx().pixels_per_point().min(2.0);
        let seen = |center: Vec2, zoom: f32| Rect::from_center_size(center.to_pos2(), rect.size() / zoom);
        let need = seen(center, zoom).union(seen(view.center, view.zoom));
        let zooming = ui.input(|input| input.time) - view.stirred < SETTLE;
        let moving = zooming || view.dragging.is_some() || response.dragged() || view.orbiting;
        let mut placed = placements(world, view.world, &files, None);
        placed.retain(|(path, ..)| view.models.contains_key(path));
        // Playing, what moves is left out of this picture and drawn over it, tick by tick.
        let playing = view.playing.then_some(view.built);
        let have = view
            .drawn
            .as_ref()
            .filter(|((models, tipped, .., played), ..)| *models == placed && *tipped == [view.tilt, view.turn] && *played == playing);
        let have = have.map(|((_, _, origin, scale, size, _), ..)| (*origin, *scale, *size));
        let every_frame = view.zoom != zoom || view.dragging.is_some() || view.orbiting;
        if let Some((origin, scale, size)) = picture_for(need, view.zoom * density, moving, every_frame, have) {
            let still = |path: &String| match view.motions.get(path).filter(|_| view.playing) {
                Some((_, motion)) => Some(&motion.still),
                None => view.models.get(path),
            };
            let parts: Vec<world_map_model::Part<'_>> = placed.iter().filter_map(|(path, turn, at)| Some((still(path)?, *turn, *at))).collect();
            let (image, depths) = world_map_model::render(&parts, tilt, origin, scale, size, None);
            let texture = put_picture(ui.ctx(), view.drawn.take().map(|(_, texture, _)| texture), image);
            view.drawn = Some(((placed, [view.tilt, view.turn], origin, scale, size, playing), texture, depths));
            view.moving = view.moving.take().filter(|_| view.playing);
        }
        if let Some(((_, _, origin, scale, [width, height], _), texture, depths)) = &view.drawn {
            let shown = Rect::from_min_size(to_screen(*origin), vec2(*width as f32, *height as f32) / *scale * zoom);
            painter.image(texture.id(), shown, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), tint);
            // A picture at half detail is drawn again, sharp, once the view has been still a moment.
            if *scale != view.zoom * density {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(SETTLE));
            }
            if view.playing {
                let under = (tick, (*origin, *scale, [*width, *height]));
                if view.moving.as_ref().is_none_or(|(over, ..)| *over != under) {
                    let mut placed = placements(world, view.world, &files, Some(tick));
                    placed.retain(|(path, ..)| view.motions.contains_key(path));
                    for (_, motion) in view.motions.values_mut() {
                        motion.show(tick, view.sway);
                    }
                    let parts: Vec<world_map_model::Part<'_>> =
                        placed.iter().filter_map(|(path, turn, at)| Some((&view.motions.get(path)?.1.moving, *turn, *at))).collect();
                    // Only as much of the picture as they are seen in, in the picture's whole steps.
                    let step = |pixels: f32, up: bool, most: usize| {
                        let steps = pixels / PICTURE_STEP;
                        ((if up { steps.ceil() } else { steps.floor() }).max(0.0) * PICTURE_STEP).min(most as f32) as usize
                    };
                    let seen = world_map_model::seen(&parts, tilt).map(|seen| Rect::from_min_max(seen.min - *origin, seen.max - *origin) * *scale);
                    let (left, top) = seen.map_or((0, 0), |seen| (step(seen.min.x, false, *width), step(seen.min.y, false, *height)));
                    let (right, bottom) = seen.map_or((0, 0), |seen| (step(seen.max.x, true, *width), step(seen.max.y, true, *height)));
                    let before = view.moving.take().map(|(.., texture)| texture);
                    if right > left && bottom > top {
                        let (from, size) = (*origin + vec2(left as f32, top as f32) / *scale, [right - left, bottom - top]);
                        let (image, _) = world_map_model::render(&parts, tilt, from, *scale, size, Some((depths, [left, top])));
                        view.moving = Some((under, from, size, put_picture(ui.ctx(), before, image)));
                    }
                }
                if let Some((_, from, [width, height], texture)) = &view.moving {
                    let shown = Rect::from_min_size(to_screen(*from), vec2(*width as f32, *height as f32) / *scale * zoom);
                    painter.image(texture.id(), shown, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), tint);
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(1.0 / 30.0));
            }
        }
    }
    if view.preview {
        return;
    }
    let over_model = model.is_some();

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
    let walks = if view.lines == Lines::Connections { Vec::new() } else { routes(world, tilt, &curves, view.show_routes) };
    for (path, line) in walks {
        let bits = world.paths.get(path).map_or(0, |record| record.bits);
        let his = only_cutscene(world, path);
        let color = match bits {
            _ if his => CUTSCENE,
            bits if bits & LEFTOVER != 0 => t.subtle,
            bits if bits & 0x02 != 0 => t.warning,
            bits if bits & 0x04 != 0 => t.success,
            bits if bits & 0x01 != 0 => t.subtle,
            _ => t.muted,
        };
        let lit = view.picked == Some(Picked::Path(path));
        let line: Vec<Pos2> = line.into_iter().map(to_screen).collect();
        // Cutscene paths keep their purple over the models: paled, they would pass for walked ones.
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
            (_, true) => tr!("world_map.cutscene_path", path = path),
            _ => path.to_string(),
        };
        words(middle + vec2(0.0, -8.0), name, small.clone(), if over_model { egui::Color32::WHITE } else { t.muted });
    }

    // Connections lie over the walks: thin, straight and blue, with an arrow where there is no way back. Alone, they
    // carry the paths' numbers.
    for (from, to, path, one_way) in connections(world).into_iter().filter(|_| view.lines != Lines::Walks) {
        let (Some(a), Some(b)) = (place(world, Picked::Node(from), tilt), place(world, Picked::Node(to), tilt)) else { continue };
        let (a, b) = (to_screen(a), to_screen(b));
        let lit = view.picked == Some(Picked::Path(path));
        let stroke = if lit { Stroke::new(3.0, t.primary) } else { Stroke::new(1.5, CONNECTION) };
        if over_model {
            painter.line_segment([a, b], Stroke::new(stroke.width + 2.0, shade));
        }
        painter.line_segment([a, b], stroke);
        if one_way && (b - a).length() > 1.0 {
            let (along, tip) = ((b - a).normalized(), a + (b - a) * 0.6);
            let back = tip - along * 12.0;
            let head = vec![tip, back + along.rot90() * 6.0, back - along.rot90() * 6.0];
            painter.add(egui::Shape::convex_polygon(head, stroke.color, Stroke::new(1.0, shade)));
        }
        if view.lines == Lines::Connections {
            words(a + (b - a) / 2.0 + vec2(0.0, -8.0), path.to_string(), small.clone(), if over_model { egui::Color32::WHITE } else { t.muted });
        }
    }

    // Over the models, what can be picked is ringed and not covered. What is picked has a thick white ring, with a
    // dark edge that keeps it apart from pale ground and from a light theme's plain diagram.
    let halo = Stroke::new(6.5, shade);
    let outline = |picked: Picked| match (view.picked == Some(picked), over_model) {
        (true, _) => Stroke::new(3.5, egui::Color32::WHITE),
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
            if view.picked == Some(picked(index)) {
                painter.rect_stroke(square, 2.0, halo, egui::StrokeKind::Outside);
            }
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
        if view.picked == Some(Picked::Node(index)) {
            painter.circle_stroke(at, radius, halo);
        }
        painter.circle(at, radius, filled(fill), outline(Picked::Node(index)));
        match level_mark(node.kind) {
            Some(mark) if over_model => words(at - vec2(0.0, radius + 8.0), mark, egui::FontId::proportional(12.0), egui::Color32::WHITE),
            Some(mark) => drop(painter.text(at, Align2::CENTER_CENTER, mark, egui::FontId::proportional(12.0), t.inverted)),
            None => {}
        }
        words(at + vec2(0.0, radius + 8.0), index.to_string(), small.clone(), if over_model { egui::Color32::WHITE } else { t.foreground });
    }
    if let Some(area) = gizmo {
        draw_gizmo(&painter, area, tilt, gizmo_hovered);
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

/// A camera view's values, in the units a person thinks in, each kept where the game's camera stays sound.
fn camera_fields(ui: &mut Ui, view: &mut WorldMapCamera) {
    field(ui, tr!("world_map.camera.tilt"), |ui| {
        let mut degrees = view.tilt_degrees();
        if ui.add(controls::number(&mut degrees).range(10.0..=89.0).speed(0.25).max_decimals(1).suffix("°")).changed() {
            view.set_tilt_degrees(degrees);
        }
    });
    for (name, value, range) in
        [(tr!("world_map.camera.distance"), &mut view.distance, 64.0..=1024.0), (tr!("world_map.camera.height"), &mut view.height, -256.0..=256.0)]
    {
        field(ui, name, |ui| {
            let mut units = fixed(*value);
            if ui.add(controls::number(&mut units).range(range).speed(0.5).max_decimals(2)).changed() {
                *value = (units * 4096.0).round() as i32;
            }
        });
    }
    field(ui, tr!("world_map.camera.field_of_view"), |ui| {
        let mut degrees = view.field_of_view >> 12;
        if ui.add(controls::number(&mut degrees).range(5..=60).suffix("°")).changed() {
            view.field_of_view = degrees << 12;
        }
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

fn node_panel(
    ui: &mut Ui,
    world: &mut WorldMap,
    index: usize,
    levels: &[(u16, String)],
    room: Option<usize>,
    join_to: &mut u8,
    change: &mut Option<Change>,
) {
    // With room for more: the most paths a world may have.
    let (room, most_paths) = (room.is_some(), room.unwrap_or(0));
    let (nodes, paths) = (world.nodes.len(), world.paths.len());
    // Where the node would be marked on the lower screen going by where it stands, for each picture that marks it.
    let place = world.nodes.get(index).map_or([0; 3], |node| node.position);
    let by_place = [world_map_mark(world, &world.marks, place), world_map_mark(world, &world.marks_late, place)];
    let (marks, marks_late) = (world.marks.get_mut(index), world.marks_late.get_mut(index));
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
        let names = [tr!("world_map.mark"), tr!("world_map.mark_late")];
        for ((mark, by_place), name) in [marks, marks_late].into_iter().zip(by_place).zip(names) {
            let Some(mark) = mark else { continue };
            field(ui, name, |ui| {
                ui.add(controls::number(&mut mark[0]).range(-64..=511));
                ui.add(controls::number(&mut mark[1]).range(-64..=191));
                if Button::new(tr!("world_map.mark_by_place")).small().enabled(*mark != by_place).show(ui).clicked() {
                    *mark = by_place;
                }
                controls::hint(ui, tr!("world_map.mark_tip"));
            });
        }
    });
    ui.add_space(6.0);
    controls::section(ui, tr!("world_map.flags"), |ui| bit_fields(ui, &mut node.bits, &NODE_BITS));
    ui.add_space(6.0);
    controls::section(ui, tr!("world_map.exits"), |ui| {
        if node.exits.is_empty() {
            ui.weak(tr!("world_map.no_exits"));
        }
        let mut removed = None;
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
                if room && Button::new(tr!("world_map.remove_exit")).small().show(ui).clicked() {
                    removed = Some(number);
                }
                ui.separator();
            });
        }
        if let Some(number) = removed {
            node.exits.remove(number);
        }
        if room {
            ui.horizontal(|ui| {
                ui.label(tr!("world_map.join_to"));
                index_field(ui, join_to, nodes);
                let can = usize::from(*join_to) != index && paths < most_paths && node.exits.len() < WORLD_MAP_MAX_EXITS;
                if Button::new(tr!("world_map.join")).enabled(can).show(ui).on_hover_text(tr!("world_map.join_tip")).clicked() {
                    *change = Some(Change::Join(index, (*join_to).into()));
                }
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
    // The start stays: the game puts the player on node 0.
    if room && index > 0 {
        ui.add_space(6.0);
        if Button::new(tr!("world_map.remove_node")).show(ui).on_hover_text(tr!("world_map.remove_node_tip")).clicked() {
            *change = Some(Change::RemoveNode(index));
        }
    }
}

fn path_panel(ui: &mut Ui, world: &mut WorldMap, index: usize, room: bool, change: &mut Option<Change>) {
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
    // Path 0 stays: that number ends the game's lists of paths.
    if room && index > 0 {
        ui.add_space(6.0);
        if Button::new(tr!("world_map.remove_path")).show(ui).on_hover_text(tr!("world_map.remove_path_tip")).clicked() {
            *change = Some(Change::RemovePath(index));
        }
    }
}

fn marker_panel(ui: &mut Ui, world: &mut WorldMap, picked: Picked, room: bool, change: &mut Option<Change>) {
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
    if room {
        ui.add_space(6.0);
        if Button::new(tr!("world_map.remove_marker")).show(ui).clicked() {
            *change = Some(Change::RemoveMarker(picked));
        }
    }
}

/// The panel with nothing picked: what belongs to the whole world, and every node and path by number, since a path no
/// exit takes cannot be picked on the map.
/// `room` is whether the lists may change length, as the host says: `None` in a ROM; `more` is whether the module's
/// save patch is on and `most` the nodes and paths a world may have. Returns whether the project's world map module
/// is asked for, and the save patch to be on or off; `clean` is whether there is nothing unsaved, which both wait for.
fn world_panel(
    ui: &mut Ui,
    world: &mut WorldMap,
    picked: &mut Option<Picked>,
    (room, more, most): (Option<bool>, Option<bool>, (usize, usize)),
    clean: bool,
    import_files: &mut bool,
) -> (bool, Option<bool>, bool) {
    let nodes = world.nodes.len();
    let (mut grow, mut set_more, mut import) = (false, None, false);
    controls::section(ui, tr!("world_map.room"), |ui| match room {
        None => {
            ui.weak(tr!("world_map.room_rom"));
        }
        Some(false) => {
            ui.weak(tr!("world_map.room_off"));
            let button = Button::new(tr!("world_map.room_turn_on")).enabled(clean);
            grow =
                button.show(ui).on_hover_text(tr!("world_map.room_turn_on_tip")).on_disabled_hover_text(tr!("world_map.room_save_first")).clicked();
        }
        Some(true) => {
            ui.weak(tr!("world_map.room_on", nodes = most.0, paths = most.1));
            if let Some(on) = more {
                let label = if on { tr!("world_map.more_turn_off") } else { tr!("world_map.more_turn_on") };
                let button = Button::new(label).enabled(clean).show(ui);
                if button.on_hover_text(tr!("world_map.more_tip")).on_disabled_hover_text(tr!("world_map.room_save_first")).clicked() {
                    set_more = Some(!on);
                }
                if on {
                    ui.weak(tr!("world_map.more_on"));
                }
            }
            import = Button::new(tr!("world_map.import")).show(ui).on_hover_text(tr!("world_map.import_tip")).clicked();
            controls::checkbox(ui, import_files, tr!("world_map.import_files")).on_hover_text(tr!("world_map.import_files_tip"));
        }
    });
    ui.add_space(6.0);
    let room = room == Some(true);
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
    controls::section(ui, tr!("world_map.world_flags"), |ui| bit_fields(ui, &mut world.flags, &WORLD_BITS));
    ui.add_space(6.0);
    controls::group(ui, "world-map-nodes", tr_n!("world_map.nodes", nodes), true, |ui| {
        for (index, node) in world.nodes.iter().enumerate() {
            if Row::new(format!("{index} – {}", kind_name(node.kind))).show(ui).clicked() {
                *picked = Some(Picked::Node(index));
            }
        }
        if room
            && Button::new(tr!("world_map.add_node")).small().enabled(nodes < most.0).show(ui).on_hover_text(tr!("world_map.add_node_tip")).clicked()
        {
            *picked = Some(Picked::Node(add_node(world)));
        }
    });
    controls::group(ui, "world-map-paths", tr_n!("world_map.paths", world.paths.len()), false, |ui| {
        for index in 0..world.paths.len() {
            if Row::new(tr!("world_map.path_title", index)).show(ui).clicked() {
                *picked = Some(Picked::Path(index));
            }
        }
        if room {
            ui.weak(tr!("world_map.add_path_tip"));
        }
    });
    if room {
        // Something new stands at the start, to be dragged to its place. A sign cannot be on path 0.
        let start = world.nodes.first().map_or([0; 3], |node| node.position.map(|unit| unit * 4096));
        ui.horizontal_wrapped(|ui| {
            if Button::new(tr!("world_map.add_sign"))
                .small()
                .enabled(world.signs.len() < WORLD_MAP_MAX_SIGNS && world.paths.len() > 1)
                .show(ui)
                .clicked()
            {
                world.signs.push(WorldMapMarker { index: 1, position: start });
                *picked = Some(Picked::Sign(world.signs.len() - 1));
            }
            if Button::new(tr!("world_map.add_building")).small().enabled(world.buildings.len() < WORLD_MAP_MAX_BUILDINGS).show(ui).clicked() {
                world.buildings.push(WorldMapMarker { index: 0, position: start });
                *picked = Some(Picked::Building(world.buildings.len() - 1));
            }
            if Button::new(tr!("world_map.add_toad_house")).small().enabled(world.toad_houses.len() < WORLD_MAP_MAX_TOAD_HOUSES).show(ui).clicked() {
                world.toad_houses.push(WorldMapMarker { index: 0, position: start });
                *picked = Some(Picked::ToadHouse(world.toad_houses.len() - 1));
            }
        });
        ui.add_space(4.0);
    }
    // Each route is a list of paths taken one after another.
    let paths = world.paths.len();
    controls::group(ui, "world-map-routes", tr!("world_map.routes"), false, |ui| {
        for (number, route) in world.routes.iter_mut().enumerate() {
            ui.label(if number == 0 { tr!("world_map.route_first").to_owned() } else { tr!("world_map.route_after", number) });
            let mut removed = None;
            for (index, step) in route.iter_mut().enumerate() {
                ui.push_id((number, index), |ui| {
                    ui.horizontal(|ui| {
                        if Button::new(tr!("world_map.step.path")).show(ui).on_hover_text(tr!("world_map.step.show_tip")).clicked() {
                            *picked = Some(Picked::Path(step.path.into()));
                        }
                        index_field(ui, &mut step.path, paths);
                        ui.add(controls::number(&mut step.bits).hexadecimal(2, false, true)).on_hover_text(tr!("world_map.step.bits_tip"));
                        ui.weak(step_words(step.bits));
                        if room && Button::new("−").small().show(ui).on_hover_text(tr!("world_map.remove_step")).clicked() {
                            removed = Some(index);
                        }
                    });
                });
            }
            if let Some(index) = removed {
                route.remove(index);
            }
            if room && Button::new(tr!("world_map.add_step")).small().enabled(route.len() < WORLD_MAP_MAX_STEPS).show(ui).clicked() {
                route.push(WorldMapStep::default());
            }
            ui.add_space(4.0);
        }
        if room {
            ui.horizontal(|ui| {
                if Button::new(tr!("world_map.add_route")).small().enabled(world.routes.len() < WORLD_MAP_MAX_ROUTES).show(ui).clicked() {
                    world.routes.push(Vec::new());
                }
                if Button::new(tr!("world_map.remove_route")).small().enabled(!world.routes.is_empty()).show(ui).clicked() {
                    world.routes.pop();
                }
            });
        }
    });
    // Last, as what is least often changed: the lists above are how nodes and paths are reached.
    if !world.views.is_empty() {
        ui.add_space(6.0);
        controls::section(ui, tr!("world_map.camera"), |ui| {
            controls::hint(ui, tr!("world_map.camera_tip"));
            for (number, view) in world.views.iter_mut().enumerate() {
                ui.label(if number == 0 { tr!("world_map.camera.played") } else { tr!("world_map.camera.zoomed_out") });
                fields(ui, &format!("world-map-camera-{number}"), |ui| camera_fields(ui, view));
            }
        });
    }
    (grow, set_more, import)
}

/// Joins two nodes of the world shown by a new path, whose straight walk is added to the world's `move` file; Save
/// sends that file with the maps.
fn join_nodes(doc: &mut WorldMapDoc, view: &mut WorldMapView, from: usize, to: usize) -> Result<(), String> {
    let not_ready = || tr!("world_map.blender.not_ready").to_owned();
    let world = doc.maps.worlds.get_mut(view.world).ok_or_else(not_ready)?;
    let file_path = world_files(world, view.world).moves;
    let (walks, file) = view.curves.get(&file_path).zip(view.move_files.get(&file_path)).ok_or_else(not_ready)?;
    let ends = world.nodes.get(from).zip(world.nodes.get(to)).map(|(from, to)| (from.position, to.position)).ok_or_else(not_ready)?;
    let animation = u8::try_from(walks.len()).map_err(|_| tr!("world_map.join_full").to_owned())?;
    // The game's walks run a little above the ground the nodes are on.
    let above = walks.first().and_then(|walk| walk.first()).zip(world.nodes.first()).map_or(0.0, |(place, node)| place[1] - node.position[1] as f32);
    let mut walks = walks.clone();
    walks.push(straight_walk(ends.0, ends.1, above));
    let written = bigstar_formats::write_nsbca_paths(file, &walks).map_err(|error| error.message)?;
    let most_paths = doc.maps.most().1;
    let world = doc.maps.worlds.get_mut(view.world).ok_or_else(not_ready)?;
    let path = join(world, from, to, animation, most_paths).ok_or_else(|| tr!("world_map.join_full").to_owned())?;
    doc.files.insert(file_path.clone(), written.clone());
    view.move_files.insert(file_path.clone(), written);
    view.curves.insert(file_path, walks);
    view.picked = Some(Picked::Path(path));
    Ok(())
}

/// The editor. `levels` are the levels a node can open, from [`level_choices`]. Returns whether Save was pressed.
/// The world shown, for Blender: the models the game draws, where they stand, and the nodes and paths to move.
/// `None` until the world's files are here.
fn blender_files(doc: &WorldMapDoc, view: &WorldMapView) -> Option<(Vec<u8>, String)> {
    let world = doc.maps.worlds.get(view.world)?;
    let files = world_files(world, view.world);
    let moves = view.curves.get(&files.moves)?;
    view.models.get(&files.ground)?;
    let placed = placements(world, view.world, &files, None);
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

/// What each system calls showing a file where it is.
fn show_in_file_manager() -> &'static str {
    if cfg!(target_os = "macos") {
        tr!("world_map.blender.show_finder")
    } else if cfg!(windows) {
        tr!("world_map.blender.show_explorer")
    } else {
        tr!("world_map.blender.show_files")
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Blender {
    Open,
    Read,
    StartOver,
    Export,
    Show,
}

/// What a frame of the editor asks of its owner.
#[derive(Default)]
pub struct Shown {
    /// The maps are to be saved, and these files (a path and its bytes) written with them.
    pub save: bool,
    pub files: Vec<(String, Vec<u8>)>,
    /// Something to tell the person: how it went, or what went wrong.
    pub said: Option<Result<String, String>>,
    /// The project's world map module is to be turned on.
    pub grow: bool,
    /// The module's save patch is to be added or taken away.
    pub more: Option<bool>,
    /// The ROM on this machine whose world maps are to be brought in, and whether with its files.
    pub import: Option<(String, bool)>,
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
    if !doc.asking.is_empty() {
        let mut answer = None;
        let (_, dismissed) = crate::dialogs::modal(ui.ctx(), "world-map-replace", tr!("world_map.replace.title"), 480.0, |ui| {
            ui.label(tr!("world_map.replace.message", count = doc.asking.len()));
            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                for (path, _) in &doc.asking {
                    ui.weak(format!("• {path}"));
                }
            });
            ui.weak(tr!("world_map.replace.backup"));
            crate::dialogs::actions(ui, |ui| {
                if Button::new(tr!("world_map.replace.yes")).show(ui).clicked() {
                    answer = Some(true);
                }
                if Button::new(tr!("world_map.replace.keep")).primary().show(ui).clicked() {
                    answer = Some(false);
                }
            });
        });
        // Backing out is not a yes.
        if let Some(yes) = answer.or(dismissed.then_some(false)) {
            doc.answer_replace(yes);
        }
    }
    let mut before = doc.maps.clone();
    let mut save = false;
    let mut blender = None;
    let (room, clean) = (doc.maps.room, !doc.dirty());
    let (more, most) = (doc.maps.more, doc.maps.most());
    let (mut grow, mut set_more, mut change, mut import) = (false, None, None, false);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can_save = doc.dirty() && !doc.maps.read_only;
            let button = Button::new(tr!("common.save")).with_icon(icons::SAVE).enabled(can_save);
            let tip = if doc.maps.read_only { tr!("world_map.goombatlas") } else { tr!("world_map.save_tip") };
            save = (if can_save { button.primary() } else { button }).show(ui).on_hover_text(tip).clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // A step back or forward is not itself an edit: what the frame started from is what it left.
                if let Some(asked) = history_buttons(ui, doc.can_undo(), doc.can_redo()) {
                    match asked {
                        HistoryButton::Undo => doc.undo(),
                        HistoryButton::Redo => doc.redo(),
                    }
                    before = doc.maps.clone();
                }
                if Button::new(tr!("world_map.fit")).show(ui).clicked() {
                    view.fitted = None;
                }
                if Button::new(tr!("world_map.play")).selected(view.playing).show(ui).on_hover_text(tr!("world_map.play_tip")).clicked() {
                    view.playing = !view.playing;
                    (view.armed, view.started) = (view.playing, view.playing);
                }
                if Button::new(tr!("world_map.mute")).selected(view.muted).show(ui).on_hover_text(tr!("world_map.mute_tip")).clicked() {
                    set_view_switch(ui.ctx(), services, MUTE_KEY, !view.muted);
                }
                if !view.muted {
                    let stored = || services.load(VOLUME_KEY)?.parse().ok().filter(|volume| (0.0..=1.0).contains(volume));
                    let volume = view.volume.get_or_insert_with(|| stored().unwrap_or(DEFAULT_VOLUME));
                    let mut shown = f64::from(*volume);
                    let slider = controls::slider(ui, &mut shown, 0.0..=1.0, 80.0, tr!("world_map.volume"));
                    *volume = shown as f32;
                    // Once a drag is over rather than at each step of it: the desktop writes its settings file.
                    if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                        services.store(VOLUME_KEY, &volume.to_string());
                    }
                    slider.on_hover_text(tr!("world_map.volume"));
                    ui.weak(format!("{:.0}%", *volume * 100.0));
                }
                // What is drawn, and how, is one menu: the bar has no room for each.
                controls::menu_button(ui, tr!("world_map.view"), |ui| {
                    controls::toggle(ui, &mut view.show_model, tr!("world_map.model")).on_hover_text(tr!("world_map.model_tip"));
                    ui.horizontal(|ui| {
                        ui.label(tr!("world_map.model_opacity"));
                        let opacity = controls::number(&mut view.model_opacity).range(0.0..=100.0).speed(1.0).max_decimals(0).suffix("%");
                        ui.add_enabled(view.show_model, opacity).on_hover_text(tr!("world_map.model_opacity_tip"));
                    });
                    controls::toggle(ui, &mut view.show_routes, tr!("world_map.cutscene")).on_hover_text(tr!("world_map.cutscene_tip"));
                    ui.horizontal(|ui| {
                        ui.label(tr!("world_map.lines")).on_hover_text(tr!("world_map.lines_tip"));
                        for (lines, name) in [
                            (Lines::Both, tr!("world_map.lines.both")),
                            (Lines::Connections, tr!("world_map.lines.connections")),
                            (Lines::Walks, tr!("world_map.lines.walks")),
                        ] {
                            let button = Button::new(name).small().selected(view.lines == lines);
                            if button.show(ui).on_hover_text(tr!("world_map.lines_tip")).clicked() {
                                view.lines = lines;
                            }
                        }
                    });
                    if controls::toggle(ui, &mut view.preview, tr!("world_map.preview")).on_hover_text(tr!("world_map.preview_tip")).changed() {
                        view.picked = None;
                    }
                });
                ui.label(tr!("world_map.tilt"));
                let before = (view.tilt, view.turn);
                let range = if view.limited { TILT_LIMITS.0..=TILT_LIMITS.1 } else { -90.0..=90.0 };
                let tilt = ui.add(controls::number(&mut view.tilt).range(range).speed(0.5).max_decimals(0).suffix("°"));
                tilt.on_hover_text(tr!("world_map.tilt_tip"));
                if !view.limited {
                    ui.label(tr!("world_map.turn"));
                    let turn = ui.add(controls::number(&mut view.turn).range(-180.0..=180.0).speed(0.5).max_decimals(0).suffix("°"));
                    turn.on_hover_text(tr!("world_map.turn_tip"));
                }
                view.turned_from(before);
                // In Blender a path's points are moved with Blender's own tools. Only the desktop app can start it.
                if services.can_use_blender() {
                    controls::menu_button(ui, tr!("world_map.blender"), |ui| {
                        for (action, name, tip) in [
                            (Blender::Open, tr!("world_map.blender.open"), tr!("world_map.blender.open_tip")),
                            (Blender::Read, tr!("world_map.blender.read"), tr!("world_map.blender.read_tip")),
                            (Blender::StartOver, tr!("world_map.blender.start_over"), tr!("world_map.blender.start_over_tip")),
                            (Blender::Export, tr!("world_map.blender.export"), tr!("world_map.blender.export_tip")),
                            (Blender::Show, show_in_file_manager(), tr!("world_map.blender.show_tip")),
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
    if doc.maps.read_only {
        ui.weak(tr!("world_map.goombatlas"));
    }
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
            let grown = room == Some(true);
            match view.picked {
                Some(Picked::Node(index)) => node_panel(ui, world, index, levels, grown.then_some(most.1), &mut view.join_to, &mut change),
                Some(Picked::Path(index)) => path_panel(ui, world, index, grown, &mut change),
                Some(picked) => marker_panel(ui, world, picked, grown, &mut change),
                None => (grow, set_more, import) = world_panel(ui, world, &mut view.picked, (room, more, most), clean, &mut view.import_files),
            }
        });
    });
    let mut joined = None;
    if let Some(world) = doc.maps.worlds.get_mut(view.world) {
        match change {
            Some(Change::Join(from, to)) => joined = join_nodes(doc, view, from, to).err().map(Err),
            Some(Change::RemoveNode(index)) => remove_node(world, index),
            Some(Change::RemovePath(index)) => remove_path(world, index),
            Some(Change::RemoveMarker(picked)) => {
                let index = index_of(picked);
                let list = match picked {
                    Picked::Sign(_) => &mut world.signs,
                    Picked::Building(_) => &mut world.buildings,
                    _ => &mut world.toad_houses,
                };
                if index < list.len() {
                    list.remove(index);
                }
            }
            None => {}
        }
        if matches!(change, Some(Change::RemoveNode(_) | Change::RemovePath(_) | Change::RemoveMarker(_))) {
            view.picked = None;
        }
    }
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
        Blender::Show => services
            .blender_folder(&folder)
            .and_then(|folder| services.open_folder(&folder).map(|()| tr!("world_map.blender.shown", folder = folder))),
        Blender::Open | Blender::StartOver | Blender::Export => {
            let (glb, scene) = blender_files(doc, view).ok_or_else(|| tr!("world_map.blender.not_ready").to_owned())?;
            let files: [(&str, &[u8]); 4] = [
                ("world.glb", &glb),
                ("scene.json", scene.as_bytes()),
                ("build.py", world_map_blender::BUILD_SCRIPT.as_bytes()),
                ("read.py", world_map_blender::READ_SCRIPT.as_bytes()),
            ];
            if action == Blender::Export {
                let file = services.export_for_blender(&folder, &files)?;
                return Ok(tr!("world_map.blender.exported", world = view.world + 1, file = file));
            }
            let file = services.open_in_blender(&folder, &files, action == Blender::StartOver)?;
            Ok(tr!("world_map.blender.opened", world = view.world + 1, file = file))
        }
    });
    if save {
        doc.sent = Some(doc.maps.clone());
    }
    let files = if save { std::mem::take(&mut doc.files).into_iter().collect() } else { Vec::new() };
    // The dialog is the desktop's: without one there is nothing to import from.
    let import = if import { services.pick_rom(tr!("world_map.import_title")).map(|path| (path, view.import_files)) } else { None };
    Shown { save, files, said: said.or(joined), grow, more: set_more, import }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigstar_protocol::{AreaSummary, LevelSummary};

    #[test]
    fn nodes_and_paths_are_joined_and_removed_with_what_names_them() {
        let node = |x: i32, exits: Vec<WorldMapExit>| WorldMapNode { position: [x, 0, 0], exits, ..Default::default() };
        let exit = |destination: u8, path: u8| WorldMapExit { destination, path, bits: 1 };
        let mut world = WorldMap {
            nodes: vec![node(0, vec![exit(1, 0)]), node(64, vec![exit(2, 1)]), node(128, vec![exit(1, 1)])],
            paths: vec![WorldMapPath::default(); 2],
            signs: vec![WorldMapMarker { index: 1, position: [0; 3] }],
            buildings: vec![WorldMapMarker { index: 2, position: [0; 3] }],
            roaming: [[2, 0], [1, 1]],
            routes: vec![vec![WorldMapStep { path: 1, bits: 0 }, WorldMapStep { path: 0, bits: 0 }]],
            ..Default::default()
        };
        world.nodes[0].reveal_paths[0] = [1, 2, 0, 0];
        // A node above the start is joined to it: up from the start, and back down the same walk.
        let added = add_node(&mut world);
        world.nodes[added].position = [0, 0, -64];
        assert_eq!(join(&mut world, 0, added, 7, 30), Some(2));
        assert_eq!(world.paths[2].animation, 7);
        assert_eq!(world.nodes[0].exits[1], WorldMapExit { destination: 3, path: 2, bits: 2 });
        assert_eq!(world.nodes[3].exits, [WorldMapExit { destination: 0, path: 2, bits: 0x40 }]);
        assert_eq!(join(&mut world, 0, 0, 0, 30), None);
        // The start already has an exit to the right, so a node down and to the right of it is reached by down.
        world.nodes[added].position = [64, 0, 32];
        assert_eq!(join(&mut world, 0, added, 7, 30), Some(3));
        assert_eq!((world.nodes[0].exits[2].bits, world.nodes[3].exits[1].bits), (0, 3 | 0x40));
        world.nodes[0].exits.pop();
        world.nodes[3].exits.pop();
        world.paths.pop();
        let walk = straight_walk([0, 0, 0], [0, 0, -64], 6.0);
        assert_eq!((walk.len(), walk[0], walk[24]), (25, [0.0, 6.0, 0.0], [0.0, 6.0, -64.0]));

        // Without path 1, what used it is gone and path 2 is path 1.
        remove_path(&mut world, 1);
        assert_eq!((world.paths.len(), world.signs.len(), world.routes[0].len()), (2, 0, 1));
        assert_eq!((world.nodes[1].exits.len(), world.nodes[0].exits[1].path, world.nodes[0].reveal_paths[0]), (0, 1, [1, 0, 0, 0]));
        // Without node 1, node 2 is node 1 and the new node is node 2.
        remove_node(&mut world, 1);
        assert_eq!((world.nodes.len(), world.nodes[0].exits.len(), world.nodes[0].exits[0].destination), (3, 1, 2));
        assert_eq!((world.buildings[0].index, world.roaming), (1, [[1, 0], [0, 1]]));
        // The start and path 0 stay.
        remove_node(&mut world, 0);
        remove_path(&mut world, 0);
        assert_eq!((world.nodes.len(), world.paths.len()), (3, 2));
    }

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

    #[test]
    fn a_new_picture_is_written_over_the_old_one_in_the_same_texture() {
        let ctx = egui::Context::default();
        let picture = |size| egui::ColorImage::filled(size, egui::Color32::RED);
        // What a frame asks of the graphics card: how many textures it frees, and where it writes in this one.
        let asked = |ctx: &egui::Context, id| {
            let mut delta = ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta;
            let at: Vec<_> = delta.set.iter().filter(|(set, _)| **set == id).flat_map(|(_, deltas)| deltas.iter().map(|delta| delta.pos)).collect();
            let freed = delta.free.len();
            delta.clear();
            (freed, at)
        };
        let first = put_picture(&ctx, None, picture([128, 64]));
        let id = first.id();
        asked(&ctx, id);
        // The same size: the one texture, written in place, and nothing freed.
        let second = put_picture(&ctx, Some(first), picture([128, 64]));
        assert_eq!(second.id(), id);
        assert_eq!(asked(&ctx, id), (0, vec![Some([0, 0])]));
        // Another size: the one texture's id still, and still nothing freed.
        let third = put_picture(&ctx, Some(second), picture([192, 64]));
        assert_eq!((third.id(), third.size()), (id, [192, 64]));
        assert_eq!(asked(&ctx, id), (0, vec![None]));
    }

    #[test]
    fn what_the_game_moves_is_shown_frame_by_frame_and_the_rest_left_still() {
        // Round and round; every other tick; and from the start at each beat, held at the end until the next.
        assert_eq!([0, 5, 9, 10, 23].map(|tick| frame_at(Pace::Loop, 10, tick, None)), [0, 5, 9, 0, 3]);
        assert_eq!([0, 1, 2, 19, 20].map(|tick| frame_at(Pace::Half, 10, tick, None)), [0, 0, 1, 9, 0]);
        let beats = Pace::Beats(&[36, 108]);
        assert_eq!([0, 35, 36, 75, 76, 143, 144, 180].map(|tick| frame_at(beats, 40, tick, None)), [0, 35, 0, 39, 39, 39, 0, 0]);
        assert_eq!(frame_at(Pace::Beats(&[]), 40, 45, None), 5, "without beats it goes round");
        assert_eq!(frame_at(Pace::Loop, 0, 7, None), 0);
        // The Hammer Bro walks to one side, turns round by the front, and walks back.
        assert_eq!(
            [0, 40, 56, 72, 112, 143].map(hammer_bro_walk),
            [(-15.0, 90.0), (15.0, 90.0), (15.0, 0.0), (15.0, -90.0), (-15.0, -90.0), (-15.0, 84.375)]
        );

        // A ground of two materials, of which a texture animation that cannot be read would slide one: nothing
        // moves, and the file is named.
        let triangle = |material| bigstar_formats::ModelTriangle { material, ..Default::default() };
        let material = |name: &str| bigstar_formats::ModelMaterial { name: name.to_owned(), ..Default::default() };
        let mesh = ModelMesh { materials: vec![material("grass"), material("water")], triangles: vec![triangle(0), triangle(1), triangle(1)] };
        let (motion, errors) = Motion::read(&mesh, &[], [None, Some(("map/a.nsbta", b"not one")), None], Pace::Loop);
        assert_eq!((motion.still.triangles.len(), motion.moving.triangles.len()), (3, 0));
        assert!(errors.len() == 1 && errors[0].starts_with("map/a.nsbta: "), "{errors:?}");
        // With the slides read, the water alone is the moving part, and is slid as the tick has it.
        let mut motion = Motion { still: mesh.clone(), moving: mesh.clone(), slides: vec![(1, vec![[0.0, 0.0], [0.25, 0.0]])], ..Motion::default() };
        motion.show(3, None);
        assert_eq!((motion.moving.materials[0].slide, motion.moving.materials[1].slide), ([0.0; 2], [0.25, 0.0]));
        motion.poses = vec![vec![[0.0; 3]; 9], vec![[1.0, 2.0, 3.0]; 9]];
        motion.show(1, None);
        assert_eq!(motion.moving.triangles[2].vertices[2].position, [1.0, 2.0, 3.0]);
        let image = bigstar_formats::RgbaImage { width: 1, height: 1, pixels: vec![9, 9, 9, 255] };
        (motion.pictures, motion.images) = (vec![(0, vec![0, 0])], vec![image.clone()]);
        motion.show(1, None);
        assert_eq!(motion.moving.materials[0].texture, Some(image));

        // With the song, the scenery goes round until its first beat, then plays once from each and holds its end.
        assert_eq!([0, 39, 40, 50].map(|tick| frame_at(beats, 40, tick, Some(None))), [0, 39, 0, 10]);
        assert_eq!([100, 110, 139, 140, 500].map(|tick| frame_at(beats, 40, tick, Some(Some(100)))), [0, 10, 39, 39, 39]);
        assert_eq!(frame_at(Pace::Loop, 10, 23, Some(Some(20))), 3, "nothing else minds the song");
        // A beat is passed from where the song was to just before where it is, and round its loop.
        let passed = |from, to| beat_between(&[48, 96], Some((24, 120)), from, to);
        assert!(passed(40, 49) && passed(48, 50) && !passed(49, 96) && passed(49, 97) && !passed(0, 48));
        assert!(passed(100, 50) && !passed(100, 30) && passed(90, 30));
        assert!(!beat_between(&[], None, 0, 1000) && beat_between(&[5], None, 5, 6));

        // Paused, a view reads nothing; playing, a world's files are asked for with its models.
        let world = WorldMap::default();
        let mut view = WorldMapView::default();
        let wanted = view.files_wanted(&world);
        for path in ["map/w1.nsbta", "map/w1.nsbtp", "map/w1_tree.nsbca", "map/map_swing.nsbca", "map/map_shadow.nsbca"] {
            assert!(wanted.iter().any(|wanted| wanted == path), "{path}");
        }
        view.playing = true;
        assert!(view.read_motions(&world).is_empty() && view.motions.is_empty(), "nothing has come yet");
    }

    #[test]
    fn the_gizmo_shows_the_views_axes_and_turns_and_tips_the_view() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // Straight down: x across, z down the screen, and y at the viewer, its ball over the middle.
        let [x, y, z] = gizmo_axes(Tilt::degrees(90.0));
        assert!(near(x.1.x, 1.0) && near(x.1.y, 0.0) && near(z.1.y, 1.0) && near(y.1.length(), 0.0));
        assert!(y.2 > z.2 && y.2 > x.2);
        // Tipped, y points up the screen and z is the nearer.
        let [_, y, z] = gizmo_axes(Tilt::degrees(30.0));
        assert!(y.1.y < -0.8 && z.1.y > 0.4 && z.2 > y.2);

        // A drag tips and turns, all the way round; a limited view only tips, as far as the game's.
        assert_eq!(gizmo_dragged((55.0, 0.0), vec2(-20.0, 10.0), false), (60.0, 10.0));
        assert_eq!(gizmo_dragged((55.0, 175.0), vec2(-20.0, -500.0), false), (-90.0, -175.0));
        assert_eq!(gizmo_dragged((55.0, 0.0), vec2(300.0, 500.0), true), (90.0, 0.0));
        assert_eq!(gizmo_dragged((55.0, 0.0), vec2(300.0, -500.0), true), (20.0, 0.0));

        // A click on an end brings it to face the viewer, and on the one facing already, the far one.
        for (axis, positive) in [(0, true), (0, false), (1, true), (1, false), (2, true), (2, false)] {
            let (tilt, turn) = gizmo_snapped(axis, positive, (55.0, 30.0), false).unwrap();
            let (_, _, depth, _) = gizmo_axes(Tilt::turned(tilt, turn))[axis];
            assert!(near(depth, if positive { 1.0 } else { -1.0 }), "{axis} {positive}: {depth}");
            let (tilt, turn) = gizmo_snapped(axis, positive, (tilt, turn), false).unwrap();
            assert!(near(gizmo_axes(Tilt::turned(tilt, turn))[axis].2, if positive { -1.0 } else { 1.0 }));
        }
        assert_eq!(gizmo_snapped(1, true, (55.0, 0.0), true), Some((90.0, 0.0)));
        assert_eq!(gizmo_snapped(1, true, (90.0, 0.0), true), Some((DEFAULT_TILT, 0.0)));
        assert_eq!((gizmo_snapped(0, true, (55.0, 0.0), true), gizmo_snapped(1, false, (55.0, 0.0), true)), (None, None));
        // The end under the pointer is found, the nearer of two that lie over each other.
        let center = pos2(100.0, 100.0);
        assert_eq!(gizmo_end(center, Tilt::degrees(55.0), center + vec2(GIZMO_REACH, 0.0)), Some((0, true)));
        assert_eq!(gizmo_end(center, Tilt::degrees(90.0), center), Some((1, true)));
        assert_eq!(gizmo_end(center, Tilt::degrees(55.0), center + vec2(40.0, 40.0)), None);

        // Limiting a view that was turned and tipped past the game's brings it back inside.
        let mut view = WorldMapView::default();
        (view.tilt, view.turn, view.limited) = (-30.0, 140.0, true);
        assert_eq!((view.camera(), view.tilt, view.turn), (Tilt::degrees(20.0), 20.0, 0.0));
        // A view that was slid keeps the ground at its middle there as it turns.
        (view.limited, view.moved, view.center) = (false, true, Tilt::degrees(20.0).plane([40.0, 0.0, -70.0]));
        view.look(-60.0, 135.0);
        assert!((view.camera().ground(view.center, 0.0) - vec2(40.0, -70.0)).length() < 1e-2);

        // The View menu's switches are as they start until flipped, and a new run finds them as they were left.
        let services = crate::MemoryServices::default();
        let ctx = egui::Context::default();
        assert!(view_switch(&ctx, &services, GIZMO_KEY, true) && !view_switch(&ctx, &services, LIMIT_KEY, false));
        set_view_switch(&ctx, &services, GIZMO_KEY, false);
        set_view_switch(&ctx, &services, LIMIT_KEY, true);
        let again = egui::Context::default();
        assert!(!view_switch(&ctx, &services, GIZMO_KEY, true) && !view_switch(&again, &services, GIZMO_KEY, true));
        assert!(view_switch(&again, &services, LIMIT_KEY, false));
    }

    #[test]
    fn imported_maps_take_the_place_of_these_as_one_step_and_keep_this_projects_files() {
        let world =
            |nodes: usize, file: &str| WorldMap { nodes: vec![WorldMapNode::default(); nodes], files: vec![file.to_owned()], ..WorldMap::default() };
        let maps = |world: WorldMap| WorldMaps { worlds: vec![world], room: Some(true), more: None, read_only: false };
        let (ours, theirs) = (maps(world(3, "ours.nsbmd")), maps(world(1, "theirs.nsbmd")));
        let mut doc = WorldMapDoc::new(ours.clone());
        let file = |path: &str| bigstar_protocol::FileWrite { path: path.to_owned(), bytes: vec![1] };
        // A file the project has its own of waits for a yes, and is dropped without one.
        doc.import(theirs.clone(), vec![file("map/w1.nsbmd"), file("map/w1_move.nsbca")], &["map/w1_move.nsbca".to_owned()]);
        assert_eq!((doc.files.len(), doc.asking.len()), (1, 1));
        doc.answer_replace(false);
        assert_eq!((doc.files.len(), doc.asking.len()), (1, 0));
        doc.import(theirs, vec![file("map/w1_move.nsbca")], &["map/w1_move.nsbca".to_owned()]);
        doc.answer_replace(true);
        assert_eq!(doc.files.len(), 2);
        assert_eq!((doc.maps.worlds[0].nodes.len(), doc.maps.worlds[0].files.as_slice()), (1, ["ours.nsbmd".to_owned()].as_slice()));
        assert!(doc.dirty() && doc.can_undo());
        doc.undo();
        assert_eq!(doc.maps, ours);
    }

    #[test]
    fn a_connection_is_listed_once_and_known_when_it_has_no_way_back() {
        let node = |exits: &[(u8, u8)]| WorldMapNode {
            exits: exits.iter().map(|&(destination, path)| WorldMapExit { destination, path, bits: 0 }).collect(),
            ..WorldMapNode::default()
        };
        // 0 and 1 are joined both ways by path 0; 2 leads to 0 by path 1, and nothing leads back.
        let world = WorldMap { nodes: vec![node(&[(1, 0)]), node(&[(0, 0)]), node(&[(0, 1)])], ..WorldMap::default() };
        assert_eq!(connections(&world), [(0, 1, 0, false), (2, 0, 1, true)]);
    }

    #[test]
    fn the_models_fade_to_nothing() {
        assert_eq!(model_tint(100.0), Some(egui::Color32::WHITE));
        assert_eq!(model_tint(50.0).map(|tint| tint.a()), Some(128));
        assert_eq!(model_tint(0.0), None, "at 0 the plain diagram is drawn");
    }

    #[test]
    fn a_drag_lands_on_the_grid_of_four_unless_shift_is_held() {
        assert_eq!([dragged_to(-257.4, false), dragged_to(17.9, false), dragged_to(2.1, false)], [-256.0, 16.0, 4.0]);
        assert_eq!(dragged_to(-257.4, true), -257.4);
    }

    #[test]
    fn panning_slides_the_picture_and_moving_draws_it_at_half_detail() {
        let view = |x: f32| Rect::from_min_size(pos2(x, 0.0), vec2(400.0, 200.0));
        // Still, the picture is sharp and an eighth wider than the view on each side.
        let sharp = picture_for(view(0.0), 2.0, false, false, None).unwrap();
        assert_eq!(sharp, (vec2(-50.0, -25.0), 2.0, [1024, 512]));
        assert_eq!(picture_for(view(0.0), 2.0, false, false, Some(sharp)), None);
        // A pan within the margin keeps it; past the margin, one is drawn at half detail and a quarter wider.
        assert_eq!(picture_for(view(40.0), 2.0, true, false, Some(sharp)), None);
        let coarse = picture_for(view(80.0), 2.0, true, false, Some(sharp)).unwrap();
        assert_eq!(coarse, (vec2(-20.0, -50.0), 1.0, [640, 320]));
        assert_eq!(picture_for(view(170.0), 2.0, true, false, Some(coarse)), None);
        // Once still, the coarse one no longer serves.
        assert_eq!(picture_for(view(170.0), 2.0, false, false, Some(coarse)).map(|(_, scale, _)| scale), Some(2.0));
        // A zoom needs a new picture every frame, so none is drawn wider than the view.
        // Its size goes in steps, so most frames of a zoom have the size of the one before.
        assert_eq!(picture_for(view(0.0), 3.0, true, true, Some(sharp)), Some((vec2(0.0, 0.0), 1.5, [640, 320])));
        assert_eq!(picture_for(view(0.0), 3.1, true, true, Some(sharp)).map(|(.., size)| size), Some([640, 320]));
    }
}
