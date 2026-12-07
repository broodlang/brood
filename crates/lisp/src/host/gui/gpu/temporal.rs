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
//! The CPU painter draws none of it (frozen, ADR-818).

use super::finish::light_texture;
use super::scenes::LIGHT_FORMAT;

/// The motion target the colour pass writes beside its light (multisampled as it is): the
/// motion in pixels, the distance last frame, the distance now (0: nothing drawn).
pub(super) const VELOCITY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The history's distances, one a pixel: full floats, compared to a few per cent.
const HISTORY_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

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

/// The least motion, in pixels, the resolve follows: under it a pixel is taken as still. About
/// two and a half times the rasterizer's subpixel snapping (1/256 px), so its noise never moves a
/// still picture's history; a surface moving this slowly (0.6 px a second at 60 frames) lags its
/// history by under a tenth of a pixel, the history's weight keeping about nine frames of it.
const MOTION_FLOOR: f32 = 0.01;

/// The resolve's uniform: the picture's size and the jitter, then whether the history holds a
/// frame and its weight.
const UNIFORM_BYTES: u64 = 32;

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
fn history_at(uv: vec2<f32>) -> vec4<f32> {
    let size = temporal.size_jitter.xy;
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
    if (1.0 - textureLoad(fibre_transmit, transmit_at, 0).r > 0.5 && fibre_motion.z > 1e-5) {
        motion = fibre_motion.xy / fibre_motion.z;
        test_depth = false;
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
        let then = compress(history_at(uv));
        let then_colour = clamp(vec4<f32>(to_ycocg(then.rgb), then.a), box_low, box_high);
        let mixed = mix(now_colour, then_colour, keep);
        result = vec4<f32>(from_ycocg(mixed.rgb), mixed.a);
    }
    let light = expand(vec4<f32>(result.rgb, clamp(result.a, 0.0, 1.0)));
    return Resolved(light, own.w, light);
}
"#;

/// The resolve's WGSL: its constants, then `TEMPORAL_BODY`.
pub(super) fn temporal_source() -> String {
    format!(
        "const CLIP_GAMMA: f32 = {CLIP_GAMMA:?};\nconst DEPTH_SLACK: f32 = {DEPTH_SLACK:?};\nconst MOTION_FLOOR: f32 = {MOTION_FLOOR:?};\n{TEMPORAL_BODY}"
    )
}

/// Frame `frame` of a scene with `:temporal`: how far its picture is moved, in pixels (each axis
/// −½ … ½, Halton's bases 2 and 3 from their first point, `JITTER_PHASES` of them round and
/// round), and the offset its soft shadows' per-pixel noise is read at (Jimenez's step, as an
/// accumulated still's round turns it, ADR-869, over 64 frames).
pub(super) fn jitter(frame: u32) -> ([f32; 2], f32) {
    let (step, _) = super::scenes::still_round(1 + frame % JITTER_PHASES);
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
/// turn (`jitter`).
pub(super) struct SceneMotion {
    pub(super) previous_view_proj: [f32; 16],
    pub(super) previous_eye: [f32; 3],
    pub(super) step: [f32; 2],
    pub(super) turn: f32,
    /// The ground-truth occlusion's pattern's turns this frame (`occlusion_turns`).
    pub(super) occlusion_turns: [f32; 2],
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

/// A scene's temporal buffers (ADR-884), at its picture's size, made the first frame it has
/// `:temporal` and dropped the first it has not: the motion target, the frame's own seen light,
/// two histories and their distances (written in turn), the fibres' motion while it has
/// `:fibres`, the uniforms, how many frames it has resolved, and what it drew last frame.
pub(super) struct TemporalTarget {
    pub(super) size: (u32, u32),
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
}

impl TemporalTarget {
    pub(super) fn new(device: &wgpu::Device, size: (u32, u32), samples: u32) -> TemporalTarget {
        let texture = |label: &str, format, samples| {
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
        TemporalTarget {
            size,
            velocity: texture("scene motion", VELOCITY_FORMAT, samples),
            current: light_texture(device, "scene light this frame", size, 1),
            histories: [
                light_texture(device, "scene history", size, 1),
                light_texture(device, "scene history", size, 1),
            ],
            history_depths: [
                texture("scene history distances", HISTORY_DEPTH_FORMAT, 1),
                texture("scene history distances", HISTORY_DEPTH_FORMAT, 1),
            ],
            fibre_velocity: None,
            uniform: uniform("scene temporal"),
            seen_uniform: uniform("scene seen light this frame"),
            frame: 0,
            drawn: None,
        }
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

/// The resolve's pipeline, its layout, and the stand-ins for a scene without `:fibres`.
pub(super) struct TemporalPasses {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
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
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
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
                entry_point: Some("fs_resolve"),
                compilation_options: Default::default(),
                targets: &[
                    target(LIGHT_FORMAT),
                    target(HISTORY_DEPTH_FORMAT),
                    target(LIGHT_FORMAT),
                ],
            }),
            multiview_mask: None,
            cache: None,
        });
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
    /// pass then read). `fibre_transmit` is the fibres' transmittance where the scene has them;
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
        pass.set_pipeline(&self.pipeline);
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
        let steps: Vec<[f32; 2]> = (0..JITTER_PHASES).map(|frame| jitter(frame).0).collect();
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
        assert_eq!(jitter(3).0, jitter(3 + JITTER_PHASES).0);
        assert_eq!(jitter(5).1, jitter(5 + 64).1);
        assert_ne!(jitter(0).1, jitter(1).1);
        // the first frame is moved too: a frame of a temporal scene never takes round 0's none
        assert_ne!(jitter(0).0, [0.0, 0.0]);
    }

    #[test]
    fn the_shift_the_shaders_read_is_the_jitter_in_pixels_down() {
        let motion = SceneMotion {
            previous_view_proj: [0.0; 16],
            previous_eye: [0.0; 3],
            step: [0.25, -0.125],
            turn: 0.0,
            occlusion_turns: [0.0, 0.0],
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
            let (step, _) = super::jitter(frame as u32);
            assert!(
                (turn[0] - (step[0] + 0.5)).abs() > 1e-3
                    || (turn[1] - (step[1] + 0.5)).abs() > 1e-3,
                "frame {frame}: {turn:?} against {step:?}"
            );
        }
    }
}
