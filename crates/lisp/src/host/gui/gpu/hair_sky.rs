//! ADR-953: the sky through the hair. Under her hair her neck and jaw took the whole sky on the
//! GPU, where the path tracer has them in the hair's shade: the screen-space occlusion walks a
//! depth the fibres are never drawn into (they are drawn after the colour pass, ADR-813), and
//! the hair's opacity maps (ADR-827) are a light's, one set a shadow view, 24 views a scene.
//!
//! So each frame the scene's hair is laid into a box of `SIDE`³ voxels round it: `cs_strand_lit`
//! (`MESH_SRC`), which reads each kept strand point once, adds its share of fibre length times its
//! width and π/4 over the voxel's volume (the hairs a ray crosses a metre there), times its own
//! loss a hair per channel (`fibre_loss`), into `density`. Then `depths` (here) walks from each
//! voxel along each of `DIRECTIONS` ways to the box's edge and keeps e^(−crossed) per channel in a
//! 3D texture, a block of `SIDE` slices a way, after them one slice of header (the box's low
//! corner and a voxel's side; whether the scene has hair). A surface that is not hair takes its
//! sky's share as those ways' light weighted by its cosine and the sky's irradiance about each
//! (`hair_sky_through`). The light comes through coloured, as the path tracer's does: a hair
//! passes on what it scatters forward.
//!
//! One box for the frame (the first scene that has hair): more women, more boxes, is the next
//! step (each woman her own, smaller for a woman far off).

/// Voxels along each side of the box.
pub(super) const SIDE: u32 = 32;
/// The ways a voxel's light is walked (`hair_sky_direction` in `MESH_SRC`): the box's six axes,
/// then its eight corners.
pub(super) const DIRECTIONS: u32 = 14;
/// `HAIR_SKY_FIXED` in `MESH_SRC`: the density's words count crossings a metre in these steps.
pub(super) const FIXED: f32 = 64.0;
/// The texture's format: filterable, and written by a compute pass.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Voxels of margin round the hair's box, so the skin beside the outermost locks is inside.
const MARGIN_VOXELS: f32 = 2.0;

pub(super) const HAIR_SKY_SRC: &str = r#"
const SIDE: u32 = 32u;
const DIRECTIONS: u32 = 14u;
const FIXED: f32 = 64.0;
@group(0) @binding(0) var<storage, read> density: array<u32>;
@group(0) @binding(1) var sky: texture_storage_3d<rgba16float, write>;
@group(0) @binding(2) var<uniform> box: vec4<f32>;

fn direction_of(way: u32) -> vec3<f32> {
    if (way < 6u) {
        let axis = way / 2u;
        let sign = select(1.0, -1.0, (way & 1u) != 0u);
        return vec3<f32>(select(0.0, sign, axis == 0u), select(0.0, sign, axis == 1u), select(0.0, sign, axis == 2u));
    }
    let corner = way - 6u;
    return normalize(vec3<f32>(
        select(1.0, -1.0, (corner & 1u) != 0u),
        select(1.0, -1.0, (corner & 2u) != 0u),
        select(1.0, -1.0, (corner & 4u) != 0u)));
}

fn crossed_at(cell: vec3<i32>) -> vec3<f32> {
    let index = (u32(cell.z) * SIDE * SIDE + u32(cell.y) * SIDE + u32(cell.x)) * 3u;
    return vec3<f32>(f32(density[index]), f32(density[index + 1u]), f32(density[index + 2u])) / FIXED;
}

// each voxel's light let through toward each way: a step of a voxel at a time from its centre
// to the box's edge, the crossings a metre of each voxel stepped through times the step
@compute @workgroup_size(4, 4, 4)
fn depths(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id >= vec3<u32>(SIDE))) {
        return;
    }
    let side = f32(SIDE);
    let start = vec3<f32>(id) + vec3<f32>(0.5);
    for (var way = 0u; way < DIRECTIONS; way = way + 1u) {
        let direction = direction_of(way);
        var crossed = crossed_at(vec3<i32>(id)) * 0.5;
        var place = start;
        for (var step = 0u; step < SIDE * 2u; step = step + 1u) {
            place = place + direction;
            if (any(place < vec3<f32>(0.0)) || any(place >= vec3<f32>(side))) {
                break;
            }
            crossed = crossed + crossed_at(vec3<i32>(floor(place)));
        }
        let through = exp(-crossed * box.w);
        textureStore(sky, vec3<u32>(id.x, id.y, id.z + way * SIDE), vec4<f32>(through, 1.0));
    }
}
"#;

/// The box, its texture, its density and the pass that walks it.
pub(super) struct HairSky {
    texture: wgpu::Texture,
    /// What the colour pass and `cs_strand_lit` read (group 0, binding 19).
    pub(super) view: wgpu::TextureView,
    /// What `cs_strand_lit` adds to (group 3, binding 19).
    pub(super) density: wgpu::Buffer,
    uniform: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
}

/// The box round `hair` (a world box, low and high corners): a cube, centred on it, a voxel's
/// side its longest extent and the margin over `SIDE`; its low corner and that side.
pub(super) fn cube_round(hair: [[f32; 3]; 2]) -> ([f32; 3], f32) {
    let extent = (0..3)
        .map(|axis| hair[1][axis] - hair[0][axis])
        .fold(0.0f32, f32::max);
    let voxel = extent / (SIDE as f32 - 2.0 * MARGIN_VOXELS);
    let half = voxel * SIDE as f32 * 0.5;
    let low = std::array::from_fn(|axis| (hair[0][axis] + hair[1][axis]) * 0.5 - half);
    (low, voxel)
}

/// `value` as a half float's bits, rounded to the nearest; past a half's range, its largest, and
/// under its least normal, zero (the header's corner and voxel: metres, never so small).
pub(super) fn half_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    if exponent <= 0 {
        return sign;
    }
    if exponent >= 31 {
        return sign | 0x7bff;
    }
    let mantissa = bits & 0x7f_ffff;
    let rounded = ((exponent as u32) << 10) + ((mantissa + 0x1000) >> 13);
    sign | rounded.min(0x7bff) as u16
}

impl HairSky {
    pub(super) fn new(device: &wgpu::Device) -> HairSky {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hair sky"),
            size: wgpu::Extent3d {
                width: SIDE,
                height: SIDE,
                depth_or_array_layers: SIDE * DIRECTIONS + 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let density = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hair sky density"),
            size: u64::from(SIDE * SIDE * SIDE * 3 * 4),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hair sky box"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hair sky"),
            source: wgpu::ShaderSource::Wgsl(HAIR_SKY_SRC.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hair sky"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D3,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("hair sky"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("hair sky"),
                    bind_group_layouts: &[Some(&layout)],
                    immediate_size: 0,
                }),
            ),
            module: &module,
            entry_point: Some("depths"),
            compilation_options: Default::default(),
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hair sky"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: density.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        HairSky {
            texture,
            view,
            density,
            uniform,
            pipeline,
            group,
        }
    }

    /// Sets the frame's box round `hair` (none: no hair, every surface its whole sky) and clears
    /// the density `cs_strand_lit` adds to; before the frame's command buffer runs.
    pub(super) fn begin(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        hair: Option<[[f32; 3]; 2]>,
    ) {
        let (low, voxel, active) = match hair {
            Some(hair) => {
                let (low, voxel) = cube_round(hair);
                (low, voxel, 1.0)
            }
            None => ([0.0; 3], 0.0, 0.0),
        };
        let header: [f32; 8] = [low[0], low[1], low[2], voxel, active, 0.0, 0.0, 0.0];
        let halves: Vec<u8> = header
            .iter()
            .flat_map(|value| half_bits(*value).to_le_bytes())
            .collect();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: SIDE * DIRECTIONS,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &halves,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 2,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let box_words: [f32; 4] = [low[0], low[1], low[2], voxel];
        let box_bytes: Vec<u8> = box_words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        queue.write_buffer(&self.uniform, 0, &box_bytes);
        encoder.clear_buffer(&self.density, 0, None);
    }

    /// Records the walk, after `cs_strand_lit` has laid the hair into the density.
    pub(super) fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("hair sky"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        let groups = SIDE.div_ceil(4);
        pass.dispatch_workgroups(groups, groups, groups);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_is_a_cube_round_the_hair_with_its_margin() {
        let (low, voxel) = cube_round([[0.0, 1.0, -0.1], [0.3, 1.6, 0.2]]);
        let side = voxel * SIDE as f32;
        assert!((voxel - 0.6 / (SIDE as f32 - 4.0)).abs() < 1e-6);
        assert!((low[1] + side * 0.5 - 1.3).abs() < 1e-5);
        assert!(low[0] < 0.0 && low[0] + side > 0.3);
    }

    #[test]
    fn the_shaders_hold_the_same_box() {
        let mesh = super::super::shaders::MESH_SRC;
        assert!(mesh.contains(&format!("const HAIR_SKY_SIDE: u32 = {SIDE}u;")));
        assert!(mesh.contains(&format!("const HAIR_SKY_DIRECTIONS: u32 = {DIRECTIONS}u;")));
        assert!(mesh.contains(&format!("const HAIR_SKY_FIXED: f32 = {FIXED:.1};")));
        assert!(HAIR_SKY_SRC.contains(&format!("const SIDE: u32 = {SIDE}u;")));
        assert!(HAIR_SKY_SRC.contains(&format!("const DIRECTIONS: u32 = {DIRECTIONS}u;")));
        assert!(HAIR_SKY_SRC.contains(&format!("const FIXED: f32 = {FIXED:.1};")));
    }

    #[test]
    fn a_half_float_holds_the_header() {
        assert_eq!(half_bits(1.0), 0x3c00);
        assert_eq!(half_bits(-2.0), 0xc000);
        assert_eq!(half_bits(0.0), 0);
        let back = |bits: u16| {
            let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
            let exponent = i32::from((bits >> 10) & 0x1f) - 15;
            sign * (1.0 + f32::from(bits & 0x3ff) / 1024.0) * 2f32.powi(exponent)
        };
        assert!((back(half_bits(1.4632)) - 1.4632).abs() < 1e-3);
        assert!((back(half_bits(0.0175)) - 0.0175).abs() < 2e-5);
    }

    #[test]
    fn the_walk_validates() {
        let module = wgpu::naga::front::wgsl::parse_str(HAIR_SKY_SRC).expect("parses");
        wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("validates");
    }
}
