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
    let run = || body(apicula::nitro::container::read_container(apicula::util::cur::Cur::new(data)).map_err(|error| bad(what, error))?);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| Err(bad(what, "the file is damaged")))
}

/// The first model of an NSBMD file in its rest pose, with the textures the file carries.
pub fn parse_nsbmd_mesh(data: &[u8]) -> Result<ModelMesh> {
    mesh(data, None)
}

/// The same model as animation `index` of an NSBCA file holds it, on that animation's first frame or its last.
pub fn parse_nsbmd_mesh_posed(data: &[u8], animation: &[u8], index: usize, at_end: bool) -> Result<ModelMesh> {
    let what = "the animation cannot be read";
    let pose = read(what, animation, |file| {
        let animation = file.animations.get(index).ok_or_else(|| bad(what, "the file has no such animation"))?;
        let frame = if at_end { animation.num_frames.saturating_sub(1) } else { 0 };
        Ok(animation.objects_curves.iter().map(|curves| curves.sample_at(frame)).collect())
    })?;
    mesh(data, Some(pose))
}

fn mesh(data: &[u8], pose: Option<Vec<apicula::cgmath::Matrix4<f64>>>) -> Result<ModelMesh> {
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
                let texture = material.texture_name.and_then(|name| file.textures.iter().find(|texture| texture.name == name));
                let palette = material.palette_name.and_then(|name| file.palettes.iter().find(|palette| palette.name == name));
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
