//! ADR-897: a scene's screen-space reflections (`:ssr`). The scene is lit forward, so no picture
//! of this frame exists while its colour pass shades; the reflected ray is marched through this
//! frame's camera depth view (the shadow plan's `occlusion` view, `ssr_trace` in `MESH_SRC`) and
//! where it lands is read from the LAST frame's seen light, seen through the last frame's camera
//! (Unreal's and HDRP's answer). This module keeps that light: after each frame's seen light is
//! made (the temporal resolve's, with `:temporal`), one compute pass copies it, over the frame's
//! exposure, into a storage buffer (the fragment stage's sampled textures are all taken), and one
//! pass a level halves it down to [`MAX_LEVELS`], so a rough lobe's wide cone is read from the
//! level whose texel spans it, as a prefiltered environment is. The next frame's colour pass reads
//! it at group 0 binding 15 (`ssr_light`).

use std::cell::Cell;

/// The most levels the kept light has, level 0 at the picture's size: a 1080p picture's last
/// is 30 × 16, wider than any lobe's cone the cutoff lets through needs.
pub(super) const MAX_LEVELS: u32 = 7;

/// The words of `SceneU` this feature adds (`ssr_previous`, `ssr`, `ssr_size`).
pub(super) const SCENE_WORDS: usize = 16 + 4 + 4;

/// How many levels the light of a picture `size` keeps: halving until a side would be one
/// texel, at most [`MAX_LEVELS`].
pub(super) fn levels(size: (u32, u32)) -> u32 {
    let narrowest = size.0.min(size.1).max(1);
    (32 - narrowest.leading_zeros()).min(MAX_LEVELS)
}

/// Each level's width and height for a picture `size`, level 0 first.
pub(super) fn level_sizes(size: (u32, u32)) -> Vec<(u32, u32)> {
    let mut sizes = Vec::new();
    let (mut width, mut height) = (size.0.max(1), size.1.max(1));
    for _ in 0..levels(size) {
        sizes.push((width, height));
        width = (width / 2).max(1);
        height = (height / 2).max(1);
    }
    sizes
}

/// The kept light's bytes for a picture `size`: two words a texel (four half floats, packed by
/// hand) over every level.
pub(super) fn light_bytes(size: (u32, u32)) -> u64 {
    level_sizes(size)
        .iter()
        .map(|(width, height)| u64::from(*width) * u64::from(*height) * 8)
        .sum()
}

/// What the last frame left to be reflected: the camera its light was drawn through
/// (unjittered), its picture's size and its levels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct History {
    pub(super) view_proj: [f32; 16],
    pub(super) size: (u32, u32),
    pub(super) levels: u32,
}

/// `SceneU`'s `ssr_previous`, `ssr` and `ssr_size` for a scene's `ssr` (none: zeros, no screen
/// reflections), given whether it has the camera's depth view the march reads and what the last
/// frame left (`history`; none, the first frame: the reach is given but nothing is held, and the
/// colour pass marches nothing, reflecting the environment alone).
pub(super) fn scene_words(
    ssr: Option<crate::host::gui::mesh::Ssr>,
    camera_depth: bool,
    history: Option<History>,
) -> Vec<u32> {
    let Some(ssr) = ssr.filter(|_| camera_depth) else {
        return vec![0; SCENE_WORDS];
    };
    let mut words: Vec<u32> = Vec::with_capacity(SCENE_WORDS);
    let floats = |words: &mut Vec<u32>, values: &[f32]| {
        words.extend(values.iter().map(|value| value.to_bits()));
    };
    match history {
        Some(history) => {
            floats(&mut words, &history.view_proj);
            floats(
                &mut words,
                &[ssr.roughness_cutoff, ssr.reach, ssr.steps as f32, 1.0],
            );
            words.extend_from_slice(&[history.size.0, history.size.1, history.levels, 0]);
        }
        None => {
            words.extend_from_slice(&[0; 16]);
            floats(
                &mut words,
                &[ssr.roughness_cutoff, ssr.reach, ssr.steps as f32, 0.0],
            );
            words.extend_from_slice(&[0; 4]);
        }
    }
    words
}

/// The passes' uniform: level 0's width and height, the level this pass writes, the levels; then
/// one over the frame's exposure.
const UNIFORM_BYTES: u64 = 32;

/// The copy of the frame's seen light (`capture`) and each level's halving (`halve`), one module,
/// one group: the seen light, the uniform, the kept light.
pub(super) const SSR_SRC: &str = r#"
struct CaptureU {
    size: vec4<u32>,            // level 0's width and height, the level written, the levels
    settings: vec4<f32>,        // x: one over the frame's exposure
};
@group(0) @binding(0) var seen: texture_2d<f32>;
@group(0) @binding(1) var<uniform> capture: CaptureU;
@group(0) @binding(2) var<storage, read_write> kept: array<vec2<u32>>;

// (a half float's largest is 65504: a light past it would be kept as infinity)
const LARGEST: f32 = 60000.0;

// a non-negative float as a half float's bits, rounded to the nearest (one too small for a half's
// normal range kept as none), and back: by hand, since the halves' built-ins want a capability not
// every device grants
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

// level `level`'s first texel and its width and height
fn level_start(level: u32) -> u32 {
    var start = 0u;
    var size = capture.size.xy;
    for (var lower = 0u; lower < level; lower = lower + 1u) {
        start = start + size.x * size.y;
        size = max(size / 2u, vec2<u32>(1u));
    }
    return start;
}
fn level_size(level: u32) -> vec2<u32> {
    var size = capture.size.xy;
    for (var lower = 0u; lower < level; lower = lower + 1u) {
        size = max(size / 2u, vec2<u32>(1u));
    }
    return size;
}

// level 0: the frame's seen light (premultiplied, its coverage in alpha) over its exposure
@compute @workgroup_size(8, 8)
fn capture_seen(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = capture.size.xy;
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let light = textureLoad(seen, vec2<i32>(id.xy), 0);
    let unexposed = vec4<f32>(max(light.rgb, vec3<f32>(0.0)) * capture.settings.x, clamp(light.a, 0.0, 1.0));
    kept[id.y * size.x + id.x] = packed(unexposed);
}

// each level after: the mean of the 2 × 2 texels of the one before it covers (premultiplied, so
// what nothing covered counts as nothing)
@compute @workgroup_size(8, 8)
fn halve(@builtin(global_invocation_id) id: vec3<u32>) {
    let level = capture.size.z;
    let size = level_size(level);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let above = level_size(level - 1u);
    let above_start = level_start(level - 1u);
    var sum = vec4<f32>(0.0);
    for (var tap = 0u; tap < 4u; tap = tap + 1u) {
        let texel = min(id.xy * 2u + vec2<u32>(tap & 1u, tap >> 1u), above - vec2<u32>(1u));
        sum = sum + unpacked(kept[above_start + texel.y * above.x + texel.x]);
    }
    kept[level_start(level) + id.y * size.x + id.x] = packed(sum * 0.25);
}
"#;

/// The passes' pipelines and their group's layout, made the first frame any scene has `:ssr`.
pub(super) struct SsrPipelines {
    layout: wgpu::BindGroupLayout,
    capture: wgpu::ComputePipeline,
    halve: wgpu::ComputePipeline,
}

impl SsrPipelines {
    pub(super) fn new(device: &wgpu::Device) -> SsrPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("screen-space reflections"),
            source: wgpu::ShaderSource::Wgsl(SSR_SRC.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("screen-space reflections"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("screen-space reflections"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("screen-space reflections"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        SsrPipelines {
            capture: pipeline("capture_seen"),
            halve: pipeline("halve"),
            layout,
        }
    }
}

/// A scene's kept light (ADR-897), made at its picture's size while it has `:ssr` and the
/// camera's depth view: a uniform a level, the light, and what it holds.
pub(super) struct SsrTarget {
    /// The picture's size it was made for.
    pub(super) size: (u32, u32),
    uniforms: Vec<wgpu::Buffer>,
    /// What the colour pass reads (`MESH_SRC`'s `ssr_light`).
    pub(super) light: wgpu::Buffer,
    /// What the light holds once a frame has filled it: none until then, so the first frame
    /// reflects the environment alone.
    pub(super) held: Cell<Option<History>>,
}

impl SsrTarget {
    pub(super) fn new(device: &wgpu::Device, size: (u32, u32)) -> SsrTarget {
        SsrTarget {
            size,
            uniforms: (0..levels(size))
                .map(|_| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("screen-space reflections"),
                        size: UNIFORM_BYTES,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                })
                .collect(),
            light: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("screen-space reflections' light"),
                size: light_bytes(size),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            held: Cell::new(None),
        }
    }

    /// Records the copy of `seen` (the frame's seen light, at the target's size, drawn at
    /// `exposure` through `view_proj`) and its halvings, and notes what the light then holds for
    /// the next frame to read.
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &SsrPipelines,
        seen: &wgpu::TextureView,
        exposure: f32,
        view_proj: &[f32; 16],
    ) {
        let sizes = level_sizes(self.size);
        let unexposure = if exposure > 0.0 { 1.0 / exposure } else { 0.0 };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("screen-space reflections"),
            timestamp_writes: None,
        });
        for (level, ((width, height), uniform)) in sizes.iter().zip(&self.uniforms).enumerate() {
            let words: Vec<u8> = [self.size.0, self.size.1, level as u32, sizes.len() as u32]
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .chain(
                    [unexposure, 0.0, 0.0, 0.0]
                        .iter()
                        .flat_map(|value| value.to_le_bytes()),
                )
                .collect();
            queue.write_buffer(uniform, 0, &words);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("screen-space reflections"),
                layout: &pipelines.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(seen),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.light.as_entire_binding(),
                    },
                ],
            });
            pass.set_bind_group(0, &group, &[]);
            pass.set_pipeline(if level == 0 {
                &pipelines.capture
            } else {
                &pipelines.halve
            });
            pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }
        self.held.set(Some(History {
            view_proj: *view_proj,
            size: self.size,
            levels: sizes.len() as u32,
        }));
    }
}
