//! A Nitro model as triangles ready to draw, and the paths a Nitro animation moves along. The files are read by
//! apicula (`third_party/apicula`); this is what the editor asks of it.

use bigstar_core::{Error, ErrorCode, Result};

use crate::RgbaImage;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelMaterial {
    pub name: String,
    /// `None` draws the vertex colours alone.
    pub texture: Option<RgbaImage>,
    /// Along s and t: whether the texture repeats past its edge (else its edge texel carries on), and whether every
    /// other repeat is mirrored.
    pub repeat: [bool; 2],
    pub mirror: [bool; 2],
    /// 0 to 1; under 1 the material is see-through.
    pub alpha: f32,
    /// How far the texture is slid from where the model has it, in its widths and heights: what a texture
    /// animation changes.
    pub slide: [f32; 2],
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ModelVertex {
    /// In the game's world units, x right, y up, z toward the viewer.
    pub position: [f32; 3],
    /// In widths and heights of the material's texture, from its top left.
    pub uv: [f32; 2],
    pub color: [f32; 3],
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ModelTriangle {
    pub material: usize,
    pub vertices: [ModelVertex; 3],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelMesh {
    pub materials: Vec<ModelMaterial>,
    pub triangles: Vec<ModelTriangle>,
}

fn bad(what: &str, why: impl std::fmt::Display) -> Error {
    Error::new(ErrorCode::ParseError, format!("{what}: {why}"))
}

/// Runs apicula on a file. It reads what games ship and may panic on what they do not; that is an error here.
fn read<T>(what: &str, data: &[u8], body: impl FnOnce(apicula::nitro::Container) -> Result<T>) -> Result<T> {
    // The game reads neither the byte order mark nor the file's size, and some tools that write these files leave
    // them out: the walks of maps made with Goombatlas come that way. apicula wants both.
    let mut mended = Vec::new();
    let unmarked = data.len() > 16 && data.get(4..6) != Some(&[0xFF, 0xFE]) && data.get(12..14) == Some(&[16, 0]);
    let data = match (unmarked, u32::try_from(data.len())) {
        (true, Ok(size)) => {
            mended.extend_from_slice(data);
            mended.splice(4..6, [0xFF, 0xFE]);
            mended.splice(8..12, size.to_le_bytes());
            &mended
        }
        _ => data,
    };
    let run = || body(apicula::nitro::container::read_container(apicula::util::cur::Cur::new(data)).map_err(|error| bad(what, error))?);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| Err(bad(what, "the file is damaged")))
}

/// The first model of an NSBMD file in its rest pose, with the textures the file carries.
pub fn parse_nsbmd_mesh(data: &[u8]) -> Result<ModelMesh> {
    mesh(data, None, &[])
}

/// The same model as animation `index` of an NSBCA file holds it, on that animation's first frame or its last.
pub fn parse_nsbmd_mesh_posed(data: &[u8], animation: &[u8], index: usize, at_end: bool) -> Result<ModelMesh> {
    let what = "the animation cannot be read";
    let pose = read(what, animation, |file| {
        let animation = file.animations.get(index).ok_or_else(|| bad(what, "the file has no such animation"))?;
        let frame = if at_end { animation.num_frames.saturating_sub(1) } else { 0 };
        Ok(animation.objects_curves.iter().map(|curves| curves.sample_at(frame)).collect())
    })?;
    mesh(data, Some(pose), &[])
}

/// The same model with the textures pattern animation `index` of an NSBTP file gives its materials on `frame`.
pub fn parse_nsbmd_mesh_patterned(data: &[u8], pattern: &[u8], index: usize, frame: u16) -> Result<ModelMesh> {
    let what = "the pattern animation cannot be read";
    let images = read(what, pattern, |file| {
        let pattern = file.patterns.get(index).ok_or_else(|| bad(what, "the file has no such animation"))?;
        // A material shows the image of the last key at or before the frame.
        let image = |track: &apicula::nitro::pattern::PatternTrack| {
            let key = track.keyframes.iter().rfind(|key| key.frame <= frame).or(track.keyframes.first())?;
            Some((track.name, *pattern.texture_names.get(usize::from(key.texture_idx))?, *pattern.palette_names.get(usize::from(key.palette_idx))?))
        };
        Ok(pattern.material_tracks.iter().filter_map(image).collect::<Vec<_>>())
    })?;
    mesh(data, None, &images)
}

type Name = apicula::nitro::Name;

/// `images` names the texture and palette of the materials a pattern animation has changed.
fn mesh(data: &[u8], pose: Option<Vec<apicula::cgmath::Matrix4<f64>>>, images: &[(Name, Name, Name)]) -> Result<ModelMesh> {
    use apicula::primitives::{DynamicState, PolyType, Primitives};
    let what = "the model cannot be read";
    read(what, data, |file| {
        let model = file.models.first().ok_or_else(|| bad(what, "the file holds no model"))?;
        // A joint the animation does not move keeps its place in the model.
        let pose = pose.unwrap_or_default();
        let objects: Vec<_> = model.objects.iter().enumerate().map(|(joint, object)| pose.get(joint).copied().unwrap_or(object.matrix)).collect();
        let uv_mats: Vec<_> = model.materials.iter().map(|material| material.texture_mat).collect();
        let built = Primitives::build(model, PolyType::Tris, DynamicState { objects: &objects, uv_mats: &uv_mats });
        let materials = model
            .materials
            .iter()
            .map(|material| {
                let changed = images.iter().find(|(name, ..)| *name == material.name);
                let (texture_name, palette_name) =
                    changed.map_or((material.texture_name, material.palette_name), |(_, texture, palette)| (Some(*texture), Some(*palette)));
                let texture = texture_name.and_then(|name| file.textures.iter().find(|texture| texture.name == name));
                let palette = palette_name.and_then(|name| file.palettes.iter().find(|palette| palette.name == name));
                let texture = texture.and_then(|texture| {
                    let (width, height) = texture.params.dim();
                    let pixels = apicula::nds::decode_texture(texture, palette).ok()?.0;
                    Some(RgbaImage { width: width as usize, height: height as usize, pixels })
                });
                ModelMaterial {
                    name: material.name.print_safe().to_string(),
                    texture,
                    repeat: [material.params.repeat_s(), material.params.repeat_t()],
                    mirror: [material.params.mirror_s(), material.params.mirror_t()],
                    alpha: material.alpha,
                    slide: [0.0; 2],
                }
            })
            .collect();
        let mut triangles = Vec::new();
        for call in &built.draw_calls {
            let indices = built.indices.get(call.index_range.clone()).unwrap_or_default();
            for corners in indices.chunks_exact(3) {
                let mut vertices = [ModelVertex::default(); 3];
                for (vertex, &index) in vertices.iter_mut().zip(corners) {
                    let Some(from) = built.vertices.get(usize::from(index)) else { continue };
                    // apicula's texture coordinates count up from the bottom.
                    *vertex = ModelVertex { position: from.position, uv: [from.texcoord[0], 1.0 - from.texcoord[1]], color: from.color };
                }
                triangles.push(ModelTriangle { material: usize::from(call.mat_id), vertices });
            }
        }
        Ok(ModelMesh { materials, triangles })
    })
}

/// Where animation `index` of an NSBCA file has every triangle corner of the model on each of its frames, in the
/// order of [`ModelMesh::triangles`].
pub fn parse_nsbmd_poses(data: &[u8], animation: &[u8], index: usize) -> Result<Vec<Vec<[f32; 3]>>> {
    use apicula::primitives::{DynamicState, PolyType, Primitives};
    let what = "the animation cannot be read";
    let poses: Vec<Vec<_>> = read(what, animation, |file| {
        let animation = file.animations.get(index).ok_or_else(|| bad(what, "the file has no such animation"))?;
        Ok((0..animation.num_frames).map(|frame| animation.objects_curves.iter().map(|curves| curves.sample_at(frame)).collect()).collect())
    })?;
    let what = "the model cannot be read";
    read(what, data, |file| {
        let model = file.models.first().ok_or_else(|| bad(what, "the file holds no model"))?;
        let uv_mats: Vec<_> = model.materials.iter().map(|material| material.texture_mat).collect();
        let frame = |pose: &Vec<apicula::cgmath::Matrix4<f64>>| {
            let objects: Vec<_> = model.objects.iter().enumerate().map(|(joint, object)| pose.get(joint).copied().unwrap_or(object.matrix)).collect();
            let built = Primitives::build(model, PolyType::Tris, DynamicState { objects: &objects, uv_mats: &uv_mats });
            let corner = |index: &u16| built.vertices.get(usize::from(*index)).map(|vertex| vertex.position).unwrap_or_default();
            let calls = built.draw_calls.iter().map(|call| built.indices.get(call.index_range.clone()).unwrap_or_default());
            calls.flat_map(|indices| indices.chunks_exact(3).flatten().map(corner)).collect()
        };
        Ok(poses.iter().map(frame).collect())
    })
}

/// A texture animation: for each material it changes, by name, what it shows on each frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextureAnimation<T> {
    pub frames: usize,
    pub tracks: Vec<(String, Vec<T>)>,
}

/// Pattern animation `index` of an NSBTP file, with the model its textures are in: each material's picture on each
/// frame, as a place in the list of pictures that comes with it.
pub fn parse_nsbtp_pictures(data: &[u8], pattern: &[u8], index: usize) -> Result<(TextureAnimation<usize>, Vec<RgbaImage>)> {
    let what = "the pattern animation cannot be read";
    let (frames, tracks) = read(what, pattern, |file| {
        let pattern = file.patterns.get(index).ok_or_else(|| bad(what, "the file has no such animation"))?;
        let name = |names: &[Name], index: u8| names.get(usize::from(index)).copied();
        let track = |track: &apicula::nitro::pattern::PatternTrack| {
            let keys = track
                .keyframes
                .iter()
                .filter_map(|key| Some((key.frame, name(&pattern.texture_names, key.texture_idx)?, name(&pattern.palette_names, key.palette_idx)?)));
            (track.name.print_safe().to_string(), keys.collect::<Vec<_>>())
        };
        Ok((pattern.num_frames, pattern.material_tracks.iter().map(track).collect::<Vec<_>>()))
    })?;
    let what = "the model cannot be read";
    read(what, data, |file| {
        let mut named: Vec<(Name, Name)> = Vec::new();
        let mut pictures = Vec::new();
        let mut animation = TextureAnimation { frames: usize::from(frames), tracks: Vec::new() };
        // A track for a material of another model names textures this one lacks, and is left out: the first
        // world's ground comes with tracks for its sign and its map points.
        let known = |keys: &[(u16, Name, Name)]| keys.iter().all(|key| file.textures.iter().any(|texture| texture.name == key.1));
        for (material, keys) in tracks.iter().filter(|(_, keys)| known(keys)) {
            let mut shown = Vec::new();
            for frame in 0..frames {
                // A material shows the image of the last key at or before the frame.
                let Some(&(_, texture, palette)) = keys.iter().rfind(|key| key.0 <= frame).or(keys.first()) else { break };
                let at = named.iter().position(|pair| *pair == (texture, palette)).unwrap_or(named.len());
                if let (true, Some(texture_of)) = (at == named.len(), file.textures.iter().find(|candidate| candidate.name == texture)) {
                    let palette_of = file.palettes.iter().find(|candidate| candidate.name == palette);
                    let (width, height) = texture_of.params.dim();
                    let pixels = apicula::nds::decode_texture(texture_of, palette_of).map_err(|error| bad(what, error))?.0;
                    named.push((texture, palette));
                    pictures.push(RgbaImage { width: width as usize, height: height as usize, pixels });
                }
                shown.push(at);
            }
            animation.tracks.push((material.clone(), shown));
        }
        Ok((animation, pictures))
    })
}

/// Texture animation `index` of an NSBTA file: how far each material's texture is slid on each frame, as
/// [`ModelMaterial::slide`] has it. Read here, not by apicula, which knows only a part of these files. What the
/// animation turns a texture by is left out: no map of the game's turns one.
pub fn parse_nsbta_slides(data: &[u8], index: usize) -> Result<TextureAnimation<[f32; 2]>> {
    let what = "the texture animation cannot be read";
    let short = || bad(what, "the file is cut short");
    let word = |at: usize| {
        data.get(at..).and_then(|rest| rest.get(..4)).and_then(|bytes| Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)).ok_or_else(short)
    };
    let half = |at: usize| {
        data.get(at..).and_then(|rest| rest.get(..2)).and_then(|bytes| Some(u16::from_le_bytes(bytes.try_into().ok()?))).ok_or_else(short)
    };
    // A list of named records: a count, a table this has no use for, each record, then each name.
    let list = |at: usize| -> Result<Vec<(String, usize)>> {
        let count = usize::from(half(at)? >> 8);
        let sizes = at + 12 + count * 4;
        let (size, records) = (usize::from(half(sizes)?), sizes + 4);
        let name = |record: usize| {
            let name = data.get(records + size * count + record * 16..).and_then(|rest| rest.get(..16)).ok_or_else(short)?;
            Ok((String::from_utf8_lossy(name).trim_end_matches('\0').to_owned(), records + size * record))
        };
        (0..count).map(name).collect()
    };
    let block = word(16)?;
    if data.get(block..).and_then(|rest| rest.get(..4)) != Some(b"SRT0") {
        return Err(bad(what, "the file holds no texture animation"));
    }
    let (_, record) = list(block + 8)?.into_iter().nth(index).ok_or_else(|| bad(what, "the file has no such animation"))?;
    let animation = block + word(record)?;
    let frames = usize::from(half(animation + 4)?);
    let mut tracks = Vec::new();
    for (material, record) in list(animation + 8)? {
        // Five values a frame: the scale along s and t, the turn, and the slide along s and t. Each is one number
        // for every frame, or a list of them, of 16 bits or 32, with twelve bits of fraction.
        let value = |which: usize| -> Result<Vec<f32>> {
            let (kind, held) = (word(record + which * 8)?, word(record + which * 8 + 4)?);
            if kind & 0xC000_0000 != 0 {
                return Err(bad(what, "it keeps only every other frame, which is not understood here"));
            }
            let fixed = |raw: i32| raw as f32 / 4096.0;
            if kind & 0x2000_0000 != 0 {
                return Ok(vec![fixed(held as u32 as i32); frames]);
            }
            let at = |frame: usize| match kind & 0x1000_0000 != 0 {
                true => half(animation + held + frame * 2).map(|raw| fixed(i32::from(raw as i16))),
                false => word(animation + held + frame * 4).map(|raw| fixed(raw as u32 as i32)),
            };
            (0..frames).map(at).collect()
        };
        let (scale_s, scale_t, slide_s, slide_t) = (value(0)?, value(1)?, value(3)?, value(4)?);
        // The slide is counted in the texture before it is scaled, and moves the picture the way it counts.
        let slides = (0..frames).filter_map(|frame| Some([-scale_s.get(frame)? * slide_s.get(frame)?, scale_t.get(frame)? * slide_t.get(frame)?]));
        tracks.push((material, slides.collect()));
    }
    Ok(TextureAnimation { frames, tracks })
}

/// For each animation of an NSBCA file, where it carries its first object, frame by frame.
pub fn parse_nsbca_paths(data: &[u8]) -> Result<Vec<Vec<[f32; 3]>>> {
    read("the animation cannot be read", data, |file| {
        Ok(file
            .animations
            .iter()
            .map(|animation| {
                let Some(curves) = animation.objects_curves.first() else { return Vec::new() };
                (0..animation.num_frames).map(|frame| curves.trans.each_ref().map(|curve| curve.sample_at(0.0, frame) as f32)).collect()
            })
            .collect())
    })
}
