//! What a ray meets (ADR-886): a triangle, both of its faces, and a hair's strand as a run of
//! tapered segments.

use super::vector::Vector;

/// Where a ray meets a triangle: its parameter and the second and third corners' barycentric
/// weights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriangleHit {
    pub distance: f32,
    pub second: f32,
    pub third: f32,
}

/// The ray `origin + t·direction` against the triangle `corners`, either face, for `t` in
/// `(near, far)` (Möller and Trumbore, "Fast, Minimum Storage Ray/Triangle Intersection", 1997).
#[inline]
pub fn intersect_triangle(
    origin: Vector,
    direction: Vector,
    corners: &[Vector; 3],
    near: f32,
    far: f32,
) -> Option<TriangleHit> {
    let first_edge = corners[1] - corners[0];
    let second_edge = corners[2] - corners[0];
    let across = direction.cross(second_edge);
    let determinant = first_edge.dot(across);
    if determinant.abs() < 1e-20 {
        return None;
    }
    let inverse = 1.0 / determinant;
    let from_corner = origin - corners[0];
    let second = from_corner.dot(across) * inverse;
    if !(0.0..=1.0).contains(&second) {
        return None;
    }
    let up = from_corner.cross(first_edge);
    let third = direction.dot(up) * inverse;
    if third < 0.0 || second + third > 1.0 {
        return None;
    }
    let distance = second_edge.dot(up) * inverse;
    (distance > near && distance < far).then_some(TriangleHit {
        distance,
        second,
        third,
    })
}

/// One segment of a strand: a cylinder tapering from `radii[0]` at `points[0]` to `radii[1]` at
/// `points[1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub points: [Vector; 2],
    pub radii: [f32; 2],
}

/// Where a ray meets a strand's segment: its parameter, the share of the way along the segment,
/// and `h`, where across the strand's width it struck, −1 … 1 (the fibre BSDF's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentHit {
    pub distance: f32,
    pub along: f32,
    pub across: f32,
}

/// The ray against `segment` seen as a ribbon facing the ray (pbrt's flat curve, which hair
/// renderers intersect fibres as: a fibre a few microns wide is never seen from its end): in the
/// plane square to the ray, the nearest point of the segment's axis to the ray, struck where it
/// lies within the radius there. `direction` must be unit length. For `t` in `(near, far)`.
#[inline]
pub fn intersect_segment(
    origin: Vector,
    direction: Vector,
    segment: &Segment,
    near: f32,
    far: f32,
) -> Option<SegmentHit> {
    let start = segment.points[0] - origin;
    let end = segment.points[1] - origin;
    // each end's distance along the ray, and what lies square to it
    let start_along = start.dot(direction);
    let end_along = end.dot(direction);
    let start_across = start - direction * start_along;
    let end_across = end - direction * end_along;
    let span = end_across - start_across;
    let span_squared = span.length_squared();
    let share = if span_squared > 1e-30 {
        (-start_across.dot(span) / span_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let closest = start_across + span * share;
    let radius = segment.radii[0] + (segment.radii[1] - segment.radii[0]) * share;
    let off_squared = closest.length_squared();
    if off_squared >= radius * radius {
        return None;
    }
    // (the hit is on the ribbon's face, `radius` in front of the axis at its middle, as a
    // cylinder's near side is)
    let distance = start_along + (end_along - start_along) * share
        - (radius * radius - off_squared).max(0.0).sqrt();
    if distance <= near || distance >= far {
        return None;
    }
    // where across the width, along the fibre frame's +y ([`fibre_frame`]): the ray passes the
    // axis at −`closest` from it
    let frame = fibre_frame(segment.points[1] - segment.points[0], direction);
    let across = ((-closest).dot(frame[1]) / radius.max(1e-30)).clamp(-1.0, 1.0);
    Some(SegmentHit {
        distance,
        along: share,
        across,
    })
}

/// The frame a fibre BSDF is written in for a ray along unit `direction` striking a strand that
/// runs along `axis`: +x along the strand, +z toward where the ray came from (square to the
/// strand), +y their cross product, across the strand's width.
pub fn fibre_frame(axis: Vector, direction: Vector) -> [Vector; 3] {
    let along = axis.normalized();
    let back = -(direction - along * along.dot(direction));
    let toward = if back.length_squared() > 1e-20 {
        back.normalized()
    } else {
        super::vector::Frame::about(along).tangent
    };
    [along, toward.cross(along), toward]
}
