//! Rewrites the walks in a world map's `move` file (an NSBCA: joint animations, one for each path), so that a path
//! moved outside the game's own tools can be put back. Only what those files hold is understood: one joint, a place
//! for every frame, and a facing that is one of a few fixed turns. Anything else is refused, not guessed at.

use bigstar_core::{Error, ErrorCode, Result};

fn bad(why: &str) -> Error {
    Error::new(ErrorCode::ParseError, format!("the move file cannot be rewritten: {why}"))
}

/// The most frames an animation's curves can say they span.
pub const NSBCA_MAX_FRAMES: usize = 0xfff;
/// Places are 20.12 fixed point.
const UNIT: f32 = 4096.0;

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn slice(&self, at: usize, length: usize) -> Result<&[u8]> {
        at.checked_add(length).and_then(|end| self.0.get(at..end)).ok_or_else(|| bad("it ends early"))
    }

    fn u16(&self, at: usize) -> Result<u16> {
        Ok(self.slice(at, 2)?.iter().rev().fold(0, |value, &byte| value << 8 | u16::from(byte)))
    }

    fn u32(&self, at: usize) -> Result<usize> {
        Ok(self.slice(at, 4)?.iter().rev().fold(0, |value, &byte| value << 8 | usize::from(byte)))
    }
}

/// One animation: the walk along a path.
struct Walk {
    /// Its object count and a word whose meaning is not known, kept as they were.
    kept: Vec<u8>,
    flags: u16,
    /// The two bytes after the flags, kept as they were.
    joint: Vec<u8>,
    /// For x, y and z, the place at every frame.
    places: [Vec<i32>; 3],
    /// Which fixed turn the walker faces with at every frame; `None` when the file gives the walk no facing.
    turns: Option<Vec<u16>>,
}

struct MoveFile {
    /// Everything before the first animation, the list of names and offsets included.
    start: Vec<u8>,
    /// Where the section of animations starts, and where in `start` each animation's offset from there is.
    section: usize,
    offsets: usize,
    walks: Vec<Walk>,
    /// The fixed turns the walks choose from, six bytes each, and the freer ones after them.
    turns: Vec<[u8; 6]>,
    free_turns: Vec<u8>,
}

const X_CONSTANT: u16 = 1 << 3;
const TURN_ABSENT: u16 = 3 << 6;
const TURN_CONSTANT: u16 = 1 << 8;

fn read(data: &[u8]) -> Result<MoveFile> {
    let file = Bytes(data);
    if file.slice(0, 4)? != b"BCA0" {
        return Err(bad("it is not a joint animation file"));
    }
    let section = file.u32(16)?;
    if file.slice(section, 4)? != b"JNT0" {
        return Err(bad("it holds no joint animations"));
    }
    let count = usize::from(*file.slice(section + 9, 1)?.first().unwrap_or(&0));
    let list = section + 8 + 12 + 4 * count;
    if file.u16(list)? != 4 || count == 0 {
        return Err(bad("its list of animations is of an unknown kind"));
    }
    let offsets = list + 4;
    let mut walks = Vec::with_capacity(count);
    let (mut tables, mut samples_start, mut first) = (None, data.len(), data.len());
    for index in 0..count {
        let at = section + file.u32(offsets + 4 * index)?;
        first = first.min(at);
        let frames = usize::from(file.u16(at + 4)?);
        if file.slice(at, 4)? != b"J\0AC" || file.u16(at + 6)? != 1 || file.u16(at + 20)? != 24 || frames == 0 {
            return Err(bad("an animation does not move exactly one joint"));
        }
        let these = (at + file.u32(at + 12)?, at + file.u32(at + 16)?);
        if *tables.get_or_insert(these) != these {
            return Err(bad("its animations do not share their turns"));
        }
        let flags = file.u16(at + 24)?;
        // Bit 0: not animated at all. Bits 1-2: no places. Bits 9-10 clear: a size for every frame.
        if flags & 0b111 != 0 || flags & (3 << 9) == 0 {
            return Err(bad("an animation is of a kind the world map does not use"));
        }
        // A list of values for every frame: said to span them all, at full width, with none left out.
        let mut samples = |entry: usize| -> Result<usize> {
            if file.u32(entry)? != frames << 16 {
                return Err(bad("an animation's frames are packed in a way that is not understood"));
            }
            let from = at + file.u32(entry + 4)?;
            samples_start = samples_start.min(from);
            Ok(from)
        };
        let mut cursor = at + 28;
        let mut places: [Vec<i32>; 3] = Default::default();
        for (axis, place) in places.iter_mut().enumerate() {
            if flags & (X_CONSTANT << axis) != 0 {
                *place = vec![file.u32(cursor)? as u32 as i32; frames];
                cursor += 4;
            } else {
                let from = samples(cursor)?;
                *place = (0..frames).map(|frame| file.u32(from + 4 * frame).map(|value| value as u32 as i32)).collect::<Result<_>>()?;
                cursor += 8;
            }
        }
        let turns = if flags & TURN_ABSENT != 0 {
            None
        } else if flags & TURN_CONSTANT != 0 {
            Some(vec![file.u16(cursor)?; frames])
        } else {
            let from = samples(cursor)?;
            Some((0..frames).map(|frame| file.u16(from + 2 * frame)).collect::<Result<_>>()?)
        };
        walks.push(Walk { kept: file.slice(at + 6, 6)?.to_vec(), flags, joint: file.slice(at + 26, 2)?.to_vec(), places, turns });
    }
    let (turns_at, free_at) = tables.ok_or_else(|| bad("it holds no animations"))?;
    if turns_at > free_at || free_at > samples_start {
        return Err(bad("its parts are in an order that is not understood"));
    }
    let turns = file.slice(turns_at, free_at - turns_at)?.chunks_exact(6).filter_map(|turn| turn.try_into().ok()).collect();
    let free_turns = file.slice(free_at, samples_start - free_at)?.to_vec();
    Ok(MoveFile { start: file.slice(0, first)?.to_vec(), section, offsets, walks, turns, free_turns })
}

/// Where a list of values is in a pool that holds each different list once, as the game's own files do.
fn pooled(pool: &mut Vec<Vec<u8>>, values: Vec<u8>) -> usize {
    pool.iter().position(|known| *known == values).unwrap_or_else(|| {
        pool.push(values);
        pool.len() - 1
    })
}

fn put(out: &mut [u8], at: usize, value: usize) -> Result<()> {
    let bytes = u32::try_from(value).map_err(|_| bad("it would be too large"))?.to_le_bytes();
    out.get_mut(at..at + 4).ok_or_else(|| bad("it ends early"))?.copy_from_slice(&bytes);
    Ok(())
}

fn write(file: &MoveFile) -> Result<Vec<u8>> {
    // What each animation says, with the lists of values it points at still to be placed.
    enum Value {
        Constant(Vec<u8>),
        Turns(usize),
        Places(usize),
    }
    let (mut turn_pool, mut place_pool) = (Vec::new(), Vec::new());
    let mut plans = Vec::new();
    for walk in &file.walks {
        let frames = walk.places.iter().map(Vec::len).max().unwrap_or(0);
        if frames == 0 || frames > NSBCA_MAX_FRAMES || walk.places.iter().any(|place| place.len() != frames) {
            return Err(bad("a walk has no frames, or more than an animation can hold"));
        }
        let mut flags = walk.flags;
        let mut values = Vec::new();
        for (axis, place) in walk.places.iter().enumerate() {
            let first = place.first().copied().unwrap_or(0);
            let constant = place.iter().all(|&value| value == first);
            flags = if constant { flags | X_CONSTANT << axis } else { flags & !(X_CONSTANT << axis) };
            values.push(if constant {
                Value::Constant(first.to_le_bytes().to_vec())
            } else {
                Value::Places(pooled(&mut place_pool, place.iter().flat_map(|value| value.to_le_bytes()).collect()))
            });
        }
        if let Some(turns) = walk.turns.as_ref().filter(|turns| turns.len() == frames) {
            let first = turns.first().copied().unwrap_or(0);
            let constant = turns.iter().all(|&turn| turn == first);
            flags = if constant { flags & !TURN_ABSENT | TURN_CONSTANT } else { flags & !TURN_ABSENT & !TURN_CONSTANT };
            values.push(if constant {
                Value::Constant([first.to_le_bytes(), [0; 2]].concat())
            } else {
                Value::Turns(pooled(&mut turn_pool, turns.iter().flat_map(|turn| turn.to_le_bytes()).collect()))
            });
        } else if walk.turns.is_some() {
            return Err(bad("a walk's facings do not match its frames"));
        }
        let size = 28 + values.iter().map(|value| if matches!(value, Value::Constant(_)) { 4 } else { 8 }).sum::<usize>();
        plans.push((frames, flags, values, size));
    }

    // The animations, the fixed turns (to a multiple of four), the free ones, the facings (again), then the places.
    let turns_at = file.start.len() + plans.iter().map(|(.., size)| size).sum::<usize>();
    let free_at = (turns_at + 6 * file.turns.len()).next_multiple_of(4);
    let placed = |pool: &[Vec<u8>], mut next: usize| -> Vec<usize> {
        pool.iter()
            .map(|values| {
                next += values.len();
                next - values.len()
            })
            .collect()
    };
    let turn_places = placed(&turn_pool, free_at + file.free_turns.len());
    let turns_size: usize = turn_pool.iter().map(Vec::len).sum();
    let place_places = placed(&place_pool, (free_at + file.free_turns.len() + turns_size).next_multiple_of(4));

    let mut out = file.start.clone();
    for (index, (walk, (frames, flags, values, _))) in file.walks.iter().zip(&plans).enumerate() {
        let at = out.len();
        put(&mut out, file.offsets + 4 * index, at - file.section)?;
        out.extend_from_slice(b"J\0AC");
        out.extend((*frames as u16).to_le_bytes());
        out.extend_from_slice(&walk.kept);
        for value in [turns_at - at, free_at - at, 24] {
            out.extend((value as u32).to_le_bytes());
        }
        out.extend(flags.to_le_bytes());
        out.extend_from_slice(&walk.joint);
        for value in values {
            let list = match value {
                Value::Constant(bytes) => {
                    out.extend_from_slice(bytes);
                    continue;
                }
                Value::Turns(list) => turn_places.get(*list),
                Value::Places(list) => place_places.get(*list),
            };
            let list = list.ok_or_else(|| bad("a list of values was lost"))?;
            out.extend(((*frames as u32) << 16).to_le_bytes());
            out.extend(((list - at) as u32).to_le_bytes());
        }
    }
    out.extend(file.turns.iter().flatten());
    out.resize(free_at, 0);
    out.extend_from_slice(&file.free_turns);
    out.extend(turn_pool.iter().flatten());
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(place_pool.iter().flatten());
    let size = out.len();
    put(&mut out, 8, size)?;
    put(&mut out, file.section + 4, size - file.section)?;
    Ok(out)
}

/// The fixed turns that face the walker along +x, -x, +z and -z, as the game's files write them.
const FACINGS: [[u8; 6]; 4] = [[0x12, 0, 0, 0, 0, 0x10], [0x22, 0, 0, 0, 0, 0x10], [0, 0, 0, 0x10, 0, 0], [0x50, 0, 0, 0x10, 0, 0]];

/// Which of [`FACINGS`] the walker faces with at every frame: the one nearest to where it goes next. A frame that
/// goes nowhere sideways faces as the one before it. `None` when the whole walk goes nowhere sideways.
fn facings(places: &[Vec<i32>; 3]) -> Option<Vec<usize>> {
    let [xs, _, zs] = places;
    let steps: Vec<Option<usize>> = (0..xs.len())
        .map(|frame| {
            let step = |axis: &Vec<i32>| Some(axis.get(frame + 1)?.wrapping_sub(*axis.get(frame)?));
            let (x, z) = (step(xs)?, step(zs)?);
            match (x.unsigned_abs() >= z.unsigned_abs(), x > 0, z > 0) {
                _ if x == 0 && z == 0 => None,
                (true, true, _) => Some(0),
                (true, false, _) => Some(1),
                (false, _, true) => Some(2),
                (false, _, false) => Some(3),
            }
        })
        .collect();
    let mut last = steps.iter().flatten().next().copied()?;
    let mut faced = Vec::with_capacity(steps.len());
    for step in steps {
        last = step.unwrap_or(last);
        faced.push(last);
    }
    Some(faced)
}

/// `original`, a world's `move` file, with the walk of each animation replaced by `moves`: the place at every frame,
/// so a walk with more places takes longer. A walk whose places are as they were is left exactly as it was; one that
/// changed faces the way it goes, in the four directions the game's maps use. The animations keep their order and
/// their names; walks given past the last of them are added as new animations, made like the first.
pub fn write_nsbca_paths(original: &[u8], moves: &[Vec<[f32; 3]>]) -> Result<Vec<u8>> {
    let mut file = read(original)?;
    if moves.len() < file.walks.len() {
        return Err(bad("it holds more walks than were given"));
    }
    let added = moves.len() - file.walks.len();
    add_walks(&mut file, added)?;
    for (walk, points) in file.walks.iter_mut().zip(moves) {
        let fixed = |axis: usize| -> Result<Vec<i32>> {
            points
                .iter()
                .map(|point| {
                    point.get(axis).map(|value| (value * UNIT).round()).filter(|value| value.abs() < 2_147_000_000.0).map(|value| value as i32)
                })
                .collect::<Option<_>>()
                .ok_or_else(|| bad("a place is too far away to write"))
        };
        let places = [fixed(0)?, fixed(1)?, fixed(2)?];
        if places == walk.places {
            continue;
        }
        if let Some(old) = &walk.turns {
            walk.turns = Some(match facings(&places) {
                Some(facings) => facings
                    .iter()
                    .map(|&facing| {
                        let turn = FACINGS.get(facing).copied().unwrap_or_default();
                        // Bit 15 says the turn is one of the fixed ones.
                        0x8000 | pooled_turn(&mut file.turns, turn) as u16
                    })
                    .collect(),
                // A walk straight up or down keeps its facing, stretched over its new length.
                None => (0..points.len()).filter_map(|frame| old.get(frame * old.len() / points.len().max(1)).copied()).collect(),
            });
        }
        walk.places = places;
    }
    write(&file)
}

/// Adds `count` animations to the end of the file's list, each like the first and with no places yet.
fn add_walks(file: &mut MoveFile, count: usize) -> Result<()> {
    let (Some(first), true) = (file.walks.first(), count > 0) else { return Ok(()) };
    let known = file.walks.len();
    let template = Walk {
        kept: first.kept.clone(),
        flags: first.flags,
        joint: first.joint.clone(),
        places: Default::default(),
        turns: first.turns.as_ref().map(|_| Vec::new()),
    };
    // The list: a count and its size, a node of the name search for each entry and one more, then offsets and names.
    let list = file.section + 8;
    let names = file.offsets + 4 * known;
    if file.start.len() != names + 16 * known || known + count > 0xff {
        return Err(bad("its list of animations has no room that is understood"));
    }
    let old = Bytes(&file.start);
    let grown = |at: usize, by: usize| -> Result<[u8; 2]> { Ok((old.u16(at)? + by as u16).to_le_bytes()) };
    let mut start = old.slice(0, list)?.to_vec();
    start.extend([*old.slice(list, 1)?.first().unwrap_or(&0), (known + count) as u8]);
    start.extend(grown(list + 2, 24 * count)?);
    start.extend_from_slice(old.slice(list + 4, 2)?);
    start.extend(grown(list + 6, 4 * count)?);
    start.extend_from_slice(old.slice(list + 8, 4 * (known + 1))?);
    // shortcut: the added names are not put in the name search, as the game plays a walk by its number; build the
    // search's nodes if something ever has to find one by name.
    start.resize(start.len() + 4 * count, 0);
    start.extend_from_slice(old.slice(file.offsets - 4, 2)?);
    start.extend(grown(file.offsets - 2, 4 * count)?);
    start.extend_from_slice(old.slice(file.offsets, 4 * known)?);
    start.resize(start.len() + 4 * count, 0);
    start.extend_from_slice(old.slice(names, 16 * known)?);
    for index in known..known + count {
        let mut name = format!("added{index:02}").into_bytes();
        name.resize(16, 0);
        start.extend(name);
    }
    file.offsets += 4 * count;
    file.start = start;
    file.walks.extend((0..count).map(|_| Walk {
        kept: template.kept.clone(),
        flags: template.flags,
        joint: template.joint.clone(),
        places: Default::default(),
        turns: template.turns.clone(),
    }));
    Ok(())
}

fn pooled_turn(turns: &mut Vec<[u8; 6]>, turn: [u8; 6]) -> usize {
    turns.iter().position(|known| *known == turn).unwrap_or_else(|| {
        turns.push(turn);
        turns.len() - 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of two walks the way the game's are laid out: the first along x for three frames facing +x, the second
    /// with no facing and a place for each of two frames on every axis.
    fn fixture() -> Vec<u8> {
        let words = |values: &[i32]| values.iter().flat_map(|value| value.to_le_bytes()).collect::<Vec<u8>>();
        let mut file = b"BCA0\xff\xfe\x01\x00".to_vec();
        file.extend(words(&[0, 0x0001_0010, 20]));
        file.extend_from_slice(b"JNT0");
        file.extend(words(&[0]));
        // The list: two entries, the tree the game searches names with (unused here), offsets, names.
        file.extend([0, 2, 0, 0, 8, 0, 20, 0]);
        file.extend(words(&[0, 0, 0]));
        file.extend([4, 0, 12, 0]);
        file.extend(words(&[72, 72 + 48]));
        file.extend_from_slice(b"move00\0\0\0\0\0\0\0\0\0\0move01\0\0\0\0\0\0\0\0\0\0");
        assert_eq!(file.len(), 20 + 72);
        let animation = |frames: u16, turns: i32, flags: u16| {
            let mut bytes = b"J\0AC".to_vec();
            bytes.extend(frames.to_le_bytes());
            bytes.extend([1, 0, 1, 0, 0, 0]);
            bytes.extend(words(&[turns, turns + 8, 24]));
            bytes.extend(flags.to_le_bytes());
            bytes.extend([0, 0]);
            bytes
        };
        // Places for x, then y and z constant, then the constant facing: the first fixed turn.
        file.extend(animation(3, 100, 0x3b30));
        file.extend(words(&[3 << 16, 108, 6 << 12, 0, 0x8000]));
        file.extend(animation(2, 52, 0x3a40));
        file.extend(words(&[2 << 16, 72, 2 << 16, 80, 2 << 16, 88]));
        file.extend(FACINGS[0]);
        file.extend([0, 0]);
        file.extend(words(&[0, 0x8000, 0x10000]));
        file.extend(words(&[0, 0x1000, 0x2000, 0x3000, 0, -0x1000]));
        let size = file.len() as u32;
        file[8..12].copy_from_slice(&size.to_le_bytes());
        file[24..28].copy_from_slice(&(size - 20).to_le_bytes());
        file
    }

    #[test]
    fn walks_are_rewritten_and_an_untouched_file_comes_back_the_same() {
        let file = fixture();
        let moves = crate::parse_nsbca_paths(&file).unwrap();
        assert_eq!(moves, [vec![[0.0, 6.0, 0.0], [8.0, 6.0, 0.0], [16.0, 6.0, 0.0]], vec![[0.0, 2.0, 0.0], [1.0, 3.0, -1.0]]]);
        assert_eq!(write_nsbca_paths(&file, &moves).unwrap(), file);

        // A file whose head has no byte order mark and no size, as some tools write it, reads the same.
        let mut bare = file.clone();
        bare[4..12].copy_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(crate::parse_nsbca_paths(&bare).unwrap(), moves);

        // The first walk now goes away from the viewer, for a frame longer; the second is left alone.
        let turned = vec![[0.0, 6.0, 0.0], [0.0, 6.0, -8.5], [0.0, 7.0, -16.0], [0.0, 6.0, -16.0]];
        let written = write_nsbca_paths(&file, &[turned.clone(), moves[1].clone()]).unwrap();
        assert_eq!(crate::parse_nsbca_paths(&written).unwrap(), [turned, moves[1].clone()]);
        let read = read(&written).unwrap();
        // It faces -z throughout, a turn the file did not have before.
        assert_eq!((read.turns.len(), read.walks[0].turns.as_deref(), &read.walks[1].turns), (2, Some(&[0x8001; 4][..]), &None));
        assert_eq!(read.turns[1], FACINGS[3]);
        assert_eq!(write_nsbca_paths(&written, &crate::parse_nsbca_paths(&written).unwrap()).unwrap(), written);

        // A walk past the last is a new animation, and the others are as they were.
        let mut more = moves.clone();
        more.push(vec![[0.0, 6.0, 0.0], [0.0, 6.0, 4.0], [0.0, 6.0, 8.0]]);
        let added = write_nsbca_paths(&file, &more).unwrap();
        assert_eq!(crate::parse_nsbca_paths(&added).unwrap(), more);
        assert_eq!(super::read(&added).unwrap().walks[2].turns.as_deref(), Some(&[0x8001; 3][..]));
        assert_eq!(write_nsbca_paths(&added, &more).unwrap(), added);

        assert!(write_nsbca_paths(&file, &moves[..1]).is_err());
        assert!(write_nsbca_paths(&file[..150], &moves).is_err());
        assert!(write_nsbca_paths(&file, &[vec![[0.0; 3]; NSBCA_MAX_FRAMES + 1], moves[1].clone()]).is_err());
        assert!(write_nsbca_paths(&file, &[Vec::new(), moves[1].clone()]).is_err());
    }

    #[test]
    fn a_walk_faces_the_way_it_goes() {
        let places = [vec![0, 5, 5, 5, 0], vec![0; 5], vec![0, 0, 0, 9, 9]];
        assert_eq!(facings(&places), Some(vec![0, 0, 2, 1, 1]));
        assert_eq!(facings(&[vec![1; 3], vec![0, 4, 8], vec![2; 3]]), None);
    }
}
