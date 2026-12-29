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
