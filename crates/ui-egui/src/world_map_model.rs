//! The world map's own model, drawn under the editor's nodes: looked at from the south and above, without perspective,
//! so that a point of the ground under the pointer is found by plain arithmetic. Drawn here, pixel by pixel with a
//! depth buffer, into a picture the canvas shows: a thousand triangles is little work, and it is the same picture on
//! every renderer and on the web.

use bigstar_formats::{ModelMaterial, ModelMesh, ModelVertex};
use egui::{Color32, Vec2, vec2};

/// How the view looks at the world: tipped down from level by an angle, 90° being straight down and less than none
/// from below, and turned around the upright by another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tilt {
    sin: f32,
    cos: f32,
    turn_sin: f32,
    turn_cos: f32,
}

impl Tilt {
    /// A view tipped by `degrees` that faces the way the game's does (tests).
    #[cfg(test)]
    pub fn degrees(degrees: f32) -> Self {
        Self::turned(degrees, 0.0)
    }

    pub fn turned(degrees: f32, turn: f32) -> Self {
        let ((sin, cos), (turn_sin, turn_cos)) = (degrees.to_radians().sin_cos(), turn.to_radians().sin_cos());
        Self { sin, cos, turn_sin, turn_cos }
    }

    /// A point's x and z once the world is turned.
    fn across(self, x: f32, z: f32) -> (f32, f32) {
        (x * self.turn_cos - z * self.turn_sin, x * self.turn_sin + z * self.turn_cos)
    }

    /// Where a point of the world is on the picture's plane: x across, and down it both z and, tipped, the drop in y.
    pub fn plane(self, [x, y, z]: [f32; 3]) -> Vec2 {
        let (x, z) = self.across(x, z);
        vec2(x, z * self.sin - y * self.cos)
    }

    /// How near the viewer a point is.
    pub(crate) fn depth(self, [x, y, z]: [f32; 3]) -> f32 {
        y * self.sin + self.across(x, z).1 * self.cos
    }

    /// Whether the ground is seen from its edge, or nearly: no place on it can be told from where it is seen.
    pub fn edge_on(self) -> bool {
        self.sin.abs() < 0.1
    }

    /// The x and z of the point at height `y` that is seen at `plane`. Not for a view that is [`Self::edge_on`].
    pub fn ground(self, plane: Vec2, y: f32) -> Vec2 {
        let (x, z) = (plane.x, (plane.y + y * self.cos) / self.sin);
        vec2(x * self.turn_cos + z * self.turn_sin, z * self.turn_cos - x * self.turn_sin)
    }
}

/// How a model is turned where it stands: the rows give where its x, y and z axes point.
pub type Turn = [[f32; 3]; 3];
pub const UPRIGHT: Turn = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Facing right instead of the viewer.
pub fn quarter_turn() -> Turn {
    [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]]
}

/// Leaning away from the viewer by `degrees`.
pub fn tipped_back(degrees: f32) -> Turn {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [[1.0, 0.0, 0.0], [0.0, cos, -sin], [0.0, sin, cos]]
}

/// A model, how it is turned, and where in the world it stands.
pub type Part<'a> = (&'a ModelMesh, Turn, [f32; 3]);

/// A texture coordinate, in texels, as the texel it lands on.
fn wrap(coordinate: f32, size: usize, repeat: bool, mirror: bool) -> usize {
    let (at, size) = (coordinate.floor() as i64, size.max(1) as i64);
    let wrapped = match (repeat, mirror) {
        (false, _) => at.clamp(0, size - 1),
        (true, false) => at.rem_euclid(size),
        (true, true) => {
            let at = at.rem_euclid(size * 2);
            if at >= size { size * 2 - 1 - at } else { at }
        }
    };
    wrapped as usize
}

/// A material's colour at `uv`, straight alpha, each part 0 to 1.
fn sample(material: &ModelMaterial, uv: [f32; 2]) -> [f32; 4] {
    let Some(texture) = &material.texture else { return [1.0, 1.0, 1.0, material.alpha] };
    let x = wrap(uv[0] * texture.width as f32, texture.width, material.repeat[0], material.mirror[0]);
    let y = wrap(uv[1] * texture.height as f32, texture.height, material.repeat[1], material.mirror[1]);
    let at = (y * texture.width + x) * 4;
    let Some(&[r, g, b, a]) = texture.pixels.get(at..at + 4).and_then(|texel| <&[u8; 4]>::try_from(texel).ok()) else { return [0.0; 4] };
    [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, f32::from(a) / 255.0 * material.alpha]
}

/// Models, each standing at a place in the world, as a picture of `size` pixels: the plane point `origin` at its top
/// left, `scale` pixels to a unit. Where nothing is drawn the picture is clear.
pub fn render(parts: &[Part<'_>], tilt: Tilt, origin: Vec2, scale: f32, size: [usize; 2]) -> egui::ColorImage {
    let [width, height] = size;
    // Premultiplied colour, and the depth of what is solid there.
    let mut pixels = vec![[0.0f32; 4]; width * height];
    let mut depths = vec![f32::NEG_INFINITY; width * height];
    // What is solid first, so that what is see-through is laid over all of it.
    for see_through in [false, true] {
        for (mesh, triangle, turn, stands) in
            parts.iter().flat_map(|(mesh, turn, stands)| mesh.triangles.iter().map(move |triangle| (mesh, triangle, turn, stands)))
        {
            let Some(material) = mesh.materials.get(triangle.material) else { continue };
            let corner = |vertex: &ModelVertex| {
                let [x, y, z] = vertex.position;
                let [right, up, near] = turn;
                let at = [0, 1, 2].map(|axis: usize| {
                    let part = |row: &[f32; 3]| row.get(axis).copied().unwrap_or(0.0);
                    x * part(right) + y * part(up) + z * part(near) + part(stands)
                });
                ((tilt.plane(at) - origin) * scale, tilt.depth(at))
            };
            let [(a, depth_a), (b, depth_b), (c, depth_c)] = triangle.vertices.each_ref().map(corner);
            let area = (b - a).x * (c - a).y - (b - a).y * (c - a).x;
            if area.abs() < 1e-6 {
                continue;
            }
            let low = a.min(b).min(c).floor().max(Vec2::ZERO);
            let high = a.max(b).max(c).ceil().min(vec2(width as f32, height as f32));
            let (left, right) = (low.x as usize, high.x as usize);
            for y in low.y as usize..high.y as usize {
                let row = y * width;
                let (Some(colors), Some(depths)) = (pixels.get_mut(row + left..row + right), depths.get_mut(row + left..row + right)) else {
                    continue;
                };
                for (x, (color, depth)) in colors.iter_mut().zip(depths).enumerate() {
                    // How much of each corner the pixel's middle is.
                    let point = vec2((left + x) as f32 + 0.5, y as f32 + 0.5);
                    let weigh = |from: Vec2, to: Vec2| ((to - from).x * (point - from).y - (to - from).y * (point - from).x) / area;
                    let weights = [weigh(b, c), weigh(c, a), weigh(a, b)];
                    if weights.iter().any(|&weight| weight < 0.0) {
                        continue;
                    }
                    let mix = |values: [f32; 3]| values.iter().zip(weights).map(|(value, weight)| value * weight).sum::<f32>();
                    let nearness = mix([depth_a, depth_b, depth_c]);
                    if nearness < *depth {
                        continue;
                    }
                    let of = |pick: fn(&ModelVertex) -> f32| mix(triangle.vertices.each_ref().map(pick));
                    let [r, g, b, alpha] = sample(material, [of(|vertex| vertex.uv[0]), of(|vertex| vertex.uv[1])]);
                    let solid = alpha > 0.98;
                    if alpha <= 0.0 || solid == see_through {
                        continue;
                    }
                    let lit = [r * of(|vertex| vertex.color[0]), g * of(|vertex| vertex.color[1]), b * of(|vertex| vertex.color[2]), 1.0];
                    *color = [0, 1, 2, 3].map(|part: usize| {
                        let (new, old) = (lit.get(part).copied().unwrap_or(0.0), color.get(part).copied().unwrap_or(0.0));
                        new * alpha + old * (1.0 - alpha)
                    });
                    if solid {
                        *depth = nearness;
                    }
                }
            }
        }
    }
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    egui::ColorImage::new(size, pixels.into_iter().map(|[r, g, b, a]| Color32::from_rgba_premultiplied(byte(r), byte(g), byte(b), byte(a))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bigstar_formats::{ModelTriangle, RgbaImage};

    fn triangle(material: usize, corners: [[f32; 3]; 3]) -> ModelTriangle {
        let vertex = |position: [f32; 3]| ModelVertex { position, uv: [position[0] / 8.0, position[2] / 8.0], color: [1.0; 3] };
        ModelTriangle { material, vertices: corners.map(vertex) }
    }

    #[test]
    fn the_nearer_of_two_triangles_shows_and_a_texture_repeats() {
        // A red and blue texture two texels wide, repeating, on the ground; a plain green triangle above its left half.
        let texture = RgbaImage { width: 2, height: 1, pixels: vec![255, 0, 0, 255, 0, 0, 255, 255] };
        let ground = ModelMaterial { texture: Some(texture), repeat: [true; 2], alpha: 1.0, ..ModelMaterial::default() };
        let plain = ModelMaterial { alpha: 1.0, ..ModelMaterial::default() };
        let mesh = ModelMesh {
            materials: vec![ground, plain],
            triangles: vec![
                triangle(1, [[0.0, 1.0, 0.0], [4.0, 1.0, 0.0], [0.0, 1.0, 8.0]]),
                triangle(0, [[0.0, 0.0, 0.0], [16.0, 0.0, 0.0], [0.0, 0.0, 16.0]]),
            ],
        };
        for vertex in mesh.triangles.iter().flat_map(|triangle| triangle.vertices).filter(|vertex| vertex.position[1] > 0.0) {
            assert_eq!(vertex.color, [1.0; 3]);
        }
        let image = render(&[(&mesh, UPRIGHT, [0.0; 3])], Tilt::degrees(90.0), Vec2::ZERO, 1.0, [16, 16]);
        // Moved four units right, the plain triangle is where the ground showed blue.
        let moved = ModelMesh { materials: mesh.materials.clone(), triangles: mesh.triangles[..1].to_vec() };
        assert_eq!(
            render(&[(&mesh, UPRIGHT, [0.0; 3]), (&moved, UPRIGHT, [4.0, 0.0, 0.0])], Tilt::degrees(90.0), Vec2::ZERO, 1.0, [16, 16]).pixels[16 + 5],
            Color32::WHITE
        );
        let at = |x: usize, y: usize| image.pixels[y * 16 + x];
        assert_eq!(at(1, 1), Color32::WHITE, "the plain triangle is above the ground");
        // Each texel is four units wide: red, blue, red.
        assert_eq!(at(1, 10), Color32::RED);
        assert_eq!(at(5, 1), Color32::BLUE);
        assert_eq!(at(9, 1), Color32::RED);
        assert_eq!(at(15, 15), Color32::TRANSPARENT, "nothing is drawn past the ground");

        // Tipped, a point of the ground is found again from where it is seen.
        let tilt = Tilt::degrees(50.0);
        let seen = tilt.plane([3.0, 6.0, -20.0]);
        assert!((tilt.ground(seen, 6.0) - vec2(3.0, -20.0)).length() < 1e-4);
        // And so at any angle the view can be turned and tipped to, from above or below.
        for (tipped, turn) in [(55.0, 90.0), (55.0, 180.0), (20.0, -135.0), (90.0, 30.0), (-40.0, 275.0), (-90.0, 0.0), (6.0, 61.0)] {
            let tilt = Tilt::turned(tipped, turn);
            let seen = tilt.plane([3.0, 6.0, -20.0]);
            assert!((tilt.ground(seen, 6.0) - vec2(3.0, -20.0)).length() < 1e-2, "{tipped} {turn}");
            assert!(!tilt.edge_on());
        }
        assert!(Tilt::turned(0.0, 45.0).edge_on() && Tilt::turned(-3.0, 0.0).edge_on());
        // Turned a quarter, what was to the right is the nearer; turned half, right and left change places.
        assert!(Tilt::turned(55.0, 90.0).depth([1.0, 0.0, 0.0]) > 0.5);
        assert!((Tilt::turned(55.0, 180.0).plane([1.0, 0.0, 0.0]).x + 1.0).abs() < 1e-5);
    }
}
