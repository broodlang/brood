//! ADR-859: a scene's picture finished from its light. The colour pass draws linear light,
//! after `:exposure` and the local gain (ADR-857: pre-exposed), into a multisampled
//! `scenes::LIGHT_FORMAT` target, so every blend (glass, steam, hair, a cutout's edge) and the
//! see-through mix (ADR-842) add light; this pass is the one place it becomes a displayed
//! colour. Each sample's light, with the `:fibres` composited over it (ADR-813), is toned on
//! ADR-830's curve, the toned samples are averaged as linear display light, and the average is
//! sRGB-encoded once, premultiplied, into the scene's `PICTURE_FORMAT` picture the 2D frame
//! draws. Toning each sample before the average is what Karis's 1 / (1 + luma) weighted resolve
//! approximates: a bright edge never aliases, and an edge between two colours is the mean of
//! what each shows.
//!
//! A colour given as displayed, not as light (the scene's `:background`, a `:show` picture, the
//! hair trial's flat colour), enters the light as the light the curve shows at it (`untone`),
//! so it comes out of this pass as it was given.
//!
//! The CPU painter keeps its canvas in displayed linear light (frozen, ADR-818: it tones every
//! fragment before it lays it), mixes there and encodes once at the end.

/// The scene picture the textured pipeline draws: premultiplied, sRGB-encoded, 8 bits.
pub(super) const PICTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The Rec. 709 luminance weights ADR-830's curve maps.
const LUMINANCE_WEIGHTS: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// The finish pass's shader: a full-screen triangle, the scene's light read sample by sample.
pub(super) const FINISH_SRC: &str = r#"
@group(0) @binding(0) var light: texture_multisampled_2d<f32>;
// the fibres' Π(1 − coverage) and Σ colour × coverage, Σ coverage (ADR-813), or 1×1 stand-ins
// (transmittance 1, nothing summed) for a scene without `:fibres`
@group(0) @binding(1) var fibre_transmit: texture_2d<f32>;
@group(0) @binding(2) var fibre_sum: texture_2d<f32>;

override SAMPLES: u32 = 4u;
const LUMINANCE_WEIGHTS: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
}

fn aces_fit(x: vec3<f32>) -> vec3<f32> {
    return (x * (2.51 * x + vec3<f32>(0.03))) / (x * (2.43 * x + vec3<f32>(0.59)) + vec3<f32>(0.14));
}

// ADR-830: Narkowicz's ACES fit on the luminance alone, the colour scaled with it so its hue and
// its chroma are the scene's, and moved toward white only past the display's top; of light
// already exposed (ADR-859), to linear display light 0 … 1
fn tone(exposed_given: vec3<f32>) -> vec3<f32> {
    let exposed = max(exposed_given, vec3<f32>(0.0));
    let luminance = dot(exposed, LUMINANCE_WEIGHTS);
    let mapped_luminance = aces_fit(vec3<f32>(luminance)).x;
    var mapped = exposed * (mapped_luminance / max(luminance, 1e-6));
    let peak = max(mapped.r, max(mapped.g, mapped.b));
    if (peak > 1.0) {
        mapped = mix(mapped, vec3<f32>(mapped_luminance), clamp((peak - 1.0) / max(peak - mapped_luminance, 1e-6), 0.0, 1.0));
    }
    return clamp(mapped, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(color: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(color, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055), color * 12.92, color <= vec3<f32>(0.0031308));
}

@fragment
fn fs_finish(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(floor(at.xy));
    // (a stand-in is one texel: read at its own corner)
    let fibre_at = vec2<i32>(min(vec2<u32>(pixel), textureDimensions(fibre_sum) - vec2<u32>(1u)));
    let sum = textureLoad(fibre_sum, fibre_at, 0);
    // the fibres' mean colour over the pixel by how much of it they cover together, laid over each
    // sample (nothing where no fibre was shaded)
    var fibres = vec4<f32>(0.0);
    var through = 1.0;
    if (sum.a > 1e-5) {
        through = textureLoad(fibre_transmit, fibre_at, 0).r;
        fibres = vec4<f32>(sum.rgb / sum.a * (1.0 - through), 1.0 - through);
    }
    // each sample toned as the surface it shows (its light over its coverage), then the samples
    // averaged as displayed light, weighted by their coverage
    var shown = vec3<f32>(0.0);
    var covered = 0.0;
    for (var sample = 0u; sample < SAMPLES; sample = sample + 1u) {
        let here = fibres + textureLoad(light, pixel, i32(sample)) * through;
        if (here.a > 1e-6) {
            shown = shown + tone(here.rgb / here.a) * here.a;
            covered = covered + here.a;
        }
    }
    let alpha = clamp(covered / f32(SAMPLES), 0.0, 1.0);
    if (alpha <= 1e-6) {
        return vec4<f32>(0.0);
    }
    // premultiplied, encoded: the picture the textured pipeline draws as a smooth sprite
    return vec4<f32>(linear_to_srgb(clamp(shown / covered, vec3<f32>(0.0), vec3<f32>(1.0))) * alpha, alpha);
}
"#;

/// ADR-830's curve, as `FINISH_SRC`'s `tone`: light already exposed to linear display light.
#[cfg(test)]
pub(super) fn tone(exposed: [f32; 3]) -> [f32; 3] {
    let exposed = exposed.map(|channel| channel.max(0.0));
    let luminance = luminance(exposed);
    let mapped_luminance = aces_fit(luminance);
    let mut mapped = exposed.map(|channel| channel * (mapped_luminance / luminance.max(1e-6)));
    let peak = mapped[0].max(mapped[1]).max(mapped[2]);
    if peak > 1.0 {
        let toward = ((peak - 1.0) / (peak - mapped_luminance).max(1e-6)).clamp(0.0, 1.0);
        mapped = mapped.map(|channel| channel + (mapped_luminance - channel) * toward);
    }
    mapped.map(|channel| channel.clamp(0.0, 1.0))
}

#[cfg(test)]
fn aces_fit(x: f32) -> f32 {
    (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)
}

fn luminance(color: [f32; 3]) -> f32 {
    color[0] * LUMINANCE_WEIGHTS[0]
        + color[1] * LUMINANCE_WEIGHTS[1]
        + color[2] * LUMINANCE_WEIGHTS[2]
}

/// The light `tone` shows as `displayed` (linear display light, each channel 0 … 1): the curve's
/// luminance inverted (the fit's quadratic), the colour scaled with it. Exact, since a displayed
/// colour's peak is at most 1, where the curve never moves a colour toward white. `MESH_SRC`'s
/// `untone` is the same.
pub(super) fn untone(displayed: [f32; 3]) -> [f32; 3] {
    let shown = displayed.map(|channel| channel.clamp(0.0, 1.0));
    let wanted = luminance(shown);
    if wanted <= 1e-6 {
        // (the fit's slope at black: 0.03 / 0.14)
        return shown.map(|channel| channel * (0.14 / 0.03));
    }
    let (a, b, c) = (2.51 - 2.43 * wanted, 0.03 - 0.59 * wanted, -0.14 * wanted);
    let exposed = (-b + (b * b - 4.0 * a * c).sqrt()) / (2.0 * a);
    shown.map(|channel| channel * (exposed / wanted))
}

/// An sRGB-encoded channel (0 … 1) as linear light.
fn decode(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// A scene's `:background` (sRGB-encoded, straight alpha) as the light its target is cleared to:
/// premultiplied, the light the finish pass shows as that colour.
pub(super) fn background_light(background: [f32; 4]) -> wgpu::Color {
    let opacity = background[3].clamp(0.0, 1.0);
    let displayed =
        [0, 1, 2].map(|channel| decode(f64::from(background[channel].clamp(0.0, 1.0))) as f32);
    let light = untone(displayed);
    wgpu::Color {
        r: f64::from(light[0] * opacity),
        g: f64::from(light[1] * opacity),
        b: f64::from(light[2] * opacity),
        a: f64::from(opacity),
    }
}

/// The finish pass: its pipeline, its bind group layout, and the fibre stand-ins.
pub(super) struct FinishPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    no_transmit: wgpu::TextureView,
    no_sum: wgpu::TextureView,
}

impl FinishPass {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, samples: u32) -> FinishPass {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene finish"),
            source: wgpu::ShaderSource::Wgsl(FINISH_SRC.into()),
        });
        let texture = |binding, multisampled| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene finish"),
            entries: &[texture(0, true), texture(1, false), texture(2, false)],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene finish"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene finish"),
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
                entry_point: Some("fs_finish"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("SAMPLES", f64::from(samples))],
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: PICTURE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        // one texel each: transmittance 1 (f16 1.0), nothing summed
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
        FinishPass {
            no_transmit: one_texel(
                "no fibre transmittance",
                super::fibres::TRANSMIT_FORMAT,
                &0x3C00u16.to_le_bytes(),
            ),
            no_sum: one_texel("no fibre colour sum", super::fibres::ACCUM_FORMAT, &[0; 8]),
            layout,
            pipeline,
        }
    }

    /// Finish `light` (the scene's multisampled light) into `picture`, with `fibres` (their
    /// transmittance and colour sum) over it when the scene has them.
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        light: &wgpu::TextureView,
        fibres: Option<(&wgpu::TextureView, &wgpu::TextureView)>,
        picture: &wgpu::TextureView,
    ) {
        let (transmit, sum) = fibres.unwrap_or((&self.no_transmit, &self.no_sum));
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene finish"),
            layout: &self.layout,
            entries: &[view(0, light), view(1, transmit), view(2, sum)],
        });
        let mut pass = super::passes::render_pass(
            encoder,
            "scene finish",
            picture,
            Some(wgpu::Color::TRANSPARENT),
        );
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}
