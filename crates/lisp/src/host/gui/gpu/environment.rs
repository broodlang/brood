//! ADR-892: a scene's captured surroundings (`:environment`, `mesh::Environment`) made ready for
//! the colour pass, once for each map, the first frame a scene draws it. Three compute passes:
//! the map's box chain (each level half the one before, its texels averaged by the solid angle
//! each stands for, down to 4 × 2); its prefiltered levels (level 0 the map itself, each level
//! after the radiance a GGX lobe of the next roughness gathers round each direction, read from
//! the chain at the level the lobe's samples span: Karis's split sum with Křivánek and Colbert's
//! filtered importance sampling); and the nine SH coefficients of its light (`:ambient-sh`'s
//! basis), projected from the chain's level 64 texels wide. The coefficients lead the buffer the
//! colour pass reads (`environment_map` in `MESH_SRC`, group 0 binding 13, a storage buffer: the
//! fragment stage's sampled textures are all taken), the levels follow, row by row, three f32s a
//! texel. Its intensity and turn about the vertical are the scene's uniform's, so neither makes
//! the map again.

use std::collections::HashMap;

use crate::host::gui::mesh::{Environment, Scene};

/// How many prefiltered levels a map has: roughness 0, 0.2, … 1, the `k`th at `k / (LEVELS − 1)`.
pub(super) const LEVELS: u32 = 6;

/// The floats ahead of level 0: the nine coefficients, a vec4 each (rgb, 0).
pub(super) const HEADER_FLOATS: u32 = 36;

/// The narrowest a prefiltered level is made: a map narrower is kept at its own width.
pub(super) const NARROWEST_LEVEL: u32 = 64;

/// The chain's narrowest level.
const NARROWEST_CHAIN: u32 = 4;

/// One dispatch's settings, each at its own 256-byte slot (a dynamic offset's alignment).
const UNIFORM_SLOT: u64 = 256;

/// Prefiltered level `level`'s width for a map `width` texels wide (its height is half that).
pub(super) fn level_width(width: u32, level: u32) -> u32 {
    (width >> level).max(width.min(NARROWEST_LEVEL))
}

/// How many levels the box chain of a map `width` wide has, level 0 the map itself.
pub(super) fn chain_levels(width: u32) -> u32 {
    (0..)
        .take_while(|level| width >> level >= NARROWEST_CHAIN)
        .count() as u32
}

/// The chain level the coefficients are projected from: 64 texels wide, or the map itself.
pub(super) fn projected_level(width: u32) -> u32 {
    (0..chain_levels(width))
        .find(|level| width >> level <= NARROWEST_LEVEL)
        .unwrap_or(0)
}

/// The floats the prefiltered buffer holds for a map `width` wide: the coefficients, then every
/// level.
pub(super) fn prefiltered_floats(width: u32) -> u64 {
    u64::from(HEADER_FLOATS)
        + (0..LEVELS)
            .map(|level| {
                let side = u64::from(level_width(width, level));
                side * (side / 2) * 3
            })
            .sum::<u64>()
}

/// The floats the chain holds for a map `width` wide.
fn chain_floats(width: u32) -> u64 {
    (0..chain_levels(width))
        .map(|level| {
            let side = u64::from(width >> level);
            side * (side / 2) * 3
        })
        .sum()
}

/// The three passes, one module, one group: a dispatch's settings, the chain, the prefiltered
/// buffer.
pub(super) const ENVIRONMENT_SRC: &str = r#"
struct EnvironmentU {
    size: vec4<u32>,            // the map's width, its height, the level this dispatch makes, the chain's level count
};
@group(0) @binding(0) var<uniform> settings: EnvironmentU;
@group(0) @binding(1) var<storage, read_write> chain: array<f32>;
@group(0) @binding(2) var<storage, read_write> prefiltered: array<f32>;

const LEVELS: u32 = 6u;
const HEADER_FLOATS: u32 = 36u;
const NARROWEST_LEVEL: u32 = 64u;
const SAMPLES: u32 = 64u;
const PI: f32 = 3.14159265;

fn chain_width(level: u32) -> u32 {
    return settings.size.x >> level;
}

fn chain_start(level: u32) -> u32 {
    var start = 0u;
    for (var below = 0u; below < level; below = below + 1u) {
        let width = chain_width(below);
        start = start + width * (width / 2u) * 3u;
    }
    return start;
}

fn level_width(level: u32) -> u32 {
    return max(settings.size.x >> level, min(settings.size.x, NARROWEST_LEVEL));
}

fn level_start(level: u32) -> u32 {
    var start = HEADER_FLOATS;
    for (var below = 0u; below < level; below = below + 1u) {
        let width = level_width(below);
        start = start + width * (width / 2u) * 3u;
    }
    return start;
}

// `mesh::Environment::map_direction`: the map-frame way through `u` across and `v` down
fn map_direction(u: f32, v: f32) -> vec3<f32> {
    let around = 2.0 * PI * (u - 0.5);
    let down = PI * v;
    return vec3<f32>(sin(down) * sin(around), cos(down), -sin(down) * cos(around));
}

fn chain_texel(start: u32, width: u32, column: u32, row: u32) -> vec3<f32> {
    let at = start + (row * width + column) * 3u;
    return vec3<f32>(chain[at], chain[at + 1u], chain[at + 2u]);
}

// chain level `level` read bilinearly at the map-frame unit `way`: across its seam, held at its
// top and bottom rows
fn chain_bilinear(level: u32, way: vec3<f32>) -> vec3<f32> {
    let width = chain_width(level);
    let height = width / 2u;
    let start = chain_start(level);
    let u = 0.5 + atan2(way.x, -way.z) / (2.0 * PI);
    let v = acos(clamp(way.y, -1.0, 1.0)) / PI;
    let x = u * f32(width) - 0.5;
    let y = clamp(v * f32(height) - 0.5, 0.0, f32(height - 1u));
    let left = floor(x);
    let top = floor(y);
    let across = x - left;
    let down = y - top;
    let columns = vec2<u32>(u32(i32(left) + i32(width)) % width, u32(i32(left) + 1 + i32(width)) % width);
    let rows = vec2<u32>(u32(top), min(u32(top) + 1u, height - 1u));
    let upper = mix(chain_texel(start, width, columns.x, rows.x), chain_texel(start, width, columns.y, rows.x), across);
    let lower = mix(chain_texel(start, width, columns.x, rows.y), chain_texel(start, width, columns.y, rows.y), across);
    return mix(upper, lower, down);
}

// the chain between its levels at `level`
fn chain_at(level: f32, way: vec3<f32>) -> vec3<f32> {
    let last = f32(settings.size.w - 1u);
    let held = clamp(level, 0.0, last);
    let lower = floor(held);
    let near = chain_bilinear(u32(lower), way);
    if (held - lower <= 0.0) {
        return near;
    }
    return mix(near, chain_bilinear(u32(lower) + 1u, way), held - lower);
}

// the box chain's level `settings.size.z` from the one before: each texel the four under it,
// each row weighed by the solid angle its texels stand for (sin θ at its middle)
@compute @workgroup_size(8, 8)
fn shrink(@builtin(global_invocation_id) id: vec3<u32>) {
    let level = settings.size.z;
    let width = chain_width(level);
    let height = width / 2u;
    if (id.x >= width || id.y >= height) {
        return;
    }
    let below_width = chain_width(level - 1u);
    let below_height = below_width / 2u;
    let below = chain_start(level - 1u);
    var sum = vec3<f32>(0.0);
    var weights = 0.0;
    for (var row = 0u; row < 2u; row = row + 1u) {
        let at_row = id.y * 2u + row;
        let weight = sin(PI * (f32(at_row) + 0.5) / f32(below_height));
        for (var column = 0u; column < 2u; column = column + 1u) {
            sum = sum + weight * chain_texel(below, below_width, id.x * 2u + column, at_row);
        }
        weights = weights + 2.0 * weight;
    }
    let at = chain_start(level) + (id.y * width + id.x) * 3u;
    let average = sum / max(weights, 1e-8);
    chain[at] = average.r;
    chain[at + 1u] = average.g;
    chain[at + 2u] = average.b;
}

fn radical_inverse(index: u32) -> f32 {
    var bits = index;
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return f32(bits) * 2.3283064365386963e-10;
}

// prefiltered level `settings.size.z`: level 0 the map as it is; each after it the radiance a GGX
// lobe of roughness k / (LEVELS − 1) (α its square) about each texel's way gathers, the normal
// and the eye taken along that way (the split sum's), each of its `SAMPLES` read from the chain
// at the level as wide as the solid angle the sample stands for
@compute @workgroup_size(8, 8)
fn prefilter(@builtin(global_invocation_id) id: vec3<u32>) {
    let level = settings.size.z;
    let width = level_width(level);
    let height = width / 2u;
    if (id.x >= width || id.y >= height) {
        return;
    }
    let way = map_direction((f32(id.x) + 0.5) / f32(width), (f32(id.y) + 0.5) / f32(height));
    var out = vec3<f32>(0.0);
    if (level == 0u) {
        out = chain_texel(0u, width, id.x, id.y);
    } else {
        let roughness = f32(level) / f32(LEVELS - 1u);
        let alpha = roughness * roughness;
        let alpha_squared = alpha * alpha;
        var helper = vec3<f32>(0.0, 1.0, 0.0);
        if (abs(way.y) > 0.999) {
            helper = vec3<f32>(1.0, 0.0, 0.0);
        }
        let tangent = normalize(cross(helper, way));
        let bitangent = cross(way, tangent);
        // the solid angle a texel of the map stands for, on average
        let texel_angle = 4.0 * PI / f32(settings.size.x * settings.size.y);
        var sum = vec3<f32>(0.0);
        var weights = 0.0;
        for (var index = 0u; index < SAMPLES; index = index + 1u) {
            let first = (f32(index) + 0.5) / f32(SAMPLES);
            let second = radical_inverse(index);
            let cos_half = sqrt((1.0 - second) / (1.0 + (alpha_squared - 1.0) * second));
            let sin_half = sqrt(max(1.0 - cos_half * cos_half, 0.0));
            let turn = 2.0 * PI * first;
            let half_way = normalize(tangent * (sin_half * cos(turn)) + bitangent * (sin_half * sin(turn)) + way * cos_half);
            let toward = 2.0 * dot(way, half_way) * half_way - way;
            let facing = dot(way, toward);
            if (facing <= 0.0) {
                continue;
            }
            // GGX's density of the half way, the light's way's a quarter of it (N = V)
            let lobe = cos_half * cos_half * (alpha_squared - 1.0) + 1.0;
            let distribution = alpha_squared / (PI * lobe * lobe);
            let density = distribution / 4.0;
            let sample_angle = 1.0 / (f32(SAMPLES) * density + 1e-6);
            let read_level = 0.5 * log2(sample_angle / texel_angle) + 1.0;
            sum = sum + chain_at(read_level, toward) * facing;
            weights = weights + facing;
        }
        out = sum / max(weights, 1e-8);
    }
    let at = level_start(level) + (id.y * width + id.x) * 3u;
    prefiltered[at] = out.r;
    prefiltered[at + 1u] = out.g;
    prefiltered[at + 2u] = out.b;
}

var<workgroup> partial: array<vec4<f32>, 576>;

// the nine SH coefficients of the map's light (`:ambient-sh`'s basis and order, in the map's own
// frame: the colour pass turns the normal into it), from chain level `settings.size.z`, each
// texel by the solid angle it stands for; 64 threads, each its share of the texels, then summed
@compute @workgroup_size(64)
fn project(@builtin(local_invocation_index) thread: u32) {
    let level = settings.size.z;
    let width = chain_width(level);
    let height = width / 2u;
    let start = chain_start(level);
    var sums: array<vec3<f32>, 9>;
    for (var index = thread; index < width * height; index = index + 64u) {
        let column = index % width;
        let row = index / width;
        let v = (f32(row) + 0.5) / f32(height);
        let way = map_direction((f32(column) + 0.5) / f32(width), v);
        let angle = (2.0 * PI / f32(width)) * (PI / f32(height)) * sin(PI * v);
        let light = chain_texel(start, width, column, row) * angle;
        let x = way.x;
        let y = way.y;
        let z = way.z;
        sums[0] = sums[0] + light * 0.282095;
        sums[1] = sums[1] + light * (0.488603 * y);
        sums[2] = sums[2] + light * (0.488603 * z);
        sums[3] = sums[3] + light * (0.488603 * x);
        sums[4] = sums[4] + light * (1.092548 * x * y);
        sums[5] = sums[5] + light * (1.092548 * y * z);
        sums[6] = sums[6] + light * (0.315392 * (3.0 * z * z - 1.0));
        sums[7] = sums[7] + light * (1.092548 * x * z);
        sums[8] = sums[8] + light * (0.546274 * (x * x - y * y));
    }
    for (var coefficient = 0u; coefficient < 9u; coefficient = coefficient + 1u) {
        partial[thread * 9u + coefficient] = vec4<f32>(sums[coefficient], 0.0);
    }
    workgroupBarrier();
    if (thread < 9u) {
        var total = vec3<f32>(0.0);
        for (var other = 0u; other < 64u; other = other + 1u) {
            total = total + partial[other * 9u + thread].rgb;
        }
        prefiltered[thread * 4u] = total.r;
        prefiltered[thread * 4u + 1u] = total.g;
        prefiltered[thread * 4u + 2u] = total.b;
        prefiltered[thread * 4u + 3u] = 0.0;
    }
}
"#;

/// The passes' pipelines and their group's layout, made the first frame any scene has a map.
struct EnvironmentPipelines {
    layout: wgpu::BindGroupLayout,
    shrink: wgpu::ComputePipeline,
    prefilter: wgpu::ComputePipeline,
    project: wgpu::ComputePipeline,
}

impl EnvironmentPipelines {
    fn new(device: &wgpu::Device) -> EnvironmentPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("environment"),
            source: wgpu::ShaderSource::Wgsl(ENVIRONMENT_SRC.into()),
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
            label: Some("environment"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                storage(1),
                storage(2),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("environment"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("environment"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        EnvironmentPipelines {
            shrink: pipeline("shrink"),
            prefilter: pipeline("prefilter"),
            project: pipeline("project"),
            layout,
        }
    }
}

/// One map on the card: what the colour pass reads, made once.
struct EnvironmentMap {
    prefiltered: wgpu::Buffer,
}

impl EnvironmentMap {
    /// Uploads `environment`'s texels and records the three passes' dispatches that make it into
    /// `pass`.
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'_>,
        pipelines: &EnvironmentPipelines,
        environment: &Environment,
    ) -> EnvironmentMap {
        let width = environment.width;
        let storage = |label, floats: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: floats * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let chain = storage("environment chain", chain_floats(width));
        let prefiltered = storage("environment", prefiltered_floats(width));
        let source: Vec<u8> = environment
            .radiance
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        queue.write_buffer(&chain, 0, &source);
        // one slot a level, read by the dispatch that makes it
        let chain_count = chain_levels(width);
        let slots = chain_count.max(LEVELS);
        let mut settings = vec![0u8; (u64::from(slots) * UNIFORM_SLOT) as usize];
        for level in 0..slots {
            let at = (u64::from(level) * UNIFORM_SLOT) as usize;
            for (offset, word) in [width, width / 2, level, chain_count].iter().enumerate() {
                settings[at + offset * 4..at + offset * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("environment settings"),
            size: settings.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform, 0, &settings);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("environment"),
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniform,
                        offset: 0,
                        size: wgpu::BufferSize::new(16),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: chain.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: prefiltered.as_entire_binding(),
                },
            ],
        });
        let slot = |level: u32| (u64::from(level) * UNIFORM_SLOT) as u32;
        pass.set_pipeline(&pipelines.shrink);
        for level in 1..chain_count {
            let side = width >> level;
            pass.set_bind_group(0, &group, &[slot(level)]);
            pass.dispatch_workgroups(side.div_ceil(8), (side / 2).div_ceil(8), 1);
        }
        pass.set_pipeline(&pipelines.prefilter);
        for level in 0..LEVELS {
            let side = level_width(width, level);
            pass.set_bind_group(0, &group, &[slot(level)]);
            pass.dispatch_workgroups(side.div_ceil(8), (side / 2).div_ceil(8), 1);
        }
        pass.set_pipeline(&pipelines.project);
        pass.set_bind_group(0, &group, &[slot(projected_level(width))]);
        pass.dispatch_workgroups(1, 1, 1);
        EnvironmentMap { prefiltered }
    }
}

/// Every map the frame's scenes draw, by digest, and what a scene without one binds.
pub(super) struct EnvironmentMaps {
    pipelines: Option<EnvironmentPipelines>,
    maps: HashMap<[u8; 32], EnvironmentMap>,
    /// One header of zero coefficients and no texels.
    none: wgpu::Buffer,
}

impl EnvironmentMaps {
    pub(super) fn new(device: &wgpu::Device) -> EnvironmentMaps {
        EnvironmentMaps {
            pipelines: None,
            maps: HashMap::new(),
            none: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("no environment"),
                size: u64::from(HEADER_FLOATS) * 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
        }
    }

    /// Makes every map `scenes` draw that the card has not (its passes recorded into `encoder`,
    /// ahead of everything else this frame, timed by `timer` when it stamps the frame, ADR-895),
    /// and lets go of those none of them draws.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        scenes: &[std::sync::Arc<Scene>],
        mut timer: Option<&mut super::scene_timer::SceneTimer>,
    ) {
        let drawn: Vec<&Environment> = scenes
            .iter()
            .filter_map(|scene| scene.environment.as_ref())
            .collect();
        self.maps.retain(|digest, _| {
            drawn
                .iter()
                .any(|environment| environment.digest == *digest)
        });
        let new: Vec<&Environment> = drawn
            .into_iter()
            .filter(|environment| !self.maps.contains_key(&environment.digest))
            .collect();
        if new.is_empty() {
            return;
        }
        let pipelines = self
            .pipelines
            .get_or_insert_with(|| EnvironmentPipelines::new(device));
        // (every new map's passes in one compute pass, its first and last stamped)
        let stamps = timer.as_mut().and_then(|timer| timer.environment_stamps());
        let timestamp_writes = stamps
            .zip(timer.as_ref())
            .map(|(pair, timer)| timer.compute_writes(pair));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("environment"),
            timestamp_writes,
        });
        for environment in new {
            let map = EnvironmentMap::new(device, queue, &mut pass, pipelines, environment);
            self.maps.insert(environment.digest, map);
        }
    }

    /// What `environment_map` reads for a scene with `environment`, or without one.
    pub(super) fn buffer(&self, environment: Option<&Environment>) -> &wgpu::Buffer {
        environment
            .and_then(|environment| self.maps.get(&environment.digest))
            .map_or(&self.none, |map| &map.prefiltered)
    }
}

/// ADR-893: the pass that draws a scene's environment where nothing of the scene is
/// (`:environment`'s `:background`), `vs_backdrop` and `fs_backdrop` in the mesh shader: one
/// triangle over the scene's multisampled light, in a render pass of its own ahead of the colour
/// pass, which then loads what it drew in place of clearing to `:background`. Its own pass, and
/// so its own two pipelines (the light alone; with `:temporal`, the light and its motion), rather
/// than a draw inside the colour pass, which would want one for every set of targets that pass
/// writes (the skin's scattering light, the motion). Made the first frame a scene draws one.
pub(super) struct Backdrop {
    still: wgpu::RenderPipeline,
    moving: wgpu::RenderPipeline,
}

impl Backdrop {
    pub(super) fn new(
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        scene_layout: &wgpu::BindGroupLayout,
        samples: u32,
    ) -> Backdrop {
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene backdrop"),
            bind_group_layouts: &[Some(scene_layout)],
            immediate_size: 0,
        });
        let light = Some(wgpu::ColorTargetState {
            format: super::scenes::LIGHT_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        });
        let motion = Some(wgpu::ColorTargetState {
            format: super::temporal::VELOCITY_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        });
        let pipeline = |entry: &str, targets: &[Option<wgpu::ColorTargetState>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("scene backdrop"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_backdrop"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets,
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        Backdrop {
            still: pipeline("fs_backdrop", std::slice::from_ref(&light)),
            moving: pipeline("fs_backdrop_moving", &[light.clone(), motion]),
        }
    }

    /// Records the pass: the environment over the whole of `light` (and its motion into `motion`
    /// with `:temporal`), the scene's group bound at `scene_offset`; `timestamp_writes` the
    /// colour pass's start, which this pass now begins.
    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        scene_group: &wgpu::BindGroup,
        scene_offset: u32,
        light: &wgpu::TextureView,
        motion: Option<&wgpu::TextureView>,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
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
        let mut attachments = vec![attachment(light)];
        if let Some(motion) = motion {
            attachments.push(attachment(motion));
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene backdrop"),
            color_attachments: &attachments,
            depth_stencil_attachment: None,
            timestamp_writes,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(if motion.is_some() {
            &self.moving
        } else {
            &self.still
        });
        pass.set_bind_group(0, scene_group, &[scene_offset]);
        pass.draw(0..3, 0..1);
    }
}

/// Whether `scene` draws its environment where nothing is (ADR-893): it has one with a
/// `:background`, and a camera the backdrop's rays can be found from.
pub(super) fn draws_backdrop(scene: &Scene) -> bool {
    scene
        .environment
        .as_ref()
        .is_some_and(|environment| environment.background.is_some())
        && super::subsurface::inverse(&scene.view_proj).is_some()
}
