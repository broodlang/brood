//! ADR-905: a scene's auto exposure (`:auto-exposure`), the eye's adaptation to the light it sees,
//! as Unreal's and HDRP's histogram metering gives it.
//!
//! 1. `cs_histogram`: the seen light (`finish.rs`'s `fs_seen`, or the temporal resolve's, after
//!    the depth of field and the motion blur: what the finish pass tones), each pixel's level
//!    (log₂ of its luminance over its coverage) counted by its coverage into `BINS` bins of level
//!    over `LEVEL_LOW` … `LEVEL_HIGH`, with where in its bin it fell, so a picture of one level
//!    reads back as that level and not as its bin's middle. Workgroup memory first, then one
//!    global add a bin a workgroup.
//! 2. `cs_adapt` (one invocation): the levels between the `:low` and `:high` shares of the
//!    counted weight averaged (the darkest and brightest pixels left out), taken back to the
//!    scene's own light (less log₂ of its `:exposure` and camera's), and the EV100 that shows that
//!    average at middle grey, `:compensation` stops brighter, held to `:min` … `:max`. The
//!    adapted EV100 moves toward it by 1 − e^(−rate × time step), at `:brighter`'s rate when the
//!    scene got brighter and `:darker`'s when it got darker; the first frame of a scene's target,
//!    and an accumulated still's, snaps to it. The gain the finish pass multiplies the light by
//!    is that EV100's exposure, 1 / (1.2 × 2^EV100), over the light's own exposure.
//! 3. The finish pass reads the gain (`state`'s second float) at its binding 9, before the local
//!    exposure and the curve.
//!
//! Measured this frame: no lag but the adaptation's own. The GPU painter's alone.

/// The histogram's bins and the levels they span (log₂ of the exposed luminance): 32 stops at a
/// quarter stop a bin, middle grey (≈ −2.47) near the middle. A level past either end counts at it.
pub(super) const BINS: u32 = 128;
pub(super) const LEVEL_LOW: f32 = -18.0;
pub(super) const LEVEL_HIGH: f32 = 14.0;
/// The adapted state: the EV100, the gain over the light's exposure, the measured mean level
/// (exposed), and whether it holds a frame's (1) or nothing yet (0).
pub(super) const STATE_BYTES: u64 = 16;
/// The adaptation's uniform (`Adapt`): three vec4s.
pub(super) const UNIFORM_BYTES: u64 = 48;
const HISTOGRAM_BYTES: u64 = BINS as u64 * 2 * 4;

/// The passes' WGSL: the histogram's numbers, then `AUTO_EXPOSURE_BODY`.
pub(super) fn auto_exposure_source() -> String {
    format!(
        "const BINS: u32 = {BINS}u;\nconst LEVEL_LOW: f32 = {LEVEL_LOW:?};\n\
         const LEVEL_HIGH: f32 = {LEVEL_HIGH:?};\n{AUTO_EXPOSURE_BODY}"
    )
}

const AUTO_EXPOSURE_BODY: &str = r#"
// a coverage's fixed point: 1/64, so a picture of 67 million pixels sums in a u32
const FIXED: f32 = 64.0;
// log₂ of 1.2 (the exposure's 1 / (1.2 × 2^EV100)) and of 0.18 × 1.2 (middle grey's EV100 shift)
const LOG2_ONE_POINT_TWO: f32 = 0.2630344;
const LOG2_GREY_EXPOSED: f32 = -2.2108967;

@group(0) @binding(0) var seen: texture_2d<f32>;
// each bin's weight, then each bin's weight times where in it its pixels fell (0 … 1)
@group(0) @binding(1) var<storage, read_write> histogram: array<atomic<u32>>;
// the adapted EV100, the gain, the measured mean level, whether it holds a frame's
@group(0) @binding(2) var<storage, read_write> state: array<f32, 4>;
struct Adapt {
    // the light's own exposure (`:exposure` × the camera's), the time step in seconds, whether
    // to snap (1 or 0), `:compensation` in stops
    exposure: vec4<f32>,
    // `:min` and `:max` EV100, the `:low` and `:high` shares of the weight averaged
    limits: vec4<f32>,
    // `:brighter` and `:darker`, rates a second
    speeds: vec4<f32>,
};
@group(0) @binding(3) var<uniform> adapt: Adapt;

var<workgroup> bin_weights: array<atomic<u32>, BINS>;
var<workgroup> bin_parts: array<atomic<u32>, BINS>;

@compute @workgroup_size(16, 16)
fn cs_histogram(@builtin(global_invocation_id) id: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    if (lane < BINS) {
        atomicStore(&bin_weights[lane], 0u);
        atomicStore(&bin_parts[lane], 0u);
    }
    workgroupBarrier();
    let size = textureDimensions(seen);
    if (all(id.xy < size)) {
        let light = textureLoad(seen, id.xy, 0);
        // (its coverage is its weight: a pixel nothing covers does not count)
        let weight = light.a;
        if (weight >= 1.0 / FIXED) {
            let luminance = dot(max(light.rgb / weight, vec3<f32>(0.0)), vec3<f32>(0.2126, 0.7152, 0.0722));
            let level = clamp(log2(max(luminance, 1e-12)), LEVEL_LOW, LEVEL_HIGH);
            let place = (level - LEVEL_LOW) / (LEVEL_HIGH - LEVEL_LOW) * f32(BINS);
            let bin = min(u32(place), BINS - 1u);
            atomicAdd(&bin_weights[bin], u32(round(weight * FIXED)));
            atomicAdd(&bin_parts[bin], u32(round(clamp(place - f32(bin), 0.0, 1.0) * weight * FIXED)));
        }
    }
    workgroupBarrier();
    if (lane < BINS) {
        let weight = atomicLoad(&bin_weights[lane]);
        if (weight > 0u) {
            atomicAdd(&histogram[lane], weight);
            atomicAdd(&histogram[BINS + lane], atomicLoad(&bin_parts[lane]));
        }
    }
}

@compute @workgroup_size(1)
fn cs_adapt() {
    var total = 0.0;
    for (var bin = 0u; bin < BINS; bin = bin + 1u) {
        total = total + f32(atomicLoad(&histogram[bin]));
    }
    let light_exposure = max(adapt.exposure.x, 1e-30);
    let held = state[3] > 0.5 && adapt.exposure.z < 0.5;
    if (total <= 0.0) {
        // nothing seen: held where it was, or, with nothing held, at the light's own exposure
        if (!held) {
            state[0] = -log2(light_exposure) - LOG2_ONE_POINT_TWO;
            state[1] = 1.0;
            state[2] = 0.0;
            state[3] = 0.0;
        }
        return;
    }
    // the levels between the `:low` and `:high` shares of the weight, each bin's part of that
    // span weighed by its own mean level
    let low = adapt.limits.z * total;
    let high = max(adapt.limits.w * total, low);
    let width = (LEVEL_HIGH - LEVEL_LOW) / f32(BINS);
    var below = 0.0;
    var weighed = 0.0;
    var counted = 0.0;
    var whole = 0.0;
    for (var bin = 0u; bin < BINS; bin = bin + 1u) {
        let weight = f32(atomicLoad(&histogram[bin]));
        if (weight <= 0.0) {
            continue;
        }
        let level = LEVEL_LOW + (f32(bin) + f32(atomicLoad(&histogram[BINS + bin])) / weight) * width;
        whole = whole + level * weight;
        let span_start = max(below, low);
        let span_end = min(below + weight, high);
        if (span_end > span_start) {
            weighed = weighed + level * (span_end - span_start);
            counted = counted + (span_end - span_start);
        }
        below = below + weight;
    }
    // (a span narrower than a pixel's weight: the whole mean)
    var mean = whole / total;
    if (counted > 0.0) {
        mean = weighed / counted;
    }
    // the scene's own light's mean level, and the EV100 that shows it at middle grey
    let scene_level = mean - log2(light_exposure);
    let wanted = clamp(scene_level - adapt.exposure.w - LOG2_GREY_EXPOSED, adapt.limits.x, adapt.limits.y);
    var adapted = wanted;
    if (held) {
        let current = state[0];
        let rate = select(adapt.speeds.y, adapt.speeds.x, wanted > current);
        adapted = current + (wanted - current) * (1.0 - exp(-rate * max(adapt.exposure.y, 0.0)));
    }
    state[0] = adapted;
    state[1] = exp2(clamp(-adapted - LOG2_ONE_POINT_TWO - log2(light_exposure), -60.0, 60.0));
    state[2] = mean;
    state[3] = 1.0;
}
"#;

/// The adaptation's uniform: the light's exposure, the time step, whether to snap,
/// `:compensation`; `:min` `:max` `:low` `:high`; `:brighter` `:darker`.
pub(super) fn uniform_bytes(
    settings: &crate::host::gui::mesh::AutoExposure,
    light_exposure: f32,
    step: f32,
    snap: bool,
) -> Vec<u8> {
    [
        light_exposure,
        step,
        if snap { 1.0 } else { 0.0 },
        settings.compensation,
        settings.min,
        settings.max,
        settings.low,
        settings.high,
        settings.brighter,
        settings.darker,
        0.0,
        0.0,
    ]
    .iter()
    .flat_map(|value| value.to_le_bytes())
    .collect()
}

/// The auto exposure's passes and their layout, made the first frame a scene has the key.
pub(super) struct AutoExposurePasses {
    layout: wgpu::BindGroupLayout,
    histogram: wgpu::ComputePipeline,
    adapt: wgpu::ComputePipeline,
}

impl AutoExposurePasses {
    pub(super) fn new(device: &wgpu::Device) -> AutoExposurePasses {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("auto exposure"),
            source: wgpu::ShaderSource::Wgsl(auto_exposure_source().into()),
        });
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("auto exposure"),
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
                buffer(1, wgpu::BufferBindingType::Storage { read_only: false }),
                buffer(2, wgpu::BufferBindingType::Storage { read_only: false }),
                buffer(3, wgpu::BufferBindingType::Uniform),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("auto exposure"),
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
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        AutoExposurePasses {
            histogram: pipeline("cs_histogram"),
            adapt: pipeline("cs_adapt"),
            layout,
        }
    }

    /// This frame's histogram of `target`'s seen light, and its state adapted toward it; the pass
    /// timed by `timestamps` where given.
    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &AutoExposureTarget,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        encoder.clear_buffer(&target.histogram, 0, None);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("auto exposure"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, &target.group, &[]);
        pass.set_pipeline(&self.histogram);
        pass.dispatch_workgroups(target.size.0.div_ceil(16), target.size.1.div_ceil(16), 1);
        pass.set_pipeline(&self.adapt);
        pass.dispatch_workgroups(1, 1, 1);
    }
}

/// A scene target's auto exposure (ADR-905), at its picture's size: made the first frame the scene
/// has `:auto-exposure` (its state then empty, so that frame snaps), dropped the first it has none.
pub(super) struct AutoExposureTarget {
    pub(super) size: (u32, u32),
    histogram: wgpu::Buffer,
    /// The adapted state the finish pass reads (`STATE_BYTES`).
    pub(super) state: wgpu::Buffer,
    pub(super) uniform: wgpu::Buffer,
    group: wgpu::BindGroup,
    /// When its last frame was drawn (a window's time step is the time since).
    pub(super) last: std::cell::Cell<Option<std::time::Instant>>,
}

impl AutoExposureTarget {
    /// Measuring `seen` (the scene's seen light, at `size`).
    pub(super) fn new(
        device: &wgpu::Device,
        passes: &AutoExposurePasses,
        size: (u32, u32),
        seen: &wgpu::TextureView,
    ) -> AutoExposureTarget {
        let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let histogram = buffer(
            "auto exposure histogram",
            HISTOGRAM_BYTES,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        // (made zeroed: it holds nothing, so the first frame snaps)
        let state = buffer(
            "auto exposure state",
            STATE_BYTES,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let uniform = buffer(
            "auto exposure",
            UNIFORM_BYTES,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("auto exposure"),
            layout: &passes.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(seen),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: histogram.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: state.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        AutoExposureTarget {
            size,
            histogram,
            state,
            uniform,
            group,
            last: std::cell::Cell::new(None),
        }
    }
}
