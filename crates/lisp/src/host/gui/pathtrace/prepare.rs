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
    DEFAULT_SCATTER, DepthOfField, Material, Mesh, Scene, Surface, TextureRef, WorldVertex,
    pose_in_world, srgb_to_linear,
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

/// A `:distant` draw (ADR-856) as the tracer sees it (ADR-943): its triangles, the run of
/// [`Prepared::triangles`] from `first`, posed by its model's turn and scale alone (its
/// translation unused, as the GPU's vertex stage places it about the eye), and a hierarchy of its
/// own over them. It has no place in the world: no ray but a camera's that leaves the world meets
/// it, and that one by its direction alone.
#[derive(Debug)]
pub struct DistantLayer {
    pub first: u32,
    pub hierarchy: Bvh,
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
    /// The strand's direction at each end, as posed (the strand mesh's normal there): it is
    /// shaded by their blend along it, as the GPU's fragment interpolates them, not by its chord.
    pub directions: [Vector; 2],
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
    /// Its thin lens, with `:depth-of-field` (ADR-902): none, a pinhole.
    pub lens: Option<Lens>,
}

/// A thin lens over the camera (`:depth-of-field`, ADR-902): a ray through a pixel leaves a point
/// of the aperture, drawn round its centre (the camera's eye) across its axis, toward where the
/// pinhole's ray through that pixel meets the plane of focus. What lies on that plane is sharp;
/// the rest blurs to the aperture's shape, as `mesh::DepthOfField::blur_radius` says.
#[derive(Clone, Debug)]
pub struct Lens {
    eye: Vector,
    axis: Vector,
    right: Vector,
    up: Vector,
    /// The aperture's radius (metres) and its blades (0: round).
    radius: f32,
    blades: u32,
    /// The plane of focus's distance along the axis.
    focus: f32,
}

impl Lens {
    /// `scene`'s lens, focused at `focus` metres along the axis (its `Focus::Auto` is read by the
    /// caller); none for a camera without a centre (an orthographic one).
    fn new(scene: &Scene, inverse: &[f64; 16], focus: f32) -> Option<Lens> {
        let lens = scene.depth_of_field?;
        let view_proj = &scene.view_proj;
        // (the eye is the point the view-projection sends to w 0: the inverse's third column)
        let centre_w = inverse[11];
        if centre_w.abs() < 1e-12 {
            return None;
        }
        let eye = Vector::new(
            (inverse[8] / centre_w) as f32,
            (inverse[9] / centre_w) as f32,
            (inverse[10] / centre_w) as f32,
        );
        let row = |index: usize| {
            Vector::new(view_proj[index], view_proj[4 + index], view_proj[8 + index])
        };
        let axis = row(3).normalized();
        let right = (row(0) - axis * row(0).dot(axis)).normalized();
        let up = axis.cross(right).normalized();
        let up = if up.dot(row(1)) < 0.0 { up * -1.0 } else { up };
        Some(Lens {
            eye,
            axis,
            right,
            up,
            radius: lens.aperture_diameter(view_proj) * 0.5,
            blades: lens.blades,
            focus: focus.max(1e-3),
        })
    }

    /// A point of the unit aperture for the numbers `[0, 1)²`, evenly over its area: the disc, or
    /// the polygon of its blades inscribed in it, a corner along the picture's x.
    fn aperture_point(&self, numbers: [f32; 2]) -> (f32, f32) {
        let [first, second] = numbers;
        if self.blades < 3 {
            let (sine, cosine) = (2.0 * std::f32::consts::PI * second).sin_cos();
            let reach = first.sqrt();
            return (reach * cosine, reach * sine);
        }
        // (one of its triangles from the centre, then a point evenly within it)
        let count = self.blades as f32;
        let sector = (second * count).floor().min(count - 1.0);
        let across = second * count - sector;
        let corner = |index: f32| {
            let (sine, cosine) = (2.0 * std::f32::consts::PI * index / count).sin_cos();
            (cosine, sine)
        };
        let (from, to) = (corner(sector), corner(sector + 1.0));
        let reach = first.sqrt();
        (
            reach * (from.0 * (1.0 - across) + to.0 * across),
            reach * (from.1 * (1.0 - across) + to.1 * across),
        )
    }

    /// The pinhole ray `(origin, direction)` turned to leave the aperture at the point `numbers`
    /// give and pass where it meets the plane of focus, from the same distance along the axis.
    fn through(&self, origin: Vector, direction: Vector, numbers: [f32; 2]) -> (Vector, Vector) {
        let along = direction.dot(self.axis);
        if along <= 1e-6 {
            return (origin, direction);
        }
        let start = (origin - self.eye).dot(self.axis);
        let focused = origin + direction * ((self.focus - start) / along);
        let (across, upward) = self.aperture_point(numbers);
        let leaves = self.eye + (self.right * across + self.up * upward) * self.radius;
        let way = (focused - leaves).normalized();
        let way_along = way.dot(self.axis).max(1e-6);
        (leaves + way * (start / way_along), way)
    }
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

    /// [`Camera::ray`] through its lens (ADR-902), the aperture's point drawn from `numbers`;
    /// the pinhole's ray without one, which then draws no numbers.
    pub fn lens_ray(
        &self,
        column: f32,
        row: f32,
        numbers: impl FnOnce() -> [f32; 2],
    ) -> Option<(Vector, Vector)> {
        let (origin, direction) = self.ray(column, row)?;
        Some(match &self.lens {
            Some(lens) => lens.through(origin, direction, numbers()),
            None => (origin, direction),
        })
    }
}

/// A scene ready to trace.
pub struct Prepared<'t> {
    pub camera: Camera,
    pub vertices: Vec<WorldVertex>,
    pub triangles: Vec<Triangle>,
    pub triangle_corners: Vec<[Vector; 3]>,
    /// Over the world's triangles alone, the first of [`Prepared::triangles`]; the `:distant`
    /// draws' follow them, each in a [`DistantLayer`].
    pub triangle_hierarchy: Bvh,
    /// The `:distant` draws, in the order they are drawn (the last lies over the rest, ADR-939).
    pub distant: Vec<DistantLayer>,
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
    /// The curve it is shown by (`:tone`, ADR-917).
    pub tone: crate::host::gui::mesh::Tone,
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
            lens: None,
        };
        // (the world's draws first, then the `:distant` ones, each kept in the order drawn: the
        // world's hierarchy is built over the triangles before the first distant one)
        let (distant_posed, world_posed): (Vec<_>, Vec<_>) =
            pose_in_world(scene, meshes).into_iter().partition(|item| {
                let material = &scene.draws[item.draw_index].material;
                material.distant && !is_strands(material)
            });
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let mut segments = Vec::new();
        let mut segment_info = Vec::new();
        let mut draws = Vec::new();
        let mut world_triangles = None;
        let mut distant_runs = Vec::new();
        for mut item in world_posed.into_iter().chain(distant_posed) {
            let draw = &scene.draws[item.draw_index];
            let material = &draw.material;
            let draw_slot = draws.len() as u32;
            let base = vertices.len() as u32;
            if material.distant && !is_strands(material) {
                world_triangles.get_or_insert(triangles.len());
                // (placed about the eye by its turn and scale: its translation taken back off)
                let moved = [draw.model[12], draw.model[13], draw.model[14]];
                for vertex in &mut item.vertices {
                    for axis in 0..3 {
                        vertex.world[axis] -= moved[axis];
                    }
                }
                let first = triangles.len() as u32;
                let count = item.mesh.indices.len() / 3;
                distant_runs.push((first, count));
            }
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
        let world_triangles = world_triangles.unwrap_or(triangles.len());
        let distant = distant_runs
            .into_iter()
            .map(|(first, count): (u32, usize)| DistantLayer {
                first,
                hierarchy: Bvh::build(&triangle_bounds[first as usize..first as usize + count]),
            })
            .collect();
        let mut prepared = Prepared {
            camera,
            triangle_hierarchy: Bvh::build(&triangle_bounds[..world_triangles]),
            distant,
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
            // (its camera's exposure as well, ADR-904)
            exposure: if scene.light_exposure().is_finite() {
                scene.light_exposure().max(0.0)
            } else {
                1.0
            },
            tone: scene.tone,
        };
        // the thin lens (ADR-902), focused where its `:focus` says or, `:auto`, on what the middle
        // of the picture shows (nothing there: as far as can be)
        if let Some(lens) = scene.depth_of_field {
            let focus = lens.focus_distance(&scene.view_proj).unwrap_or_else(|| {
                let camera = &prepared.camera;
                camera
                    .ray(camera.width as f32 * 0.5, camera.height as f32 * 0.5)
                    .and_then(|(origin, direction)| {
                        let hit = prepared.intersect(origin, direction, f32::INFINITY, None)?;
                        Some(DepthOfField::axial_distance(
                            &scene.view_proj,
                            (origin + direction * hit.distance).to_array(),
                        ))
                    })
                    .unwrap_or(1e9)
            });
            prepared.camera.lens = Lens::new(scene, &prepared.camera.inverse, focus);
        }
        Some(prepared)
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

/// The turn, in radians, each piece of a curved strand's segment stands for in the trace: 5°, so
/// the pieces lie within a hair's width of the curve (a 2 cm segment turning 40° strays 0.04 mm).
const STRAND_CURVE_TURN: f32 = 0.087;
/// The most pieces the trace cuts a curved strand's segment into.
const STRAND_CURVE_PIECES: u32 = 8;

/// ADR-931 in the trace: a strand mesh whose points lie in a row, two vertices a point and every
/// triangle between point `p` and `p + 1` (b3d's strands), traced along the curve the GPU draws
/// through them, not straight from point to point. Each segment is the cubic between its two points
/// with the uniform Catmull-Rom tangents (`strand_curve_tangent` in the GPU's shader: half the chord
/// from the point before to the one after; at a strand's end its neighbour's reflected across the
/// chord between them, the chord itself on a strand of two points), cut into
/// pieces by how far it turns, each piece shaded along the curve's own direction at its ends. False,
/// and nothing added, for any other strand mesh.
pub(super) fn strand_curve_segments(
    vertices: &[WorldVertex],
    indices: &[u32],
    material: &Material,
    draw: u32,
    segments: &mut Vec<Segment>,
    info: &mut Vec<SegmentInfo>,
) -> bool {
    let points = vertices.len() / 2;
    let (triangles, rest) = indices.as_chunks::<3>();
    if points < 2 || vertices.len() != points * 2 || triangles.is_empty() || !rest.is_empty() {
        return false;
    }
    let mut begins = vec![false; points];
    for triangle in triangles {
        let first = triangle
            .iter()
            .map(|index| *index as usize / 2)
            .min()
            .unwrap_or(0);
        let last = triangle
            .iter()
            .map(|index| *index as usize / 2)
            .max()
            .unwrap_or(0);
        if last != first + 1 || last >= points {
            return false;
        }
        begins[first] = true;
    }
    let [root_width, tip_width] = material.strand_width;
    let radius_at =
        |place: f32| 0.5 * (tip_width + (root_width - tip_width) * place.clamp(0.0, 1.0)).max(0.0);
    let at = |point: usize| Vector::from_array(vertices[point * 2].world);
    let before = |point: usize| point > 0 && begins[point - 1];
    let after = |point: usize| begins[point];
    // (a point inside its strand: half the chord from the point before it to the one after)
    let inner = |point: usize| (at(point + 1) - at(point - 1)) * 0.5;
    // (a strand's end: its neighbour's tangent reflected across the chord between them, so the tip
    // keeps its last bend's curvature, exact on a circle and on a line; with no further point, the
    // chord itself)
    let reflected = |neighbour_tangent: Vector, chord: Vector| {
        let across = chord * (1.0 / chord.length().max(1e-20));
        across * (2.0 * neighbour_tangent.dot(across)) - neighbour_tangent
    };
    let tangent = |point: usize| match (before(point), after(point)) {
        (true, true) => inner(point),
        (true, false) if before(point - 1) => {
            reflected(inner(point - 1), at(point) - at(point - 1))
        }
        (true, false) => at(point) - at(point - 1),
        (false, true) if after(point + 1) => reflected(inner(point + 1), at(point + 1) - at(point)),
        (false, true) => at(point + 1) - at(point),
        (false, false) => Vector::ZERO,
    };
    for first in (0..points - 1).filter(|point| begins[*point]) {
        let (start, end) = (at(first), at(first + 1));
        let chord = end - start;
        if chord.length_squared() <= 0.0 {
            continue;
        }
        let (start_tangent, end_tangent) = (tangent(first), tangent(first + 1));
        let curve = |t: f32| {
            let (t2, t3) = (t * t, t * t * t);
            start * (2.0 * t3 - 3.0 * t2 + 1.0)
                + start_tangent * (t3 - 2.0 * t2 + t)
                + end * (3.0 * t2 - 2.0 * t3)
                + end_tangent * (t3 - t2)
        };
        let slope = |t: f32| {
            let t2 = t * t;
            let direction = (start - end) * (6.0 * t2 - 6.0 * t)
                + start_tangent * (3.0 * t2 - 4.0 * t + 1.0)
                + end_tangent * (3.0 * t2 - 2.0 * t);
            if direction.length_squared() > 1e-12 {
                direction
            } else {
                chord
            }
        };
        // (how far it turns along the segment: between the curve's directions at its two ends)
        let turn = {
            let [from, to] = [slope(0.0), slope(1.0)];
            (from.dot(to) / (from.length() * to.length()).max(1e-20))
                .clamp(-1.0, 1.0)
                .acos()
        };
        let pieces = ((turn / STRAND_CURVE_TURN).ceil() as u32).clamp(1, STRAND_CURVE_PIECES);
        let (start_vertex, end_vertex) = (&vertices[first * 2], &vertices[(first + 1) * 2]);
        let place = |t: f32| start_vertex.uv[1] + (end_vertex.uv[1] - start_vertex.uv[1]) * t;
        for piece in 0..pieces {
            let shares = [
                piece as f32 / pieces as f32,
                (piece + 1) as f32 / pieces as f32,
            ];
            let ends = shares.map(curve);
            if (ends[1] - ends[0]).length_squared() <= 0.0 {
                continue;
            }
            segments.push(Segment {
                points: ends,
                radii: shares.map(|share| radius_at(place(share))),
            });
            info.push(SegmentInfo {
                draw,
                root_share: shares.map(place),
                strand: start_vertex.curvature.rem_euclid(1.0),
                directions: shares.map(slope),
            });
        }
    }
    true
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
    if strand_curve_segments(vertices, &mesh.indices, material, draw, segments, info) {
        return;
    }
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
                directions: [
                    Vector::from_array(start_vertex.normal),
                    Vector::from_array(end_vertex.normal),
                ],
            });
        }
    }
}
