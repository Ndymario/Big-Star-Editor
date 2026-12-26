//! A world map as files Blender opens, so that what Blender is good at (moving a line's points through space) is done
//! there: the models the game draws as one glTF file to look at, and the nodes and the paths' points as a list that a
//! script of ours, run in Blender, turns into things to move. The same list comes back from a second script.

use bigstar_formats::{ModelMesh, RgbaImage};
use serde_json::{Value, json};

use crate::i18n::tr;
use crate::world_map_model::Turn;

/// The scripts Blender runs: one builds the file to edit, one reads it back.
pub const BUILD_SCRIPT: &str = include_str!("../blender/build.py");
pub const READ_SCRIPT: &str = include_str!("../blender/read.py");
/// The version of the list the scripts exchange.
pub const SCENE_VERSION: u32 = 1;

/// The nodes and paths of a world for Blender: where each node is, and for each animation of the world's `move` file
/// the place of every frame.
pub fn scene(world: usize, nodes: &[[i32; 3]], moves: &[Vec<[f32; 3]>]) -> String {
    json!({ "format": "bigstar-world-map", "version": SCENE_VERSION, "world": world + 1, "nodes": nodes, "moves": moves }).to_string()
}

/// For each walk of a `move` file, the place at every frame.
pub type Walks = Vec<Vec<[f32; 3]>>;

/// What `read.py` wrote of a file edited in Blender, checked before any of it is used: it has to be this format and
/// version, for `world`, with exactly its `nodes` nodes and `moves` walks under the names `build.py` gave them, each
/// a place the game can hold. Returns the nodes in whole map units and each walk's places.
pub fn read_scene(text: &str, world: usize, nodes: usize, moves: usize) -> Result<(Vec<[i32; 3]>, Walks), String> {
    let wrong = || tr!("world_map.blender.wrong_file").to_owned();
    let scene: Value = serde_json::from_str(text).map_err(|_| wrong())?;
    if scene.get("format").and_then(Value::as_str) != Some("bigstar-world-map")
        || scene.get("version").and_then(Value::as_u64) != Some(SCENE_VERSION.into())
    {
        return Err(wrong());
    }
    let found = scene.get("world").and_then(Value::as_u64).ok_or_else(wrong)?;
    if found != world as u64 + 1 {
        return Err(tr!("world_map.blender.wrong_world", found = found, world = world + 1));
    }
    // A place: three numbers within what 20.12 fixed point reaches.
    let place = |value: &Value| -> Option<[f32; 3]> {
        let [x, y, z] = value.as_array()?.as_slice() else { return None };
        let axis = |value: &Value| value.as_f64().filter(|value| value.abs() < 500_000.0).map(|value| value as f32);
        Some([axis(x)?, axis(y)?, axis(z)?])
    };
    let named = |list: &str, prefix: &str, count: usize| -> Result<Vec<&Value>, String> {
        let list = scene.get(list).and_then(Value::as_object).ok_or_else(wrong)?;
        let missing = |index: usize| tr!("world_map.blender.missing", name = format!("{prefix}_{index:02}"));
        let found = (0..count).map(|index| list.get(&format!("{prefix}_{index:02}")).ok_or_else(|| missing(index))).collect::<Result<Vec<_>, _>>()?;
        if list.len() == count { Ok(found) } else { Err(tr!("world_map.blender.extra", prefix = prefix, count = count)) }
    };
    let bad = |prefix: &str, index: usize| tr!("world_map.blender.bad_place", name = format!("{prefix}_{index:02}"));
    let nodes = named("nodes", "node", nodes)?
        .iter()
        .enumerate()
        .map(|(index, node)| place(node).map(|at| at.map(|axis| axis.round() as i32)).ok_or_else(|| bad("node", index)))
        .collect::<Result<_, _>>()?;
    let moves = named("moves", "move", moves)?
        .iter()
        .enumerate()
        .map(|(index, points)| {
            let points = points.as_array().filter(|points| (2..=bigstar_formats::NSBCA_MAX_FRAMES).contains(&points.len()));
            points.and_then(|points| points.iter().map(place).collect::<Option<Vec<_>>>()).ok_or_else(|| bad("move", index))
        })
        .collect::<Result<_, _>>()?;
    Ok((nodes, moves))
}

fn set(value: &mut Value, key: &str, to: Value) {
    if let Some(fields) = value.as_object_mut() {
        fields.insert(key.to_owned(), to);
    }
}

/// A glTF file's one buffer, and the views and accessors into it.
#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Buffer {
    fn view(&mut self, bytes: &[u8]) -> usize {
        self.views.push(json!({ "buffer": 0, "byteOffset": self.bytes.len(), "byteLength": bytes.len() }));
        self.bytes.extend_from_slice(bytes);
        // Every view starts on a multiple of four, as floats must.
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self.views.len() - 1
    }

    /// Floats, `width` to a value; positions say how far they reach, as glTF asks.
    fn floats(&mut self, values: &[f32], width: usize, bounds: bool) -> usize {
        let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
        let view = self.view(&bytes);
        let kind = if width == 2 { "VEC2" } else { "VEC3" };
        let mut accessor = json!({ "bufferView": view, "componentType": 5126, "count": values.len() / width, "type": kind });
        if bounds {
            let reach = |pick: fn(f32, f32) -> f32, from: f32| -> Vec<f32> {
                (0..width).map(|axis| values.iter().skip(axis).step_by(width).copied().fold(from, pick)).collect()
            };
            set(&mut accessor, "min", json!(reach(f32::min, f32::INFINITY)));
            set(&mut accessor, "max", json!(reach(f32::max, f32::NEG_INFINITY)));
        }
        self.accessors.push(accessor);
        self.accessors.len() - 1
    }
}

fn png(image: &RgbaImage) -> Option<Vec<u8>> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    let (width, height) = (u32::try_from(image.width).ok()?, u32::try_from(image.height).ok()?);
    image::write_buffer_with_format(&mut bytes, &image.pixels, width, height, image::ExtendedColorType::Rgba8, image::ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

/// Models as one binary glTF file: each of `models` (a name and its triangles) once, and an object for every place
/// one stands (which model, how it is turned, where). Vertex colours and textures are kept; nothing is lit.
pub fn glb(models: &[(&str, &ModelMesh)], placed: &[(usize, Turn, [f32; 3])]) -> Vec<u8> {
    let mut buffer = Buffer::default();
    let (mut meshes, mut materials, mut textures, mut images, mut samplers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (name, mesh) in models {
        let mut primitives = Vec::new();
        for (index, material) in mesh.materials.iter().enumerate() {
            let corners: Vec<_> =
                mesh.triangles.iter().filter(|triangle| triangle.material == index).flat_map(|triangle| triangle.vertices).collect();
            if corners.is_empty() {
                continue;
            }
            let positions: Vec<f32> = corners.iter().flat_map(|corner| corner.position).collect();
            let coordinates: Vec<f32> = corners.iter().flat_map(|corner| corner.uv).collect();
            // The game multiplies a texture by a vertex colour as the screen shows them. glTF's vertex colours are
            // linear light and multiply the texture there, so they are written decoded, to come to the same.
            let linear = |shown: f32| if shown <= 0.04045 { shown / 12.92 } else { ((shown + 0.055) / 1.055).powf(2.4) };
            let colors: Vec<f32> = corners.iter().flat_map(|corner| corner.color).map(linear).collect();
            let attributes = json!({
                "POSITION": buffer.floats(&positions, 3, true),
                "TEXCOORD_0": buffer.floats(&coordinates, 2, false),
                "COLOR_0": buffer.floats(&colors, 3, false),
            });
            let mut surface = json!({ "baseColorFactor": [1.0, 1.0, 1.0, material.alpha], "metallicFactor": 0.0, "roughnessFactor": 1.0 });
            if let Some(image) = material.texture.as_ref().and_then(png) {
                let wrap = |repeat: bool, mirror: bool| match (repeat, mirror) {
                    (false, _) => 33071,
                    (true, false) => 10497,
                    (true, true) => 33648,
                };
                let [repeat_s, repeat_t] = material.repeat;
                let [mirror_s, mirror_t] = material.mirror;
                samplers.push(json!({ "magFilter": 9728, "minFilter": 9728, "wrapS": wrap(repeat_s, mirror_s), "wrapT": wrap(repeat_t, mirror_t) }));
                images.push(json!({ "bufferView": buffer.view(&image), "mimeType": "image/png", "name": material.name }));
                textures.push(json!({ "sampler": samplers.len() - 1, "source": images.len() - 1 }));
                set(&mut surface, "baseColorTexture", json!({ "index": textures.len() - 1 }));
            }
            // A texture's clear texels are cut out; a see-through material is blended.
            let alpha = if material.alpha < 0.98 { json!({ "alphaMode": "BLEND" }) } else { json!({ "alphaMode": "MASK", "alphaCutoff": 0.5 }) };
            let mut made = json!({
                "name": format!("{name} {}", material.name),
                "pbrMetallicRoughness": surface,
                "doubleSided": true,
                "extensions": { "KHR_materials_unlit": {} },
            });
            if let (Some(made), Some(alpha)) = (made.as_object_mut(), alpha.as_object()) {
                made.extend(alpha.clone());
            }
            materials.push(made);
            primitives.push(json!({ "attributes": attributes, "material": materials.len() - 1, "mode": 4 }));
        }
        meshes.push(json!({ "name": name, "primitives": primitives }));
    }
    let nodes: Vec<Value> = placed
        .iter()
        .filter_map(|(model, [right, up, near], [x, y, z])| {
            let (name, _) = models.get(*model)?;
            let [a, b, c] = right;
            let [d, e, f] = up;
            let [g, h, i] = near;
            Some(json!({ "name": name, "mesh": model, "matrix": [a, b, c, 0.0, d, e, f, 0.0, g, h, i, 0.0, x, y, z, 1.0] }))
        })
        .collect();
    let mut document = json!({
        "asset": { "version": "2.0", "generator": "Big Star Editor" },
        "extensionsUsed": ["KHR_materials_unlit"],
        "scene": 0,
        "scenes": [{ "nodes": (0..nodes.len()).collect::<Vec<_>>() }],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "buffers": [{ "byteLength": buffer.bytes.len() }],
        "bufferViews": buffer.views,
        "accessors": buffer.accessors,
    });
    // glTF allows no empty lists.
    if !images.is_empty() {
        set(&mut document, "textures", json!(textures));
        set(&mut document, "images", json!(images));
        set(&mut document, "samplers", json!(samplers));
    }
    let mut text = document.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let length = 12 + 8 + text.len() + 8 + buffer.bytes.len();
    let mut file = Vec::with_capacity(length);
    let word = |value: usize| (value as u32).to_le_bytes();
    file.extend_from_slice(b"glTF");
    file.extend(word(2));
    file.extend(word(length));
    file.extend(word(text.len()));
    file.extend_from_slice(b"JSON");
    file.extend(text);
    file.extend(word(buffer.bytes.len()));
    file.extend_from_slice(b"BIN\0");
    file.extend(buffer.bytes);
    file
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_map_model::UPRIGHT;
    use bigstar_formats::{ModelMaterial, ModelTriangle, ModelVertex};

    #[test]
    fn only_the_file_made_for_this_world_is_taken_back() {
        let made = |world: u32, nodes: Value, moves: Value| {
            json!({ "format": "bigstar-world-map", "version": 1, "world": world, "nodes": nodes, "moves": moves }).to_string()
        };
        let nodes = json!({ "node_00": [1.4, 0.0, -2.6], "node_01": [8, 0, 0] });
        let moves = json!({ "move_00": [[0, 6, 0], [8.5, 6, 0]] });
        let read = read_scene(&made(3, nodes.clone(), moves.clone()), 2, 2, 1).unwrap();
        assert_eq!(read, (vec![[1, 0, -3], [8, 0, 0]], vec![vec![[0.0, 6.0, 0.0], [8.5, 6.0, 0.0]]]));

        let refused = |text: String| read_scene(&text, 2, 2, 1).unwrap_err();
        assert!(refused(made(4, nodes.clone(), moves.clone())).contains("World 4"));
        assert!(refused(made(3, json!({ "node_00": [0, 0, 0] }), moves.clone())).contains("node_01"));
        assert!(refused(made(3, json!({ "node_00": [0, 0, 0], "node_01": [0, 0, 0], "node_02": [0, 0, 0] }), moves.clone())).contains("2"));
        assert!(refused(made(3, nodes.clone(), json!({ "move_00": [[0, 6, 0]] }))).contains("move_00"));
        assert!(refused(made(3, nodes.clone(), json!({ "move_00": [[0, 6, 0], [1e30, 0, 0]] }))).contains("move_00"));
        assert!(refused(made(3, nodes.clone(), json!({ "move_00": [[0, 6, 0], [0, "6", 0]] }))).contains("move_00"));
        assert!(!refused("{}".to_owned()).is_empty() && !refused("not json".to_owned()).is_empty());
        assert!(!refused(made(3, nodes, moves).replace("\"version\":1", "\"version\":2")).is_empty());
    }

    #[test]
    fn a_model_is_written_as_a_gltf_file_that_adds_up() {
        let texture = RgbaImage { width: 2, height: 1, pixels: vec![255, 0, 0, 255, 0, 0, 255, 255] };
        let material =
            ModelMaterial { name: "grass".to_owned(), texture: Some(texture), repeat: [true, false], alpha: 1.0, ..ModelMaterial::default() };
        let corner = |x: f32, z: f32| ModelVertex { position: [x, 0.0, z], uv: [x, z], color: [1.0; 3] };
        let triangle = ModelTriangle { material: 0, vertices: [corner(0.0, 0.0), corner(4.0, 0.0), corner(0.0, -2.0)] };
        let mesh = ModelMesh { materials: vec![material], triangles: vec![triangle] };
        let file = glb(&[("map/w1.nsbmd", &mesh)], &[(0, UPRIGHT, [0.0; 3]), (0, UPRIGHT, [8.0, 0.0, 1.0])]);

        let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((&file[..4], word(4), word(8)), (&b"glTF"[..], 2, file.len()));
        let text = word(12);
        let document: Value = serde_json::from_slice(&file[20..20 + text]).unwrap();
        let binary = &file[20 + text + 8..];
        assert_eq!((word(20 + text), document["buffers"][0]["byteLength"].as_u64()), (binary.len(), Some(binary.len() as u64)));
        // One mesh, stood in two places, with its corners and how far they reach.
        assert_eq!((document["meshes"].as_array().unwrap().len(), document["nodes"].as_array().unwrap().len()), (1, 2));
        assert_eq!(document["nodes"][1]["matrix"].as_array().unwrap()[12..15], [json!(8.0), json!(0.0), json!(1.0)]);
        let positions = &document["accessors"][0];
        assert_eq!((positions["count"].as_u64(), &positions["min"], &positions["max"]), (Some(3), &json!([0.0, 0.0, -2.0]), &json!([4.0, 0.0, 0.0])));
        assert_eq!((&document["samplers"][0]["wrapS"], &document["samplers"][0]["wrapT"]), (&json!(10497), &json!(33071)));
        // The texture is a PNG inside the file.
        let view = &document["bufferViews"][document["images"][0]["bufferView"].as_u64().unwrap() as usize];
        let start = view["byteOffset"].as_u64().unwrap() as usize;
        assert_eq!(&binary[start..start + 4], b"\x89PNG");
        for view in document["bufferViews"].as_array().unwrap() {
            assert_eq!(view["byteOffset"].as_u64().unwrap() % 4, 0);
        }
    }
}
