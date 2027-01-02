//! A painter written against `wgpu` draws the same picture on a device of its own and, as a
//! [`Kernel`], over the table; and what a library gets wrong fails its frame alone.
//!
//! Needs a GPU: where there is none, each test says so and passes, as brood's GPU tests do.

use brood_gpu_table::data::Answer;
use brood_gpu_table::guest::{Gpu, Kernel};
use brood_gpu_table::host::{Frame, Host};
use brood_gpu_table::{Handle, Table};
use std::ffi::c_void;
use wgpu::util::DeviceExt;

const SIDE: u32 = 64;
const SOURCE: &str = "
struct Tint { colour: vec4<f32> };
@group(0) @binding(0) var<uniform> tint: Tint;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;
struct Corner { @builtin(position) place: vec4<f32>, @location(0) at: vec2<f32> };
@vertex fn vertex(@location(0) place: vec3<f32>) -> Corner {
    return Corner(vec4<f32>(place, 1.0), place.xy * 0.5 + 0.5);
}
@fragment fn fragment(corner: Corner) -> @location(0) vec4<f32> {
    return tint.colour * textureSample(picture, smooth_sampler, corner.at);
}
@group(0) @binding(0) var<storage, read_write> counted: array<u32>;
@compute @workgroup_size(4) fn count(@builtin(global_invocation_id) id: vec3<u32>) {
    counted[id.x] = id.x * 3u + arrayLength(&counted);
}";

/// Vertex, index and uniform buffers, a texture written and one copied, depth, a bind group with a
/// dynamic offset, a compute pass over an automatic layout, and what it wrote read back.
struct Painter {
    triangles: wgpu::RenderPipeline,
    count: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    counted: wgpu::Buffer,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    colour: wgpu::Texture,
    depth: wgpu::TextureView,
}

fn texture(
    device: &wgpu::Device,
    side: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("a test's texture"),
        size: wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

const COLOUR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

impl Painter {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Painter {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let checks = texture(
            device,
            2,
            COLOUR,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let texels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        queue.write_texture(
            checks.as_image_copy(),
            &texels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: None,
            },
            checks.size(),
        );
        let mut tints = vec![0u8; 512];
        for (place, value) in [
            (0, 1.0f32),
            (1, 0.5),
            (2, 1.0),
            (3, 1.0),
            (64, 0.25),
            (65, 1.0),
            (66, 0.5),
            (67, 1.0),
        ] {
            tints[place * 4..place * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        let buffer = |contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents,
                usage,
            })
        };
        let places: Vec<u8> = [
            [-0.9f32, -0.9, 0.6],
            [0.7, -0.8, 0.2],
            [0.1, 0.9, 0.4],
            [-0.7, 0.8, 0.1],
        ]
        .iter()
        .flatten()
        .flat_map(|number| number.to_le_bytes())
        .collect();
        let corners: Vec<u8> = [0u32, 1, 2, 0, 1, 3]
            .iter()
            .flat_map(|number| number.to_le_bytes())
            .collect();
        let tints = buffer(&tints, wgpu::BufferUsages::UNIFORM);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &tints,
                        offset: 0,
                        size: wgpu::BufferSize::new(16),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &checks.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let triangles = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("triangles"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: None,
                    bind_group_layouts: &[Some(&layout)],
                    immediate_size: 0,
                }),
            ),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    }],
                })],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(COLOUR.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let count = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("count"),
            compilation_options: Default::default(),
            cache: None,
        });
        let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
        Painter {
            triangles,
            count,
            group,
            counted: buffer(
                &[0; 32],
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            ),
            vertices: buffer(&places, wgpu::BufferUsages::VERTEX),
            indices: buffer(&corners, wgpu::BufferUsages::INDEX),
            colour: texture(device, SIDE, COLOUR, target | wgpu::TextureUsages::COPY_SRC),
            depth: texture(device, SIDE, wgpu::TextureFormat::Depth32Float, target)
                .create_view(&Default::default()),
        }
    }

    /// A frame drawn, and what the compute pass wrote read back.
    fn paint(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u8> {
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 32,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let counted = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.count.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.counted.as_entire_binding(),
            }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.count);
            pass.set_bind_group(0, &counted, &[]);
            pass.dispatch_workgroups(2, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.counted, 0, &read, 0, 32);
        {
            let view = self.colour.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.1,
                            g: 0.2,
                            b: 0.3,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.triangles);
            pass.set_vertex_buffer(0, self.vertices.slice(..));
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_viewport(2.0, 1.0, 60.0, 62.0, 0.0, 1.0);
            pass.set_bind_group(0, &self.group, &[0]);
            pass.draw_indexed(0..3, 0, 0..1);
            pass.set_bind_group(0, &self.group, &[256]);
            pass.draw_indexed(3..6, 0, 0..1);
        }
        queue.submit([encoder.finish()]);
        read_back(device, &read)
    }
}

fn read_back(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Vec<u8> {
    let (said, heard) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |mapped| {
            said.send(mapped).expect("the test is listening");
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the device answers");
    heard.recv().expect("the map answers").expect("mapped");
    let bytes = buffer
        .slice(..)
        .get_mapped_range()
        .expect("mapped")
        .to_vec();
    buffer.unmap();
    bytes
}

fn pixels(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIDE * SIDE * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIDE * 4),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    read_back(device, &read)
}

impl Kernel for Painter {
    fn new(gpu: &Gpu) -> Result<Painter, String> {
        Ok(Painter::new(&gpu.device, &gpu.queue))
    }

    /// `data`'s first letter says what the frame does, right or wrong.
    fn frame(&mut self, gpu: &Gpu, data: &[u8], lent: &[wgpu::Texture]) -> Result<(), String> {
        let (device, queue) = (&gpu.device, &gpu.queue);
        match data {
            b"paint" => {
                let counted = self.paint(device, queue);
                gpu.show(&self.colour);
                gpu.answer(&Answer::Bytes(counted));
            }
            b"lent" => {
                // what a library asks of a lent picture is the host's answer
                let (usage, format) = (lent[0].usage(), lent[0].format());
                let wanted = wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING;
                if (usage, format) != (wanted, COLOUR) {
                    return Err(format!("lent as {usage:?}, {format:?}"));
                }
                let mut encoder = device.create_command_encoder(&Default::default());
                encoder.copy_texture_to_texture(
                    lent[0].as_image_copy(),
                    self.copied(device).as_image_copy(),
                    lent[0].size(),
                );
                queue.submit([encoder.finish()]);
                gpu.show(&lent[0]);
            }
            b"refused" => {
                let _ = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("too large"),
                    size: 1 << 50,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
            }
            b"no room" => {
                // (a quarter of a terabyte)
                let _ = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("no room"),
                    size: wgpu::Extent3d {
                        width: 8192,
                        height: 8192,
                        depth_or_array_layers: 256,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba32Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                if !brood_gpu_table::guest::refused() || brood_gpu_table::guest::refused() {
                    return Err("not told of it once".to_string());
                }
                gpu.show(&self.colour);
            }
            b"compiles" => gpu.answer(&Answer::Bytes(compiled_beside(device))),
            b"refused apart" => std::thread::scope(|threads| {
                threads.spawn(|| {
                    compute(
                        device,
                        "@compute @workgroup_size(1) fn count() {}",
                        "missing",
                    )
                });
            }),
            b"no vertices" => self.draw_of(device, queue, 0..0, 0..24),
            b"no indices" => self.draw_of(device, queue, 0..48, 0..0),
            b"whole" => self.draw_of(device, queue, 0..48, 0..24),
            b"rays" => gpu.answer(&Answer::Bytes(met(device, queue))),
            b"panics" => panic!("the painter slipped"),
            b"outside" => {
                let _ = device.push_error_scope(wgpu::ErrorFilter::Validation);
            }
            _ => return Err("nothing known to draw".to_string()),
        }
        Ok(())
    }
}

/// Eight rays down a row, at a triangle that stands in the scene twice and at a box beside them: for each what
/// it met, the instance's own number and how far off, all from the card's hardware.
const RAYS: &str = "enable wgpu_ray_query;
@group(0) @binding(0) var scene: acceleration_structure;
@group(0) @binding(1) var<storage, read_write> met: array<vec4<u32>, 8>;
@compute @workgroup_size(8) fn ask(@builtin(global_invocation_id) id: vec3<u32>) {
    var query: ray_query;
    let from_here = vec3<f32>(f32(id.x) + 0.25, 0.25, 0.0);
    rayQueryInitialize(&query, scene, RayDesc(0u, 0xffu, 0.0, 100.0, from_here, vec3<f32>(0.0, 0.0, 1.0)));
    while (rayQueryProceed(&query)) {
        let candidate = rayQueryGetCandidateIntersection(&query);
        if (candidate.kind == RAY_QUERY_INTERSECTION_AABB) { rayQueryGenerateIntersection(&query, 9.0); }
    }
    let found = rayQueryGetCommittedIntersection(&query);
    met[id.x] = vec4<u32>(found.kind, found.instance_custom_data, u32(round(found.t)), 1u);
}";

/// What the rays of [`RAYS`] meet.
fn met(device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u8> {
    let input = |numbers: &[f32]| {
        let contents: Vec<u8> = numbers
            .iter()
            .flat_map(|number| number.to_le_bytes())
            .collect();
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &contents,
            usage: wgpu::BufferUsages::BLAS_INPUT,
        })
    };
    let blas = |sizes| {
        device.create_blas(
            &wgpu::CreateBlasDescriptor {
                label: Some("a shape"),
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            },
            sizes,
        )
    };
    let corners = input(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    let triangle_size = wgpu::BlasTriangleGeometrySizeDescriptor {
        vertex_format: wgpu::VertexFormat::Float32x3,
        vertex_count: 3,
        index_format: None,
        index_count: None,
        flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
    };
    let triangle = blas(wgpu::BlasGeometrySizeDescriptors::Triangles {
        descriptors: vec![triangle_size.clone()],
    });
    let ends = input(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    let box_size = wgpu::BlasAABBGeometrySizeDescriptor {
        primitive_count: 1,
        flags: wgpu::AccelerationStructureGeometryFlags::empty(),
    };
    let solid_box = blas(wgpu::BlasGeometrySizeDescriptors::AABBs {
        descriptors: vec![box_size.clone()],
    });
    let mut scene = device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("a scene"),
        max_instances: 5,
        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
    });
    // (one place left empty between them, and one after them)
    for (place, blas, across, away, number) in [
        (0, &triangle, 1.0, 5.0, 11),
        (2, &triangle, 4.0, 7.0, 22),
        (3, &solid_box, 6.0, 8.0, 33),
    ] {
        scene[place] = Some(wgpu::TlasInstance::new(
            blas,
            [
                1.0, 0.0, 0.0, across, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, away,
            ],
            number,
            0xff,
            0,
            wgpu::AccelerationStructureInstanceFlags::empty(),
        ));
    }
    let found = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 128,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let pipeline = compute(device, RAYS, "ask");
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: scene.as_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: found.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.build_acceleration_structures(
        &[
            wgpu::BlasBuildEntry {
                blas: &triangle,
                geometry: wgpu::BlasGeometries::TriangleGeometries(vec![
                    wgpu::BlasTriangleGeometry {
                        size: &triangle_size,
                        vertex_buffer: &corners,
                        first_vertex: 0,
                        vertex_stride: 12,
                        index_buffer: None,
                        first_index: None,
                        transform_buffer: None,
                        transform_buffer_offset: None,
                    },
                ]),
            },
            wgpu::BlasBuildEntry {
                blas: &solid_box,
                geometry: wgpu::BlasGeometries::AabbGeometries(vec![wgpu::BlasAabbGeometry {
                    size: &box_size,
                    stride: 24,
                    aabb_buffer: &ends,
                    primitive_offset: 0,
                }]),
            },
        ],
        [&scene],
    );
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 128,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_buffer_to_buffer(&found, 0, &read, 0, 128);
    queue.submit([encoder.finish()]);
    read_back(device, &read)
}

fn compute(device: &wgpu::Device, source: &str, entry: &str) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

/// How long a large shader compiled on a thread of its own, and the longest anything else then waited for
/// the device: two `u64`s of nanoseconds.
fn compiled_beside(device: &wgpu::Device) -> Vec<u8> {
    use std::fmt::Write;
    // (a number of this run's own, so that no driver has it kept)
    let own = std::process::id();
    let mut source = "@group(0) @binding(0) var<storage, read_write> counted: array<f32>;
@compute @workgroup_size(1) fn count(@builtin(global_invocation_id) id: vec3<u32>) {
    var sum = counted[id.x];\n"
        .to_string();
    for step in 0..2000 {
        let _ = writeln!(
            source,
            "    sum = sin(sum * {own}.5 + {step}.25) + counted[id.x + {step}u];"
        );
    }
    source += "    counted[id.x] = sum;\n}";
    let done = std::sync::atomic::AtomicBool::new(false);
    let (compiling, longest) = std::thread::scope(|threads| {
        let compiling = threads.spawn(|| {
            let begun = std::time::Instant::now();
            compute(device, &source, "count");
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            begun.elapsed()
        });
        let mut longest = std::time::Duration::ZERO;
        while !done.load(std::sync::atomic::Ordering::Relaxed) {
            let begun = std::time::Instant::now();
            let _ = device.create_sampler(&Default::default());
            longest = longest.max(begun.elapsed());
        }
        (compiling.join().expect("the shader compiles"), longest)
    });
    [compiling, longest]
        .iter()
        .flat_map(|time| (time.as_nanos() as u64).to_le_bytes())
        .collect()
}

impl Painter {
    /// Triangles drawn from these bytes of the vertices and the indices.
    fn draw_of(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: std::ops::Range<u64>,
        indices: std::ops::Range<u64>,
    ) {
        let view = self.colour.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Default::default(),
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.triangles);
            pass.set_bind_group(0, &self.group, &[0]);
            pass.set_vertex_buffer(0, self.vertices.slice(vertices));
            pass.set_index_buffer(self.indices.slice(indices), wgpu::IndexFormat::Uint32);
            // (an indexed draw's vertices cannot be checked against their range)
            pass.draw(0..3, 0..1);
            pass.draw_indexed(0..6, 0, 0..1);
        }
        queue.submit([encoder.finish()]);
    }

    fn copied(&self, device: &wgpu::Device) -> wgpu::Texture {
        texture(device, SIDE, COLOUR, wgpu::TextureUsages::COPY_DST)
    }
}

brood_gpu_table::export!(paint_kernel, Painter);

/// A device, and a kernel's frames on it.
struct Trial {
    device: wgpu::Device,
    queue: wgpu::Queue,
    host: Box<Host>,
    table: Box<Table>,
    kept: *mut c_void,
}

impl Trial {
    fn new() -> Option<Trial> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        Trial::on(&adapter, &Default::default())
    }

    /// On the first card here with hardware for rays.
    fn with_rays() -> Option<Trial> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let rays = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
            .iter()
            .filter(|adapter| adapter.features().contains(rays))
            .find_map(|adapter| {
                Trial::on(
                    adapter,
                    &wgpu::DeviceDescriptor {
                        required_features: rays,
                        required_limits: wgpu::Limits::default()
                            .using_minimum_supported_acceleration_structure_values(),
                        // SAFETY: a test's own small scene, built and asked as wgpu describes it.
                        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
                        ..Default::default()
                    },
                )
            })
    }

    fn on(adapter: &wgpu::Adapter, asked: &wgpu::DeviceDescriptor<'_>) -> Option<Trial> {
        let (device, queue) = pollster::block_on(adapter.request_device(asked)).ok()?;
        let host = Box::new(Host::new(device.clone(), queue.clone(), None));
        let table = Box::new(host.table());
        Some(Trial {
            device,
            queue,
            host,
            table,
            kept: std::ptr::null_mut(),
        })
    }

    fn frame(&mut self, data: &[u8], lent: &[Handle]) -> Result<Frame, String> {
        let (table, kept) = (&raw const *self.table, &raw mut self.kept);
        // SAFETY: called as `Entry` says, with this trial's own table, slot, bytes and handles.
        self.host.frame(std::sync::Arc::new(()), || unsafe {
            paint_kernel(
                table,
                kept,
                data.as_ptr(),
                data.len(),
                lent.as_ptr(),
                lent.len(),
            )
        })
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let nothing = std::ptr::null();
        // SAFETY: no table: the kernel frees what it kept in this slot.
        unsafe {
            paint_kernel(
                std::ptr::null(),
                &raw mut self.kept,
                nothing,
                0,
                std::ptr::null(),
                0,
            )
        };
    }
}

/// A trial on this machine's GPU, or `None` where there is none (CI's runners have no
/// adapter), so the test passes without drawing. Where a GPU is meant to be present,
/// `BROOD_REQUIRE_GPU=1` (`make test-gpu`) turns that skip into a failure: a skip there would
/// read as coverage of a picture nobody drew.
fn trial() -> Option<Trial> {
    let trial = Trial::new();
    if trial.is_none() {
        assert!(
            std::env::var_os("BROOD_REQUIRE_GPU")
                .is_none_or(|value| value.is_empty() || value == "0"),
            "BROOD_REQUIRE_GPU is set and this machine has no GPU adapter wgpu can open"
        );
        eprintln!("skipped: no GPU here");
    }
    trial
}

#[test]
fn a_painter_draws_the_same_picture_over_the_table() {
    let Some(mut trial) = trial() else { return };
    let direct = Painter::new(&trial.device, &trial.queue);
    let counted = direct.paint(&trial.device, &trial.queue);
    let picture = pixels(&trial.device, &trial.queue, &direct.colour);
    assert_eq!(counted[..8], [8, 0, 0, 0, 11, 0, 0, 0]);
    let mut colours: Vec<&[u8]> = picture.chunks(4).collect();
    colours.sort_unstable();
    colours.dedup();
    assert!(
        colours.len() > 100,
        "{} colours: a blank picture",
        colours.len()
    );
    for _ in 0..3 {
        let frame = trial.frame(b"paint", &[]).expect("the frame draws");
        let shown = frame.shown.expect("a picture");
        assert_eq!(
            frame.answered,
            Some(Answer::Bytes(counted.clone()).written())
        );
        assert!(
            pixels(&trial.device, &trial.queue, &shown) == picture,
            "another picture"
        );
    }
}

/// (A card without the hardware is no failure even where a GPU is required: many have none.)
#[test]
fn rays_meet_the_same_things_over_the_table() {
    let Some(mut trial) = Trial::with_rays() else {
        eprintln!("skipped: no card here has hardware for rays");
        return;
    };
    let direct = met(&trial.device, &trial.queue);
    let numbers: Vec<u32> = direct
        .chunks(4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four bytes")))
        .collect();
    let found: Vec<[u32; 2]> = numbers
        .chunks(4)
        .map(|ray| {
            if ray[0] == 0 {
                [0, 0]
            } else {
                [ray[1], ray[2]]
            }
        })
        .collect();
    let nothing = [0, 0];
    let expected = [
        nothing,
        [11, 5],
        nothing,
        nothing,
        [22, 7],
        nothing,
        [33, 9],
        nothing,
    ];
    assert_eq!(found, expected);
    trial.frame(b"paint", &[]).expect("a first frame");
    let kept = trial.host.count();
    for _ in 0..2 {
        let frame = trial.frame(b"rays", &[]).expect("the rays are asked");
        assert_eq!(
            frame.answered,
            Some(Answer::Bytes(direct.clone()).written())
        );
    }
    assert_eq!(trial.host.count(), kept, "what was built is let go");
}

/// Without the feature the frame fails with a reason, and the next one draws.
#[test]
fn rays_asked_of_a_device_without_them_fail_the_frame_alone() {
    let Some(mut trial) = trial() else { return };
    trial.frame(b"rays", &[]).expect_err("a failed frame");
    trial.frame(b"paint", &[]).expect("the next frame draws");
}

#[test]
fn a_library_keeps_nothing_more_from_frame_to_frame_and_nothing_at_its_end() {
    let Some(mut trial) = trial() else { return };
    trial.frame(b"paint", &[]).expect("the frame draws");
    let kept = trial.host.count();
    for _ in 0..3 {
        trial.frame(b"paint", &[]).expect("the frame draws");
    }
    assert_eq!(trial.host.count(), kept);
    let nothing = std::ptr::null();
    // SAFETY: no table: the kernel frees what it kept in this slot, and leaves it null.
    unsafe {
        paint_kernel(
            std::ptr::null(),
            &raw mut trial.kept,
            nothing,
            0,
            std::ptr::null(),
            0,
        )
    };
    assert_eq!(trial.host.count(), 0);
}

#[test]
fn a_lent_picture_is_drawn_with_and_stays_the_hosts() {
    let Some(mut trial) = trial() else { return };
    let usage = wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING;
    let picture = texture(&trial.device, SIDE, COLOUR, usage);
    let lent = trial.host.lend(&picture);
    for _ in 0..2 {
        let frame = trial.frame(b"lent", &[lent]).expect("the frame draws");
        assert!(frame.shown == Some(picture.clone()));
    }
    trial.host.take_back(lent);
    let why = trial
        .frame(b"lent", &[lent])
        .expect_err("the picture was taken back");
    assert!(why.contains("names nothing"), "{why}");
}

#[test]
fn the_host_hears_when_a_library_makes_pipelines() {
    let Some(mut trial) = trial() else { return };
    trial.frame(b"paint", &[]).expect("a first frame");
    assert!(trial.host.made_pipelines(), "the painter made its own");
    trial.frame(b"paint", &[]).expect("a second frame");
    assert!(!trial.host.made_pipelines(), "and no more after");
}

#[test]
fn a_pipeline_compiles_with_nobody_waiting_for_it() {
    let Some(mut trial) = trial() else { return };
    let frame = trial.frame(b"compiles", &[]).expect("the shader compiles");
    let answered = frame.answered.expect("the two times");
    let times = &answered[answered.len() - 16..];
    let time = |at: usize| u64::from_le_bytes(times[at..at + 8].try_into().expect("eight bytes"));
    let (compiling, longest) = (time(0), time(8));
    assert!(
        longest < compiling / 2,
        "a sampler waited {longest} ns while a shader compiled for {compiling} ns"
    );
}

#[test]
fn what_a_library_gets_wrong_fails_its_frame_alone() {
    let Some(mut trial) = trial() else { return };
    for (data, said) in [
        (&b"refused"[..], "too large"),
        (b"refused apart", "missing"),
        (b"panics", "the painter slipped"),
        (b"outside", "error scopes"),
        (b"?", "nothing known to draw"),
    ] {
        let why = trial.frame(data, &[]).expect_err("a failed frame");
        assert!(why.contains(said), "{why}");
        trial.frame(b"paint", &[]).expect("the next frame draws");
    }
}

/// A library is told, once, that something it asked for was refused, and what it shows then stands for the frame.
#[test]
fn a_library_that_hears_of_a_refusal_shows_its_last_picture() {
    let Some(mut trial) = trial() else { return };
    let good = trial.frame(b"paint", &[]).expect("the frame draws").shown;
    assert!(trial.host.stands().is_none());
    let why = trial.frame(b"no room", &[]).expect_err("a failed frame");
    assert!(why.contains("Out of Memory"), "{why}");
    assert!(good.is_some() && trial.host.stands() == good);
    trial.frame(b"refused", &[]).expect_err("a failed frame");
    assert!(trial.host.stands().is_none(), "nothing was shown");
}

/// wgpu takes an empty range since 31; read as "all the rest" it would draw the whole buffer.
#[test]
fn a_range_with_nothing_in_it_is_not_the_whole_buffer() {
    let Some(mut trial) = trial() else { return };
    trial.frame(b"whole", &[]).expect("the whole buffers draw");
    for data in [&b"no vertices"[..], b"no indices"] {
        let why = trial
            .frame(data, &[])
            .expect_err("a draw past what is bound");
        assert!(why.contains("beyond") || why.contains("bound"), "{why}");
    }
}

#[test]
fn a_handle_or_message_that_is_wrong_is_refused_by_name() {
    let Some(trial) = trial() else { return };
    let table = &trial.table;
    let (context, nothing) = (table.context, std::ptr::null());
    let usage = wgpu::TextureUsages::COPY_SRC;
    let picture = trial
        .host
        .lend(&texture(&trial.device, SIDE, COLOUR, usage));
    let refusal = |call: &dyn Fn()| {
        trial
            .host
            .frame(std::sync::Arc::new(()), || {
                call();
                0
            })
            .expect_err("a refused call")
    };
    let junk = [255u8; 9];
    // SAFETY: the table's own functions and context, with wrong handles and bytes but no wrong
    // pointer.
    unsafe {
        let why = refusal(&|| (table.write_buffer)(context, picture, 0, nothing, 0));
        assert!(why.contains("is a texture, not a buffer"), "{why}");
        let why = refusal(&|| (table.draw)(context, 7, 0, 3, 0, 1));
        assert!(why.contains("names nothing"), "{why}");
        let why = refusal(&|| (table.command)(context, picture, junk.as_ptr(), junk.len()));
        assert!(why.contains("does not read"), "{why}");
        let why = refusal(&|| {
            (table.make)(context, junk.as_ptr(), junk.len());
        });
        assert!(why.contains("does not read"), "{why}");
        let why = refusal(&|| {
            (table.finish)(context, picture);
        });
        assert!(why.contains("is a texture, not an encoder"), "{why}");
        // (refused, and still there)
        assert_eq!(trial.host.count(), 1);
        // a spent handle's slot is used again, under another handle
        let spent = trial
            .host
            .lend(&texture(&trial.device, SIDE, COLOUR, usage));
        trial.host.take_back(spent);
        let again = trial
            .host
            .lend(&texture(&trial.device, SIDE, COLOUR, usage));
        assert_ne!(spent, again);
        let why = refusal(&|| (table.show)(context, spent));
        assert!(why.contains("names nothing"), "{why}");
    }
}
