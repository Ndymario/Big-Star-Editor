//! Running an open level in the game itself: `bigstar-sim` (in `simulator/`) plays the ROM in melonDS's core, and this
//! hands it the ROM with every open level's edits in it and keeps the newest frame it reports. It is a program of its
//! own, so a level that brings the emulator down does not take the editor with it. `docs/simulation.md` has the messages.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

use bigstar_core::LittleEndianReader;
use bigstar_project::write_edited_rom;
use bigstar_protocol::{SimulatedActor, SimulationFrame, SimulationState};

use super::*;

/// The only game whose addresses `bigstar-sim` knows.
const GAME_CODE: &str = "A2DE";
const SCREEN_BYTES: usize = 256 * 192 * 4;
/// A quarter of a second. A listener further behind than that skips ahead.
const SOUND_BYTES: usize = 48000 / 4 * 4;

/// The newest thing the program said. A frame is taken by the first to ask for it.
#[derive(Default)]
struct Latest {
    state: SimulationState,
    frame: Option<Box<SimulationFrame>>,
    /// What was heard since it was last asked for.
    sound: Vec<u8>,
    /// The load the frames wanted belong to; those of the one before may still be on their way.
    load: u32,
    /// The level being played, such as `course/A01`: what an area is named by before its number.
    course: String,
}

pub(super) struct Simulation {
    child: Child,
    input: ChildStdin,
    latest: Arc<Mutex<Latest>>,
    /// The ROM without its levels. Another one needs a program of its own: a running one goes back to its title screen.
    game: u64,
    /// What was last loaded, so that the same again is not.
    loaded: (Course, u64),
}

impl Drop for Simulation {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Where the game finds an area: its world, level and area, all from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Course {
    name: String,
    world: u32,
    stage: u32,
    area: u32,
}

impl Course {
    /// `course/A01_2.bin` is World 1's first level, area 2; world `I` is the mushroom houses and `J` the Mario vs. Luigi
    /// stages, of which the game only starts the first five.
    fn of(address: &str) -> Option<Self> {
        let (name, area) = address.strip_prefix("course/")?.strip_suffix(".bin")?.split_once('_')?;
        let world = name.chars().next().filter(|letter| ('A'..='J').contains(letter))?;
        let number = |text: &str| text.parse::<u32>().ok()?.checked_sub(1);
        let stage = number(name.get(1..)?).filter(|stage| world != 'J' || *stage < 5)?;
        Some(Self { name: format!("course/{name}"), world: world as u32 - 'A' as u32, stage, area: number(area)? })
    }
}

/// Whether there is a simulator to play levels with.
pub fn available() -> bool {
    program().is_ok()
}

/// `BIGSTAR_SIM` when set; otherwise beside the executable; otherwise where building it from the source tree leaves it.
fn program() -> Result<PathBuf> {
    if let Some(program) = std::env::var_os("BIGSTAR_SIM") {
        return Ok(PathBuf::from(program));
    }
    let name = format!("bigstar-sim{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(&name)));
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/simulator").join(&name);
    beside.into_iter().chain([built]).find(|program| program.is_file()).ok_or_else(|| {
        not_found("The simulator (bigstar-sim) is not here. Build it with: cmake -S simulator -B target/simulator && cmake --build target/simulator")
    })
}

fn read_message(from: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 5];
    from.read_exact(&mut head)?;
    let [tag, length @ ..] = head;
    let mut payload = vec![0; u32::from_le_bytes(length) as usize];
    from.read_exact(&mut payload)?;
    Ok((tag, payload))
}

fn write_message(to: &mut impl Write, tag: u8, payload: &[&[u8]]) -> std::io::Result<()> {
    let length = payload.iter().map(|part| part.len()).sum::<usize>() as u32;
    to.write_all(&[tag])?;
    to.write_all(&length.to_le_bytes())?;
    payload.iter().try_for_each(|part| to.write_all(part))?;
    to.flush()
}

/// The game's fixed-point coordinate as level pixels.
fn pixels(value: u32) -> f32 {
    value as i32 as f32 / 4096.0
}

/// A frame message, whose first word is its load. The game's `y` grows upwards, except the camera's.
fn read_frame(message: &[u8], course: &str) -> Result<SimulationFrame> {
    const HEAD: usize = 28;
    const ACTOR: usize = 28;
    let reader = LittleEndianReader::new(message);
    let area = reader.u32(4)?;
    let camera = [pixels(reader.u32(8)?), pixels(reader.u32(12)?), pixels(reader.u32(16)?), pixels(reader.u32(20)?)];
    let mut actors = Vec::new();
    let count = reader.u32(24)? as usize;
    let screen = count.checked_mul(ACTOR).and_then(|size| message.get(HEAD..)?.get(size..)).filter(|screen| screen.len() == SCREEN_BYTES);
    let screen = screen.ok_or_else(|| Error::new(ErrorCode::ParseError, "a simulation frame has the wrong size"))?.to_vec();
    for at in (0..count).map(|index| HEAD + ACTOR * index) {
        let [x, y] = [pixels(reader.u32(at + 4)?), pixels(reader.u32(at + 8)?)];
        let [from_x, from_y] = [pixels(reader.u32(at + 12)?), pixels(reader.u32(at + 16)?)];
        let number = reader.u16(at + 22)?;
        let sprite = if number == u16::MAX { None } else { Some((number, reader.u16(at + 24)?, reader.u16(at + 26)?)) };
        actors.push(SimulatedActor { id: reader.u16(at + 20)?, position: [x, -y], moved: [x - from_x, from_y - y], sprite });
    }
    Ok(SimulationFrame { area: (area < 16).then(|| format!("{course}_{}", area + 1)), camera, actors, screen })
}

/// Keeps `latest` up to date until the program ends.
fn listen(mut output: impl Read, latest: &Mutex<Latest>) {
    while let Ok((tag, payload)) = read_message(&mut output) {
        let mut latest = lock(latest);
        if LittleEndianReader::new(&payload).u32(0).ok() != Some(latest.load) {
            continue;
        }
        if tag == b'E' {
            latest.state = SimulationState::Failed(String::from_utf8_lossy(payload.get(4..).unwrap_or_default()).into_owned());
        } else if tag == b'S' {
            latest.sound.extend_from_slice(payload.get(4..).unwrap_or_default());
            let late = latest.sound.len().saturating_sub(SOUND_BYTES);
            latest.sound.drain(..late);
        } else if let Ok(frame) = read_frame(&payload, &latest.course) {
            latest.state = SimulationState::Running;
            latest.frame = Some(Box::new(frame));
        }
    }
    lock(latest).state = SimulationState::Failed("The simulator stopped unexpectedly.".to_owned());
}

impl Simulation {
    fn start(game: u64) -> Result<Self> {
        let program = program()?;
        let failed = |e: std::io::Error| Error::new(ErrorCode::ExternalToolFailed, format!("{} would not start: {e}", program.display()));
        let mut command = Command::new(&program);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn().map_err(failed)?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Error::new(ErrorCode::ExternalToolFailed, "the simulator has no input or output"));
        };
        let latest = Arc::new(Mutex::new(Latest::default()));
        let heard = Arc::clone(&latest);
        std::thread::spawn(move || listen(output, &heard));
        let nothing = Course { name: String::new(), world: 0, stage: 0, area: 0 };
        Ok(Self { child, input, latest, game, loaded: (nothing, 0) })
    }

    /// Starts the level, or hands the running game the changes to the one it is in when `restart` is off.
    fn load(&mut self, course: Course, contents: u64, rom: &[u8], restart: bool) -> Result<()> {
        let (number, keep) = {
            let mut latest = lock(&self.latest);
            let number = latest.load + 1;
            let keep = !restart && latest.course == course.name && !matches!(latest.state, SimulationState::Failed(_));
            if keep {
                latest.load = number;
            } else {
                *latest = Latest { load: number, course: course.name.clone(), ..Latest::default() };
            }
            (number, u32::from(keep))
        };
        let head: Vec<u8> = [number, course.world, course.stage, course.area, keep].iter().flat_map(|value| value.to_le_bytes()).collect();
        write_message(&mut self.input, b'L', &[&head, rom])
            .map_err(|e| Error::new(ErrorCode::ExternalToolFailed, format!("the simulator took no level: {e}")))?;
        self.loaded = (course, contents);
        Ok(())
    }
}

fn hash(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// File contents by ROM address, as `write_edited_rom` takes them.
type Edits = BTreeMap<String, Vec<u8>>;

/// The ROM the open project plays in, before its open levels are laid over it, and the edits already saved for it.
/// shortcut: a level saved to a module but closed plays as the last build has it; lay the module files in to change that.
fn game_rom(open: &OpenProject) -> Result<(Arc<[u8]>, Edits)> {
    if let Backing::Rom(doc) = &open.backing {
        return Ok((Arc::clone(&doc.original), doc.edits.clone()));
    }
    let built = open.built_rom.as_deref().filter(|file| file.is_file());
    let file = built.or(open.rom_file.as_deref()).ok_or_else(|| not_found("This project has no ROM to simulate. Choose its clean ROM first."))?;
    Ok((read_file(file)?.into(), BTreeMap::new()))
}

impl Shared {
    pub(super) fn simulate(&self, id: LevelId, restart: bool) -> Result<Response> {
        if !self.local_files {
            return Err(invalid("Levels are only simulated by the desktop app, on the machine it runs on."));
        }
        let mut state = lock(&self.state);
        let open = state.open.as_mut().ok_or_else(no_project)?;
        self.ensure_patcher(open);
        let session = open.levels.get(&id).ok_or_else(unknown_level)?;
        let course = Course::of(&address(&session.files.course)?).ok_or_else(|| {
            invalid("Only the levels of worlds 1 to 8, the mushroom houses and the first five Mario vs. Luigi stages can be simulated so far.")
        })?;
        let (rom, mut edits) = game_rom(open)?;
        let code = RomReader::from_bytes("simulated.nds", Arc::clone(&rom))?.header().game_code.clone();
        if code != GAME_CODE {
            return Err(Error::new(
                ErrorCode::Unsupported,
                format!("Only the USA version ({GAME_CODE}) can be simulated so far; this ROM is {code}."),
            ));
        }
        let game = hash((&rom, edits.iter().filter(|(path, _)| !path.starts_with("course/")).collect::<Vec<_>>()));
        for session in open.levels.values() {
            // A level the ROM does not hold yet, such as a module's own, waits for a build.
            let files = [(&session.files.course, session.level.serialize_course()?), (&session.files.bgdat, session.level.serialize_bgdat()?)];
            for (source, bytes) in files {
                let path = address(source)?;
                if matches!(source, Source::Member { .. }) || open.index.contains(&path) {
                    edits.insert(path, bytes);
                }
            }
        }
        drop(state);
        let contents = hash(&edits);

        let mut running = lock(&self.simulation);
        let alive = running.as_mut().is_some_and(|running| running.game == game && matches!(running.child.try_wait(), Ok(None)));
        if !alive {
            *running = None;
        }
        let simulation = match &mut *running {
            Some(simulation) => simulation,
            none => none.insert(Simulation::start(game)?),
        };
        if restart || !alive || simulation.loaded != (course.clone(), contents) {
            simulation.load(course, contents, &write_edited_rom(&rom, &edits, None)?, restart)?;
        }
        Ok(Response::Done)
    }

    pub(super) fn simulation_frame(&self, keys: u16) -> Result<Response> {
        let mut running = lock(&self.simulation);
        let simulation = running.as_mut().ok_or_else(|| invalid("nothing is being simulated"))?;
        // A program that is gone says so through its state.
        let _ = write_message(&mut simulation.input, b'K', &[&u32::from(keys).to_le_bytes()]);
        let mut latest = lock(&simulation.latest);
        Ok(Response::Simulation { state: latest.state.clone(), frame: latest.frame.take(), sound: std::mem::take(&mut latest.sound) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_course_file_names_where_the_game_finds_it() {
        let place = |address| Course::of(address).map(|course| (course.world, course.stage, course.area));
        assert_eq!(place("course/A01_1.bin"), Some((0, 0, 0)));
        assert_eq!(place("course/H12_3.bin"), Some((7, 11, 2)));
        assert_eq!(place("course/I04_1.bin"), Some((8, 3, 0)));
        assert_eq!(place("course/J05_1.bin"), Some((9, 4, 0)));
        for other in ["course/J06_1.bin", "course/K01_1.bin", "course/A00_1.bin", "course/A01_1_bgdat.bin", "course/custom.bin", "z_new/A01_1.bin"] {
            assert_eq!(place(other), None, "{other}");
        }
    }

    #[test]
    fn a_frame_reads_as_level_pixels_and_a_broken_one_is_refused() {
        let fixed = |pixels: i32| (pixels * 4096) as u32;
        let words = [9, 1, fixed(8), fixed(300), fixed(256), fixed(192), 1, 77, fixed(20), fixed(-40), fixed(24), fixed(-48)];
        let mut bytes: Vec<u8> = words.iter().flat_map(|word: &u32| word.to_le_bytes()).collect();
        bytes.extend([62_u16, 264, 1, 3].iter().flat_map(|half| half.to_le_bytes()));
        assert!(read_frame(&bytes, "course/A01").is_err(), "no screen");
        bytes.extend(vec![0; SCREEN_BYTES]);
        let frame = read_frame(&bytes, "course/A01").unwrap();
        assert_eq!((frame.area.as_deref(), frame.camera), (Some("course/A01_2"), [8.0, 300.0, 256.0, 192.0]));
        let actor = SimulatedActor { id: 62, position: [20.0, 40.0], moved: [-4.0, -8.0], sprite: Some((264, 1, 3)) };
        assert_eq!(frame.actors, [actor]);
    }

    /// Against a real USA ROM, named by `BIGSTAR_NSMB_ROM`, and a built `bigstar-sim`: an unsaved edit is in the game a
    /// moment later, and Mario has not started over. Skipped without either.
    #[test]
    fn an_unsaved_edit_is_played() {
        let Some(rom) = std::env::var_os("BIGSTAR_NSMB_ROM").filter(|_| program().is_ok()) else { return };
        let host = Host::for_local_roms(HostOptions::default());
        let mut session = host.session();
        session.handle(Request::OpenRom { path: rom.into_string().unwrap() }).unwrap();
        let Response::Level(level) = session.handle(Request::OpenLevel { area: "course/A01_1".into() }).unwrap() else { panic!() };
        let frame_of = |session: &mut HostSession, keys: u16| {
            for _ in 0..1500 {
                match session.handle(Request::SimulationFrame { keys }).unwrap() {
                    Response::Simulation { state: SimulationState::Failed(why), .. } => panic!("{why}"),
                    Response::Simulation { frame: Some(frame), .. } => return frame,
                    _ => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
            panic!("no frame");
        };
        session.handle(Request::Simulate { level: level.level, restart: false }).unwrap();
        let frame = frame_of(&mut session, 0);
        assert_eq!(frame.area.as_ref(), Some(&level.area));
        let walked = |frame: &SimulationFrame| frame.actors.iter().find(|actor| actor.id == 21).expect("Mario").moved[0];
        // He does not listen for the level's first moments.
        let mut steps = (0..200).map(|_| walked(&frame_of(&mut session, bigstar_protocol::sim_keys::RIGHT)));
        let before = steps.find(|moved| *moved > 8.0).expect("Mario walks");

        // A Goomba in view, which makes the course file longer than the ROM's.
        let goomba = bigstar_formats::NsmbLevelStageObject { id: 148, x: 17, y: 26, ..Default::default() };
        let added = LevelEntityInsertions { sprites: vec![bigstar_level::SpriteInsertion { value: goomba, hash: None }], ..Default::default() };
        let edit = LevelEdit::Add { items: added, name: "Add Goomba".into() };
        session.handle(Request::EditLevel { level: level.level, base_revision: level.revision, edit }).unwrap();
        session.handle(Request::Simulate { level: level.level, restart: false }).unwrap();
        let frame = (0..60).map(|_| frame_of(&mut session, 0)).find(|frame| frame.actors.iter().any(|actor| actor.sprite == Some((148, 17, 26))));
        assert!(walked(&frame.expect("the Goomba")) >= before, "Mario plays on");
        session.handle(Request::StopSimulation).unwrap();
        assert!(session.handle(Request::SimulationFrame { keys: 0 }).is_err());
    }
}
