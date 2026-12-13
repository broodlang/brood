//! ADR-900: a scene's participating medium (`:fog`): air that scatters and absorbs light, so a
//! lamp's light is a lit cone, a window's light falls in shafts and a far wall fades. Drawn as the
//! real-time engines draw it (Wronski's froxels, 2014; Hillaire's integration, 2015): a grid
//! aligned with the camera's frustum, a column every `TILE` pixels of the picture (at most
//! `MOST_COLUMNS` a side) and `SLICES` slices deep, each slice the same ratio deeper than the one
//! before from `NEAR` to the farthest the scene's draws lie (`plan`).
//!
//! Two compute passes before the colour pass. The light pass (`cs_fog_light` in `MESH_SRC`, a
//! pipeline of the mesh shader's own module, so a froxel is lit by the same light, shadow and
//! ambient code a surface is) lights each froxel at one point: every scene light by Henyey and
//! Greenstein's phase through its shadow maps (ADR-899's cascades, ADR-800's cube faces and spot
//! maps), and the ambient light where it stands, times the density's scattering share, plus the
//! medium's glow. The integration (`FOG_SRC`) marches each column front to back into the light
//! scattered toward the eye before each slice's far depth and the share let through. The colour
//! pass reads that grid at group 0 binding 17 (`fog_before` in `MESH_SRC`, trilinear) at every
//! fragment's own point (a surface's, a hair's, a fibre's, a blended pane's), and the
//! environment's backdrop (ADR-893) through the whole grid.
//!
//! With `:temporal` each froxel is lit at a point moved through it frame by frame and blended into
//! last frame's light at the same place in the world (`HISTORY_WEIGHT` of the new). Without it,
//! at its middle: the grid is read trilinearly and each slice integrated exactly for a medium
//! even through it, so neither a slice nor a froxel shows as a step.

use crate::host::gui::mesh::{Bounds, Fog, Scene};
use std::cell::Cell;

/// The picture's pixels a column of froxels stands for along each side, until the grid reaches
/// `MOST_COLUMNS`.
pub(super) const TILE: u32 = 8;

/// The most columns (or rows) of froxels: past 1536 pixels a froxel stands for more than `TILE`.
pub(super) const MOST_COLUMNS: u32 = 192;

/// The grid's slices along the camera's view.
pub(super) const SLICES: u32 = 64;

/// The depth (metres ahead of the eye) the slices' ratio is reckoned from: the first slice runs
/// from the eye to `NEAR` times one step of it.
pub(super) const NEAR: f32 = 0.1;

/// The grid's far depth is the farthest the scene's draws lie ahead, held to these metres (and
/// `UNBOUNDED_FAR` for a scene whose draws have no bounds): past it the fog is the whole grid's.
pub(super) const NEAREST_FAR: f32 = 2.0;
pub(super) const FARTHEST: f32 = 200.0;
pub(super) const UNBOUNDED_FAR: f32 = 50.0;

/// The share of a froxel's light taken from this frame over its history under `:temporal`:
/// about the last ten frames' points through it, as a temporal resolve keeps.
pub(super) const HISTORY_WEIGHT: f32 = 0.1;

/// The words of `SceneU` this feature adds (`fog_forward`, `fog_grid`, `fog_depths`).
pub(super) const SCENE_WORDS: usize = 12;

/// The passes' uniform's bytes (`FogU`): the camera's inverse, its way, the grid's size, its
/// depths, the medium (four vec4), the jitter, and last frame's camera, way and depths.
pub(super) const UNIFORM_BYTES: u64 = (16 + 4 + 4 + 4 + 4 * 4 + 16 + 4 + 4) * 4;

/// A scene's froxel grid this frame: its size, the camera it is laid through and that camera's
/// inverse, the way it looks (`[x y z w]`: a point's depth is `x y z · point + w`), and its
/// slices' depths (`FogU::depths`: the first slice's far depth, `NEAR`, the far depth, ln(far /
/// near)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FogGrid {
    pub(super) columns: u32,
    pub(super) rows: u32,
    pub(super) slices: u32,
    pub(super) view_proj: [f32; 16],
    pub(super) unproject: [f32; 16],
    pub(super) forward: [f32; 4],
    pub(super) depths: [f32; 4],
}

/// A column-major matrix times `[x y z w]`.
fn transformed(matrix: &[f32; 16], point: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|row| {
        (0..4)
            .map(|column| matrix[4 * column + row] * point[column])
            .sum()
    })
}

/// `scene`'s froxel grid, when it has `:fog` and a camera with an inverse; `world` the bounds of
/// its draws, whose farthest corner ahead sets the far depth.
pub(super) fn plan(scene: &Scene, world: Option<Bounds>) -> Option<FogGrid> {
    scene.fog?;
    let unproject = crate::host::gui::mesh::inverse(&scene.view_proj)?;
    let point = |depth: f32| {
        let clip = transformed(&unproject, [0.0, 0.0, depth, 1.0]);
        [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]]
    };
    let (start, end) = (point(0.0), point(0.5));
    let way: [f32; 3] = std::array::from_fn(|axis| end[axis] - start[axis]);
    let length = way.iter().map(|part| part * part).sum::<f32>().sqrt();
    if !(length.is_finite() && length > 0.0) {
        return None;
    }
    let forward = way.map(|part| part / length);
    // depths from the eye for a perspective camera (its w row is not [0 0 0 1]), from the near
    // plane for an orthographic one
    let perspective = [scene.view_proj[3], scene.view_proj[7], scene.view_proj[11]]
        .iter()
        .any(|part| part.abs() > 1e-9);
    let origin = if perspective { scene.eye } else { start };
    let offset = -(0..3).map(|axis| forward[axis] * origin[axis]).sum::<f32>();
    let depth_of =
        |corner: [f32; 3]| (0..3).map(|axis| forward[axis] * corner[axis]).sum::<f32>() + offset;
    let far = world.map_or(UNBOUNDED_FAR, |[low, high]| {
        (0..8)
            .map(|corner| {
                depth_of([
                    if corner & 1 == 0 { low[0] } else { high[0] },
                    if corner & 2 == 0 { low[1] } else { high[1] },
                    if corner & 4 == 0 { low[2] } else { high[2] },
                ])
            })
            .fold(f32::MIN, f32::max)
            .clamp(NEAREST_FAR, FARTHEST)
    });
    let ratio = (far / NEAR).ln();
    let (width, height) = scene.pixel_size();
    let side = |pixels: u32| pixels.div_ceil(TILE).clamp(1, MOST_COLUMNS);
    Some(FogGrid {
        columns: side(width),
        rows: side(height),
        slices: SLICES,
        view_proj: scene.view_proj,
        unproject,
        forward: [forward[0], forward[1], forward[2], offset],
        depths: [NEAR * (ratio / SLICES as f32).exp(), NEAR, far, ratio],
    })
}

/// `SceneU::fog_forward`, `fog_grid` and `fog_depths` for a scene's grid (none: zeros, no fog).
pub(super) fn scene_words(grid: Option<&FogGrid>) -> Vec<u32> {
    let Some(grid) = grid else {
        return vec![0; SCENE_WORDS];
    };
    let mut words: Vec<u32> = grid.forward.iter().map(|value| value.to_bits()).collect();
    words.extend_from_slice(&[grid.columns, grid.rows, grid.slices, 1]);
    words.extend(grid.depths.iter().map(|value| value.to_bits()));
    words
}

/// The passes' uniform (`FogU`) for a scene's medium and grid, lit this frame at `jitter` within
/// each froxel, blended into the history laid through `previous` (last frame's grid) when given.
pub(super) fn uniform(
    fog: Fog,
    grid: &FogGrid,
    jitter: [f32; 3],
    previous: Option<&FogGrid>,
) -> Vec<u8> {
    let mut floats: Vec<f32> = grid.unproject.to_vec();
    floats.extend_from_slice(&grid.forward);
    let mut bytes: Vec<u8> = floats
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    bytes.extend(
        [
            grid.columns,
            grid.rows,
            grid.slices,
            u32::from(previous.is_some()),
        ]
        .iter()
        .flat_map(|word| word.to_le_bytes()),
    );
    let mut rest: Vec<f32> = grid.depths.to_vec();
    rest.extend_from_slice(&[fog.density, fog.anisotropy, fog.height, fog.falloff]);
    rest.extend_from_slice(&[fog.albedo[0], fog.albedo[1], fog.albedo[2], 0.0]);
    rest.extend_from_slice(&[fog.emission[0], fog.emission[1], fog.emission[2], 0.0]);
    rest.extend_from_slice(&[
        jitter[0],
        jitter[1],
        jitter[2],
        if previous.is_some() {
            HISTORY_WEIGHT
        } else {
            1.0
        },
    ]);
    match previous {
        Some(before) => {
            rest.extend_from_slice(&before.view_proj);
            rest.extend_from_slice(&before.forward);
            rest.extend_from_slice(&before.depths);
        }
        None => rest.resize(rest.len() + 24, 0.0),
    }
    bytes.extend(rest.iter().flat_map(|value| value.to_le_bytes()));
    bytes
}

/// Where in its froxel each is lit in a frame whose occlusion turns are `turns` (ADR-885's R2
/// points, each frame's own under `:temporal`): across, down and along its slice; the middle in a
/// frame drawn once.
pub(super) fn jitter(turns: Option<[f32; 2]>) -> [f32; 3] {
    match turns {
        Some([first, second]) => [second, (first + second).fract(), first],
        None => [0.5; 3],
    }
}

/// The light pass (`cs_fog_light`, of the mesh shader's module) and the integration
/// (`integrate`, `FOG_SRC`), and their groups' layouts: the light pass's scene group (the scene's
/// uniform at its dynamic offset, the shadow maps and their sampler, the probes and the
/// environment: what lighting a point reads) and its own (the uniform, the history, the light).
pub(super) struct FogPipelines {
    scene_layout: wgpu::BindGroupLayout,
    light_layout: wgpu::BindGroupLayout,
    light: wgpu::ComputePipeline,
    integrate_layout: wgpu::BindGroupLayout,
    integrate: wgpu::ComputePipeline,
}

/// A layout entry the compute stage reads: a uniform, or a storage buffer read or written.
fn compute_buffer(
    binding: u32,
    ty: wgpu::BufferBindingType,
    dynamic: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        },
        count: None,
    }
}

impl FogPipelines {
    pub(super) fn new(device: &wgpu::Device, mesh_module: &wgpu::ShaderModule) -> FogPipelines {
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let written = wgpu::BufferBindingType::Storage { read_only: false };
        let shadow_maps = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        };
        // (the bindings the mesh shader declares them at, those `cs_fog_light` reads alone)
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog light scene"),
            entries: &[
                compute_buffer(0, wgpu::BufferBindingType::Uniform, true),
                shadow_maps(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                shadow_maps(5),
                compute_buffer(11, read, false),
                compute_buffer(13, read, false),
            ],
        });
        let light_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog light"),
            entries: &[
                compute_buffer(1, wgpu::BufferBindingType::Uniform, false),
                compute_buffer(2, read, false),
                compute_buffer(3, written, false),
            ],
        });
        let light_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("fog light"),
                bind_group_layouts: &[Some(&scene_layout), Some(&light_layout)],
                immediate_size: 0,
            });
        let light = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("fog light"),
            layout: Some(&light_pipeline_layout),
            module: mesh_module,
            entry_point: Some("cs_fog_light"),
            compilation_options: Default::default(),
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        let integrate_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fog integration"),
            source: wgpu::ShaderSource::Wgsl(super::shaders::FOG_SRC.into()),
        });
        let integrate_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog integration"),
            entries: &[
                compute_buffer(0, wgpu::BufferBindingType::Uniform, false),
                compute_buffer(1, read, false),
                compute_buffer(2, written, false),
            ],
        });
        let integrate_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("fog integration"),
                bind_group_layouts: &[Some(&integrate_layout)],
                immediate_size: 0,
            });
        let integrate = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("fog integration"),
            layout: Some(&integrate_pipeline_layout),
            module: &integrate_module,
            entry_point: Some("integrate"),
            compilation_options: Default::default(),
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        FogPipelines {
            scene_layout,
            light_layout,
            light,
            integrate_layout,
            integrate,
        }
    }
}

/// What the light pass reads of the scene, as the colour pass binds it: the scene uniforms'
/// buffer (at the scene's dynamic offset), its two shadow map arrays and their comparison
/// sampler, its probes and its environment.
pub(super) struct FogSceneInputs<'a> {
    pub(super) scene_buffer: &'a wgpu::Buffer,
    pub(super) scene_bytes: u64,
    pub(super) scene_offset: u32,
    pub(super) shadow_maps: &'a wgpu::TextureView,
    pub(super) smaller_shadow_maps: &'a wgpu::TextureView,
    pub(super) shadow_sampler: &'a wgpu::Sampler,
    pub(super) probes: &'a wgpu::Buffer,
    pub(super) environment: &'a wgpu::Buffer,
}

/// A scene's froxel buffers, kept while its grid's size stays: the uniform, each froxel's
/// scattered light and extinction twice (this frame's, and last frame's, the history), and the
/// integrated grid the colour pass reads.
pub(super) struct FogTarget {
    pub(super) size: [u32; 3],
    uniform: wgpu::Buffer,
    scattering: [wgpu::Buffer; 2],
    pub(super) volume: wgpu::Buffer,
    /// Which of `scattering` holds the last frame's light, and the grid it was laid through.
    newest: Cell<usize>,
    previous: Cell<Option<FogGrid>>,
}

impl FogTarget {
    pub(super) fn new(device: &wgpu::Device, grid: &FogGrid) -> FogTarget {
        let froxels = u64::from(grid.columns) * u64::from(grid.rows) * u64::from(grid.slices);
        let froxel_buffer = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: froxels * 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        FogTarget {
            size: [grid.columns, grid.rows, grid.slices],
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fog"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            scattering: [
                froxel_buffer("fog scattering"),
                froxel_buffer("fog scattering, last frame"),
            ],
            volume: froxel_buffer("fog, integrated"),
            newest: Cell::new(0),
            previous: Cell::new(None),
        }
    }

    /// Whether this target holds `grid`'s froxels.
    pub(super) fn fits(&self, grid: &FogGrid) -> bool {
        self.size == [grid.columns, grid.rows, grid.slices]
    }

    /// The light pass then the integration, for `fog` laid through `grid`; with `turns` (the
    /// frame's occlusion turns, `:temporal`) jittered and blended into last frame's light.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &FogPipelines,
        inputs: &FogSceneInputs,
        fog: Fog,
        grid: &FogGrid,
        turns: Option<[f32; 2]>,
    ) {
        let previous = turns.and(self.previous.get());
        queue.write_buffer(
            &self.uniform,
            0,
            &uniform(fog, grid, jitter(turns), previous.as_ref()),
        );
        let history = self.newest.get();
        let written = 1 - history;
        let scene_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog light scene"),
            layout: &pipelines.scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: inputs.scene_buffer,
                        offset: 0,
                        size: std::num::NonZeroU64::new(inputs.scene_bytes),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(inputs.shadow_maps),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(inputs.shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(inputs.smaller_shadow_maps),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: inputs.probes.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: inputs.environment.as_entire_binding(),
                },
            ],
        });
        let light_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog light"),
            layout: &pipelines.light_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.scattering[history].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.scattering[written].as_entire_binding(),
                },
            ],
        });
        let integrate_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog integration"),
            layout: &pipelines.integrate_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.scattering[written].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.volume.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fog"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipelines.light);
        pass.set_bind_group(0, &scene_group, &[inputs.scene_offset]);
        pass.set_bind_group(1, &light_group, &[]);
        pass.dispatch_workgroups(
            grid.columns.div_ceil(4),
            grid.rows.div_ceil(4),
            grid.slices.div_ceil(4),
        );
        pass.set_pipeline(&pipelines.integrate);
        pass.set_bind_group(0, &integrate_group, &[]);
        pass.dispatch_workgroups(grid.columns.div_ceil(8), grid.rows.div_ceil(8), 1);
        drop(pass);
        self.newest.set(written);
        self.previous.set(Some(*grid));
    }
}
