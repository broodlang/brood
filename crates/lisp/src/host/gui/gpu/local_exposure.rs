//! ADR-857: a scene's local exposure (`:local-exposure`), the eye's local adaptation, in the
//! form of *Ghost of Tsushima*'s bilateral grid (Patry 2021; Chen, Paris and Durand 2007).
//!
//! 1. The colour pass (`scenes.rs`, `fs_mesh` and `fs_hair_front`) writes each opaque
//!    fragment's log₂ luminance after `:exposure` and before any local gain, with a weight of 1,
//!    to a second target (`LUMINANCE_FORMAT`, multisampled as the colour is), resolved to one
//!    sample. Its clear has weight 0, so a pixel nothing covers does not count; a blended
//!    surface writes none, so glass leaves the sky behind it measured.
//! 2. `cs_local_build`: a workgroup a cell of a `GRID_WIDTH` × `GRID_HEIGHT` grid over the
//!    picture sums each pixel's level and weight into `GRID_DEPTH` bins of level
//!    (`LEVEL_LOW` … `LEVEL_HIGH`), in workgroup memory (no global atomics); and the cell's
//!    whole sum, for the wide Gaussian.
//! 3. `cs_local_blur_x`, `_y`, `_z`: the grid blurred, as sums and weights (so an empty cell
//!    takes its neighbours' mean), along x and y by [1 4 6 4 1] / 16 and along the levels by
//!    [1 2 1] / 4 (short, so a mullion against the sky keeps its own); the cells' sums blurred
//!    by a wide Gaussian (`WIDE_RADIUS` cells, σ a third of it) along x and y.
//! 4. The next frame's colour pass reads it (`MESH_SRC`'s `local_gain`): each fragment's place
//!    in the last frame's picture through last frame's view-projection, the grid sliced there at
//!    its own level and blended with the wide Gaussian by `:blur`, which is the base its
//!    exposure is moved by. The first frame a scene has a target (a new scene, a resize) uses
//!    gain 1.
//!
//! The CPU painter tones every pixel at `:exposure` (frozen, ADR-818); this module is the GPU
//! painter's alone.

/// The log luminance target: its level (log₂ of the exposed luminance) times its weight, and
/// the weight (1 where an opaque fragment drew, 0 cleared), so a resolve averages the levels of
/// the samples that were drawn.
pub(super) const LUMINANCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
/// The grid's cells across and down the picture, and its bins of level: *Tsushima*'s 64 × 32
/// over the picture whatever its size.
pub(super) const GRID_WIDTH: u32 = 64;
pub(super) const GRID_HEIGHT: u32 = 32;
pub(super) const GRID_DEPTH: u32 = 32;
/// The levels the grid holds, log₂ of the exposed luminance: middle grey (log₂ 0.18 ≈ −2.47)
/// ± 12 stops, three quarters of a stop a bin. A level past either end is counted at it.
pub(super) const LEVEL_LOW: f32 = -14.5;
pub(super) const LEVEL_HIGH: f32 = 9.5;
/// The wide Gaussian's reach in cells (*Tsushima*'s 13 on 64 × 32).
pub(super) const WIDE_RADIUS: u32 = 13;
/// The grid's cells, then the wide Gaussian's: two floats each (sum of levels, weight).
const CELLS: u64 = (GRID_WIDTH * GRID_HEIGHT * GRID_DEPTH + GRID_WIDTH * GRID_HEIGHT) as u64;
pub(super) const GRID_BYTES: u64 = CELLS * 8;

/// The grid's passes: `LOCAL_EXPOSURE_BODY` after the constants above in WGSL. (`MESH_SRC`
/// writes the same numbers out; a test holds them equal.)
pub(super) fn local_exposure_source() -> String {
    format!(
        "const GRID: vec3<u32> = vec3<u32>({GRID_WIDTH}u, {GRID_HEIGHT}u, {GRID_DEPTH}u);\n\
         const GRID_DEPTH: u32 = {GRID_DEPTH}u;\n\
         const LEVEL_LOW: f32 = {LEVEL_LOW:?};\n\
         const LEVEL_HIGH: f32 = {LEVEL_HIGH:?};\n\
         const WIDE_RADIUS: i32 = {WIDE_RADIUS};\n\
         {LOCAL_EXPOSURE_BODY}"
    )
}

const LOCAL_EXPOSURE_BODY: &str = r#"
// a level's and a weight's fixed point in workgroup memory: 1/256
const FIXED: f32 = 256.0;

@group(0) @binding(0) var luminance: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> blur_in: array<vec2<f32>>;
@group(0) @binding(2) var<storage, read_write> blur_out: array<vec2<f32>>;

fn cell_index(x: u32, y: u32, z: u32) -> u32 {
    return (z * GRID.y + y) * GRID.x + x;
}

fn wide_index(x: u32, y: u32) -> u32 {
    return GRID.x * GRID.y * GRID.z + y * GRID.x + x;
}

var<workgroup> bin_sums: array<atomic<u32>, GRID_DEPTH>;
var<workgroup> bin_weights: array<atomic<u32>, GRID_DEPTH>;

// one cell of the grid: its pixels' levels and weights summed into their bins (written to
// `blur_out`), and all of them, for the wide Gaussian
@compute @workgroup_size(64)
fn cs_local_build(@builtin(workgroup_id) cell: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    if (lane < GRID.z) {
        atomicStore(&bin_sums[lane], 0u);
        atomicStore(&bin_weights[lane], 0u);
    }
    workgroupBarrier();
    let size = textureDimensions(luminance);
    let start = cell.xy * size / GRID.xy;
    let end = (cell.xy + vec2<u32>(1u)) * size / GRID.xy;
    let extent = end - start;
    let count = extent.x * extent.y;
    for (var index = lane; index < count; index = index + 64u) {
        let pixel = start + vec2<u32>(index % extent.x, index / extent.x);
        let texel = textureLoad(luminance, pixel, 0).xy;
        if (texel.y < 1.0 / FIXED) {
            continue;
        }
        let level = clamp(texel.x / texel.y, LEVEL_LOW, LEVEL_HIGH);
        let bin = min(u32((level - LEVEL_LOW) / (LEVEL_HIGH - LEVEL_LOW) * f32(GRID.z)), GRID.z - 1u);
        atomicAdd(&bin_sums[bin], u32(round((level - LEVEL_LOW) * texel.y * FIXED)));
        atomicAdd(&bin_weights[bin], u32(round(texel.y * FIXED)));
    }
    workgroupBarrier();
    if (lane < GRID.z) {
        let weight = f32(atomicLoad(&bin_weights[lane])) / FIXED;
        let sum = f32(atomicLoad(&bin_sums[lane])) / FIXED + LEVEL_LOW * weight;
        blur_out[cell_index(cell.x, cell.y, lane)] = vec2<f32>(sum, weight);
    }
    if (lane == 0u) {
        var whole = vec2<f32>(0.0);
        for (var bin = 0u; bin < GRID.z; bin = bin + 1u) {
            let weight = f32(atomicLoad(&bin_weights[bin])) / FIXED;
            whole = whole + vec2<f32>(f32(atomicLoad(&bin_sums[bin])) / FIXED + LEVEL_LOW * weight, weight);
        }
        blur_out[wide_index(cell.x, cell.y)] = whole;
    }
}

// [1 4 6 4 1] / 16 along one axis of the grid, a cell past its edge left out (sums and weights
// both, so the mean is of the cells inside)
fn grid_blur(at: vec3<i32>, step: vec3<i32>) -> vec2<f32> {
    var weights = array<f32, 5>(1.0, 4.0, 6.0, 4.0, 1.0);
    var sum = vec2<f32>(0.0);
    for (var tap = 0; tap < 5; tap = tap + 1) {
        let place = at + step * (tap - 2);
        if (all(place >= vec3<i32>(0)) && all(place < vec3<i32>(GRID))) {
            sum = sum + blur_in[cell_index(u32(place.x), u32(place.y), u32(place.z))] * (weights[tap] / 16.0);
        }
    }
    return sum;
}

// the wide Gaussian along one axis of the cells' sums, σ a third of its reach
fn wide_blur(at: vec2<i32>, step: vec2<i32>) -> vec2<f32> {
    let sigma = f32(WIDE_RADIUS) / 3.0;
    var sum = vec2<f32>(0.0);
    for (var tap = -WIDE_RADIUS; tap <= WIDE_RADIUS; tap = tap + 1) {
        let place = at + step * tap;
        if (all(place >= vec2<i32>(0)) && all(place < vec2<i32>(GRID.xy))) {
            sum = sum + blur_in[wide_index(u32(place.x), u32(place.y))] * exp(-f32(tap * tap) / (2.0 * sigma * sigma));
        }
    }
    return sum;
}

@compute @workgroup_size(64)
fn cs_local_blur_x(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = vec3<i32>(id);
    blur_out[cell_index(id.x, id.y, id.z)] = grid_blur(at, vec3<i32>(1, 0, 0));
    if (id.z == 0u) {
        blur_out[wide_index(id.x, id.y)] = wide_blur(at.xy, vec2<i32>(1, 0));
    }
}

@compute @workgroup_size(64)
fn cs_local_blur_y(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = vec3<i32>(id);
    blur_out[cell_index(id.x, id.y, id.z)] = grid_blur(at, vec3<i32>(0, 1, 0));
    if (id.z == 0u) {
        blur_out[wide_index(id.x, id.y)] = wide_blur(at.xy, vec2<i32>(0, 1));
    }
}

// [1 2 1] / 4 along the levels, short: a pixel's own level keeps to its own kind
@compute @workgroup_size(64)
fn cs_local_blur_z(@builtin(global_invocation_id) id: vec3<u32>) {
    var sum = blur_in[cell_index(id.x, id.y, id.z)] * 0.5;
    if (id.z > 0u) {
        sum = sum + blur_in[cell_index(id.x, id.y, id.z - 1u)] * 0.25;
    }
    if (id.z + 1u < GRID.z) {
        sum = sum + blur_in[cell_index(id.x, id.y, id.z + 1u)] * 0.25;
    }
    blur_out[cell_index(id.x, id.y, id.z)] = sum;
    if (id.z == 0u) {
        blur_out[wide_index(id.x, id.y)] = blur_in[wide_index(id.x, id.y)];
    }
}
"#;

/// The grid's passes and their layout.
pub(super) struct LocalExposurePasses {
    layout: wgpu::BindGroupLayout,
    build: wgpu::ComputePipeline,
    /// Along x, y, then the levels.
    blurs: [wgpu::ComputePipeline; 3],
}

impl LocalExposurePasses {
    pub(super) fn new(device: &wgpu::Device) -> LocalExposurePasses {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("local exposure"),
            source: wgpu::ShaderSource::Wgsl(local_exposure_source().into()),
        });
        let storage = |binding| wgpu::BindGroupLayoutEntry {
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
            label: Some("local exposure"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                storage(1),
                storage(2),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("local exposure"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        LocalExposurePasses {
            build: pipeline("cs_local_build"),
            blurs: [
                pipeline("cs_local_blur_x"),
                pipeline("cs_local_blur_y"),
                pipeline("cs_local_blur_z"),
            ],
            layout,
        }
    }

    /// The grid built from `target`'s resolved luminance and blurred into `target.grid`, which
    /// the next frame's colour pass reads.
    pub(super) fn encode(&self, encoder: &mut wgpu::CommandEncoder, target: &LocalExposureTarget) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("local exposure grid"),
            timestamp_writes: None,
        });
        // build into `work`; x: work → spare; y: spare → work; levels: work → grid
        pass.set_pipeline(&self.build);
        pass.set_bind_group(0, &target.groups[0], &[]);
        pass.dispatch_workgroups(GRID_WIDTH, GRID_HEIGHT, 1);
        for (blur, group) in self.blurs.iter().zip(&target.groups[1..]) {
            pass.set_pipeline(blur);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(GRID_WIDTH.div_ceil(64), GRID_HEIGHT, GRID_DEPTH);
        }
    }
}

/// A scene target's local exposure (ADR-857), at its size: made the first frame the scene has
/// `:local-exposure`, dropped the first frame it has none.
pub(super) struct LocalExposureTarget {
    pub(super) size: (u32, u32),
    /// The colour pass's second target, multisampled, and its resolve.
    pub(super) luminance: wgpu::TextureView,
    pub(super) resolved: wgpu::TextureView,
    /// The blurred grid the colour pass reads (the last frame's while it draws).
    pub(super) grid: wgpu::Buffer,
    /// The passes' bind groups: build, blur x, y, levels.
    groups: [wgpu::BindGroup; 4],
    /// The camera the grid was measured from (its view-projection and eye), once it has been:
    /// none on the first frame, which draws at gain 1.
    pub(super) measured_from: Option<([f32; 16], [f32; 3])>,
}

impl LocalExposureTarget {
    pub(super) fn new(
        device: &wgpu::Device,
        passes: &LocalExposurePasses,
        size: (u32, u32),
        samples: u32,
    ) -> LocalExposureTarget {
        let texture = |label: &str, samples: u32, usage| {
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
                    format: LUMINANCE_FORMAT,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let luminance = texture("scene luminance", samples, attachment);
        let resolved = texture(
            "scene luminance resolved",
            1,
            attachment | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let buffer = |label: &str| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: GRID_BYTES,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let (work, spare, grid) = (
            buffer("local exposure work"),
            buffer("local exposure spare"),
            buffer("local exposure grid"),
        );
        let group = |source: &wgpu::Buffer, target: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("local exposure"),
                layout: &passes.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&resolved),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: source.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: target.as_entire_binding(),
                    },
                ],
            })
        };
        // (the build reads no buffer: `spare` stands at its source)
        let groups = [
            group(&spare, &work),
            group(&work, &spare),
            group(&spare, &work),
            group(&work, &grid),
        ];
        LocalExposureTarget {
            size,
            luminance,
            resolved,
            grid,
            groups,
            measured_from: None,
        }
    }
}
