//! A scene made ready to trace (ADR-886): posed as the painter poses it, flattened into arrays a
//! ray can be traced through (the triangles and their vertices, the strands' segments, a
//! hierarchy over each), the camera inverted, the lights and the environment read. Plain data
//! once built: what a GPU or wavefront tracer would upload as it is.

use super::bvh::{Bounds, Bvh};
use super::geometry::{Segment, SegmentHit, TriangleHit, intersect_segment, intersect_triangle};
use super::lights::{Environment, SceneEmitter, SceneLight};
use super::subsurface::Profile;
use super::vector::{Vector, inverse, project};
use crate::host::gui::mesh::{
    DEFAULT_SCATTER, Material, Mesh, Scene, Surface, TextureRef, WorldVertex, pose_in_world,
    srgb_to_linear,
};
use std::collections::HashSet;
use std::sync::Arc;

/// One triangle: its corners' indices into [`Prepared::vertices`] and its draw's index into
/// [`Prepared::draws`].
#[derive(Clone, Copy, Debug)]
pub struct Triangle {
    pub corners: [u32; 3],
    pub draw: u32,
}

/// What a strand's segment carries besides its shape.
#[derive(Clone, Copy, Debug)]
pub struct SegmentInfo {
    /// Its draw's index into [`Prepared::draws`].
    pub draw: u32,
    /// Its ends' place along the strand, 1 at the root … 0 at the tip (the strand mesh's v).
    pub root_share: [f32; 2],
    /// Its strand's own value (`_STRAND`, ADR-813), 0 … 1.
    pub strand: f32,
}

/// A draw's material and the textures it reads, resolved.
pub struct DrawShading<'t> {
    pub material: Material,
    pub base: Option<TextureRef<'t>>,
    /// Its normal map, only where its mesh has tangents to lay it by.
    pub normal: Option<TextureRef<'t>>,
    /// A `:fibres` surface's melanin map (ADR-880).
    pub melanin: Option<TextureRef<'t>>,
    /// A `:skin` surface's diffusion profile, unless its `:scatter` is 0 (plain Lambert).
    pub profile: Option<Profile>,
    /// The scene's draw index, for diagnostics.
    pub scene_draw: usize,
}

/// A primitive a ray can be told to skip: the one it just left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive {
    Triangle(u32),
    Segment(u32),
}

/// What a ray met.
#[derive(Clone, Copy, Debug)]
pub enum HitKind {
    Triangle(u32, TriangleHit),
    Segment(u32, SegmentHit),
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub distance: f32,
    pub kind: HitKind,
}

impl Hit {
    pub fn primitive(&self) -> Primitive {
        match self.kind {
            HitKind::Triangle(index, _) => Primitive::Triangle(index),
            HitKind::Segment(index, _) => Primitive::Segment(index),
        }
    }
}

/// The camera: the scene's view-projection inverted.
#[derive(Clone, Debug)]
pub struct Camera {
    inverse: [f64; 16],
    pub width: u32,
    pub height: u32,
}

impl Camera {
    /// The ray through the point `(column, row)` of the picture (pixels, from its top left):
    /// from the near plane toward the far, as the painters' clip space runs (depth 0 … 1, y up).
    pub fn ray(&self, column: f32, row: f32) -> Option<(Vector, Vector)> {
        let across = f64::from(column) / f64::from(self.width) * 2.0 - 1.0;
        let up = 1.0 - f64::from(row) / f64::from(self.height) * 2.0;
        let near = project(&self.inverse, [across, up, 0.0])?;
        let far = project(&self.inverse, [across, up, 1.0])?;
        let direction = far - near;
        (direction.length_squared() > 0.0 && near.is_finite())
            .then(|| (near, direction.normalized()))
    }
}

/// A scene ready to trace.
pub struct Prepared<'t> {
    pub camera: Camera,
    pub vertices: Vec<WorldVertex>,
    pub triangles: Vec<Triangle>,
    pub triangle_corners: Vec<[Vector; 3]>,
    pub triangle_hierarchy: Bvh,
    pub segments: Vec<Segment>,
    pub segment_info: Vec<SegmentInfo>,
    pub segment_hierarchy: Bvh,
    pub draws: Vec<DrawShading<'t>>,
    pub lights: Vec<SceneLight>,
    pub emitters: Vec<SceneEmitter>,
    pub environment: Environment,
    /// What a pixel no surface covers shows, as linear display light (straight) and its alpha: the
    /// scene's `:background`, composited after toning.
    pub background: [f32; 4],
    pub exposure: f32,
}

/// Whether a draw is a strand mesh intersected as curves.
fn is_strands(material: &Material) -> bool {
    material.surface == Surface::Strands
}

impl<'t> Prepared<'t> {
    /// `scene` posed and flattened; `meshes` and `textures` look its handles up (a draw naming
    /// a mesh that is not there draws nothing, a texture that is not there is not read). None
    /// when the camera's matrix cannot be inverted.
    pub fn new(
        scene: &Scene,
        meshes: &dyn Fn(u32) -> Option<Arc<Mesh>>,
        textures: &dyn Fn(u32) -> Option<TextureRef<'t>>,
    ) -> Option<Prepared<'t>> {
        let (width, height) = scene.pixel_size();
        let camera = Camera {
            inverse: inverse(&scene.view_proj)?,
            width,
            height,
        };
        let posed = pose_in_world(scene, meshes);
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let mut segments = Vec::new();
        let mut segment_info = Vec::new();
        let mut draws = Vec::new();
        for item in posed {
            let draw = &scene.draws[item.draw_index];
            let material = &draw.material;
            let draw_slot = draws.len() as u32;
            let base = vertices.len() as u32;
            if is_strands(material) {
                strand_segments(
                    &item.vertices,
                    &item.mesh,
                    material,
                    draw_slot,
                    &mut segments,
                    &mut segment_info,
                );
            } else {
                vertices.extend_from_slice(&item.vertices);
                for corners in item.mesh.indices.as_chunks::<3>().0 {
                    triangles.push(Triangle {
                        corners: corners.map(|corner| base + corner),
                        draw: draw_slot,
                    });
                }
            }
            let has_tangents = item.mesh.tangents.is_some();
            draws.push(DrawShading {
                base: material.base.and_then(textures),
                normal: material.normal.filter(|_| has_tangents).and_then(textures),
                melanin: material
                    .melanin_map
                    .filter(|_| material.fibres)
                    .and_then(textures),
                profile: (material.surface == Surface::Skin)
                    .then(|| material.scatter.unwrap_or(DEFAULT_SCATTER))
                    .filter(|scatter| *scatter > 0.0)
                    .map(Profile::new),
                material: material.clone(),
                scene_draw: item.draw_index,
            });
        }
        let triangle_corners: Vec<[Vector; 3]> = triangles
            .iter()
            .map(|triangle| {
                triangle
                    .corners
                    .map(|corner| Vector::from_array(vertices[corner as usize].world))
            })
            .collect();
        let triangle_bounds: Vec<Bounds> = triangle_corners
            .iter()
            .map(|corners| {
                corners
                    .iter()
                    .fold(Bounds::EMPTY, |bounds, corner| bounds.grow(*corner))
            })
            .collect();
        let segment_bounds: Vec<Bounds> = segments
            .iter()
            .map(|segment: &Segment| {
                Bounds::of_point(segment.points[0])
                    .padded(segment.radii[0])
                    .union(Bounds::of_point(segment.points[1]).padded(segment.radii[1]))
            })
            .collect();
        let opacity = scene.background[3].clamp(0.0, 1.0);
        let shown = |channel: usize| srgb_to_linear(scene.background[channel].clamp(0.0, 1.0));
        Some(Prepared {
            camera,
            triangle_hierarchy: Bvh::build(&triangle_bounds),
            segment_hierarchy: Bvh::build(&segment_bounds),
            vertices,
            triangles,
            triangle_corners,
            segments,
            segment_info,
            draws,
            lights: scene.lights.iter().map(SceneLight::new).collect(),
            emitters: scene.emitters.iter().map(SceneEmitter::new).collect(),
            environment: Environment::of(scene),
            background: [shown(0), shown(1), shown(2), opacity],
            exposure: if scene.exposure.is_finite() {
                scene.exposure.max(0.0)
            } else {
                1.0
            },
        })
    }

    /// The nearest surface along the ray within `(0, far)`, `skip` aside.
    pub fn intersect(
        &self,
        origin: Vector,
        direction: Vector,
        far: f32,
        skip: Option<Primitive>,
    ) -> Option<Hit> {
        let mut best: Option<Hit> = None;
        let mut far = far;
        let mut triangle_hit = None;
        if let Some((distance, index)) =
            self.triangle_hierarchy
                .closest(origin, direction, far, |index, bound| {
                    if skip == Some(Primitive::Triangle(index)) {
                        return None;
                    }
                    let hit = intersect_triangle(
                        origin,
                        direction,
                        &self.triangle_corners[index as usize],
                        0.0,
                        bound,
                    )?;
                    triangle_hit = Some((index, hit));
                    Some(hit.distance)
                })
            && let Some((found, hit)) = triangle_hit.filter(|(found, _)| *found == index)
        {
            best = Some(Hit {
                distance,
                kind: HitKind::Triangle(found, hit),
            });
            far = distance;
        }
        let mut segment_hit = None;
        if let Some((distance, index)) =
            self.segment_hierarchy
                .closest(origin, direction, far, |index, bound| {
                    if skip == Some(Primitive::Segment(index)) {
                        return None;
                    }
                    let hit = intersect_segment(
                        origin,
                        direction,
                        &self.segments[index as usize],
                        0.0,
                        bound,
                    )?;
                    segment_hit = Some((index, hit));
                    Some(hit.distance)
                })
            && let Some((found, hit)) = segment_hit.filter(|(found, _)| *found == index)
        {
            best = Some(Hit {
                distance,
                kind: HitKind::Segment(found, hit),
            });
        }
        best
    }

    /// Every triangle of draw `draw` the segment from `origin` along unit `direction` for
    /// `length` crosses: the probes a skin's scattering casts.
    pub fn crossings(
        &self,
        origin: Vector,
        direction: Vector,
        length: f32,
        draw: u32,
        found: &mut Vec<Hit>,
    ) {
        found.clear();
        self.triangle_hierarchy
            .each(origin, direction, length, |index| {
                if self.triangles[index as usize].draw != draw {
                    return;
                }
                if let Some(hit) = intersect_triangle(
                    origin,
                    direction,
                    &self.triangle_corners[index as usize],
                    0.0,
                    length,
                ) {
                    found.push(Hit {
                        distance: hit.distance,
                        kind: HitKind::Triangle(index, hit),
                    });
                }
            });
    }

    /// The mesh's own normal at a point of triangle `index` (its vertices' normals blended), with
    /// the triangle's face turned to agree with it.
    pub fn surface_normal(&self, index: u32, second: f32, third: f32) -> Vector {
        let triangle = self.triangles[index as usize];
        let weights = [1.0 - second - third, second, third];
        let mut blended = Vector::ZERO;
        for (corner, weight) in triangle.corners.iter().zip(weights) {
            blended += Vector::from_array(self.vertices[*corner as usize].normal) * weight;
        }
        let corners = &self.triangle_corners[index as usize];
        let face = (corners[1] - corners[0])
            .cross(corners[2] - corners[0])
            .normalized();
        if blended.length_squared() < 1e-12 {
            return face;
        }
        let blended = blended.normalized();
        if face.dot(blended) < 0.0 { -face } else { face }
    }

    /// The draw a hit lies on.
    pub fn draw_of(&self, hit: &Hit) -> u32 {
        match hit.kind {
            HitKind::Triangle(index, _) => self.triangles[index as usize].draw,
            HitKind::Segment(index, _) => self.segment_info[index as usize].draw,
        }
    }
}

/// A `:strands` draw's segments: each edge of its ribbons that runs along one side of a strand
/// (its two ends on the same side, at different places along it) is one segment between its
/// ends' strand points, as wide as the material's `strand_width` there (root to tip).
fn strand_segments(
    vertices: &[WorldVertex],
    mesh: &Mesh,
    material: &Material,
    draw: u32,
    segments: &mut Vec<Segment>,
    info: &mut Vec<SegmentInfo>,
) {
    let mut seen = HashSet::new();
    let [root_width, tip_width] = material.strand_width;
    let radius_at = |vertex: &WorldVertex| {
        let place = vertex.uv[1].clamp(0.0, 1.0);
        0.5 * (tip_width + (root_width - tip_width) * place).max(0.0)
    };
    for corners in mesh.indices.as_chunks::<3>().0 {
        for (first, second) in [(0, 1), (1, 2), (2, 0)] {
            let (start, end) = (corners[first], corners[second]);
            let (start_vertex, end_vertex) = (&vertices[start as usize], &vertices[end as usize]);
            // (the side +1 of each ribbon: one segment a pair of points)
            if start_vertex.uv[0] <= 0.0 || end_vertex.uv[0] <= 0.0 {
                continue;
            }
            if (start_vertex.uv[1] - end_vertex.uv[1]).abs() < 1e-7 {
                continue;
            }
            if !seen.insert((start.min(end), start.max(end))) {
                continue;
            }
            let points = [
                Vector::from_array(start_vertex.world),
                Vector::from_array(end_vertex.world),
            ];
            if (points[1] - points[0]).length_squared() <= 0.0 {
                continue;
            }
            segments.push(Segment {
                points,
                radii: [radius_at(start_vertex), radius_at(end_vertex)],
            });
            info.push(SegmentInfo {
                draw,
                root_share: [start_vertex.uv[1], end_vertex.uv[1]],
                strand: start_vertex.curvature.rem_euclid(1.0),
            });
        }
    }
}
