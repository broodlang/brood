//! A frame's GPU programs run on the window's device (ADR-984; what a work is, and every check of
//! it, `gpu_program.rs`). One `Running` is kept for each work of the frame, in order: its textures
//! while their sizes stay, its buffers while theirs do, its bind groups while the passes bind the
//! same things. A pipeline is kept by its program, entry points and target format, and its
//! compiled code on disk with brood's own (`pipeline_cache`).

use std::collections::{BTreeMap, HashMap};

use super::super::gpu_program::{Bound, Buffer, Format, Pass, Program, Texture, Work, slots_of};

/// The pictures a work is given where it runs, by name.
pub(super) type GivenViews<'a> = [(&'static str, &'a wgpu::TextureView)];

fn texel(format: Format) -> wgpu::TextureFormat {
    match format {
        Format::Rgba8 => wgpu::TextureFormat::Rgba8Unorm,
        Format::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
    }
}

/// What a pipeline is made of: the program, the entry point (and a draw's fragment one with its
/// target's format).
type PipelineKey = (u32, String, Option<(String, Format)>);

enum Pipeline {
    Draw(wgpu::RenderPipeline),
    Compute(wgpu::ComputePipeline),
}

impl Pipeline {
    fn layout(&self) -> wgpu::BindGroupLayout {
        match self {
            Pipeline::Draw(pipeline) => pipeline.get_bind_group_layout(0),
            Pipeline::Compute(pipeline) => pipeline.get_bind_group_layout(0),
        }
    }
}

/// The device's side of the window's programs.
#[derive(Default)]
pub(super) struct Programs {
    modules: HashMap<u32, wgpu::ShaderModule>,
    /// `None` for one the device would not make: said once, and its passes draw nothing.
    pipelines: HashMap<PipelineKey, Option<Pipeline>>,
    /// The samplers, linear and nearest.
    samplers: Option<(wgpu::Sampler, wgpu::Sampler)>,
}

/// One work's textures and buffers.
pub(super) struct Running {
    work: Work,
    given: Vec<(&'static str, wgpu::TextureView)>,
    textures: Vec<wgpu::TextureView>,
    buffers: Vec<wgpu::Buffer>,
    /// Each pass's bind group (`None` where it binds nothing, or has no pipeline).
    groups: Vec<Option<wgpu::BindGroup>>,
    /// The shown texture as the textured quads sample it, where it is drawn in the frame.
    pub(super) shown: Option<wgpu::BindGroup>,
}

impl Running {
    /// The picture the work shows.
    pub(super) fn picture(&self) -> &wgpu::TextureView {
        &self.textures[self.work.show]
    }
}

fn pipeline_key(program: &Program, pass: &Pass, textures: &[Texture]) -> PipelineKey {
    match pass {
        Pass::Draw {
            vertex,
            fragment,
            to,
            ..
        } => (
            program.id,
            vertex.clone(),
            Some((fragment.clone(), textures[*to].format)),
        ),
        Pass::Compute { entry, .. } => (program.id, entry.clone(), None),
    }
}

impl Programs {
    /// What `work` needs made, or kept, in `running`, its buffers holding what it states; `given`
    /// is the picture it may read as `:input`. `work` has been checked (`Work::refusal`).
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        work: &Work,
        given: &GivenViews,
        running: &mut Option<Running>,
    ) {
        self.make_pipelines(device, work);
        let same = |kept: &Running| {
            kept.work.program.id == work.program.id
                && kept.work.textures == work.textures
                && kept.work.passes == work.passes
                && kept.work.show == work.show
                && kept.given.len() == given.len()
                && kept
                    .given
                    .iter()
                    .zip(given)
                    .all(|((before, held), (now, view))| before == now && held == *view)
                && kept.work.buffers.len() == work.buffers.len()
                && kept
                    .work
                    .buffers
                    .iter()
                    .zip(&work.buffers)
                    .all(|(before, now)| match (before, now) {
                        (Buffer::Stated(before), Buffer::Stated(now)) => before.len() == now.len(),
                        _ => before == now,
                    })
        };
        if !running.as_ref().is_some_and(same) {
            let before = running.take();
            *running = Some(self.make(device, work, given, before));
        }
        let running = running.as_mut().expect("just made");
        // (each buffer holds what the frame states as the frame starts, whatever a pass wrote in
        // it the frame before)
        for (buffer, stated) in running.buffers.iter().zip(&work.buffers) {
            if let Buffer::Stated(bytes) = stated {
                queue.write_buffer(buffer, 0, bytes);
            }
        }
    }

    /// The passes of what `running` was prepared for, in order.
    pub(super) fn encode(&self, encoder: &mut wgpu::CommandEncoder, running: &Running) {
        let work = &running.work;
        for (pass, group) in work.passes.iter().zip(&running.groups) {
            let key = pipeline_key(&work.program, pass, &work.textures);
            let Some(Some(pipeline)) = self.pipelines.get(&key) else {
                continue;
            };
            match (pass, pipeline) {
                (
                    Pass::Draw {
                        to,
                        clear,
                        vertices,
                        instances,
                        fragment,
                        ..
                    },
                    Pipeline::Draw(pipeline),
                ) => {
                    let clear = clear.map(|[r, g, b, a]| wgpu::Color {
                        r: f64::from(r),
                        g: f64::from(g),
                        b: f64::from(b),
                        a: f64::from(a),
                    });
                    let mut drawing = super::passes::render_pass(
                        encoder,
                        fragment,
                        &running.textures[*to],
                        clear,
                    );
                    drawing.set_pipeline(pipeline);
                    if let Some(group) = group {
                        drawing.set_bind_group(0, group, &[]);
                    }
                    drawing.draw(0..*vertices, 0..*instances);
                }
                (Pass::Compute { entry, groups, .. }, Pipeline::Compute(pipeline)) => {
                    let mut computing = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some(entry),
                        timestamp_writes: None,
                    });
                    computing.set_pipeline(pipeline);
                    if let Some(group) = group {
                        computing.set_bind_group(0, group, &[]);
                    }
                    computing.dispatch_workgroups(groups[0], groups[1], groups[2]);
                }
                _ => {}
            }
        }
    }

    fn make_pipelines(&mut self, device: &wgpu::Device, work: &Work) {
        for pass in &work.passes {
            let key = pipeline_key(&work.program, pass, &work.textures);
            if self.pipelines.contains_key(&key) {
                continue;
            }
            // (what the checks of a work cannot see, a fragment entry point that reads what its
            // vertex one does not give, is the device's to refuse: caught, not a panic)
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let module = self.modules.entry(work.program.id).or_insert_with(|| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("gpu program"),
                    source: wgpu::ShaderSource::Wgsl(work.program.source.as_str().into()),
                })
            });
            let cache = super::pipeline_cache::of(device);
            let pipeline = match pass {
                Pass::Draw {
                    vertex,
                    fragment,
                    to,
                    ..
                } => Pipeline::Draw(device.create_render_pipeline(
                    &wgpu::RenderPipelineDescriptor {
                        label: Some(fragment),
                        layout: None,
                        vertex: wgpu::VertexState {
                            module,
                            entry_point: Some(vertex),
                            compilation_options: Default::default(),
                            buffers: &[],
                        },
                        primitive: wgpu::PrimitiveState::default(),
                        depth_stencil: None,
                        multisample: wgpu::MultisampleState::default(),
                        fragment: Some(wgpu::FragmentState {
                            module,
                            entry_point: Some(fragment),
                            compilation_options: Default::default(),
                            targets: &[Some(wgpu::ColorTargetState {
                                format: texel(work.textures[*to].format),
                                blend: None,
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                        }),
                        multiview_mask: None,
                        cache: cache.as_ref(),
                    },
                )),
                Pass::Compute { entry, .. } => Pipeline::Compute(device.create_compute_pipeline(
                    &wgpu::ComputePipelineDescriptor {
                        label: Some(entry),
                        layout: None,
                        module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: cache.as_ref(),
                    },
                )),
            };
            let refused = pollster::block_on(scope.pop());
            if let Some(why) = &refused {
                eprintln!("brood: a GPU program's pass draws nothing: {why}");
            }
            self.pipelines
                .insert(key, refused.is_none().then_some(pipeline));
        }
    }

    fn make(
        &mut self,
        device: &wgpu::Device,
        work: &Work,
        given: &GivenViews,
        before: Option<Running>,
    ) -> Running {
        // (what is kept goes on from the work before, where that asked for the same in its place)
        let before = before.filter(|before| before.work.program.id == work.program.id);
        let (smooth, nearest) = self.samplers.get_or_insert_with(|| {
            let sampler = |filter| {
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("gpu program"),
                    mag_filter: filter,
                    min_filter: filter,
                    ..Default::default()
                })
            };
            (
                sampler(wgpu::FilterMode::Linear),
                sampler(wgpu::FilterMode::Nearest),
            )
        });
        let textures: Vec<wgpu::TextureView> = work
            .textures
            .iter()
            .enumerate()
            .map(|(index, texture)| {
                if texture.kept
                    && let Some(before) = &before
                    && before.work.textures.get(index) == Some(texture)
                {
                    return before.textures[index].clone();
                }
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("gpu program"),
                        size: wgpu::Extent3d {
                            width: texture.width,
                            height: texture.height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: texel(texture.format),
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::STORAGE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default())
            })
            .collect();
        let buffers: Vec<wgpu::Buffer> = work
            .buffers
            .iter()
            .enumerate()
            .map(|(index, buffer)| {
                if matches!(buffer, Buffer::Kept(_))
                    && let Some(before) = &before
                    && before.work.buffers.get(index) == Some(buffer)
                {
                    return before.buffers[index].clone();
                }
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gpu program"),
                    // (a uniform struct's size is whole 16 bytes)
                    size: (buffer.size() as u64).next_multiple_of(16),
                    usage: wgpu::BufferUsages::UNIFORM
                        | wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let resource = |bound: &Bound| match bound {
            Bound::Texture(index) => wgpu::BindingResource::TextureView(&textures[*index]),
            Bound::Given(name) => {
                let (_, view) = given
                    .iter()
                    .find(|(each, _)| each == name)
                    .expect("checked");
                wgpu::BindingResource::TextureView(view)
            }
            Bound::Buffer(index) => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffers[*index],
                offset: 0,
                // (the bytes the work states, so a runtime array is as long as they are)
                size: std::num::NonZeroU64::new(work.buffers[*index].size() as u64),
            }),
            Bound::Smooth => wgpu::BindingResource::Sampler(smooth),
            Bound::Nearest => wgpu::BindingResource::Sampler(nearest),
        };
        let groups = work
            .passes
            .iter()
            .map(|pass| {
                let key = pipeline_key(&work.program, pass, &work.textures);
                let pipeline = self.pipelines.get(&key)?.as_ref()?;
                let entry = |name: &String| &work.program.entries[name];
                let (slots, bind): (BTreeMap<u32, _>, _) = match pass {
                    Pass::Draw {
                        vertex,
                        fragment,
                        bind,
                        ..
                    } => (slots_of(&[entry(vertex), entry(fragment)]), bind),
                    Pass::Compute {
                        entry: name, bind, ..
                    } => (entry(name).slots.clone(), bind),
                };
                if slots.is_empty() {
                    return None;
                }
                // (only what the entry points use: their pipeline's layout has nothing else)
                let entries: Vec<wgpu::BindGroupEntry> = slots
                    .keys()
                    .map(|binding| wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: resource(&bind[binding]),
                    })
                    .collect();
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("gpu program"),
                    layout: &pipeline.layout(),
                    entries: &entries,
                }))
            })
            .collect();
        Running {
            work: work.clone(),
            given: given
                .iter()
                .map(|(name, view)| (*name, (*view).clone()))
                .collect(),
            textures,
            buffers,
            groups,
            shown: None,
        }
    }
}
