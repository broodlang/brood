// Cords solved against the posed skin (ADR-955): b3d's `cord_solved` and `bone_worlds` in f32, one
// invocation a cord. Its words (`cords::cord_words`): the count of cords, then each cord's offset,
// then each cord's block:
//   [0] its palette's first matrix  [1] its palette's first matrix of last frame, or none (all ones)
//   [2] points  [3] passes
//   [4] tries  [5] pull  [6] step  [7] radius (f32 bits)
//   [8..28) its two ends, each [sewn, v0, v1, v2, w0, w1, w2, ox, oy, oz] (vertices: indices in the
//   posed buffer; the offset added, world space)
//   then each joint's matrix index (points - 1), each joint's inverse bind (16 floats), each joint's
//   rest rotation (4 floats), each point's rest (3 floats), each point's skin (4 matrix indices,
//   4 weights), each point's near vertices ([count, MAX_NEAR indices in the posed buffer]).

const MAX_POINTS: u32 = 64u;
const MAX_NEAR: u32 = 32u;
const POSED_STRIDE: u32 = 5u;

@group(0) @binding(0) var<storage, read> posed: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> palette: array<mat4x4<f32>>;
@group(0) @binding(2) var<storage, read> words: array<u32>;
// each cord's bones as last solved, MAX_POINTS a cord (by its place among the cords)
@group(0) @binding(3) var<storage, read_write> kept: array<mat4x4<f32>>;

fn word_float(at: u32) -> f32 {
    return bitcast<f32>(words[at]);
}

fn posed_place(vertex: u32) -> vec3<f32> {
    return posed[vertex * POSED_STRIDE].xyz;
}

fn posed_normal(vertex: u32) -> vec3<f32> {
    return posed[vertex * POSED_STRIDE + 1u].xyz;
}

fn safe_normalize(direction: vec3<f32>) -> vec3<f32> {
    let size = length(direction);
    if size < 1.0e-12 {
        return vec3<f32>(0.0);
    }
    return direction / size;
}

// `out-of-skin`: `point` out of the posed skin at `near_at`'s vertices: the nearest vertex's
// half-space, `radius` off it along its normal, again while it is in, until the tries run out
fn out_of_skin(start: vec3<f32>, near_at: u32, tries: u32, radius: f32) -> vec3<f32> {
    var point = start;
    let count = words[near_at];
    if count == 0u {
        return point;
    }
    for (var attempt = 0u; attempt < tries; attempt++) {
        var nearest = words[near_at + 1u];
        var best = distance(point, posed_place(nearest));
        for (var slot = 1u; slot < count; slot++) {
            let vertex = words[near_at + 1u + slot];
            let gap = distance(point, posed_place(vertex));
            if gap < best {
                best = gap;
                nearest = vertex;
            }
        }
        let normal = posed_normal(nearest);
        let depth = radius - dot(point - posed_place(nearest), normal);
        if depth <= 1.0e-7 {
            return point;
        }
        point = point + normal * depth;
    }
    return point;
}

// the same, out of two points' vertices together (a span's middle: its two points' near lists)
fn out_of_skin_two(start: vec3<f32>, first_at: u32, second_at: u32, tries: u32, radius: f32) -> vec3<f32> {
    var point = start;
    let first_count = words[first_at];
    let second_count = words[second_at];
    let count = first_count + second_count;
    if count == 0u {
        return point;
    }
    for (var attempt = 0u; attempt < tries; attempt++) {
        var nearest = 0u;
        var best = 3.0e38;
        for (var slot = 0u; slot < count; slot++) {
            var vertex: u32;
            if slot < first_count {
                vertex = words[first_at + 1u + slot];
            } else {
                vertex = words[second_at + 1u + slot - first_count];
            }
            let gap = distance(point, posed_place(vertex));
            if gap < best {
                best = gap;
                nearest = vertex;
            }
        }
        let normal = posed_normal(nearest);
        let depth = radius - dot(point - posed_place(nearest), normal);
        if depth <= 1.0e-7 {
            return point;
        }
        point = point + normal * depth;
    }
    return point;
}

fn axis_angle(axis: vec3<f32>, angle: f32) -> vec4<f32> {
    let unit = safe_normalize(axis);
    let sine = sin(0.5 * angle);
    return vec4<f32>(unit * sine, cos(0.5 * angle));
}

// `quat-between`: the shortest rotation turning the unit direction `start` onto `finish`
fn quat_between(start: vec3<f32>, finish: vec3<f32>) -> vec4<f32> {
    let axis = cross(start, finish);
    let sine = length(axis);
    let cosine = dot(start, finish);
    if sine > 1.0e-9 {
        return axis_angle(axis / sine, atan2(sine, cosine));
    }
    if cosine > 0.0 {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let side = cross(start, vec3<f32>(1.0, 0.0, 0.0));
    var turn_axis = vec3<f32>(0.0, 0.0, 1.0);
    if length(side) > 1.0e-6 {
        turn_axis = normalize(side);
    }
    return axis_angle(turn_axis, 3.14159265358979);
}

fn quat_multiply(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(
        a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
        a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
        a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
    );
}

// `from-trs`: translation, rotation (x y z w) and scale as a column-major matrix
fn from_trs(translation: vec3<f32>, rotation: vec4<f32>, stretch: vec3<f32>) -> mat4x4<f32> {
    let x = rotation.x;
    let y = rotation.y;
    let z = rotation.z;
    let w = rotation.w;
    return mat4x4<f32>(
        vec4<f32>(stretch.x * (1.0 - 2.0 * (y * y + z * z)), stretch.x * (2.0 * (x * y + z * w)), stretch.x * (2.0 * (x * z - y * w)), 0.0),
        vec4<f32>(stretch.y * (2.0 * (x * y - z * w)), stretch.y * (1.0 - 2.0 * (x * x + z * z)), stretch.y * (2.0 * (y * z + x * w)), 0.0),
        vec4<f32>(stretch.z * (2.0 * (x * z + y * w)), stretch.z * (2.0 * (y * z - x * w)), stretch.z * (1.0 - 2.0 * (x * x + y * y)), 0.0),
        vec4<f32>(translation, 1.0),
    );
}

fn read_matrix(at: u32) -> mat4x4<f32> {
    return mat4x4<f32>(
        vec4<f32>(word_float(at), word_float(at + 1u), word_float(at + 2u), word_float(at + 3u)),
        vec4<f32>(word_float(at + 4u), word_float(at + 5u), word_float(at + 6u), word_float(at + 7u)),
        vec4<f32>(word_float(at + 8u), word_float(at + 9u), word_float(at + 10u), word_float(at + 11u)),
        vec4<f32>(word_float(at + 12u), word_float(at + 13u), word_float(at + 14u), word_float(at + 15u)),
    );
}

fn read_three(at: u32) -> vec3<f32> {
    return vec3<f32>(word_float(at), word_float(at + 1u), word_float(at + 2u));
}

@compute @workgroup_size(1)
fn cs_cord_solve(@builtin(workgroup_id) group: vec3<u32>) {
    let cord = group.x;
    if cord >= words[0] {
        return;
    }
    let base = words[1u + cord];
    let palette_start = words[base];
    let points = min(words[base + 2u], MAX_POINTS);
    let passes = words[base + 3u];
    let tries = words[base + 4u];
    let pull = word_float(base + 5u);
    let step_limit = word_float(base + 6u);
    let radius = word_float(base + 7u);
    let bones = points - 1u;
    let joints_at = base + 28u;
    let inverse_at = joints_at + bones;
    let rotations_at = inverse_at + bones * 16u;
    let rest_at = rotations_at + bones * 4u;
    let skins_at = rest_at + points * 3u;
    let near_at = skins_at + points * 8u;
    let near_stride = 1u + MAX_NEAR;
    let last = points - 1u;
    // (its bones of last frame put back over last frame's palette, for the motion vectors)
    let previous_start = words[base + 1u];
    if previous_start != 0xffffffffu {
        for (var k = 0u; k < bones; k++) {
            palette[previous_start + words[joints_at + k]] = kept[cord * MAX_POINTS + k];
        }
    }

    // where each point starts: its rest carried by its skin through the carrier palette
    var begun: array<vec3<f32>, 64>;
    for (var k = 0u; k < points; k++) {
        let rest = vec4<f32>(read_three(rest_at + k * 3u), 1.0);
        var sum = vec3<f32>(0.0);
        for (var slot = 0u; slot < 4u; slot++) {
            let weight = word_float(skins_at + k * 8u + 4u + slot);
            if weight != 0.0 {
                sum += (palette[words[skins_at + k * 8u + slot]] * rest).xyz * weight;
            }
        }
        begun[k] = sum;
    }
    // (its ends where they are sewn, as drawn)
    for (var side_index = 0u; side_index < 2u; side_index++) {
        let at = base + 8u + side_index * 10u;
        if words[at] != 0u {
            let place = posed_place(words[at + 1u]) * word_float(at + 4u)
                + posed_place(words[at + 2u]) * word_float(at + 5u)
                + posed_place(words[at + 3u]) * word_float(at + 6u)
                + read_three(at + 7u);
            if side_index == 0u {
                begun[0] = place;
            } else {
                begun[last] = place;
            }
        }
    }
    var solved = begun;
    for (var pass_index = 0u; pass_index < passes; pass_index++) {
        solved[0] = begun[0];
        solved[last] = begun[last];
        for (var k = 1u; k < last; k++) {
            let point = solved[k];
            let toward = (solved[k - 1u] + solved[k + 1u]) * 0.5 - point;
            let gap = length(toward);
            if gap < 1.0e-9 {
                continue;
            }
            let moved = min(pull * gap, step_limit);
            solved[k] = point + toward * (moved / gap);
        }
        for (var k = 0u; k < points; k++) {
            solved[k] = out_of_skin(solved[k], near_at + k * near_stride, tries, radius);
        }
        // (and each span's middle but the two at its ends, both its points moved by what clears it)
        if last >= 2u {
            for (var k = 1u; k < last - 1u; k++) {
                let middle = (solved[k] + solved[k + 1u]) * 0.5;
                let moved = out_of_skin_two(middle, near_at + k * near_stride, near_at + (k + 1u) * near_stride, tries, radius) - middle;
                solved[k] += moved;
                solved[k + 1u] += moved;
            }
        }
    }
    // each bone's world, turned from its rest direction to its segment's and stretched along +Y,
    // times its inverse bind, into the palette
    for (var k = 0u; k < bones; k++) {
        let now = solved[k + 1u] - solved[k];
        let was = read_three(rest_at + (k + 1u) * 3u) - read_three(rest_at + k * 3u);
        var heading = safe_normalize(was);
        if length(now) > 1.0e-9 {
            heading = normalize(now);
        }
        let rest_rotation = vec4<f32>(
            word_float(rotations_at + k * 4u),
            word_float(rotations_at + k * 4u + 1u),
            word_float(rotations_at + k * 4u + 2u),
            word_float(rotations_at + k * 4u + 3u),
        );
        let turn = quat_between(safe_normalize(was), heading);
        let world = from_trs(
            solved[k],
            quat_multiply(turn, rest_rotation),
            vec3<f32>(1.0, length(now) / max(length(was), 1.0e-9), 1.0),
        );
        let bone = world * read_matrix(inverse_at + k * 16u);
        palette[palette_start + words[joints_at + k]] = bone;
        kept[cord * MAX_POINTS + k] = bone;
    }
}
