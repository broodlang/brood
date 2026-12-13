//! ADR-885: a scene's ground-truth ambient occlusion (`:gtao`; Jimenez, Wu, Pesce and Jarabo,
//! "Practical Real-Time Strategies for Accurate Indirect Occlusion", SIGGRAPH 2016, in the form
//! Intel's XeGTAO gives it). The camera's depth view (the shadow plan's `occlusion` view, drawn by
//! the shadow pass) is read by two compute passes before the colour pass. The first finds, for
//! each texel of a grid over the view (the view's own texels, or every second one past
//! [`HALF_FROM`]), the horizons either side of it along `SLICES` directions turned by a 4 × 4
//! pattern, and integrates the cosine-weighted visibility between them against the normal the
//! depth gives there. The second blurs the grid 5 × 5 by how near each neighbour lies to the
//! texel's own plane, so the pattern averages away and no occlusion crosses a silhouette. The
//! colour pass then reads the grid at the fragment (`gtao_here` in `MESH_SRC`, group 0 binding
//! 12, a storage buffer: the fragment stage's sampled textures are all taken) and darkens its
//! ambient and probe light by it, given back by its own colour (GTAO's multi-bounce fit), never
//! its lights.

/// The view's side past which the grid is half its size: a 1920 × 1080 picture's view (1920
/// texels) is integrated at 960², a quarter of the work, and its fine creases are the contact
/// shadows' and the occlusion maps' to show.
pub(super) const HALF_FROM: u32 = 1024;

/// How many texels of the view a grid texel stands for along each side.
pub(super) fn grid_scale(side: u32) -> u32 {
    if side > HALF_FROM { 2 } else { 1 }
}

/// The grid's side for a view of `side` texels.
pub(super) fn grid_side(side: u32) -> u32 {
    side.div_ceil(grid_scale(side))
}

/// The passes' uniform's bytes: the view's view-projection and its inverse, then the radius,
/// the view's side, the grid's scale and side, then the frame's turns (`turns`).
pub(super) const UNIFORM_BYTES: u64 = (16 + 16 + 4 + 4) * 4;

/// The passes' uniform for a view of `side` texels seen through `view_proj` (`None` when the
/// matrix has no inverse: no occlusion is found then). `turns` turns the 4 × 4 pattern's slices
/// by that share of a sixteenth of the angle between two and moves the steps' offset by its
/// second, each 0 … 1: zeros, the pattern as it is, in a frame drawn once; a scene resolved over
/// time (`:temporal`, ADR-884) gives each frame its own (`temporal::occlusion_turns`), so its
/// history averages sixteen times the angles the blur's 5 × 5 holds.
pub(super) fn uniform(
    view_proj: &[f32; 16],
    radius: f32,
    side: u32,
    turns: [f32; 2],
) -> Option<Vec<u8>> {
    let inverse = super::subsurface::inverse(view_proj)?;
    let floats: Vec<f32> = view_proj
        .iter()
        .chain(inverse.iter())
        .copied()
        .chain([
            radius,
            side as f32,
            grid_scale(side) as f32,
            grid_side(side) as f32,
            turns[0],
            turns[1],
            0.0,
            0.0,
        ])
        .collect();
    Some(
        floats
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect(),
    )
}

/// The horizon pass (`horizons`) and the blur (`denoise`), one module, one group: the view's
/// depth layer, the uniform, the grid as integrated and the grid as blurred (what the colour
/// pass reads).
pub(super) const GTAO_SRC: &str = r#"
struct GtaoU {
    view_proj: mat4x4<f32>,
    inverse_view_proj: mat4x4<f32>,
    settings: vec4<f32>,        // radius (metres), the view's side (texels), the grid's scale, its side
    turns: vec4<f32>,           // the frame's turn of the slices and offset of the steps, 0 … 1 (ADR-884)
};
@group(0) @binding(0) var depth_in: texture_depth_2d;
@group(0) @binding(1) var<uniform> gtao: GtaoU;
@group(0) @binding(2) var<storage, read_write> integrated: array<f32>;
@group(0) @binding(3) var<storage, read_write> visibility: array<f32>;

const PI: f32 = 3.14159265;
const HALF_PI: f32 = 1.57079633;
// the directions a texel's horizons are found along, and the steps each side of it along each
const SLICES: u32 = 4u;
const STEPS: u32 = 8u;
// the farthest a step lies from its texel, in the view's texels: a camera at the skin does not
// read the whole view for every texel
const MAX_REACH_TEXELS: f32 = 256.0;
// the share of the radius over which an occluder's weight falls to none (XeGTAO's 0.615): one
// at the radius's edge counts for nothing, so the occlusion does not stop at a hard ring
const FALLOFF_SHARE: f32 = 0.615;

fn view_side() -> i32 {
    return i32(gtao.settings.y);
}
fn grid_scale() -> i32 {
    return i32(gtao.settings.z);
}
fn grid_side() -> i32 {
    return i32(gtao.settings.w);
}

// where in the world the view's continuous texel place `at` (a texel's centre at its index
// + 0.5) holds a surface at clip depth `depth`
fn world_at(at: vec2<f32>, depth: f32) -> vec3<f32> {
    let unit = at / f32(view_side());
    let clip = vec4<f32>(unit.x * 2.0 - 1.0, 1.0 - unit.y * 2.0, depth, 1.0);
    let world = gtao.inverse_view_proj * clip;
    return world.xyz / world.w;
}

// the view's depth at a texel (1, the far plane, outside it: nothing there)
fn depth_at(texel: vec2<i32>) -> f32 {
    if (any(texel < vec2<i32>(0)) || any(texel >= vec2<i32>(view_side()))) {
        return 1.0;
    }
    return textureLoad(depth_in, texel, 0);
}

// where `world` falls in the view, in its continuous texels
fn texel_of(world: vec3<f32>) -> vec2<f32> {
    let clip = gtao.view_proj * vec4<f32>(world, 1.0);
    let unit = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    return unit * f32(view_side());
}

// the unit way from `world` toward the camera, for a perspective view or an orthographic one
// alike: toward where the same texel lies on the near plane
fn toward_eye(at: vec2<f32>, world: vec3<f32>) -> vec3<f32> {
    let near = world_at(at, 0.0);
    let way = near - world;
    let length_of = length(way);
    if (length_of < 1e-9) {
        return vec3<f32>(0.0, 0.0, 1.0);
    }
    return way / length_of;
}

// the surface's normal at a texel, from its depth and its neighbours' (each axis taken toward
// the nearer neighbour, so a silhouette's far side does not tilt it), turned toward the eye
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

// the view's texel a grid texel stands for
fn texel_of_grid(grid: vec2<i32>) -> vec2<i32> {
    return grid * grid_scale();
}

// a 4 × 4 ordered pattern (Bayer's), 0 … 15: each texel of a block of sixteen turns its slices
// by a sixteenth of the angle between two, so the blur's 5 × 5 holds every turn
fn pattern(grid: vec2<i32>) -> f32 {
    let x = u32(grid.x) & 3u;
    let y = u32(grid.y) & 3u;
    let bits = (x ^ y);
    let index = ((bits & 1u) << 3u) | ((x & 1u) << 2u) | ((bits & 2u)) | ((x & 2u) >> 1u);
    return f32(index);
}

@compute @workgroup_size(8, 8)
fn horizons(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = vec2<i32>(id.xy);
    let side = grid_side();
    if (grid.x >= side || grid.y >= side) {
        return;
    }
    let slot = u32(grid.y * side + grid.x);
    let texel = texel_of_grid(grid);
    let depth = depth_at(texel);
    if (depth >= 1.0) {
        integrated[slot] = 1.0;
        return;
    }
    let at = vec2<f32>(texel) + vec2<f32>(0.5);
    let centre = world_at(at, depth);
    let eye_way = toward_eye(at, centre);
    let normal = normal_at(texel, centre, eye_way);
    let radius = gtao.settings.x;
    // the radius in the view's texels here: a point the radius across the eye's way
    var helper = vec3<f32>(0.0, 1.0, 0.0);
    if (abs(eye_way.y) > 0.9) {
        helper = vec3<f32>(1.0, 0.0, 0.0);
    }
    let sideways = normalize(cross(eye_way, helper));
    let reach = min(length(texel_of(centre + sideways * radius) - at), MAX_REACH_TEXELS);
    if (reach < 1.0) {
        // (the radius under a texel: nothing within it can be told from the surface itself)
        integrated[slot] = 1.0;
        return;
    }
    let falloff_range = FALLOFF_SHARE * radius;
    let falloff_from = radius * (1.0 - FALLOFF_SHARE);
    let falloff_scale = -1.0 / falloff_range;
    let falloff_offset = falloff_from / falloff_range + 1.0;
    // (and the frame's share of a sixteenth more, under `:temporal`, ADR-884: none otherwise)
    let turn = (pattern(grid) + 0.5 + gtao.turns.x) / 16.0;
    // the steps' own offset, interleaved gradient noise (Jimenez 2014) at the grid texel, moved
    // by the frame's (none without `:temporal`)
    let jitter = fract(
        52.9829189 * fract(dot(vec2<f32>(grid), vec2<f32>(0.06711056, 0.00583715))) + gtao.turns.y
    );
    var seen = 0.0;
    for (var slice = 0u; slice < SLICES; slice = slice + 1u) {
        let angle = (f32(slice) + turn) * PI / f32(SLICES);
        let direction = vec2<f32>(cos(angle), sin(angle));
        // the slice's plane: the eye's way and the way a texel along `direction` lies in the world
        let along = world_at(at + direction, depth) - centre;
        let ortho_raw = along - dot(along, eye_way) * eye_way;
        if (dot(ortho_raw, ortho_raw) < 1e-20) {
            seen = seen + 1.0;
            continue;
        }
        let ortho = normalize(ortho_raw);
        let axis = normalize(cross(ortho, eye_way));
        let projected = normal - axis * dot(normal, axis);
        let projected_length = length(projected);
        if (projected_length < 1e-6) {
            seen = seen + 1.0;
            continue;
        }
        let normal_sign = select(-1.0, 1.0, dot(ortho, projected) >= 0.0);
        let normal_cosine = clamp(dot(projected, eye_way) / projected_length, 0.0, 1.0);
        let normal_angle = normal_sign * acos(normal_cosine);
        // each side's horizon starts at the surface's own plane
        let low_ahead = cos(normal_angle + HALF_PI);
        let low_behind = cos(normal_angle - HALF_PI);
        var horizon_ahead = low_ahead;
        var horizon_behind = low_behind;
        for (var step = 0u; step < STEPS; step = step + 1u) {
            let share = (f32(step) + jitter) / f32(STEPS);
            // (denser near the texel, where an occluder hides most of its sky)
            let offset = direction * (1.0 + share * share * (reach - 1.0));
            for (var way = 0; way < 2; way = way + 1) {
                let place = at + offset * f32(1 - 2 * way);
                let sample_texel = vec2<i32>(floor(place));
                let sample_depth = depth_at(sample_texel);
                if (sample_depth >= 1.0) {
                    continue;
                }
                let delta = world_at(vec2<f32>(sample_texel) + vec2<f32>(0.5), sample_depth) - centre;
                let distance = length(delta);
                if (distance < 1e-6) {
                    continue;
                }
                let weight = clamp(distance * falloff_scale + falloff_offset, 0.0, 1.0);
                let cosine = dot(delta / distance, eye_way);
                if (way == 0) {
                    horizon_ahead = max(horizon_ahead, mix(low_ahead, cosine, weight));
                } else {
                    horizon_behind = max(horizon_behind, mix(low_behind, cosine, weight));
                }
            }
        }
        // the two horizons' angles from the eye's way, held within the hemisphere over the normal
        let ahead = normal_angle + clamp(acos(clamp(horizon_ahead, -1.0, 1.0)) - normal_angle, -HALF_PI, HALF_PI);
        let behind = normal_angle + clamp(-acos(clamp(horizon_behind, -1.0, 1.0)) - normal_angle, -HALF_PI, HALF_PI);
        // the cosine-weighted visibility between them, the paper's closed form for each arc
        let sine = sin(normal_angle);
        let arc_ahead = (normal_cosine + 2.0 * ahead * sine - cos(2.0 * ahead - normal_angle)) * 0.25;
        let arc_behind = (normal_cosine + 2.0 * behind * sine - cos(2.0 * behind - normal_angle)) * 0.25;
        seen = seen + projected_length * (arc_ahead + arc_behind);
    }
    integrated[slot] = clamp(seen / f32(SLICES), 0.0, 1.0);
}

// the 5 × 5 blur: each neighbour weighed by how near it lies to the texel's own plane, against
// what two of the grid's texels span there (a step across a silhouette or off a crease's far
// wall counts for next to nothing); nothing where the view holds nothing
@compute @workgroup_size(8, 8)
fn denoise(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = vec2<i32>(id.xy);
    let side = grid_side();
    if (grid.x >= side || grid.y >= side) {
        return;
    }
    let slot = u32(grid.y * side + grid.x);
    let texel = texel_of_grid(grid);
    let depth = depth_at(texel);
    if (depth >= 1.0) {
        visibility[slot] = 1.0;
        return;
    }
    let at = vec2<f32>(texel) + vec2<f32>(0.5);
    let centre = world_at(at, depth);
    let eye_way = toward_eye(at, centre);
    let normal = normal_at(texel, centre, eye_way);
    let texel_span = length(world_at(at + vec2<f32>(f32(grid_scale()), 0.0), depth) - centre);
    let tolerance = 2.0 * texel_span / max(abs(dot(normal, eye_way)), 0.2) + 1e-4;
    var total = 0.0;
    var weights = 0.0;
    for (var row = -2; row <= 2; row = row + 1) {
        for (var column = -2; column <= 2; column = column + 1) {
            let neighbour = grid + vec2<i32>(column, row);
            if (any(neighbour < vec2<i32>(0)) || any(neighbour >= vec2<i32>(side))) {
                continue;
            }
            let neighbour_texel = texel_of_grid(neighbour);
            let neighbour_depth = depth_at(neighbour_texel);
            if (neighbour_depth >= 1.0) {
                continue;
            }
            let place = world_at(vec2<f32>(neighbour_texel) + vec2<f32>(0.5), neighbour_depth);
            let off_plane = abs(dot(place - centre, normal)) / tolerance;
            let weight = 1.0 / (1.0 + off_plane * off_plane * off_plane * off_plane);
            total = total + weight * integrated[u32(neighbour.y * side + neighbour.x)];
            weights = weights + weight;
        }
    }
    visibility[slot] = select(1.0, total / weights, weights > 0.0);
}
"#;

/// The passes' pipelines and their group's layout, made with the mesh pipelines.
pub(super) struct GtaoPipelines {
    pub(super) layout: wgpu::BindGroupLayout,
    horizons: wgpu::ComputePipeline,
    denoise: wgpu::ComputePipeline,
}

impl GtaoPipelines {
    pub(super) fn new(device: &wgpu::Device) -> GtaoPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ground-truth occlusion"),
            source: wgpu::ShaderSource::Wgsl(GTAO_SRC.into()),
        });
        let storage = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ground-truth occlusion"),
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
                storage(2),
                storage(3),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ground-truth occlusion"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ground-truth occlusion"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        GtaoPipelines {
            horizons: pipeline("horizons"),
            denoise: pipeline("denoise"),
            layout,
        }
    }
}

/// A scene's grid (ADR-885), made at its depth view's side while it has `:gtao`: the uniform,
/// the grid as integrated and as blurred.
pub(super) struct GtaoTarget {
    /// The depth view's side it was made for.
    pub(super) side: u32,
    uniform: wgpu::Buffer,
    integrated: wgpu::Buffer,
    /// What the colour pass reads (`MESH_SRC`'s `gtao_visibility`).
    pub(super) visibility: wgpu::Buffer,
}

impl GtaoTarget {
    pub(super) fn new(device: &wgpu::Device, side: u32) -> GtaoTarget {
        let grid = u64::from(grid_side(side));
        let grid_buffer = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: grid * grid * 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        GtaoTarget {
            side,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ground-truth occlusion"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            integrated: grid_buffer("ground-truth occlusion, integrated"),
            visibility: grid_buffer("ground-truth occlusion, blurred"),
        }
    }

    /// Records the two passes over `depth`, the view's depth layer, seen through `view_proj`,
    /// the pattern turned by `turns` (`uniform`).
    /// With no inverse to the matrix, the grid is left as it was (and is cleared to open once,
    /// when made, by the caller).
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &GtaoPipelines,
        depth: &wgpu::TextureView,
        view_proj: &[f32; 16],
        radius: f32,
        turns: [f32; 2],
    ) {
        let Some(bytes) = uniform(view_proj, radius, self.side, turns) else {
            return;
        };
        queue.write_buffer(&self.uniform, 0, &bytes);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ground-truth occlusion"),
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
                    resource: self.integrated.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.visibility.as_entire_binding(),
                },
            ],
        });
        let groups = grid_side(self.side).div_ceil(8);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("ground-truth occlusion"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &group, &[]);
        pass.set_pipeline(&pipelines.horizons);
        pass.dispatch_workgroups(groups, groups, 1);
        pass.set_pipeline(&pipelines.denoise);
        pass.dispatch_workgroups(groups, groups, 1);
    }
}
