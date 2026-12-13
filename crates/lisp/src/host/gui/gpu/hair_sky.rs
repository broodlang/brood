//! ADR-958: the sky through the hair. Under her hair her neck and jaw took the whole sky on the
//! GPU, where the path tracer has them in the hair's shade: the screen-space occlusion walks a
//! depth the fibres are never drawn into (they are drawn after the colour pass, ADR-813), and
//! the hair's opacity maps (ADR-827) are a light's, one set a shadow view, 24 views a scene.
//!
//! So each frame each woman's hair is laid into a box of voxels round it (`HairBox`, as many as
//! `BOXES`, one for each cluster of hair draws whose boxes meet, `boxes_round`): `cs_strand_lit`
//! (`MESH_SRC`), which reads each kept strand point once, adds its share of fibre length times
//! its width and π/4 over the voxel's volume (the hairs a ray crosses a metre there), times what
//! a hair of it absorbs per channel (`fibre_absorbed_share`), into `density`. Then `depths`
//! (here) walks from each voxel along each of `DIRECTIONS` ways to the box's edge and keeps
//! e^(−crossed) per channel in a 3D texture: box after box along x, `SIDE` texels each, a block of
//! `SIDE` slices a way along z, then one slice of header (each box's low corner and voxel, its
//! side and whether it is there). A surface that is not hair takes its sky's share as those
//! ways' light weighted by its cosine and the sky's irradiance about each (`hair_sky_through`).
//!
//! Only what a hair absorbs is lost: what it scatters, forward, aside or back, goes on through the
//! hair round it toward the skin, as the path tracer's does (the strands' own depth, ADR-952,
//! loses the same share). Losing all but the forward share took Amy's neck 10 to 21 L* under the
//! trace; losing the absorbed share, within 0 to 9.
//!
//! A woman small on the picture has a box of `FAR_SIDE` voxels a side, an eighth of the walk.
//!
//! PROTOTYPE (75, the large-light shadows' gate 2: a cost measure, not yet a decision): a near
//! woman's body is laid into her box too, as a solid. Her draws are drawn three times into it, along
//! each axis (`vs_body_volume`, `fs_body_volume` in `MESH_SRC`), each fragment flipping the bits of
//! its column of voxels beyond it (`body_bits`, a word a column), so a column's bits are the parity
//! of her surface before each voxel; a voxel is inside where two axes of three say so (her mesh has
//! openings: through the bust's cut the parity along one axis turns over). Then `levels` writes a
//! chain of `LEVELS` coarser boxes after the header, each voxel's light let through the hair across
//! one of the box's voxels (the mean of theirs) and her body's share of it, for a cone toward a large light
//! (`body_cone_through`).

/// Voxels along each side of a near woman's box: the texture's room for each box.
pub(super) const SIDE: u32 = 32;
/// … and of a woman's box under `FAR_PIXELS` across on the picture.
pub(super) const FAR_SIDE: u32 = 16;
/// How wide on the picture (pixels) a woman's hair is before her box is `SIDE`.
pub(super) const FAR_PIXELS: f32 = 160.0;
/// How many boxes a frame holds: as many women as a scene draws in full.
pub(super) const BOXES: u32 = 8;
/// The ways a voxel's light is walked (`hair_sky_direction` in `MESH_SRC`): the box's six axes,
/// then its eight corners.
pub(super) const DIRECTIONS: u32 = 14;
/// `HAIR_SKY_STRIDE` in `MESH_SRC`: one kept point in this many is laid into a near woman's box,
/// standing for as many; four times as few into a far woman's. (The shader's copy, checked.)
#[cfg(test)]
pub(super) const STRIDE: u32 = 4;
/// `HAIR_SKY_FIXED` in `MESH_SRC`: the density's words count crossings a metre in these steps.
#[cfg(test)]
pub(super) const FIXED: f32 = 64.0;
/// PROTOTYPE (75): the cone's levels after the header: each voxel twice the last, `SIDE` down to 4.
pub(super) const LEVELS: u32 = 4;
/// … the slices they take a box (32 + 16 + 8 + 4).
pub(super) const LEVEL_SLICES: u32 = 60;
/// The texture's format: filterable, and written by a compute pass.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Voxels of margin round a woman's hair, so the skin beside her outermost locks is inside.
const MARGIN_VOXELS: f32 = 2.0;
/// How near two hair draws' boxes come (metres) and are still one woman's.
const SAME_WOMAN: f32 = 0.05;

pub(super) const HAIR_SKY_SRC: &str = r#"
const SIDE: u32 = 32u;
const BOXES: u32 = 8u;
const DIRECTIONS: u32 = 14u;
const FIXED: f32 = 64.0;
@group(0) @binding(0) var<storage, read> density: array<u32>;
@group(0) @binding(1) var sky: texture_storage_3d<rgba16float, write>;
// two vec4 a box: its low corner and voxel; its side and 1 when it is there
@group(0) @binding(2) var<uniform> boxes: array<vec4<f32>, 16>;
// PROTOTYPE (75): her body's parity, a word a column of voxels, three axes a box
@group(0) @binding(3) var<storage, read> body_bits: array<u32>;
// which of the cone's levels a `levels` pipeline writes
override LEVEL: u32 = 0u;
const LEVELS_START: u32 = SIDE * DIRECTIONS + 1u;

// a level's first slice after the header (32, 16, 8, 4 slices before it)
fn level_start(level: u32) -> u32 {
    var start = LEVELS_START;
    var size = SIDE;
    for (var before = 0u; before < level; before = before + 1u) {
        start = start + size;
        size = size / 2u;
    }
    return start;
}

// her body at a voxel: inside where two of the three axes' parity says so
fn body_at(box: u32, cell: vec3<u32>) -> f32 {
    let column = SIDE * SIDE;
    let along_x = (body_bits[(box * 3u) * column + cell.z * SIDE + cell.y] >> cell.x) & 1u;
    let along_y = (body_bits[(box * 3u + 1u) * column + cell.z * SIDE + cell.x] >> cell.y) & 1u;
    let along_z = (body_bits[(box * 3u + 2u) * column + cell.y * SIDE + cell.x] >> cell.z) & 1u;
    return select(0.0, 1.0, along_x + along_y + along_z >= 2u);
}

// PROTOTYPE (75): a level of the cone's chain, each voxel the mean of the box's own voxels under it:
// what the hair lets through across the block's own width, rgb (the mean over its columns down each
// axis of e^(−crossed), not e^(−mean crossed): hair is in locks, and light goes on between them,
// which a mean density darkens away), and the share of those columns her body meets, a (what of
// the block her body covers as the light sees it: a solid covers more of a view than of a volume)
@compute @workgroup_size(4, 4, 4)
fn levels(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = SIDE >> LEVEL;
    let box = id.z / size;
    let cell = vec3<u32>(id.x, id.y, id.z % size);
    if (box >= BOXES || any(cell >= vec3<u32>(size))) {
        return;
    }
    let shape = boxes[box * 2u + 1u];
    let side = u32(shape.x);
    if (shape.y < 0.5 || side < SIDE) {
        return;
    }
    let span = 1u << LEVEL;
    let voxel = boxes[box * 2u].w;
    // (the hair: what passes the block across its whole width, column by column down each axis,
    // the mean of the columns' e^(−crossed): a lock in a block is one lock across it, which the
    // light either meets or misses, not voxels met independently one after another)
    var through = vec3<f32>(0.0);
    var body = 0.0;
    for (var axis = 0u; axis < 3u; axis = axis + 1u) {
        for (var v = 0u; v < span; v = v + 1u) {
            for (var u = 0u; u < span; u = u + 1u) {
                var crossed = vec3<f32>(0.0);
                var met = 0.0;
                for (var along = 0u; along < span; along = along + 1u) {
                    var offset = vec3<u32>(along, u, v);
                    if (axis == 1u) {
                        offset = vec3<u32>(u, along, v);
                    } else if (axis == 2u) {
                        offset = vec3<u32>(u, v, along);
                    }
                    let fine = cell * span + offset;
                    crossed = crossed + lost_at(box, vec3<i32>(fine));
                    met = max(met, body_at(box, fine));
                }
                through = through + exp(-crossed * voxel);
                body = body + met;
            }
        }
    }
    let columns = f32(span * span);
    let mean = vec4<f32>(through / (3.0 * columns), body / (3.0 * columns));
    textureStore(sky, vec3<u32>(box * SIDE + cell.x, cell.y, level_start(LEVEL) + cell.z), mean);
}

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

fn crossed_at(box: u32, cell: vec3<i32>) -> vec3<f32> {
    let index = ((box * SIDE + u32(cell.z)) * SIDE * SIDE + u32(cell.y) * SIDE + u32(cell.x)) * 6u;
    return vec3<f32>(f32(density[index]), f32(density[index + 1u]), f32(density[index + 2u])) / FIXED;
}

// (PROTOTYPE, 75) the same voxel's crossings at the hairs' whole loss, for a light's shadow
fn lost_at(box: u32, cell: vec3<i32>) -> vec3<f32> {
    let index = ((box * SIDE + u32(cell.z)) * SIDE * SIDE + u32(cell.y) * SIDE + u32(cell.x)) * 6u + 3u;
    return vec3<f32>(f32(density[index]), f32(density[index + 1u]), f32(density[index + 2u])) / FIXED;
}

// each voxel's light let through toward each way: a step of a voxel at a time from its centre
// to the box's edge, the crossings a metre of each voxel stepped through times the step
@compute @workgroup_size(4, 4, 4)
fn depths(@builtin(global_invocation_id) id: vec3<u32>) {
    let box = id.z / SIDE;
    let cell = vec3<u32>(id.x, id.y, id.z % SIDE);
    if (box >= BOXES) {
        return;
    }
    let shape = boxes[box * 2u + 1u];
    let side = u32(shape.x);
    if (shape.y < 0.5 || any(cell >= vec3<u32>(side))) {
        return;
    }
    let voxel = boxes[box * 2u].w;
    let start = vec3<f32>(cell) + vec3<f32>(0.5);
    for (var way = 0u; way < DIRECTIONS; way = way + 1u) {
        let direction = direction_of(way);
        var crossed = crossed_at(box, vec3<i32>(cell)) * 0.5;
        var place = start;
        for (var step = 0u; step < side * 2u; step = step + 1u) {
            place = place + direction;
            if (any(place < vec3<f32>(0.0)) || any(place >= vec3<f32>(f32(side)))) {
                break;
            }
            crossed = crossed + crossed_at(box, vec3<i32>(floor(place)));
        }
        let through = exp(-crossed * voxel);
        textureStore(sky, vec3<u32>(box * SIDE + cell.x, cell.y, cell.z + way * SIDE), vec4<f32>(through, 1.0));
    }
}
"#;

/// A woman's box this frame: its low corner, a voxel's side (metres), how many voxels a side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct HairBox {
    pub(super) low: [f32; 3],
    pub(super) voxel: f32,
    pub(super) side: u32,
}

/// The boxes round a scene's hair draws' world boxes (`hairs`, low and high corners): the draws
/// whose boxes come within `SAME_WOMAN` of each other are one woman's, and each woman's box is a
/// cube round hers (`cube_round`), `SIDE` voxels a side, or `FAR_SIDE` where `pixels` (how wide a
/// world box is on the picture) finds hers under `FAR_PIXELS`. The `BOXES` widest on the picture.
pub(super) fn boxes_round(
    hairs: &[[[f32; 3]; 2]],
    pixels: impl Fn([[f32; 3]; 2]) -> f32,
) -> Vec<HairBox> {
    let mut women: Vec<[[f32; 3]; 2]> = Vec::new();
    for hair in hairs {
        let mut merged = *hair;
        // (a draw may join two women's boxes into one: merged until none meets another)
        loop {
            let meeting = women.iter().position(|woman| {
                (0..3).all(|axis| {
                    woman[0][axis] - SAME_WOMAN <= merged[1][axis]
                        && merged[0][axis] - SAME_WOMAN <= woman[1][axis]
                })
            });
            match meeting {
                Some(index) => {
                    let woman = women.swap_remove(index);
                    merged = [
                        std::array::from_fn(|axis| woman[0][axis].min(merged[0][axis])),
                        std::array::from_fn(|axis| woman[1][axis].max(merged[1][axis])),
                    ];
                }
                None => break,
            }
        }
        women.push(merged);
    }
    let mut widths: Vec<(f32, [[f32; 3]; 2])> = women
        .into_iter()
        .map(|woman| (pixels(woman), woman))
        .collect();
    widths.sort_by(|first, second| second.0.total_cmp(&first.0));
    widths
        .into_iter()
        .take(BOXES as usize)
        .map(|(width, woman)| {
            let side = if width < FAR_PIXELS { FAR_SIDE } else { SIDE };
            let (low, voxel) = cube_round(woman, side);
            HairBox { low, voxel, side }
        })
        .collect()
}

/// For measuring only (`BROOD_HAIR_SKY_BOXES`, 1 … `BOXES`): how many times the first box is
/// walked, the walk's cost for that many near women. None: as the hair is.
pub(super) fn trial_boxes() -> Option<usize> {
    static COUNT: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *COUNT.get_or_init(|| {
        std::env::var("BROOD_HAIR_SKY_BOXES")
            .ok()?
            .parse::<usize>()
            .ok()
            .map(|count| count.clamp(1, BOXES as usize))
    })
}

/// The box round `hair` (a world box, low and high corners) at `side` voxels a side: a cube,
/// centred on it, a voxel its longest extent and the margin over `side`; its low corner and voxel.
pub(super) fn cube_round(hair: [[f32; 3]; 2], side: u32) -> ([f32; 3], f32) {
    let extent = (0..3)
        .map(|axis| hair[1][axis] - hair[0][axis])
        .fold(0.0f32, f32::max);
    let voxel = extent / (side as f32 - 2.0 * MARGIN_VOXELS);
    let half = voxel * side as f32 * 0.5;
    let low = std::array::from_fn(|axis| (hair[0][axis] + hair[1][axis]) * 0.5 - half);
    (low, voxel)
}

/// The box, its texture, its density and the pass that walks it.
pub(super) struct HairSky {
    texture: wgpu::Texture,
    /// What the colour pass and `cs_strand_lit` read (group 0, binding 19).
    pub(super) view: wgpu::TextureView,
    /// What `cs_strand_lit` adds to (group 3, binding 19).
    pub(super) density: wgpu::Buffer,
    /// PROTOTYPE (75): her body's parity, what `fs_body_volume` flips (group 0, binding 21).
    pub(super) body_bits: wgpu::Buffer,
    /// The boxes (two vec4 each), also what `vs_body_volume` reads (group 0, binding 22).
    pub(super) uniform: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
    level_pipelines: Vec<wgpu::ComputePipeline>,
    group: wgpu::BindGroup,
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
                width: SIDE * BOXES,
                height: SIDE,
                depth_or_array_layers: SIDE * DIRECTIONS + 1 + LEVEL_SLICES,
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
            size: u64::from(BOXES * SIDE * SIDE * SIDE * 6 * 4),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let body_bits = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("body volume bits"),
            size: u64::from(BOXES * 3 * SIDE * SIDE * 4),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hair sky boxes"),
            size: u64::from(BOXES) * 32,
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hair sky"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("hair sky"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("depths"),
            compilation_options: Default::default(),
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        let level_pipelines = (0..LEVELS)
            .map(|level| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("body volume level"),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some("levels"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("LEVEL", f64::from(level))],
                        ..Default::default()
                    },
                    cache: super::pipeline_cache::of(device).as_ref(),
                })
            })
            .collect();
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
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: body_bits.as_entire_binding(),
                },
            ],
        });
        HairSky {
            texture,
            view,
            density,
            body_bits,
            uniform,
            pipeline,
            level_pipelines,
            group,
        }
    }

    /// Sets the frame's boxes (none: no hair, every surface its whole sky) and clears the
    /// density `cs_strand_lit` adds to; before the frame's command buffer runs.
    pub(super) fn begin(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        boxes: &[HairBox],
    ) {
        let mut words = vec![0.0f32; BOXES as usize * 8];
        for (index, hair_box) in boxes.iter().take(BOXES as usize).enumerate() {
            words[index * 8..index * 8 + 6].copy_from_slice(&[
                hair_box.low[0],
                hair_box.low[1],
                hair_box.low[2],
                hair_box.voxel,
                hair_box.side as f32,
                1.0,
            ]);
        }
        let halves: Vec<u8> = words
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
                bytes_per_row: Some(BOXES * 2 * 8),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: BOXES * 2,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        queue.write_buffer(&self.uniform, 0, &bytes);
        encoder.clear_buffer(&self.density, 0, None);
        encoder.clear_buffer(&self.body_bits, 0, None);
    }

    /// Records the walk in `pass`, after `cs_strand_lit`'s dispatches have laid the hair into
    /// the density (in the same compute pass, timed with them: `:fibres`).
    pub(super) fn walk(&self, pass: &mut wgpu::ComputePass) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        let groups = SIDE.div_ceil(4);
        pass.dispatch_workgroups(groups, groups, groups * BOXES);
        // (PROTOTYPE, 75: the cone's levels, from the density and her body's parity)
        for (level, pipeline) in self.level_pipelines.iter().enumerate() {
            let size = (SIDE >> level).div_ceil(4);
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(size, size, size * BOXES);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_is_a_cube_round_the_hair_with_its_margin() {
        let (low, voxel) = cube_round([[0.0, 1.0, -0.1], [0.3, 1.6, 0.2]], SIDE);
        let side = voxel * SIDE as f32;
        assert!((voxel - 0.6 / (SIDE as f32 - 4.0)).abs() < 1e-6);
        assert!((low[1] + side * 0.5 - 1.3).abs() < 1e-5);
        assert!(low[0] < 0.0 && low[0] + side > 0.3);
    }

    #[test]
    fn each_woman_has_a_box_of_her_own_and_a_far_one_a_smaller() {
        let woman = |x: f32| [[x, 1.3, -0.1], [x + 0.3, 1.8, 0.2]];
        // (her hair in two draws that touch: one woman)
        let near = [woman(0.0), [[0.25, 1.2, -0.1], [0.4, 1.7, 0.2]], woman(2.0)];
        let boxes = boxes_round(&near, |hair| if hair[0][0] < 1.0 { 400.0 } else { 90.0 });
        assert_eq!(boxes.len(), 2);
        assert_eq!(boxes[0].side, SIDE);
        assert_eq!(boxes[1].side, FAR_SIDE);
        assert!(boxes[0].low[0] < 0.0 && boxes[0].low[0] + boxes[0].voxel * SIDE as f32 > 0.4);
        // (nine women: the eight widest)
        let crowd: Vec<_> = (0..9).map(|index| woman(index as f32)).collect();
        let boxes = boxes_round(&crowd, |hair| 1000.0 - hair[0][0]);
        assert_eq!(boxes.len(), BOXES as usize);
        assert!(boxes.iter().all(|hair_box| hair_box.low[0] < 7.5));
    }

    #[test]
    fn the_shaders_hold_the_same_box() {
        let mesh = super::super::shaders::MESH_SRC;
        assert!(mesh.contains(&format!("const HAIR_SKY_SIDE: u32 = {SIDE}u;")));
        assert!(mesh.contains(&format!("const HAIR_SKY_DIRECTIONS: u32 = {DIRECTIONS}u;")));
        assert!(mesh.contains(&format!("const HAIR_SKY_FIXED: f32 = {FIXED:.1};")));
        assert!(mesh.contains(&format!("const HAIR_SKY_BOXES: u32 = {BOXES}u;")));
        assert!(mesh.contains(&format!("const HAIR_SKY_STRIDE: u32 = {STRIDE}u;")));
        assert!(HAIR_SKY_SRC.contains(&format!("const BOXES: u32 = {BOXES}u;")));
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
