//! ADR-870: a skin's light scattered across the screen (`:subsurface`; Jimenez, Sun, Gutierrez's
//! separable subsurface scattering, 2015). The colour pass writes, beside each pixel's light, the
//! part of it that scatters under the skin (`fs_mesh_scattered`: its diffuse light, ambient and
//! every light's, its shadows sharp) and how far it spreads (world units a millimetre of the skin
//! profile, `:scatter` times the region's thickness). Resolved to one sample, it is blurred along
//! the picture's rows and then its columns by the skin profile's six Gaussians (`SKIN_PROFILE`,
//! d'Eon and Luebke) laid out in millimetres, each tap as many pixels away as those millimetres
//! span at the pixel's distance; a tap off the skin, or on skin far nearer or further than the
//! pixel's, counts as the pixel itself, so light never leaks across a silhouette. The finish pass
//! then puts the blurred light in place of the sharp (`finish.rs`).

use super::scenes::LIGHT_FORMAT;
use crate::host::gui::mesh::SKIN_PROFILE;

/// The kernel's taps, centre and both sides.
pub(super) const TAPS: usize = 25;

/// How far the kernel reaches each side, in profile millimetres: three deviations of the widest
/// Gaussian (variance 7.41 mm²).
const REACH_MM: f64 = 8.2;

/// The farthest a tap lies from its pixel, in pixels: a face filling the picture spreads its red
/// a few dozen pixels; this keeps a camera at the skin from sampling the whole picture.
const MAX_STEP_PIXELS: f32 = 96.0;

/// The uniform's bytes: the inverse view-projection, the eye, the picture's size and the pass's
/// direction, the farthest step, then the kernel (each tap: its offset in mm, its red, green and
/// blue weights).
const UNIFORM_BYTES: u64 = (16 + 4 + 4 + 4 + 4 * TAPS as u64) * 4;

/// The kernel: per tap its offset in profile millimetres and its weight a colour, the taps
/// denser near the centre (offset ∝ t·|t|), each colour's weights summing to 1. A Gaussian of
/// variance v is taken along one direction with the other integrated out,
/// `exp(−x²/2v) / √(2πv)`, as the table by curvature takes it (ADR-794); the rows' pass and the
/// columns' together give each Gaussian's product, the separable approximation.
pub(super) fn kernel() -> [[f32; 4]; TAPS] {
    let middle = (TAPS / 2) as f64;
    let offset = |index: usize| {
        let t = (index as f64 - middle) / middle;
        REACH_MM * t * t.abs()
    };
    let profile = |x: f64, channel: usize| -> f64 {
        SKIN_PROFILE
            .iter()
            .map(|gaussian| {
                let variance = gaussian[0];
                gaussian[channel] * (-x * x / (2.0 * variance)).exp()
                    / (2.0 * std::f64::consts::PI * variance).sqrt()
            })
            .sum()
    };
    let mut taps = [[0.0f64; 4]; TAPS];
    for (index, tap) in taps.iter_mut().enumerate() {
        let here = offset(index);
        // the span this tap stands for: half way to each neighbour
        let before = if index == 0 { here } else { offset(index - 1) };
        let after = if index + 1 == TAPS {
            here
        } else {
            offset(index + 1)
        };
        let span = ((after - before) * 0.5).max(1e-6);
        tap[0] = here;
        for channel in 1..4 {
            // (the centre tap holds the narrowest Gaussians whole: its span is far wider than
            // they are, so it takes what of each falls inside it, not its peak times its span)
            tap[channel] = if index == TAPS / 2 {
                SKIN_PROFILE
                    .iter()
                    .map(|gaussian| {
                        let deviation = gaussian[0].sqrt();
                        gaussian[channel] * erf(span * 0.5 / (deviation * std::f64::consts::SQRT_2))
                    })
                    .sum()
            } else {
                profile(here, channel) * span
            };
        }
    }
    for channel in 1..4 {
        let total: f64 = taps.iter().map(|tap| tap[channel]).sum();
        for tap in &mut taps {
            tap[channel] /= total.max(1e-12);
        }
    }
    taps.map(|tap| tap.map(|value| value as f32))
}

/// The error function (Abramowitz and Stegun 7.1.26, to 1.5e-7).
fn erf(x: f64) -> f64 {
    let sign = x.signum();
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let poly = t
        * (0.254829592
            + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    sign * (1.0 - poly * (-x * x).exp())
}

/// The inverse of a column-major 4×4 matrix (`None` when it has none).
pub(super) fn inverse(matrix: &[f32; 16]) -> Option<[f32; 16]> {
    let m: Vec<f64> = matrix.iter().map(|&value| f64::from(value)).collect();
    let mut inv = [0.0f64; 16];
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
        + m[9] * m[7] * m[14]
        + m[13] * m[6] * m[11]
        - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
        - m[8] * m[7] * m[14]
        - m[12] * m[6] * m[11]
        + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
        + m[8] * m[7] * m[13]
        + m[12] * m[5] * m[11]
        - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
        - m[8] * m[6] * m[13]
        - m[12] * m[5] * m[10]
        + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
        - m[9] * m[3] * m[14]
        - m[13] * m[2] * m[11]
        + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
        + m[8] * m[3] * m[14]
        + m[12] * m[2] * m[11]
        - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
        - m[8] * m[3] * m[13]
        - m[12] * m[1] * m[11]
        + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
        + m[8] * m[2] * m[13]
        + m[12] * m[1] * m[10]
        - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
        + m[5] * m[3] * m[14]
        + m[13] * m[2] * m[7]
        - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
        - m[4] * m[3] * m[14]
        - m[12] * m[2] * m[7]
        + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
        + m[4] * m[3] * m[13]
        + m[12] * m[1] * m[7]
        - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
        - m[4] * m[2] * m[13]
        - m[12] * m[1] * m[6]
        + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
        - m[5] * m[3] * m[10]
        - m[9] * m[2] * m[7]
        + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
        + m[4] * m[3] * m[10]
        + m[8] * m[2] * m[7]
        - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
        - m[4] * m[3] * m[9]
        - m[8] * m[1] * m[7]
        + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
        + m[4] * m[2] * m[9]
        + m[8] * m[1] * m[6]
        - m[8] * m[2] * m[5];
    let determinant = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    if determinant.abs() < 1e-30 {
        return None;
    }
    Some(inv.map(|value| (value / determinant) as f32))
}

const SUBSURFACE_SRC: &str = r#"
@group(0) @binding(0) var scattering: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_multisampled_2d;
struct Subsurface {
    // clip space back to the world, to find a pixel's place and how far a pixel spans there
    inverse_view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    // the picture's width and height, the pass's direction (1 0 the rows, 0 1 the columns)
    size_direction: vec4<f32>,
    // x: the farthest a tap lies, in pixels
    limits: vec4<f32>,
    // each tap: its offset in profile millimetres, its red, green and blue weights
    kernel: array<vec4<f32>, TAPS>,
};
@group(0) @binding(2) var<uniform> subsurface: Subsurface;

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i32(index & 1u) * 4 - 1);
    let y = f32(i32(index >> 1u) * 4 - 1);
    return vec4<f32>(x, y, 0.0, 1.0);
}

// the world place drawn at the picture's point `at` (pixels, y down) and depth `depth`
fn world_at(at: vec2<f32>, depth: f32) -> vec3<f32> {
    let size = subsurface.size_direction.xy;
    let clip = vec4<f32>(at.x / size.x * 2.0 - 1.0, 1.0 - at.y / size.y * 2.0, depth, 1.0);
    let world = subsurface.inverse_view_proj * clip;
    return world.xyz / world.w;
}

@fragment
fn fs_scatter(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(floor(position.xy));
    let size = vec2<i32>(subsurface.size_direction.xy);
    let centre = textureLoad(scattering, pixel, 0);
    // (off the skin: nothing to spread; its reach is its alpha)
    if (centre.a <= 0.0) {
        return centre;
    }
    let reach = centre.a;
    let here_depth = textureLoad(depth, pixel, 0);
    let at = vec2<f32>(pixel) + vec2<f32>(0.5);
    let direction = subsurface.size_direction.zw;
    let world = world_at(at, here_depth);
    let distance = length(world - subsurface.eye.xyz);
    // how far one pixel spans at this distance, across the line of sight
    let pixel_span = max(length(world_at(at + direction, here_depth) - world), 1e-9);
    var sum = vec3<f32>(0.0);
    for (var tap = 0u; tap < TAPS; tap = tap + 1u) {
        let entry = subsurface.kernel[tap];
        let offset_world = entry.x * reach;
        let step = clamp(offset_world / pixel_span, -subsurface.limits.x, subsurface.limits.x);
        let there = clamp(pixel + vec2<i32>(round(direction * step)), vec2<i32>(0), size - vec2<i32>(1));
        var seen = textureLoad(scattering, there, 0);
        // a tap off the skin, or on skin nearer or further than the light can reach under it,
        // counts as the pixel itself: no light across a silhouette
        let there_depth = textureLoad(depth, there, 0);
        let there_distance = length(world_at(vec2<f32>(there) + vec2<f32>(0.5), there_depth) - subsurface.eye.xyz);
        if (seen.a <= 0.0 || abs(there_distance - distance) > abs(offset_world) + 2.0 * reach) {
            seen = centre;
        }
        sum = sum + seen.rgb * entry.yzw;
    }
    return vec4<f32>(sum, centre.a);
}
"#;

/// The scattering passes' pipeline and layout.
pub(super) struct SubsurfacePasses {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

/// A scene's scattering targets (ADR-870), at its picture's size: the colour pass's second
/// target (multisampled), it resolved, after the rows' pass, after the columns' pass, and each
/// pass's uniform.
pub(super) struct SubsurfaceTarget {
    pub(super) size: (u32, u32),
    pub(super) multisampled: wgpu::TextureView,
    pub(super) resolved: wgpu::TextureView,
    rows: wgpu::TextureView,
    pub(super) blurred: wgpu::TextureView,
    uniforms: [wgpu::Buffer; 2],
}

fn light_texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    samples: u32,
) -> wgpu::TextureView {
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
            format: LIGHT_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

impl SubsurfaceTarget {
    pub(super) fn new(device: &wgpu::Device, size: (u32, u32), samples: u32) -> SubsurfaceTarget {
        let uniform = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        SubsurfaceTarget {
            size,
            multisampled: light_texture(device, "skin's scattering light", size, samples),
            resolved: light_texture(device, "skin's scattering light, resolved", size, 1),
            rows: light_texture(device, "skin's scattering light, along its rows", size, 1),
            blurred: light_texture(device, "skin's scattering light, scattered", size, 1),
            uniforms: [uniform("scattering rows"), uniform("scattering columns")],
        }
    }
}

impl SubsurfacePasses {
    pub(super) fn new(device: &wgpu::Device) -> SubsurfacePasses {
        let source = format!("const TAPS: u32 = {TAPS}u;\n{SUBSURFACE_SRC}");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("skin's scattering"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("skin's scattering"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: fragment,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: fragment,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: true,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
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
            label: Some("skin's scattering"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("skin's scattering"),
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
                entry_point: Some("fs_scatter"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: LIGHT_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        SubsurfacePasses { layout, pipeline }
    }

    /// The scene's resolved scattering light spread along its rows, then its columns, into
    /// `target.blurred`, its depth `depth` read for each tap's place.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &SubsurfaceTarget,
        depth: &wgpu::TextureView,
        view_proj: &[f32; 16],
        eye: [f32; 3],
    ) {
        let Some(inverse_view_proj) = inverse(view_proj) else {
            return;
        };
        let kernel = kernel();
        let (width, height) = (target.size.0 as f32, target.size.1 as f32);
        let passes = [
            (&target.resolved, &target.rows, [1.0, 0.0]),
            (&target.rows, &target.blurred, [0.0, 1.0]),
        ];
        for (index, (from, into, direction)) in passes.into_iter().enumerate() {
            let mut words: Vec<f32> = inverse_view_proj.to_vec();
            words.extend_from_slice(&[eye[0], eye[1], eye[2], 1.0]);
            words.extend_from_slice(&[width, height, direction[0], direction[1]]);
            words.extend_from_slice(&[MAX_STEP_PIXELS, 0.0, 0.0, 0.0]);
            for tap in &kernel {
                words.extend_from_slice(tap);
            }
            let bytes: Vec<u8> = words.iter().flat_map(|value| value.to_le_bytes()).collect();
            queue.write_buffer(&target.uniforms[index], 0, &bytes);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("skin's scattering"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(from),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: target.uniforms[index].as_entire_binding(),
                    },
                ],
            });
            let mut pass = super::passes::render_pass(
                encoder,
                "skin's scattering",
                into,
                Some(wgpu::Color::TRANSPARENT),
            );
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scattering_kernel_sums_to_one_a_colour_and_red_spreads_widest() {
        let taps = kernel();
        for channel in 1..4 {
            let total: f32 = taps.iter().map(|tap| tap[channel]).sum();
            assert!(
                (total - 1.0).abs() < 1e-5,
                "channel {channel} sums to {total}"
            );
        }
        // the share of each colour beyond half a millimetre: red's the most, blue's the least
        let beyond = |channel: usize| -> f32 {
            taps.iter()
                .filter(|tap| tap[0].abs() > 0.5)
                .map(|tap| tap[channel])
                .sum()
        };
        assert!(
            beyond(1) > beyond(2) && beyond(2) > beyond(3),
            "{} {} {}",
            beyond(1),
            beyond(2),
            beyond(3)
        );
        assert!(
            beyond(1) > 0.3,
            "red spreads past half a millimetre: {}",
            beyond(1)
        );
        // symmetric about the centre
        for index in 0..TAPS / 2 {
            assert!((taps[index][0] + taps[TAPS - 1 - index][0]).abs() < 1e-5);
            assert!((taps[index][1] - taps[TAPS - 1 - index][1]).abs() < 1e-6);
        }
    }

    #[test]
    fn a_matrix_times_its_inverse_is_the_identity() {
        let matrix = [
            1.2, 0.1, 0.0, 0.3, 0.0, 0.9, -0.2, 0.0, 0.4, 0.0, -1.1, -1.0, 0.5, -0.3, 2.0, 1.5,
        ];
        let inverse = inverse(&matrix).expect("invertible");
        for row in 0..4 {
            for column in 0..4 {
                let value: f32 = (0..4)
                    .map(|k| matrix[4 * k + row] * inverse[4 * column + k])
                    .sum();
                let wanted = if row == column { 1.0 } else { 0.0 };
                assert!((value - wanted).abs() < 1e-4, "({row} {column}) {value}");
            }
        }
    }
}
