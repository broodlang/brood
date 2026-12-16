//! ADR-957: a scene's soft shadows from a screen-space visibility mask. The colour pass ran each
//! soft shadow (the range test, the blocker search, the filter: `soft_shadow` in `MESH_SRC`) at
//! every fragment of every draw a shadowed light reaches, a fixed cost each time in a shader too
//! large to hide it: in the room 2.2 ms of its 8.0. A compute pass of the mesh shader's own module
//! (`cs_shadow_mask`, as the fog's light pass is one) runs the same `shadow_visibility` once for
//! each texel of a grid half the picture's size each way, at the point and the normal the camera's
//! depth view (the shadow plan's `occlusion` view) gives there, and keeps beside its lights'
//! visibilities that point's plane. The colour pass reads the grid at the fragment
//! (`shadow_mask_here`, group 0 binding 19, a storage buffer as the ambient occlusion's grid is):
//! the 2 × 2 texels round it, each by its bilinear share and by how near its plane and its normal
//! lie to the fragment's own. Where too little agrees (a silhouette, a surface the view does not
//! hold) or the texels differ by a step (an edge sharper than the grid), the fragment runs the
//! shadow itself, as before; so does every surface the mask does not stand for (blended, hair,
//! fibres) and every scene without the depth view.

use super::scenes::SCENE_BYTES;
use crate::host::gui::mesh::{Light, Scene, ShadowPlan};

/// The most shadowed lights a grid texel holds, two to a word: a scene's shadowed light past them
/// takes its shadow at the fragment.
pub(super) const CHANNELS: usize = 4;
/// A texel's bytes: its normal, its plane, its four visibilities.
const TEXEL_BYTES: u64 = 16;
/// The pass's own uniform: the inverse of the camera's matrix.
const UNIFORM_BYTES: u64 = 64;

/// The grid over a picture `width` × `height` pixels: half its size each way, rounded up (the
/// same in `shadow_mask_grid`, `MESH_SRC`).
pub(super) fn grid(width: u32, height: u32) -> [u32; 2] {
    [width.div_ceil(2), height.div_ceil(2)]
}

/// Whether a light's shadow is soft (`shadow_visibility_in` filters it: a softness, or a size),
/// as `light_soft` in `MESH_SRC` says.
fn soft(light: &Light) -> bool {
    light
        .shadow
        .as_ref()
        .is_some_and(|shadow| shadow.softness > 0.0)
        || light.size > 0.0
}

/// What a scene's mask is for (`SceneU::keep_off_count.y`): 0 none (no camera depth view, or no
/// soft shadow among its first `CHANNELS` shadowed lights), 1 every surface it may stand for.
/// `BROOD_GUI_SHADOW_MASK=off` makes none, every fragment running its soft
/// shadows itself (a before/after's measure).
pub(super) fn wanted(scene: &Scene, plan: &ShadowPlan) -> u32 {
    if plan.occlusion.is_none() {
        return 0;
    }
    let any_soft = scene
        .lights
        .iter()
        .filter(|light| light.shadow.is_some())
        .take(CHANNELS)
        .any(soft);
    if !any_soft {
        return 0;
    }
    if std::env::var("BROOD_GUI_SHADOW_MASK").as_deref() == Ok("off") {
        0
    } else {
        1
    }
}

/// Whether `BROOD_GUI_SHADOW_MASK=why` asks for the mask's debug view: each fragment painted by
/// why the mask stood for it or not (shaders.rs `SHADOW_MASK_WHY`), in place of its light.
pub(super) fn why() -> bool {
    std::env::var("BROOD_GUI_SHADOW_MASK").as_deref() == Ok("why")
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

/// The mask's pass (`cs_shadow_mask`, `MESH_SRC`) and its groups' layouts: the scene's (its
/// uniform at its dynamic offset, the shadow maps and their sampler, the maps' ranges where the
/// device has their slot: what a soft shadow reads) and its own (the uniform, the grid written).
pub(super) struct ShadowMaskPipelines {
    scene_layout: wgpu::BindGroupLayout,
    pass_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    nothing_group: wgpu::BindGroup,
    sampler_group: wgpu::BindGroup,
    range_slot: bool,
}

impl ShadowMaskPipelines {
    pub(super) fn new(
        device: &wgpu::Device,
        mesh_module: &wgpu::ShaderModule,
        range_slot: bool,
    ) -> ShadowMaskPipelines {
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
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        // (the bindings the mesh shader declares them at)
        let mut scene_entries = vec![
            compute_buffer(0, wgpu::BufferBindingType::Uniform, true),
            shadow_maps(2),
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            shadow_maps(5),
            // (ADR-974: the hair's opacity pyramid and her box, a large light's shadow on her)
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 19,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
        ];
        if range_slot {
            scene_entries.push(compute_buffer(18, read, false));
        }
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow mask scene"),
            entries: &scene_entries,
        });
        let pass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow mask"),
            entries: &[
                compute_buffer(23, wgpu::BufferBindingType::Uniform, false),
                compute_buffer(
                    24,
                    wgpu::BufferBindingType::Storage { read_only: false },
                    false,
                ),
            ],
        });
        // (the mesh shader's `texture_sampler`, what her box is read by)
        let sampler_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow mask sampler"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow mask"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let sampler_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow mask sampler"),
            layout: &sampler_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&sampler),
            }],
        });
        let nothing_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow mask nothing"),
            entries: &[],
        });
        let nothing_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow mask nothing"),
            layout: &nothing_layout,
            entries: &[],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow mask"),
            bind_group_layouts: &[
                Some(&scene_layout),
                Some(&pass_layout),
                Some(&nothing_layout),
                Some(&sampler_layout),
            ],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("shadow mask"),
            layout: Some(&pipeline_layout),
            module: mesh_module,
            entry_point: Some("cs_shadow_mask"),
            compilation_options: Default::default(),
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        ShadowMaskPipelines {
            scene_layout,
            pass_layout,
            pipeline,
            nothing_group,
            sampler_group,
            range_slot,
        }
    }
}

/// What the pass reads of the scene, as the colour pass binds it.
pub(super) struct ShadowMaskSceneInputs<'a> {
    pub(super) scene_buffer: &'a wgpu::Buffer,
    pub(super) scene_offset: u32,
    pub(super) shadow_maps: &'a wgpu::TextureView,
    pub(super) smaller_shadow_maps: &'a wgpu::TextureView,
    pub(super) shadow_sampler: &'a wgpu::Sampler,
    pub(super) ranges: &'a wgpu::Buffer,
    pub(super) hair_pyramid: &'a wgpu::TextureView,
    pub(super) hair_sky: &'a wgpu::TextureView,
}

/// A scene's grid, kept while its picture's size stays: the uniform and the texels.
pub(super) struct ShadowMaskTarget {
    pub(super) size: [u32; 2],
    uniform: wgpu::Buffer,
    pub(super) mask: wgpu::Buffer,
}

impl ShadowMaskTarget {
    /// The grid over a picture `width` × `height` pixels.
    pub(super) fn new(device: &wgpu::Device, width: u32, height: u32) -> ShadowMaskTarget {
        let size = grid(width, height);
        ShadowMaskTarget {
            size,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shadow mask"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            mask: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shadow mask texels"),
                size: u64::from(size[0]) * u64::from(size[1]) * TEXEL_BYTES,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
        }
    }

    /// Whether this grid is the one over a picture `width` × `height` pixels.
    pub(super) fn fits(&self, width: u32, height: u32) -> bool {
        self.size == grid(width, height)
    }

    /// The pass, through the camera `view_proj` (the depth view's), stamped by `timestamp_writes`
    /// when the frame is timed; nothing when it has no inverse.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &ShadowMaskPipelines,
        inputs: &ShadowMaskSceneInputs,
        view_proj: &[f32; 16],
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let Some(unproject) = super::subsurface::inverse(view_proj) else {
            return;
        };
        let bytes: Vec<u8> = unproject
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        queue.write_buffer(&self.uniform, 0, &bytes);
        let mut scene_entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: inputs.scene_buffer,
                    offset: 0,
                    size: std::num::NonZeroU64::new(SCENE_BYTES),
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
                binding: 8,
                resource: wgpu::BindingResource::TextureView(inputs.hair_pyramid),
            },
            wgpu::BindGroupEntry {
                binding: 19,
                resource: wgpu::BindingResource::TextureView(inputs.hair_sky),
            },
        ];
        if pipelines.range_slot {
            scene_entries.push(wgpu::BindGroupEntry {
                binding: 18,
                resource: inputs.ranges.as_entire_binding(),
            });
        }
        let scene_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow mask scene"),
            layout: &pipelines.scene_layout,
            entries: &scene_entries,
        });
        let pass_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow mask"),
            layout: &pipelines.pass_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 23,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 24,
                    resource: self.mask.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("shadow mask"),
            timestamp_writes,
        });
        pass.set_pipeline(&pipelines.pipeline);
        pass.set_bind_group(0, &scene_group, &[inputs.scene_offset]);
        pass.set_bind_group(1, &pass_group, &[]);
        pass.set_bind_group(2, &pipelines.nothing_group, &[]);
        pass.set_bind_group(3, &pipelines.sampler_group, &[]);
        pass.dispatch_workgroups(self.size[0].div_ceil(8), self.size[1].div_ceil(8), 1);
    }
}
