//! ADR-898: a scene's screen-space global illumination (`:ssgi`): the light its own surfaces
//! throw onto each other, as far as the camera sees them. The scene is lit forward, so, as the
//! screen-space reflections do (ADR-897), the gather walks this frame's camera depth view (the
//! shadow plan's `occlusion` view) and reads what it finds from the LAST frame's light, kept by
//! `ssr.rs`, seen through the last frame's camera.
//!
//! Two compute passes before the colour pass, over a grid of every second texel of the view.
//! The first is Therrien, Levesque and Gilet's "Screen Space Indirect Lighting with Visibility
//! Bitmask" (2023) on GTAO's slices (`gtao.rs`): along `SLICES` directions turned by a 4 × 4
//! pattern, `STEPS` steps each way, each surface found within the radius is taken as a slab
//! `THICKNESS` deep behind its front, and the sectors of the slice's half circle it covers are
//! set in a 32-bit mask; a surface that covers sectors nothing nearer covered gives the last
//! frame's light where it lies, if it faces the point, for those sectors' share. The sectors are
//! cut so each holds the same share of the cosine (a sine's steps), so the covered share is the
//! cosine-weighted occlusion and the light the cosine-weighted irradiance over π. The second
//! pass blurs both 5 × 5 by how near each neighbour lies to the texel's plane, as GTAO's does.
//! The colour pass reads the grid at group 0 binding 16 (`ssgi_here` in `MESH_SRC`) and takes
//! the found light in place of the ambient's and probes' over the covered share.

/// How many texels of the view a grid texel stands for along each side: always two, a quarter
/// of the work. Bounce light is soft; the blur and the colour pass's depth-weighed read hide the
/// grid.
pub(super) const GRID_SCALE: u32 = 2;

/// The grid's side for a view of `side` texels.
pub(super) fn grid_side(side: u32) -> u32 {
    side.div_ceil(GRID_SCALE)
}

/// How deep a surface in the view is taken to be behind its front (metres): a forearm, a chair's
/// leg, a wall seen face on. A surface's light reaches past it only where nothing this near
/// stands in its way.
pub(super) const THICKNESS: f32 = 0.15;

/// The words of `SceneU` this feature adds (`ssgi`).
pub(super) const SCENE_WORDS: usize = 4;

/// `SceneU::ssgi` for a scene's `ssgi` (none: zeros, no screen bounce), given whether it has the
/// camera's depth view the gather walks and whether the last frame's light is held (the first
/// frame, or the first after a resize, holds none: no gather, the picture as without the key).
pub(super) fn scene_words(
    ssgi: Option<crate::host::gui::mesh::Ssgi>,
    camera_depth: bool,
    held: bool,
) -> Vec<u32> {
    match ssgi {
        Some(ssgi) if camera_depth && held => {
            vec![ssgi.strength.to_bits(), 1.0f32.to_bits(), 0, 0]
        }
        _ => vec![0; SCENE_WORDS],
    }
}

/// A grid texel that found no light and nothing covering it: the half floats 0, 0, 0 and 1.
pub(super) const OPEN_TEXEL: [u8; 8] = [0, 0, 0, 0, 0, 0, 0x00, 0x3c];

/// The passes' uniform's bytes: the view's view-projection and its inverse, the camera the kept
/// light was drawn through, then the radius, the view's side, the grid's side and the slab's
/// thickness, the frame's turns, and the kept light's width, height and levels.
pub(super) const UNIFORM_BYTES: u64 = (16 * 3 + 4 + 4 + 4) * 4;

/// The passes' uniform for a view of `side` texels seen through `view_proj` (`None` when the
/// matrix has no inverse: no pass then), reading the light `held` keeps. `turns` are GTAO's
/// (`gtao::uniform`): zeros in a frame drawn once, each frame's own under `:temporal`.
pub(super) fn uniform(
    view_proj: &[f32; 16],
    radius: f32,
    side: u32,
    held: &super::ssr::History,
    turns: [f32; 2],
) -> Option<Vec<u8>> {
    let inverse = super::subsurface::inverse(view_proj)?;
    let mut bytes: Vec<u8> = view_proj
        .iter()
        .chain(inverse.iter())
        .chain(held.view_proj.iter())
        .copied()
        .chain([
            radius,
            side as f32,
            grid_side(side) as f32,
            THICKNESS,
            turns[0],
            turns[1],
            0.0,
            0.0,
        ])
        .flat_map(|value| value.to_le_bytes())
        .collect();
    bytes.extend(
        [held.size.0, held.size.1, held.levels, 0]
            .iter()
            .flat_map(|word| word.to_le_bytes()),
    );
    Some(bytes)
}

/// The gather (`gather`) and the blur (`denoise`), one module, one group: the view's depth
/// layer, the uniform, the kept light (`ssr.rs`'s, read), the grid as gathered and as blurred
/// (what the colour pass reads), each texel four half floats (the light, then the open share).
pub(super) const SSGI_SRC: &str = r#"
struct SsgiU {
    view_proj: mat4x4<f32>,
    inverse_view_proj: mat4x4<f32>,
    previous: mat4x4<f32>,      // the camera the kept light was drawn through (unjittered)
    settings: vec4<f32>,        // radius (metres), the view's side (texels), the grid's side, the slab's thickness (metres)
    turns: vec4<f32>,           // the frame's turn of the slices and offset of the steps, 0 … 1 (ADR-884)
    kept_size: vec4<u32>,       // the kept light's width, height and levels
};
@group(0) @binding(0) var depth_in: texture_depth_2d;
@group(0) @binding(1) var<uniform> ssgi: SsgiU;
@group(0) @binding(2) var<storage, read> kept: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read_write> gathered: array<vec2<u32>>;
@group(0) @binding(4) var<storage, read_write> found: array<vec2<u32>>;

const PI: f32 = 3.14159265;
const HALF_PI: f32 = 1.57079633;
const SLICES: u32 = 4u;
const STEPS: u32 = 8u;
const SECTORS: u32 = 32u;
const GRID_SCALE: i32 = 2;
// the farthest a step lies from its texel, in the view's texels (GTAO's)
const MAX_REACH_TEXELS: f32 = 256.0;
// (a half float's largest is 65504)
const LARGEST: f32 = 60000.0;

fn view_side() -> i32 {
    return i32(ssgi.settings.y);
}
fn grid_side() -> i32 {
    return i32(ssgi.settings.z);
}

// the half floats, by hand, as `ssr.rs` packs them
fn half_of(value: f32) -> u32 {
    let bits = bitcast<u32>(clamp(value, 0.0, LARGEST)) + 4096u;
    let exponent = i32((bits >> 23u) & 255u) - 112;
    if (exponent <= 0) {
        return 0u;
    }
    return (u32(exponent) << 10u) | ((bits >> 13u) & 1023u);
}
fn float_of(bits: u32) -> f32 {
    let exponent = (bits >> 10u) & 31u;
    let mantissa = bits & 1023u;
    if (exponent == 0u) {
        return f32(mantissa) * 5.9604645e-8;
    }
    return bitcast<f32>(((exponent + 112u) << 23u) | (mantissa << 13u));
}
fn packed(colour: vec4<f32>) -> vec2<u32> {
    return vec2<u32>(
        half_of(colour.r) | (half_of(colour.g) << 16u),
        half_of(colour.b) | (half_of(colour.a) << 16u)
    );
}
fn unpacked(words: vec2<u32>) -> vec4<f32> {
    return vec4<f32>(
        float_of(words.x & 65535u), float_of(words.x >> 16u),
        float_of(words.y & 65535u), float_of(words.y >> 16u)
    );
}

// (the view's geometry, as `gtao.rs` finds it)
fn world_at(at: vec2<f32>, depth: f32) -> vec3<f32> {
    let unit = at / f32(view_side());
    let clip = vec4<f32>(unit.x * 2.0 - 1.0, 1.0 - unit.y * 2.0, depth, 1.0);
    let world = ssgi.inverse_view_proj * clip;
    return world.xyz / world.w;
}
fn depth_at(texel: vec2<i32>) -> f32 {
    if (any(texel < vec2<i32>(0)) || any(texel >= vec2<i32>(view_side()))) {
        return 1.0;
    }
    return textureLoad(depth_in, texel, 0);
}
fn texel_of(world: vec3<f32>) -> vec2<f32> {
    let clip = ssgi.view_proj * vec4<f32>(world, 1.0);
    let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    return unit * f32(view_side());
}
fn toward_eye(at: vec2<f32>, world: vec3<f32>) -> vec3<f32> {
    let near = world_at(at, 0.0);
    let way = near - world;
    let length_of = length(way);
    if (length_of < 1e-9) {
        return vec3<f32>(0.0, 0.0, 1.0);
    }
    return way / length_of;
}
fn normal_at(texel: vec2<i32>, centre: vec3<f32>, eye_way: vec3<f32>) -> vec3<f32> {
    var across = vec3<f32>(0.0);
    var down = vec3<f32>(0.0);
    var across_length = 3.4e38;
    var down_length = 3.4e38;
    for (var side = 0; side < 2; side = side + 1) {
        let sign_of = f32(side * 2 - 1);
        let column = texel + vec2<i32>(side * 2 - 1, 0);
        let column_depth = depth_at(column);
        if (column_depth < 1.0) {
            let delta = (world_at(vec2<f32>(column) + vec2<f32>(0.5), column_depth) - centre) * sign_of;
            if (length(delta) < across_length) {
                across = delta;
                across_length = length(delta);
            }
        }
        let row = texel + vec2<i32>(0, side * 2 - 1);
        let row_depth = depth_at(row);
        if (row_depth < 1.0) {
            let delta = (world_at(vec2<f32>(row) + vec2<f32>(0.5), row_depth) - centre) * sign_of;
            if (length(delta) < down_length) {
                down = delta;
                down_length = length(delta);
            }
        }
    }
    let crossed = cross(down, across);
    if (dot(crossed, crossed) < 1e-20) {
        return eye_way;
    }
    let normal = normalize(crossed);
    return select(-normal, normal, dot(normal, eye_way) >= 0.0);
}
fn pattern(grid: vec2<i32>) -> f32 {
    let x = u32(grid.x) & 3u;
    let y = u32(grid.y) & 3u;
    let bits = (x ^ y);
    let index = ((bits & 1u) << 3u) | ((x & 1u) << 2u) | ((bits & 2u)) | ((x & 2u) >> 1u);
    return f32(index);
}

// the kept light (premultiplied, over its exposure) at `unit` of the last picture, level `level`,
// between its four nearest texels
fn kept_texel(start: u32, size: vec2<u32>, texel: vec2<i32>) -> vec4<f32> {
    let clamped = vec2<u32>(clamp(texel, vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1)));
    return unpacked(kept[start + clamped.y * size.x + clamped.x]);
}
fn kept_light(unit: vec2<f32>, level: u32) -> vec3<f32> {
    var start = 0u;
    var size = ssgi.kept_size.xy;
    for (var lower = 0u; lower < level; lower = lower + 1u) {
        start = start + size.x * size.y;
        size = max(size / 2u, vec2<u32>(1u));
    }
    let place = unit * vec2<f32>(size) - vec2<f32>(0.5);
    let corner = vec2<i32>(floor(place));
    let blend = place - floor(place);
    let top = mix(kept_texel(start, size, corner), kept_texel(start, size, corner + vec2<i32>(1, 0)), blend.x);
    let bottom = mix(kept_texel(start, size, corner + vec2<i32>(0, 1)), kept_texel(start, size, corner + vec2<i32>(1, 1)), blend.x);
    return mix(top, bottom, blend.y).rgb;
}

// the signed angle of `delta` from the eye's way within the slice, toward `ortho` positive
fn slice_angle(delta: vec3<f32>, ortho: vec3<f32>, eye_way: vec3<f32>) -> f32 {
    return atan2(dot(delta, ortho), dot(delta, eye_way));
}

// where an angle `from_normal` (from the projected normal, within the slice) falls among the
// sectors, 0 … 1: by its sine, so each sector holds the same share of the cosine
fn sector_place(from_normal: f32) -> f32 {
    return (sin(clamp(from_normal, -HALF_PI, HALF_PI)) + 1.0) * 0.5;
}

// the sectors `start` … `end` (exclusive) set
fn sector_bits(start: u32, end: u32) -> u32 {
    if (end <= start) {
        return 0u;
    }
    let count = end - start;
    let ones = select((1u << count) - 1u, 0xffffffffu, count >= SECTORS);
    return ones << start;
}

@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = vec2<i32>(id.xy);
    let side = grid_side();
    if (grid.x >= side || grid.y >= side) {
        return;
    }
    let slot = u32(grid.y * side + grid.x);
    let texel = grid * GRID_SCALE;
    let depth = depth_at(texel);
    let open_sky = packed(vec4<f32>(0.0, 0.0, 0.0, 1.0));
    if (depth >= 1.0) {
        gathered[slot] = open_sky;
        return;
    }
    let at = vec2<f32>(texel) + vec2<f32>(0.5);
    let centre = world_at(at, depth);
    let eye_way = toward_eye(at, centre);
    let normal = normal_at(texel, centre, eye_way);
    let radius = ssgi.settings.x;
    let thickness = ssgi.settings.w;
    var helper = vec3<f32>(0.0, 1.0, 0.0);
    if (abs(eye_way.y) > 0.9) {
        helper = vec3<f32>(1.0, 0.0, 0.0);
    }
    let sideways = normalize(cross(eye_way, helper));
    let reach = min(length(texel_of(centre + sideways * radius) - at), MAX_REACH_TEXELS);
    if (reach < 1.0) {
        gathered[slot] = open_sky;
        return;
    }
    // the last picture's texels a view texel spans, for the level a step's footprint reads
    let kept_per_view = f32(max(ssgi.kept_size.x, ssgi.kept_size.y)) / f32(view_side());
    let last_level = f32(max(ssgi.kept_size.z, 1u) - 1u);
    let turn = (pattern(grid) + 0.5 + ssgi.turns.x) / 16.0;
    let jitter = fract(
        52.9829189 * fract(dot(vec2<f32>(grid), vec2<f32>(0.06711056, 0.00583715))) + ssgi.turns.y
    );
    var light = vec3<f32>(0.0);
    var open = 0.0;
    var weights = 0.0;
    for (var slice = 0u; slice < SLICES; slice = slice + 1u) {
        let angle = (f32(slice) + turn) * PI / f32(SLICES);
        let direction = vec2<f32>(cos(angle), sin(angle));
        let along = world_at(at + direction, depth) - centre;
        let ortho_raw = along - dot(along, eye_way) * eye_way;
        if (dot(ortho_raw, ortho_raw) < 1e-20) {
            continue;
        }
        let ortho = normalize(ortho_raw);
        let axis = normalize(cross(ortho, eye_way));
        let projected = normal - axis * dot(normal, axis);
        let projected_length = length(projected);
        if (projected_length < 1e-6) {
            continue;
        }
        let normal_sign = select(-1.0, 1.0, dot(ortho, projected) >= 0.0);
        let normal_cosine = clamp(dot(projected, eye_way) / projected_length, 0.0, 1.0);
        let normal_angle = normal_sign * acos(normal_cosine);
        var covered = 0u;
        var slice_light = vec3<f32>(0.0);
        for (var step = 0u; step < STEPS; step = step + 1u) {
            let share = (f32(step) + jitter) / f32(STEPS);
            let offset = direction * (1.0 + share * share * (reach - 1.0));
            // (the step's footprint in the last picture: the level its light is read at)
            let spacing = max(2.0 * share * (reach - 1.0) / f32(STEPS), 1.0) * kept_per_view;
            let level = u32(clamp(round(log2(max(spacing, 1.0))), 0.0, last_level));
            for (var way = 0; way < 2; way = way + 1) {
                let place = at + offset * f32(1 - 2 * way);
                let sample_texel = vec2<i32>(floor(place));
                let sample_depth = depth_at(sample_texel);
                if (sample_depth >= 1.0) {
                    continue;
                }
                let sample_at = vec2<f32>(sample_texel) + vec2<f32>(0.5);
                let front = world_at(sample_at, sample_depth);
                let delta = front - centre;
                let distance = length(delta);
                if (distance < 1e-6 || distance > radius) {
                    continue;
                }
                // where the last picture saw it: a surface it did not see is left to the
                // ambient, neither covering nor lighting
                let previous = ssgi.previous * vec4<f32>(front, 1.0);
                if (previous.w <= 1e-6) {
                    continue;
                }
                let unit = vec2<f32>(previous.x / previous.w * 0.5 + 0.5, 0.5 - previous.y / previous.w * 0.5);
                if (any(unit < vec2<f32>(0.0)) || any(unit >= vec2<f32>(1.0))) {
                    continue;
                }
                // the slab from its front to `thickness` behind it, away from the eye
                let sample_eye = toward_eye(sample_at, front);
                let back = front - sample_eye * thickness;
                let front_place = sector_place(slice_angle(delta, ortho, eye_way) - normal_angle);
                let back_place = sector_place(slice_angle(back - centre, ortho, eye_way) - normal_angle);
                let low = min(front_place, back_place);
                let high = max(front_place, back_place);
                let mask = sector_bits(u32(round(low * f32(SECTORS))), u32(round(high * f32(SECTORS))));
                let fresh = mask & ~covered;
                if (fresh != 0u) {
                    // its light toward here, if its front faces this way (its back gives none)
                    let sample_normal = normal_at(sample_texel, front, sample_eye);
                    let facing = smoothstep(0.0, 0.2, dot(sample_normal, -delta / distance));
                    if (facing > 0.0) {
                        let share_of = f32(countOneBits(fresh)) / f32(SECTORS);
                        slice_light = slice_light + kept_light(unit, level) * (facing * share_of);
                    }
                }
                covered = covered | mask;
            }
        }
        light = light + projected_length * slice_light;
        open = open + projected_length * (1.0 - f32(countOneBits(covered)) / f32(SECTORS));
        weights = weights + projected_length;
    }
    if (weights <= 0.0) {
        gathered[slot] = open_sky;
        return;
    }
    gathered[slot] = packed(vec4<f32>(light / weights, clamp(open / weights, 0.0, 1.0)));
}

// the 5 × 5 blur, GTAO's: each neighbour weighed by how near it lies to the texel's own plane
@compute @workgroup_size(8, 8)
fn denoise(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = vec2<i32>(id.xy);
    let side = grid_side();
    if (grid.x >= side || grid.y >= side) {
        return;
    }
    let slot = u32(grid.y * side + grid.x);
    let texel = grid * GRID_SCALE;
    let depth = depth_at(texel);
    if (depth >= 1.0) {
        found[slot] = packed(vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    let at = vec2<f32>(texel) + vec2<f32>(0.5);
    let centre = world_at(at, depth);
    let eye_way = toward_eye(at, centre);
    let normal = normal_at(texel, centre, eye_way);
    let texel_span = length(world_at(at + vec2<f32>(f32(GRID_SCALE), 0.0), depth) - centre);
    let tolerance = 2.0 * texel_span / max(abs(dot(normal, eye_way)), 0.2) + 1e-4;
    var total = vec4<f32>(0.0);
    var weights = 0.0;
    for (var row = -2; row <= 2; row = row + 1) {
        for (var column = -2; column <= 2; column = column + 1) {
            let neighbour = grid + vec2<i32>(column, row);
            if (any(neighbour < vec2<i32>(0)) || any(neighbour >= vec2<i32>(side))) {
                continue;
            }
            let neighbour_texel = neighbour * GRID_SCALE;
            let neighbour_depth = depth_at(neighbour_texel);
            if (neighbour_depth >= 1.0) {
                continue;
            }
            let place = world_at(vec2<f32>(neighbour_texel) + vec2<f32>(0.5), neighbour_depth);
            let off_plane = abs(dot(place - centre, normal)) / tolerance;
            let weight = 1.0 / (1.0 + off_plane * off_plane * off_plane * off_plane);
            total = total + weight * unpacked(gathered[u32(neighbour.y * side + neighbour.x)]);
            weights = weights + weight;
        }
    }
    found[slot] = packed(select(vec4<f32>(0.0, 0.0, 0.0, 1.0), total / weights, weights > 0.0));
}
"#;

/// The passes' pipelines and their group's layout, made the first frame any scene has `:ssgi`.
pub(super) struct SsgiPipelines {
    layout: wgpu::BindGroupLayout,
    gather: wgpu::ComputePipeline,
    denoise: wgpu::ComputePipeline,
}

impl SsgiPipelines {
    pub(super) fn new(device: &wgpu::Device) -> SsgiPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("screen-space global illumination"),
            source: wgpu::ShaderSource::Wgsl(SSGI_SRC.into()),
        });
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("screen-space global illumination"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage(2, true),
                storage(3, false),
                storage(4, false),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("screen-space global illumination"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("screen-space global illumination"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        SsgiPipelines {
            gather: pipeline("gather"),
            denoise: pipeline("denoise"),
            layout,
        }
    }
}

/// A scene's grid (ADR-898), made at its depth view's side while it has `:ssgi`: the uniform,
/// the grid as gathered and as blurred.
pub(super) struct SsgiTarget {
    /// The depth view's side it was made for.
    pub(super) side: u32,
    uniform: wgpu::Buffer,
    gathered: wgpu::Buffer,
    /// What the colour pass reads (`MESH_SRC`'s `ssgi_light`).
    pub(super) found: wgpu::Buffer,
}

impl SsgiTarget {
    pub(super) fn new(device: &wgpu::Device, side: u32) -> SsgiTarget {
        let grid = u64::from(grid_side(side));
        // (made open: no light found, nothing covered, so a frame whose passes were not
        // recorded reads the picture as without the key)
        let grid_buffer = |label| {
            use wgpu::util::DeviceExt;
            let open: Vec<u8> = (0..grid * grid).flat_map(|_| OPEN_TEXEL).collect();
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: &open,
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        SsgiTarget {
            side,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("screen-space global illumination"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            gathered: grid_buffer("screen-space global illumination, gathered"),
            found: grid_buffer("screen-space global illumination, blurred"),
        }
    }

    /// Records the two passes over `depth`, the view's depth layer, seen through `view_proj`,
    /// reading `kept` (the last frame's light, as `held` says it was drawn). With no inverse to
    /// the matrix nothing is recorded, and the grid holds what it held (open when made).
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &SsgiPipelines,
        depth: &wgpu::TextureView,
        view_proj: &[f32; 16],
        settings: crate::host::gui::mesh::Ssgi,
        kept: &wgpu::Buffer,
        held: &super::ssr::History,
        turns: [f32; 2],
    ) {
        let Some(bytes) = uniform(view_proj, settings.radius, self.side, held, turns) else {
            return;
        };
        queue.write_buffer(&self.uniform, 0, &bytes);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("screen-space global illumination"),
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: kept.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.gathered.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.found.as_entire_binding(),
                },
            ],
        });
        let groups = grid_side(self.side).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("screen-space global illumination"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &group, &[]);
        pass.set_pipeline(&pipelines.gather);
        pass.dispatch_workgroups(groups, groups, 1);
        pass.set_pipeline(&pipelines.denoise);
        pass.dispatch_workgroups(groups, groups, 1);
    }
}
