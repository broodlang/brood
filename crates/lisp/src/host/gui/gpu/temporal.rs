//! ADR-884: a scene's picture resolved over time (`:temporal`; Karis, *High Quality Temporal
//! Supersampling*, SIGGRAPH 2014; Salvi, *An Excursion in Temporal Supersampling*, GDC 2016;
//! Pedersen, *Temporal Reprojection Anti-Aliasing in INSIDE*, GDC 2016). Each frame the scene's
//! picture is moved by part of a pixel (Halton's bases 2 and 3 over `JITTER_PHASES` frames) and
//! its soft shadows' per-pixel noise turned (as an accumulated still's rounds move and turn them,
//! ADR-869), and the colour pass writes, beside its light, each fragment's motion since last
//! frame (`fs_mesh_moving`: last frame's place from last frame's camera, model, palette and
//! morphs, kept here in `DrawnFrame`, the jitter left out of both ends). This pass then mixes the
//! frame's light into what the frames before it showed:
//!
//! - **Where it was.** Each pixel takes the motion of the nearest surface in its 3 × 3 (Karis's
//!   dilation: an edge moves with what is in front), or of the hair it shows where `:fibres`
//!   cover more than half of it (their front pass's motion, weighed as their colour is), and
//!   reads the history there with a five-tap Catmull-Rom filter (Jimenez's), sharp under motion.
//! - **Whether it was there.** A surface's distance last frame (its clip w then) must lie among
//!   the distances the history kept round where it was, within `DEPTH_SLACK` of itself: else the
//!   point was hidden or off the picture, and the history is not used (a disocclusion). Hair is
//!   not tested so: its distance is not in the depth the test reads, and the clip below does it.
//!   But where hair covers most of a pixel the history keeps the hair's distance (its front
//!   pass's, weighed as its motion is), so what it uncovers as it moves is a disocclusion too.
//! - **What it may be.** The history is clamped to the box the frame's own 3 × 3 spans in
//!   YCoCg (its mean ± `CLIP_GAMMA` deviations, within its extremes: Salvi's variance box, widened
//!   to hold the pixel's own colour, each channel clamped by itself), so a colour the
//!   neighbourhood cannot show (a ghost of what moved away, light that changed) is pulled back
//!   to one it can.
//! - **How much.** The clamped history keeps `HISTORY_WEIGHT` (0.9) of the result, the frame's
//!   own light the rest: the pixel's own jittered sample, unfiltered, so a still subject settles
//!   on the picture an accumulated still of the same steps gives (a Gaussian rebuilt from the
//!   3 × 3, σ ≈ 0.47 px, softened her against it). All of this in
//!   Karis's reversible tone (`c / (1 + luminance)`), so one bright sample cannot flicker.
//!
//! The pass runs on linear light before the curve: after the skin's scattering (ADR-870, a
//! spatial blur of this frame's jittered light, which the history then integrates) and the
//! `:fibres` laid over the light (ADR-813), both in the frame's own seen light (`fs_seen_weighted`,
//! its samples averaged by Karis's tone-aware weights, ADR-859's resolve as one sample); before
//! the bloom, the local exposure and the tone (ADR-860), which read what this pass writes into
//! the scene's seen light, so the glow and the eye's adaptation see the settled picture.
//!
//! **Drawn smaller and rebuilt whole** (`:temporal {:scale s}`, ADR-901; Unreal's TSR, AMD's
//! FSR 2). Under a scale below 1 every pass tied to the picture (the colour pass, the camera's
//! depth view and what reads it, the fibres, the skin's scattering, the fog's froxels) runs at s
//! of the picture's width and height, and `fs_upscale` in this pass's place writes the history
//! and the seen light at the picture's own size, so the bloom, the local exposure and the finish
//! pass run there after it. The jitter takes `jitter_phases(s)` Halton points (8 / s²), so every
//! picture pixel has a sample land near it within the cycle. For each picture pixel the 3 × 3 of
//! drawn pixels round where it falls gives this frame's guess at it (each sample weighed by a
//! narrow Gaussian of its distance from the pixel's centre in picture pixels, `GUESS_SHARPNESS`,
//! as Unreal's TAA weighs them, clamped to the 3 × 3's extremes) and how
//! sure that guess is (the main lobe of Lanczos 2 by the same distances in picture pixels, summed:
//! a sample landing on the pixel counts fully, one a pixel away not at all). The history, read at
//! the picture's size by the dilated motion, is clamped to the 3 × 3's box by how sure the frame is
//! (a box of drawn pixels none of which landed near this one does not know what it shows, a lash
//! a picture pixel wide, and moving it does: then the clip is whole), and mixed with the guess by
//! its sureness over the sureness the history has gathered (kept beside its distance, at most
//! `UPSCALE_MOST_WEIGHT`), so a still picture settles on what samples landing on each pixel showed.
//! The motion is the nearest surface's in any sample of the 3 × 3, and the history keeps each
//! pixel's nearest sample's distance, so a surface a quarter shows is tested for having been there
//! though one sample missed it; a disocclusion (its distance then not among the history's) empties
//! what the history gathered. Where no sample of the 3 × 3 holds a surface there is nothing to
//! test, and the history is held within the 3 × 3's extremes whatever the sureness, so what a
//! moving surface left on the background goes (a line over the background lies in some quarter
//! round it, so the extremes keep it). A history the clip pulls far loses part of what it gathered
//! (the reactive term). Textures are read `log2 s` mip levels finer (`SceneU::temporal.w`), so a
//! texture keeps the detail of the picture's size, not the drawn one's.
//!
//! The GPU painter's alone.

use super::finish::light_texture;
use super::scenes::LIGHT_FORMAT;

/// The motion target the colour pass writes beside its light (multisampled as it is): the
/// motion in pixels, the distance last frame, the distance now (0: nothing drawn).
pub(super) const VELOCITY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The history's distances, one a pixel: full floats, compared to a few per cent.
const HISTORY_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// … and drawn smaller (ADR-901), each distance with the sureness the history has gathered.
const HISTORY_GATHERED_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;

/// How many frames the jitter takes to come round: Halton's first eight points in bases 2 and 3,
/// as Unreal's TAA takes them; with `HISTORY_WEIGHT` 0.9 a pixel's result is about ten frames.
pub(super) const JITTER_PHASES: u32 = 8;
/// The history's share of a pixel's result, where it was there to be used.
pub(super) const HISTORY_WEIGHT: f32 = 0.9;
/// How many deviations of its 3 × 3 the box the history is clamped to spans each way.
const CLIP_GAMMA: f32 = 1.0;
/// How far, as a share of itself, a surface's distance last frame may lie from the nearest and
/// farthest the history kept round where it was and still count as having been there.
const DEPTH_SLACK: f32 = 0.03;

/// The most sureness a pixel's history gathers drawn smaller (ADR-901): a sample landing on a
/// picture pixel adds 1 and its neighbours less, so at scale 1 a pixel gathers about 1.15 a frame
/// and keeps about the share `HISTORY_WEIGHT` does; at 0.5 about 0.29 a frame, about 35 frames of
/// them, longer than the 32 the jitter takes to come round.
pub(super) const UPSCALE_MOST_WEIGHT: f32 = 10.0;

/// How sharply this frame's guess at a picture pixel favours the sample nearest it (ADR-901): its
/// samples weighed by `exp(−k d²)`, d in picture pixels.
const GUESS_SHARPNESS: f32 = 2.0;
/// How far from a picture pixel's centre, in its pixels, a sample still counts toward how sure the
/// frame is of it (ADR-901): Lanczos 2's main lobe stretched to this reach.
const LANDING_REACH: f32 = 1.0;

/// The least motion, in pixels, the resolve follows: under it a pixel is taken as still. About
/// two and a half times the rasterizer's subpixel snapping (1/256 px), so its noise never moves a
/// still picture's history; a surface moving this slowly (0.6 px a second at 60 frames) lags its
/// history by under a tenth of a pixel, the history's weight keeping about nine frames of it.
const MOTION_FLOOR: f32 = 0.01;

/// The resolve's uniform: the drawn picture's size and the jitter, then whether the history holds
/// a frame and its weight, then the picture's own size and the drawn pixels a picture pixel spans.
/// … and where each quarter of a drawn pixel's light lies in it (`quarter_places`).
const UNIFORM_BYTES: u64 = 80;

const TEMPORAL_BODY: &str = r#"
// this frame's seen light (`fs_seen_weighted`): its samples, the fibres and the skin's spread
// light in it, one a pixel, premultiplied
@group(0) @binding(0) var current: texture_2d<f32>;
// what this pass wrote last frame, linear and premultiplied, and the distances it kept
@group(0) @binding(1) var history: texture_2d<f32>;
@group(0) @binding(2) var history_depth: texture_2d<f32>;
// the colour pass's motion (`motion` in `MESH_SRC`), sample by sample: pixels moved since last
// frame, the distance then, the distance now (0: nothing drawn there)
@group(0) @binding(3) var velocity: texture_multisampled_2d<f32>;
// the fibres' Π(1 − coverage), and their front pass's motion weighed as their colour (xy) and the
// weight (z); 1×1 stand-ins (transmittance 1, no motion) without `:fibres`
@group(0) @binding(4) var fibre_transmit: texture_2d<f32>;
@group(0) @binding(5) var fibre_velocity: texture_2d<f32>;
@group(0) @binding(6) var smooth_sampler: sampler;
struct Temporal {
    // the picture's width and height, this frame's jitter in pixels (x right, y down)
    size_jitter: vec4<f32>,
    // x 1 when the history holds a frame of this scene, y the history's weight
    settings: vec4<f32>,
    // drawn smaller (`fs_upscale`, ADR-901): the picture's width and height, and the drawn
    // pixels one of its pixels spans each way (the scale)
    output: vec4<f32>,
    // … and where the light of each quarter of a drawn pixel lies in it (`quarter_places`): top
    // left and top right, bottom left and bottom right
    quarters: array<vec4<f32>, 2>,
};
@group(0) @binding(7) var<uniform> temporal: Temporal;

const LUMINANCE_WEIGHTS: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const FAR: f32 = 3.0e38;

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
}

// Karis's reversible tone: light to a range where one bright sample weighs no more than a
// white one, and back
fn compress(light: vec4<f32>) -> vec4<f32> {
    let rgb = max(light.rgb, vec3<f32>(0.0));
    return vec4<f32>(rgb / (1.0 + dot(rgb, LUMINANCE_WEIGHTS)), light.a);
}

fn expand(toned: vec4<f32>) -> vec4<f32> {
    let rgb = max(toned.rgb, vec3<f32>(0.0));
    return vec4<f32>(rgb / max(1.0 - dot(rgb, LUMINANCE_WEIGHTS), 1e-3), toned.a);
}

fn to_ycocg(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(rgb, vec3<f32>(0.25, 0.5, 0.25)),
        dot(rgb, vec3<f32>(0.5, 0.0, -0.5)),
        dot(rgb, vec3<f32>(-0.25, 0.5, -0.25)),
    );
}

fn from_ycocg(ycocg: vec3<f32>) -> vec3<f32> {
    let base = ycocg.x - ycocg.z;
    return vec3<f32>(base + ycocg.y, ycocg.x + ycocg.z, base - ycocg.y);
}

// the history at `uv` by Catmull-Rom, its sixteen taps folded into five bilinear ones (the
// corners' share dropped, Jimenez's), never below zero
fn history_at(uv: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let position = uv * size;
    let centre = floor(position - vec2<f32>(0.5)) + vec2<f32>(0.5);
    let part = position - centre;
    let part2 = part * part;
    let part3 = part2 * part;
    let before = part2 - 0.5 * (part3 + part);
    let here = 1.5 * part3 - 2.5 * part2 + vec2<f32>(1.0);
    let after_next = 0.5 * (part3 - part2);
    let next = vec2<f32>(1.0) - before - here - after_next;
    let middle = here + next;
    let at_before = (centre - vec2<f32>(1.0)) / size;
    let at_after = (centre + vec2<f32>(2.0)) / size;
    let at_middle = (centre + next / middle) / size;
    var weights = array<f32, 5>(
        middle.x * before.y,
        before.x * middle.y,
        middle.x * middle.y,
        after_next.x * middle.y,
        middle.x * after_next.y,
    );
    var places = array<vec2<f32>, 5>(
        vec2<f32>(at_middle.x, at_before.y),
        vec2<f32>(at_before.x, at_middle.y),
        at_middle,
        vec2<f32>(at_after.x, at_middle.y),
        vec2<f32>(at_middle.x, at_after.y),
    );
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var tap = 0; tap < 5; tap = tap + 1) {
        sum = sum + textureSampleLevel(history, smooth_sampler, places[tap], 0.0) * weights[tap];
        total = total + weights[tap];
    }
    return max(sum / max(total, 1e-6), vec4<f32>(0.0));
}

struct Resolved {
    @location(0) history: vec4<f32>,
    @location(1) distance: f32,
    @location(2) seen: vec4<f32>,
};

@fragment
fn fs_resolve(@builtin(position) at: vec4<f32>) -> Resolved {
    let pixel = vec2<i32>(floor(at.xy));
    let size = vec2<i32>(temporal.size_jitter.xy);
    // the 3 × 3: its moments and extremes in YCoCg (with coverage), and the nearest surface's
    // motion. The frame's own light is this pixel's sample alone, the jitter off its centre: the
    // history averages the jitter's phases into the same box an accumulated still's rounds give
    // (ADR-869, the same Halton steps), so a still subject settles on that still's picture. A
    // Gaussian rebuilt from the 3 × 3 (Karis 2014's, σ ≈ 0.47 px) added its own blur on top: her
    // pores and lashes drew softer than the accumulated still.
    var first = vec4<f32>(0.0);
    var second = vec4<f32>(0.0);
    var lowest = vec4<f32>(FAR);
    var highest = vec4<f32>(-FAR);
    var nearest = FAR;
    var moved = vec4<f32>(0.0);
    for (var row = -1; row <= 1; row = row + 1) {
        for (var column = -1; column <= 1; column = column + 1) {
            let there = clamp(pixel + vec2<i32>(column, row), vec2<i32>(0), size - vec2<i32>(1));
            let light = compress(textureLoad(current, there, 0));
            let colour = vec4<f32>(to_ycocg(light.rgb), light.a);
            first = first + colour;
            second = second + colour * colour;
            lowest = min(lowest, colour);
            highest = max(highest, colour);
            let motion = textureLoad(velocity, there, 0);
            if (motion.w > 0.0 && motion.w < nearest) {
                nearest = motion.w;
                moved = motion;
            }
        }
    }
    let own = textureLoad(velocity, pixel, 0);
    let now = compress(textureLoad(current, pixel, 0));
    let now_colour = vec4<f32>(to_ycocg(now.rgb), now.a);
    // where it was: the nearest surface's motion, or the hair's where hair covers most of it;
    // with no surface in the 3 × 3, the pixel's own (the environment drawn where nothing is moves
    // with the camera's turn, ADR-893; 0 where nothing at all is drawn)
    var motion = moved.xy;
    if (nearest >= FAR) {
        motion = own.xy;
    }
    var previous_distance = moved.z;
    var test_depth = nearest < FAR;
    let fibre_at = vec2<i32>(min(vec2<u32>(pixel), textureDimensions(fibre_velocity) - vec2<u32>(1u)));
    let transmit_at = vec2<i32>(min(vec2<u32>(pixel), textureDimensions(fibre_transmit) - vec2<u32>(1u)));
    let fibre_motion = textureLoad(fibre_velocity, fibre_at, 0);
    // (and the distance kept for the next frame's test: the hair's where it covers most of the
    // pixel, nearer than what lies behind it. Hair is in no depth view, so the history kept the
    // background's distance under it; once the hair moved off, the background matched, passed
    // the test, and the hair's light stayed on it wherever the clip let it: a grid of dots round
    // her hair on the treadmill's wall, where few samples land, the user, 2026-12-12)
    var kept_distance = own.w;
    if (1.0 - textureLoad(fibre_transmit, transmit_at, 0).r > 0.5 && fibre_motion.z > 1e-5) {
        motion = fibre_motion.xy / fibre_motion.z;
        test_depth = false;
        let hair_distance = fibre_motion.w / fibre_motion.z;
        if (hair_distance > 0.0 && (kept_distance <= 0.0 || hair_distance < kept_distance)) {
            kept_distance = hair_distance;
        }
    }
    // (motion under `MOTION_FLOOR` is the rasterizer's own: the jittered triangles are snapped
    // to its subpixel grid, about 1/256 px, and the motion read through them carries a few
    // thousandths of a pixel of it where nothing moved: measured on half her face's pixels, 0.001
    // … 0.01 px, standing still. A still picture's history is not resampled by that noise)
    if (dot(motion, motion) < MOTION_FLOOR * MOTION_FLOOR) {
        motion = vec2<f32>(0.0);
    }
    let previous_at = at.xy - motion;
    let uv = previous_at / temporal.size_jitter.xy;
    var keep = temporal.settings.y;
    if (temporal.settings.x < 0.5 || uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) {
        keep = 0.0;
    }
    // whether it was there: its distance then among the history's round where it was
    if (test_depth && keep > 0.0) {
        if (previous_distance <= 0.0) {
            keep = 0.0;
        } else {
            let corner = vec2<i32>(floor(previous_at - vec2<f32>(0.5)));
            var near = FAR;
            var far = 0.0;
            for (var corner_index = 0; corner_index < 4; corner_index = corner_index + 1) {
                let there = clamp(corner + vec2<i32>(corner_index & 1, corner_index >> 1u), vec2<i32>(0), size - vec2<i32>(1));
                let kept = textureLoad(history_depth, there, 0).r;
                // (nothing drawn there: as far as can be)
                let distance = select(kept, FAR, kept <= 0.0);
                near = min(near, distance);
                far = max(far, distance);
            }
            let slack = DEPTH_SLACK * previous_distance;
            if (previous_distance < near - slack || previous_distance > far + slack) {
                keep = 0.0;
            }
        }
    }
    var result = now;
    if (keep > 0.0) {
        let mean = first / 9.0;
        let deviation = sqrt(max(second / 9.0 - mean * mean, vec4<f32>(0.0)));
        // (the box always holds the pixel's own colour: one deviation round the 3 × 3's mean
        // leaves out a pixel that stands apart from its neighbours, a pore, a lash a pixel wide,
        // whose history is that pore or lash. And the history is clamped channel by channel, not
        // pulled along the line to the box's centre: a channel the 3 × 3 holds nearly constant,
        // a skin's chroma, its coverage, has a box of almost no width, the history a jitter's
        // phase away lay several widths outside it, and the pull scaled every channel by that
        // one's excess. A still face's history was then the 3 × 3's mean each frame: her pores
        // soft, her lashes broken into dots, two frames three apart 0.47 of a level different;
        // clamped, 0.08, and her eyes as an accumulated still draws them)
        let box_low = min(max(mean - CLIP_GAMMA * deviation, lowest), now_colour);
        let box_high = max(min(mean + CLIP_GAMMA * deviation, highest), now_colour);
        let then = compress(history_at(uv, temporal.size_jitter.xy));
        let then_colour = clamp(vec4<f32>(to_ycocg(then.rgb), then.a), box_low, box_high);
        let mixed = mix(now_colour, then_colour, keep);
        result = vec4<f32>(from_ycocg(mixed.rgb), mixed.a);
    }
    let light = expand(vec4<f32>(result.rgb, clamp(result.a, 0.0, 1.0)));
    return Resolved(light, kept_distance, light);
}

// Lanczos 2 at `x`: sinc(x) sinc(x / 2) within two, none past
fn lanczos2(x: f32) -> f32 {
    let distance = abs(x);
    if (distance < 1e-4) {
        return 1.0;
    }
    if (distance >= 2.0) {
        return 0.0;
    }
    let angle = 3.14159265 * distance;
    return 2.0 * sin(angle) * sin(0.5 * angle) / (angle * angle);
}

struct Upscaled {
    @location(0) history: vec4<f32>,
    // the distance now, and the sureness the history has gathered
    @location(1) kept: vec2<f32>,
    @location(2) seen: vec4<f32>,
};

// ADR-901: a picture pixel rebuilt from the smaller drawn picture's samples round it and its
// history at the picture's size (the module's doc tells the whole of it)
@fragment
fn fs_upscale(@builtin(position) at: vec4<f32>) -> Upscaled {
    let drawn_size = temporal.size_jitter.xy;
    let shift = temporal.size_jitter.zw;
    let output_size = temporal.output.xy;
    let ratio = temporal.output.zw;
    let size = vec2<i32>(drawn_size);
    // this pixel's centre in the drawn picture, and the drawn pixel whose sample (at its centre
    // less the jitter, unjittered) lies nearest it
    let centre = at.xy * ratio;
    let base = vec2<i32>(floor(centre + shift));
    var first = vec4<f32>(0.0);
    var second = vec4<f32>(0.0);
    var lowest = vec4<f32>(FAR);
    var highest = vec4<f32>(-FAR);
    var guess = vec4<f32>(0.0);
    var guess_weight = 0.0;
    var sure = 0.0;
    var surest = 0.0;
    var nearest = FAR;
    var moved = vec4<f32>(0.0);
    for (var row = -1; row <= 1; row = row + 1) {
        for (var column = -1; column <= 1; column = column + 1) {
            let place = base + vec2<i32>(column, row);
            let there = clamp(place, vec2<i32>(0), size - vec2<i32>(1));
            // its four quarters' light; where they differ (an edge, a strand crossing it) each is
            // a sample at its own place, where they agree one at the pixel's centre, where it was
            // shaded
            var quarters: array<vec4<f32>, 4>;
            var quarter_low = vec4<f32>(FAR);
            var quarter_high = vec4<f32>(-FAR);
            for (var quarter = 0; quarter < 4; quarter = quarter + 1) {
                let light = compress(textureLoad(current, there * 2 + vec2<i32>(quarter & 1, quarter >> 1u), 0));
                let colour = vec4<f32>(to_ycocg(light.rgb), light.a);
                quarters[quarter] = colour;
                quarter_low = min(quarter_low, colour);
                quarter_high = max(quarter_high, colour);
            }
            let spread = quarter_high - quarter_low;
            let edge = smoothstep(0.002, 0.02, max(max(spread.x, spread.y), max(spread.z, spread.w)));
            for (var quarter = 0; quarter < 4; quarter = quarter + 1) {
                let colour = quarters[quarter];
                first = first + colour;
                second = second + colour * colour;
                lowest = min(lowest, colour);
                highest = max(highest, colour);
                let corner = temporal.quarters[quarter >> 1u];
                let inside = select(corner.xy, corner.zw, (quarter & 1) == 1);
                // where its sample fell (unjittered) from this pixel's centre, in its pixels
                let fell = vec2<f32>(place) + mix(vec2<f32>(0.5), inside, edge) - shift;
                let apart = length((fell - centre) / ratio);
                // the guess: the samples by a narrow Gaussian over the picture's pixels, the
                // nearest ruling; its sureness: Lanczos 2's main lobe over them
                let weight = exp(-GUESS_SHARPNESS * apart * apart) + 1e-12;
                guess = guess + colour * weight;
                guess_weight = guess_weight + weight;
                let landed = select(0.0, lanczos2(apart / LANDING_REACH), apart < LANDING_REACH);
                sure = sure + landed;
                surest = max(surest, landed);
            }
            // the nearest surface in any of its samples: a quarter that shows a surface has it
            // tested for having been there, though the first sample missed it
            for (var sample = 0u; sample < textureNumSamples(velocity); sample = sample + 1u) {
                let motion = textureLoad(velocity, there, i32(sample));
                if (motion.w > 0.0 && motion.w < nearest) {
                    nearest = motion.w;
                    moved = motion;
                }
            }
        }
    }
    let base_at = clamp(base, vec2<i32>(0), size - vec2<i32>(1));
    let own = textureLoad(velocity, base_at, 0);
    // the distance kept for the next frame's test: the nearest of its samples, as the 3 × 3 is
    // searched, so a surface found there now is found where it was
    var own_distance = 0.0;
    for (var sample = 0u; sample < textureNumSamples(velocity); sample = sample + 1u) {
        let distance = textureLoad(velocity, base_at, i32(sample)).w;
        if (distance > 0.0 && (own_distance <= 0.0 || distance < own_distance)) {
            own_distance = distance;
        }
    }
    let now_colour = clamp(guess / guess_weight, lowest, highest);
    // where it was, in drawn pixels as the colour pass writes it (`fs_resolve`'s reasons)
    var motion = moved.xy;
    if (nearest >= FAR) {
        motion = own.xy;
    }
    var previous_distance = moved.z;
    var test_depth = nearest < FAR;
    let fibre_at = vec2<i32>(min(vec2<u32>(base_at), textureDimensions(fibre_velocity) - vec2<u32>(1u)));
    let transmit_at = vec2<i32>(min(vec2<u32>(base_at), textureDimensions(fibre_transmit) - vec2<u32>(1u)));
    let fibre_motion = textureLoad(fibre_velocity, fibre_at, 0);
    // (and the distance kept for the next frame's test: the hair's where it covers most of the
    // pixel, `fs_resolve`'s reason)
    if (1.0 - textureLoad(fibre_transmit, transmit_at, 0).r > 0.5 && fibre_motion.z > 1e-5) {
        motion = fibre_motion.xy / fibre_motion.z;
        test_depth = false;
        let hair_distance = fibre_motion.w / fibre_motion.z;
        if (hair_distance > 0.0 && (own_distance <= 0.0 || hair_distance < own_distance)) {
            own_distance = hair_distance;
        }
    }
    if (dot(motion, motion) < MOTION_FLOOR * MOTION_FLOOR) {
        motion = vec2<f32>(0.0);
    }
    // … in the picture's pixels, where the history is
    let motion_here = motion / ratio;
    let previous_at = at.xy - motion_here;
    let uv = previous_at / output_size;
    let output_pixels = vec2<i32>(output_size);
    var keep = temporal.settings.x > 0.5;
    if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) {
        keep = false;
    }
    // whether it was there: its distance then among the history's round where it was
    var gathered = 0.0;
    if (keep) {
        let corner = vec2<i32>(floor(previous_at - vec2<f32>(0.5)));
        var near = FAR;
        var far = 0.0;
        for (var corner_index = 0; corner_index < 4; corner_index = corner_index + 1) {
            let there = clamp(corner + vec2<i32>(corner_index & 1, corner_index >> 1u), vec2<i32>(0), output_pixels - vec2<i32>(1));
            let kept = textureLoad(history_depth, there, 0);
            let distance = select(kept.r, FAR, kept.r <= 0.0);
            near = min(near, distance);
            far = max(far, distance);
            gathered = max(gathered, kept.g);
        }
        if (test_depth) {
            let slack = DEPTH_SLACK * previous_distance;
            if (previous_distance <= 0.0 || previous_distance < near - slack || previous_distance > far + slack) {
                keep = false;
            }
        }
    }
    var result = now_colour;
    var total = sure;
    if (keep) {
        let mean = first / 36.0;
        let deviation = sqrt(max(second / 36.0 - mean * mean, vec4<f32>(0.0)));
        let box_low = min(max(mean - CLIP_GAMMA * deviation, lowest), now_colour);
        let box_high = max(min(mean + CLIP_GAMMA * deviation, highest), now_colour);
        let then = compress(history_at(uv, output_size));
        let then_colour = vec4<f32>(to_ycocg(then.rgb), then.a);
        let clipped = clamp(then_colour, box_low, box_high);
        // the clip by how sure the frame is here, whole where the picture moves
        let clip = max(smoothstep(0.05, 0.5, surest), clamp(length(motion_here), 0.0, 1.0));
        let partly = mix(then_colour, clipped, clip);
        // and where no surface is drawn in the 3 × 3 (nothing there now to test for having been
        // there by its distance: what a moving surface left behind it on the background), held
        // within the 3 × 3's extremes whatever the sureness: a line a picture pixel wide over the
        // background lies in some quarter round it, so the extremes keep it, and the background
        // alone pulls a ghost to itself
        let bare = select(0.0, 1.0, nearest >= FAR);
        let used = mix(partly, clamp(partly, lowest, highest), bare);
        // a history the clip pulls a box's width or more keeps none of what it gathered
        let width = length(box_high - box_low) + 0.02;
        let pulled = clip * smoothstep(0.25, 1.0, length(then_colour - clipped) / width);
        let emptied = smoothstep(0.25, 1.0, length(partly - used) / width);
        let held = gathered * (1.0 - max(pulled, emptied));
        total = min(held + sure, UPSCALE_MOST_WEIGHT);
        var share = 1.0;
        if (total > 1e-4) {
            share = clamp(sure / total, 0.0, 1.0);
        }
        result = mix(used, now_colour, share);
    }
    let light = expand(vec4<f32>(from_ycocg(result.rgb), clamp(result.a, 0.0, 1.0)));
    return Upscaled(light, vec2<f32>(own_distance, total), light);
}
"#;

/// The resolve's WGSL: its constants, then `TEMPORAL_BODY`.
pub(super) fn temporal_source() -> String {
    format!(
        "const CLIP_GAMMA: f32 = {CLIP_GAMMA:?};\nconst DEPTH_SLACK: f32 = {DEPTH_SLACK:?};\nconst MOTION_FLOOR: f32 = {MOTION_FLOOR:?};\nconst UPSCALE_MOST_WEIGHT: f32 = {UPSCALE_MOST_WEIGHT:?};\nconst GUESS_SHARPNESS: f32 = {GUESS_SHARPNESS:?};\nconst LANDING_REACH: f32 = {LANDING_REACH:?};\n{TEMPORAL_BODY}"
    )
}

/// How many frames the jitter of a scene drawn at `scale` of its picture's size takes to come
/// round (ADR-901): `JITTER_PHASES` over the square of the scale, so each picture pixel has as
/// many samples land in it as at full size (8 at 1, 18 at ⅔, 32 at ½).
pub(super) fn jitter_phases(scale: f32) -> u32 {
    let scale = scale.clamp(0.25, 1.0);
    ((JITTER_PHASES as f32 / (scale * scale)).round() as u32).max(JITTER_PHASES)
}

/// Frame `frame` of a scene with `:temporal`: how far its picture is moved, in its drawn pixels
/// (each axis −½ … ½, Halton's bases 2 and 3 from their first point, `phases` of them round and
/// round, `jitter_phases`), and the offset its soft shadows' per-pixel noise is read at (Jimenez's
/// step, as an accumulated still's round turns it, ADR-869, over 64 frames).
pub(super) fn jitter(frame: u32, phases: u32) -> ([f32; 2], f32) {
    let (step, _) = super::scenes::still_round(1 + frame % phases.max(1));
    let (_, turn) = super::scenes::still_round(1 + frame % 64);
    (step, turn)
}

/// How far the ground-truth occlusion's pattern is turned in frame `frame` of a scene resolved
/// over time (ADR-885's `gtao::uniform`): its slices by that share of a sixteenth of the angle
/// between two, and its steps' offset by the second, each 0 … 1. Roberts's R2 sequence (the
/// plastic number's, 2018), not the pixel jitter's Halton points, so where a pixel's samples fall
/// and which way its horizons are looked for do not keep step; it fills 0 … 1² evenly whatever
/// the frame it starts from. The occlusion view is the camera's unjittered (`mesh::shadow_plan`)
/// and the colour pass reads the grid at each fragment's world point through it (`gtao_here`),
/// so the jitter never moves the occlusion off the surface it was found on.
pub(super) fn occlusion_turns(frame: u32) -> [f32; 2] {
    // (1 / g and 1 / g², g the plastic number 1.3247…; reduced modulo 1 in f64 before it is
    // narrowed, so a long-running scene's turn keeps its precision)
    let index = f64::from(frame % (1 << 20));
    [
        (0.5 + index * 0.754_877_666_246_692_7).fract() as f32,
        (0.5 + index * 0.569_840_290_998_053_3).fract() as f32,
    ]
}

/// What a scene's camera did, for its uniform (`SceneU::previous_view_proj`, `previous_eye`,
/// `temporal`): last frame's camera (this frame's on its first), and this frame's jitter and
/// turn (`jitter`). Also made for a scene with `:motion-blur` and no `:temporal` (ADR-903), so its
/// colour pass writes the motion its blur reads: then not `resolving`, with no jitter, turn or
/// occlusion turns, the picture drawn as without either key.
pub(super) struct SceneMotion {
    pub(super) previous_view_proj: [f32; 16],
    pub(super) previous_eye: [f32; 3],
    pub(super) step: [f32; 2],
    pub(super) turn: f32,
    /// The ground-truth occlusion's pattern's turns this frame (`occlusion_turns`).
    pub(super) occlusion_turns: [f32; 2],
    /// The mip levels its textures are read finer by (`SceneU::temporal.w`): `log2 s` drawn at
    /// s of its picture's size (ADR-901), 0 at full size.
    pub(super) texture_bias: f32,
    /// Whether the picture is resolved over time (`:temporal`): its jitter, its turns and the
    /// resolve. False where only the motion is wanted (`:motion-blur` alone, ADR-903).
    pub(super) resolving: bool,
}

impl SceneMotion {
    /// The jitter as the shaders read it (`SceneU::temporal.xy`): the picture moved `step[0]`
    /// pixels right and `step[1]` up (`scenes::jittered` moves clip space so), in pixels down.
    pub(super) fn shift(&self) -> [f32; 2] {
        [self.step[0], -self.step[1]]
    }
}

/// What a scene drew in a frame, kept for the next's motion: its camera (unjittered) and eye;
/// its palettes' floats as the shader read them (each palette's matrices, then its joints'
/// rotations, ADR-814); the morph offsets its draws read; each draw it drew, in draw order.
pub(super) struct DrawnFrame {
    pub(super) view_proj: [f32; 16],
    pub(super) eye: [f32; 3],
    pub(super) palette_floats: Vec<f32>,
    pub(super) morph_offsets: Vec<u8>,
    pub(super) draws: Vec<DrawnDraw>,
}

impl DrawnFrame {
    /// Whether `now` drew everything where this frame did (ADR-903): the same camera, the same
    /// palettes and morph offsets, and the same draws in the same order with the same meshes,
    /// models, palettes and morphs; so no fragment of `now` moved since this one.
    pub(super) fn same_place(&self, now: &DrawnFrame) -> bool {
        self.view_proj == now.view_proj
            && self.palette_floats == now.palette_floats
            && self.morph_offsets == now.morph_offsets
            && self.draws.len() == now.draws.len()
            && self.draws.iter().zip(&now.draws).all(|(then, here)| {
                then.mesh == here.mesh
                    && then.model == here.model
                    && then.palette == here.palette
                    && then.morph == here.morph
            })
    }
}

/// One draw of a `DrawnFrame`: its mesh (a draw is known by its place in the order and its mesh),
/// its model, where its palette started in the frame's palette floats (in matrices) and how many
/// joints it had, where its morph offsets started in the frame's (in vertices).
pub(super) struct DrawnDraw {
    pub(super) mesh: u32,
    pub(super) model: [f32; 16],
    pub(super) palette: Option<(u32, u32)>,
    pub(super) morph: Option<u32>,
}

/// Where `DrawU::previous_model` starts in a draw's uniform: after `fibre_scatter`, 576 bytes in.
pub(super) const DRAW_MOTION_AT: usize = 576;

/// A draw's `previous_model` and `previous` (`DrawU`, 80 bytes): its model last frame, then 1,
/// its palette's offset and joint count then, one past its first morph offset then.
pub(super) fn draw_motion_bytes(model: &[f32; 16], words: [u32; 4]) -> Vec<u8> {
    model
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .chain(words.iter().flat_map(|word| word.to_le_bytes()))
        .collect()
}

/// Where, within a drawn pixel (0 … 1 each way, y down), the samples `fs_seen_weighted` lays in
/// each quarter of it lie on average, top left, top right, bottom left, bottom right (ADR-901):
/// the standard four's one each, the standard eight's two each; the middle for any other count,
/// whose quarters are each the whole pixel's mean.
pub(super) fn quarter_places(samples: u32) -> [[f32; 2]; 4] {
    let sixteenths = |places: [[f32; 2]; 4]| places.map(|[x, y]| [x / 16.0, y / 16.0]);
    match samples {
        4 => sixteenths([[6.0, 2.0], [14.0, 6.0], [2.0, 10.0], [10.0, 14.0]]),
        8 => sixteenths([[3.0, 5.0], [12.0, 3.0], [5.0, 12.0], [12.0, 12.0]]),
        _ => [[0.5, 0.5]; 4],
    }
}

/// A scene's temporal buffers (ADR-884), made the first frame it has `:temporal` and dropped the
/// first it has not: at its drawn size the motion target, the frame's own seen light and the
/// fibres' motion while it has `:fibres`; at its picture's size (the same but drawn smaller,
/// ADR-901) two histories and their distances (written in turn); the uniforms, how many frames it
/// has resolved, and what it drew last frame.
pub(super) struct TemporalTarget {
    /// The size it is drawn at.
    pub(super) size: (u32, u32),
    /// The picture's size, the histories': `size` but under `:temporal {:scale s}` (ADR-901).
    pub(super) output: (u32, u32),
    pub(super) velocity: wgpu::TextureView,
    pub(super) current: wgpu::TextureView,
    histories: [wgpu::TextureView; 2],
    history_depths: [wgpu::TextureView; 2],
    pub(super) fibre_velocity: Option<wgpu::TextureView>,
    uniform: wgpu::Buffer,
    /// The finish shader's uniform for the frame's own seen light (`fs_seen_weighted`): apart
    /// from the finish pass's, which reads the resolved light and so is written without the
    /// skin's scattering (`finish::uniform_bytes`).
    pub(super) seen_uniform: wgpu::Buffer,
    /// Frames resolved, this one counted once the scene's pass is encoded (`begin_frame`).
    pub(super) frame: u32,
    pub(super) drawn: Option<DrawnFrame>,
    /// Where each quarter of a drawn pixel's light lies in it (`quarter_places`), for `fs_upscale`.
    quarters: [[f32; 2]; 4],
}

impl TemporalTarget {
    pub(super) fn new(
        device: &wgpu::Device,
        size: (u32, u32),
        output: (u32, u32),
        samples: u32,
    ) -> TemporalTarget {
        let texture = |label: &str, format, samples, size: (u32, u32)| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let uniform = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let depth_format = if size == output {
            HISTORY_DEPTH_FORMAT
        } else {
            HISTORY_GATHERED_FORMAT
        };
        TemporalTarget {
            size,
            output,
            velocity: texture("scene motion", VELOCITY_FORMAT, samples, size),
            // (drawn smaller, a texel a quarter of a drawn pixel, ADR-901: `fs_seen_weighted`)
            current: light_texture(
                device,
                "scene light this frame",
                if size == output {
                    size
                } else {
                    (size.0 * 2, size.1 * 2)
                },
                1,
            ),
            histories: [
                light_texture(device, "scene history", output, 1),
                light_texture(device, "scene history", output, 1),
            ],
            history_depths: [
                texture("scene history distances", depth_format, 1, output),
                texture("scene history distances", depth_format, 1, output),
            ],
            fibre_velocity: None,
            uniform: uniform("scene temporal"),
            seen_uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scene seen light this frame"),
                size: super::finish::FINISH_UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            frame: 0,
            drawn: None,
            quarters: quarter_places(samples),
        }
    }

    /// Whether it is drawn smaller than its picture (ADR-901): resolved by `fs_upscale`.
    pub(super) fn upscaled(&self) -> bool {
        self.size != self.output
    }

    /// The fibres' motion target, made the first frame the scene has `:fibres` and dropped the
    /// first it has none.
    pub(super) fn keep_fibre_velocity(&mut self, device: &wgpu::Device, fibres: bool) {
        if !fibres {
            self.fibre_velocity = None;
        } else if self.fibre_velocity.is_none() {
            self.fibre_velocity = Some(light_texture(device, "fibre motion", self.size, 1));
        }
    }
}

/// The resolve's pipelines (at the picture's size, and drawn smaller, ADR-901), their layout, and
/// the stand-ins for a scene without `:fibres`.
pub(super) struct TemporalPasses {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    upscale_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    no_transmit: wgpu::TextureView,
    no_fibre_velocity: wgpu::TextureView,
}

impl TemporalPasses {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> TemporalPasses {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene temporal resolve"),
            source: wgpu::ShaderSource::Wgsl(temporal_source().into()),
        });
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let texture = |binding, multisampled, filterable| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: fragment,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene temporal resolve"),
            entries: &[
                texture(0, false, false),
                texture(1, false, true),
                texture(2, false, false),
                texture(3, true, false),
                texture(4, false, false),
                texture(5, false, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: fragment,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: fragment,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene temporal resolve"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let target = |format| {
            Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        let resolve = |entry_point, depth_format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("scene temporal resolve"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    targets: &[
                        target(LIGHT_FORMAT),
                        target(depth_format),
                        target(LIGHT_FORMAT),
                    ],
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let pipeline = resolve("fs_resolve", HISTORY_DEPTH_FORMAT);
        let upscale_pipeline = resolve("fs_upscale", HISTORY_GATHERED_FORMAT);
        // one texel each: transmittance 1 (f16 1.0), no motion
        let one_texel = |label: &str, format: wgpu::TextureFormat, bytes: &[u8]| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes.len() as u32),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        };
        TemporalPasses {
            layout,
            pipeline,
            upscale_pipeline,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("scene history"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            no_transmit: one_texel(
                "no fibre transmittance",
                super::fibres::TRANSMIT_FORMAT,
                &0x3C00u16.to_le_bytes(),
            ),
            no_fibre_velocity: one_texel("no fibre motion", LIGHT_FORMAT, &[0; 8]),
        }
    }

    /// Resolve frame `target.frame` (counted from 1) of a scene: its own seen light
    /// (`target.current`, already drawn) mixed into the history written last frame, into the
    /// other history, its distances, and `seen` (what the bloom, the local exposure and the finish
    /// pass then read; at the picture's size, rebuilt by `fs_upscale` from a smaller drawn
    /// picture, ADR-901). `fibre_transmit` is the fibres' transmittance where the scene has them;
    /// `shift` the frame's jitter (`SceneMotion::shift`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &TemporalTarget,
        fibre_transmit: Option<&wgpu::TextureView>,
        shift: [f32; 2],
        seen: &wgpu::TextureView,
    ) {
        let writing = (target.frame % 2) as usize;
        let reading = 1 - writing;
        let has_history = target.frame > 1;
        let words = [
            target.size.0 as f32,
            target.size.1 as f32,
            shift[0],
            shift[1],
            if has_history { 1.0 } else { 0.0 },
            HISTORY_WEIGHT,
            0.0,
            0.0,
            target.output.0 as f32,
            target.output.1 as f32,
            target.size.0 as f32 / target.output.0.max(1) as f32,
            target.size.1 as f32 / target.output.1.max(1) as f32,
            target.quarters[0][0],
            target.quarters[0][1],
            target.quarters[1][0],
            target.quarters[1][1],
            target.quarters[2][0],
            target.quarters[2][1],
            target.quarters[3][0],
            target.quarters[3][1],
        ];
        let bytes: Vec<u8> = words.iter().flat_map(|value| value.to_le_bytes()).collect();
        queue.write_buffer(&target.uniform, 0, &bytes);
        let (transmit, fibre_velocity) = match (fibre_transmit, &target.fibre_velocity) {
            (Some(transmit), Some(velocity)) => (transmit, velocity),
            _ => (&self.no_transmit, &self.no_fibre_velocity),
        };
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene temporal resolve"),
            layout: &self.layout,
            entries: &[
                view(0, &target.current),
                view(1, &target.histories[reading]),
                view(2, &target.history_depths[reading]),
                view(3, &target.velocity),
                view(4, transmit),
                view(5, fibre_velocity),
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: target.uniform.as_entire_binding(),
                },
            ],
        });
        let attachment = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene temporal resolve"),
            color_attachments: &[
                attachment(&target.histories[writing]),
                attachment(&target.history_depths[writing]),
                attachment(seen),
            ],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(if target.upscaled() {
            &self.upscale_pipeline
        } else {
            &self.pipeline
        });
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_jitter_comes_round_within_half_a_pixel_and_averages_near_the_middle() {
        // ADR-884: eight phases, each axis within ±½, never the same twice, their mean near 0
        // (Halton's first eight in bases 2 and 3 average 0.0625 and −0.0278 less ½'s offset),
        // and frame n and n + 8 the same; the noise's turn comes round every 64
        let steps: Vec<[f32; 2]> = (0..JITTER_PHASES)
            .map(|frame| jitter(frame, JITTER_PHASES).0)
            .collect();
        for step in &steps {
            assert!(step[0].abs() <= 0.5 && step[1].abs() <= 0.5, "{step:?}");
        }
        for (index, step) in steps.iter().enumerate() {
            assert!(
                !steps[..index].contains(step),
                "phase {index} repeats {step:?}"
            );
        }
        let mean = steps
            .iter()
            .fold([0.0f32; 2], |sum, step| {
                [sum[0] + step[0], sum[1] + step[1]]
            })
            .map(|total| total / JITTER_PHASES as f32);
        assert!(mean[0].abs() < 0.1 && mean[1].abs() < 0.1, "{mean:?}");
        assert_eq!(
            jitter(3, JITTER_PHASES).0,
            jitter(3 + JITTER_PHASES, JITTER_PHASES).0
        );
        assert_eq!(jitter(5, JITTER_PHASES).1, jitter(5 + 64, JITTER_PHASES).1);
        assert_ne!(jitter(0, JITTER_PHASES).1, jitter(1, JITTER_PHASES).1);
        // the first frame is moved too: a frame of a temporal scene never takes round 0's none
        assert_ne!(jitter(0, JITTER_PHASES).0, [0.0, 0.0]);
    }

    #[test]
    fn the_shift_the_shaders_read_is_the_jitter_in_pixels_down() {
        let motion = SceneMotion {
            previous_view_proj: [0.0; 16],
            previous_eye: [0.0; 3],
            step: [0.25, -0.125],
            turn: 0.0,
            occlusion_turns: [0.0, 0.0],
            texture_bias: 0.0,
            resolving: true,
        };
        assert_eq!(motion.shift(), [0.25, 0.125]);
        let bytes = draw_motion_bytes(&[1.0; 16], [1, 2, 3, 4]);
        assert_eq!(bytes.len(), 80);
        assert_eq!(&bytes[64..68], &1u32.to_le_bytes());
    }

    #[test]
    fn the_occlusions_turns_fill_their_square_evenly_and_keep_no_step_with_the_jitter() {
        // ADR-884/885: sixteen frames' turns of the ground-truth occlusion's pattern put one in
        // each quarter of each axis four times over, and none of them is the pixel jitter's own
        // point of its frame (a pixel's samples and its horizons' directions do not move together)
        let turns: Vec<[f32; 2]> = (0..16).map(super::occlusion_turns).collect();
        for axis in 0..2 {
            let mut quarters = [0; 4];
            for turn in &turns {
                assert!((0.0..1.0).contains(&turn[axis]), "{turn:?}");
                quarters[(turn[axis] * 4.0) as usize] += 1;
            }
            assert!(
                quarters.iter().all(|count| (3..=5).contains(count)),
                "axis {axis}: {quarters:?}"
            );
        }
        for (frame, turn) in turns.iter().enumerate() {
            let (step, _) = super::jitter(frame as u32, JITTER_PHASES);
            assert!(
                (turn[0] - (step[0] + 0.5)).abs() > 1e-3
                    || (turn[1] - (step[1] + 0.5)).abs() > 1e-3,
                "frame {frame}: {turn:?} against {step:?}"
            );
        }
    }

    #[test]
    fn drawn_smaller_the_jitter_comes_round_over_more_phases_and_lands_in_every_picture_pixel() {
        // ADR-901: 8 phases at full size, 18 at two thirds, 32 at a half; at a half every one of
        // the four picture pixels a drawn pixel covers takes as many samples as the others, to
        // one either way (Halton's points fill the square evenly), none missed
        assert_eq!(jitter_phases(1.0), JITTER_PHASES);
        assert_eq!(jitter_phases(2.0 / 3.0), 18);
        assert_eq!(jitter_phases(0.5), 32);
        let phases = jitter_phases(0.5);
        let mut quarters = [0u32; 4];
        for frame in 0..phases {
            let (step, _) = jitter(frame, phases);
            let column = usize::from(step[0] >= 0.0);
            let row = usize::from(step[1] >= 0.0);
            quarters[row * 2 + column] += 1;
        }
        assert!(
            quarters.iter().all(|count| (7..=9).contains(count)),
            "{quarters:?}"
        );
        // and the first phases are full size's: a scale near 1 moves the picture as before
        for frame in 0..JITTER_PHASES {
            assert_eq!(jitter(frame, phases).0, jitter(frame, JITTER_PHASES).0);
        }
    }
}
