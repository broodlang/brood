//! ADR-860: a scene's bloom (`:bloom`), the light a lens and an eye scatter round what is bright,
//! made from the scene's light before the tone curve, as Jimenez's *Next Generation Post
//! Processing in Call of Duty: Advanced Warfare* (SIGGRAPH 2014) makes it:
//!
//! 1. `fs_prefilter`: the seen light (`finish.rs`'s `fs_seen`) at half size, each pixel by the
//!    13-tap filter (a box of four inner taps weighted ½, four overlapping boxes of four outer ones
//!    ⅛ each), each box Karis-averaged (weighted 1 / (1 + luma)) so a single bright sample cannot
//!    flicker; then what lies above the threshold kept, by a soft knee (`soft_threshold`).
//! 2. `fs_down`: each level half the one before, by the same 13 taps.
//! 3. `fs_up`: back up, each level its own light mixed with the one below it read by a 3 × 3 tent,
//!    by `:radius` (0: the finest level alone, a tight glow; 1: the coarsest alone, a wide one): the
//!    levels' shares sum to 1, so the glow spreads the kept light without adding to it.
//! 4. The finish pass adds the finest level, times `:intensity`, to every sample's light before
//!    the local gain and the tone curve.
//!
//! The GPU painter's alone (the CPU painter draws no scene, ADR-909).

use super::scenes::LIGHT_FORMAT;

/// The most levels a chain has, and the smallest side a level may have.
const MOST_LEVELS: u32 = 8;
const SMALLEST_SIDE: u32 = 2;

/// The bloom's shader.
pub(super) const BLOOM_SRC: &str = r#"
struct Bloom {
    // the threshold and the knee's half width, as light after the exposure; `:radius`; spare
    settings: vec4<f32>,
};

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var smooth_sampler: sampler;
@group(0) @binding(2) var<uniform> bloom: Bloom;
// (the up pass: this level's own light, mixed with the coarser one read from `source`)
@group(0) @binding(3) var finer: texture_2d<f32>;

const LUMINANCE_WEIGHTS: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
}

fn tap(uv: vec2<f32>, texel: vec2<f32>, x: f32, y: f32) -> vec3<f32> {
    return textureSampleLevel(source, smooth_sampler, uv + texel * vec2<f32>(x, y), 0.0).rgb;
}

// a box of four taps averaged, Karis-weighted (1 / (1 + luma) of the box) when `karis`; its weight
// returned beside it
fn box_of(first: vec3<f32>, second: vec3<f32>, third: vec3<f32>, fourth: vec3<f32>, karis: bool) -> vec4<f32> {
    let mean = (first + second + third + fourth) * 0.25;
    var weight = 1.0;
    if (karis) {
        weight = 1.0 / (1.0 + dot(mean, LUMINANCE_WEIGHTS));
    }
    return vec4<f32>(mean * weight, weight);
}

// Jimenez's 13 taps about `uv` in the source, one source texel `texel` apart
fn thirteen(uv: vec2<f32>, texel: vec2<f32>, karis: bool) -> vec3<f32> {
    let a = tap(uv, texel, -2.0, -2.0);
    let b = tap(uv, texel, 0.0, -2.0);
    let c = tap(uv, texel, 2.0, -2.0);
    let d = tap(uv, texel, -1.0, -1.0);
    let e = tap(uv, texel, 1.0, -1.0);
    let f = tap(uv, texel, -2.0, 0.0);
    let g = tap(uv, texel, 0.0, 0.0);
    let h = tap(uv, texel, 2.0, 0.0);
    let i = tap(uv, texel, -1.0, 1.0);
    let j = tap(uv, texel, 1.0, 1.0);
    let k = tap(uv, texel, -2.0, 2.0);
    let l = tap(uv, texel, 0.0, 2.0);
    let m = tap(uv, texel, 2.0, 2.0);
    let sum = box_of(d, e, i, j, karis) * 0.5
        + box_of(a, b, f, g, karis) * 0.125
        + box_of(b, c, g, h, karis) * 0.125
        + box_of(f, g, k, l, karis) * 0.125
        + box_of(g, h, l, m, karis) * 0.125;
    return sum.rgb / sum.a;
}

// what lies above the threshold, with a quadratic knee either side of it (so a light just over
// it does not jump in): the share of `light` kept, by its brightest channel
fn soft_threshold(light: vec3<f32>) -> vec3<f32> {
    let threshold = bloom.settings.x;
    let knee = bloom.settings.y;
    let bright = max(light.r, max(light.g, light.b));
    var soft = clamp(bright - threshold + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee + 1e-5);
    return light * (max(soft, bright - threshold) / max(bright, 1e-5));
}

@fragment
fn fs_prefilter(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let uv = at.xy * 2.0 / size;
    return vec4<f32>(soft_threshold(thirteen(uv, vec2<f32>(1.0) / size, true)), 1.0);
}

@fragment
fn fs_down(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let uv = at.xy * 2.0 / size;
    return vec4<f32>(thirteen(uv, vec2<f32>(1.0) / size, false), 1.0);
}

@fragment
fn fs_up(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(finer));
    let uv = at.xy / size;
    let texel = vec2<f32>(1.0) / vec2<f32>(textureDimensions(source));
    // the coarser level by a 3 × 3 tent, [1 2 1] each way
    let coarser = (tap(uv, texel, -1.0, -1.0) + tap(uv, texel, 1.0, -1.0) + tap(uv, texel, -1.0, 1.0) + tap(uv, texel, 1.0, 1.0)
        + (tap(uv, texel, 0.0, -1.0) + tap(uv, texel, -1.0, 0.0) + tap(uv, texel, 1.0, 0.0) + tap(uv, texel, 0.0, 1.0)) * 2.0
        + tap(uv, texel, 0.0, 0.0) * 4.0) / 16.0;
    let own = textureLoad(finer, vec2<i32>(floor(at.xy)), 0).rgb;
    return vec4<f32>(mix(own, coarser, bloom.settings.z), 1.0);
}
"#;

/// The bloom's settings as the shader's `Bloom` reads them: the threshold (`:threshold` stops
/// over middle grey, as light after the exposure), the knee's half width (`:knee` of the
/// threshold), `:radius`.
pub(super) fn bloom_words(bloom: &crate::host::gui::mesh::Bloom) -> [f32; 4] {
    let threshold = 0.18 * bloom.threshold.exp2();
    [threshold, threshold * bloom.knee, bloom.radius, 0.0]
}

/// The bloom's pipelines and layout.
pub(super) struct BloomPasses {
    layout: wgpu::BindGroupLayout,
    prefilter: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
}

impl BloomPasses {
    pub(super) fn new(device: &wgpu::Device) -> BloomPasses {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bloom"),
            source: wgpu::ShaderSource::Wgsl(BLOOM_SRC.into()),
        });
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom"),
            entries: &[
                texture(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(3),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bloom"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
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
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: LIGHT_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        // (clamped at the picture's edges: no light comes from past them)
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bloom"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        BloomPasses {
            prefilter: pipeline("fs_prefilter"),
            down: pipeline("fs_down"),
            up: pipeline("fs_up"),
            sampler,
            layout,
        }
    }

    /// The chain encoded: the seen light down `target`'s levels and back up into its finest.
    pub(super) fn encode(&self, encoder: &mut wgpu::CommandEncoder, target: &BloomTarget) {
        let run = |encoder: &mut wgpu::CommandEncoder,
                   pipeline: &wgpu::RenderPipeline,
                   group: &wgpu::BindGroup,
                   view: &wgpu::TextureView| {
            let mut pass = super::passes::render_pass(encoder, "bloom", view, None);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        };
        for (level, (group, view)) in target.down_groups.iter().zip(&target.down).enumerate() {
            let pipeline = if level == 0 {
                &self.prefilter
            } else {
                &self.down
            };
            run(encoder, pipeline, group, view);
        }
        // from the coarsest but one up to the finest
        for (group, view) in target.up_groups.iter().zip(&target.up).rev() {
            run(encoder, &self.up, group, view);
        }
    }
}

/// A scene target's bloom chain (ADR-860), at its size: made the first frame the scene has
/// `:bloom`, dropped the first frame it has none.
pub(super) struct BloomTarget {
    pub(super) size: (u32, u32),
    /// Each level down, the first half the picture's size.
    down: Vec<wgpu::TextureView>,
    /// Each level up but the coarsest (which is the last level down): `up[0]` is the glow.
    up: Vec<wgpu::TextureView>,
    down_groups: Vec<wgpu::BindGroup>,
    up_groups: Vec<wgpu::BindGroup>,
    /// The settings' uniform, written each frame.
    pub(super) settings: wgpu::Buffer,
}

impl BloomTarget {
    /// The chain for a picture of `size` whose seen light is `seen`.
    pub(super) fn new(
        device: &wgpu::Device,
        passes: &BloomPasses,
        size: (u32, u32),
        seen: &wgpu::TextureView,
    ) -> BloomTarget {
        let mut sides = Vec::new();
        let mut side = ((size.0 / 2).max(1), (size.1 / 2).max(1));
        loop {
            sides.push(side);
            let next = (side.0 / 2, side.1 / 2);
            if sides.len() as u32 >= MOST_LEVELS || next.0 < SMALLEST_SIDE || next.1 < SMALLEST_SIDE
            {
                break;
            }
            side = next;
        }
        let level = |label: &str, (width, height): (u32, u32)| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: LIGHT_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let down: Vec<_> = sides
            .iter()
            .map(|side| level("bloom down", *side))
            .collect();
        let up: Vec<_> = sides[..sides.len() - 1]
            .iter()
            .map(|side| level("bloom up", *side))
            .collect();
        let settings = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bloom settings"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = |source: &wgpu::TextureView, finer: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bloom"),
                layout: &passes.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&passes.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: settings.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(finer),
                    },
                ],
            })
        };
        // (a down pass reads no finer level: the seen light, or the level before, stands there)
        let down_groups = (0..down.len())
            .map(|index| {
                let source = if index == 0 { seen } else { &down[index - 1] };
                group(source, source)
            })
            .collect();
        // up[index] mixes down[index] with the coarser level: up[index + 1], or the last level down
        let up_groups = (0..up.len())
            .map(|index| {
                let coarser = up.get(index + 1).unwrap_or(&down[index + 1]);
                group(coarser, &down[index])
            })
            .collect();
        BloomTarget {
            size,
            down,
            up,
            down_groups,
            up_groups,
            settings,
        }
    }

    /// The glow the finish pass adds: the finest level up (or, with one level, the only one down).
    pub(super) fn glow(&self) -> &wgpu::TextureView {
        self.up.first().unwrap_or(&self.down[0])
    }
}
