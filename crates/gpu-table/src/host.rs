//! Brood's side: the table answered from a real device.
//!
//! Everything a library names is in one [`Slots`] here, so a handle of the wrong kind, a spent one
//! or a made-up one is told apart from a good one and fails the frame. Nothing is dropped while the
//! slots are borrowed: dropping a buffer may call a library's map callback, which may call back.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::data::Lent;
use crate::*;

/// What a handle names.
enum Thing {
    Shader(wgpu::ShaderModule),
    Buffer(wgpu::Buffer),
    Texture(wgpu::Texture),
    View(wgpu::TextureView),
    Sampler(wgpu::Sampler),
    QuerySet(wgpu::QuerySet),
    GroupLayout(wgpu::BindGroupLayout),
    PipelineLayout(wgpu::PipelineLayout),
    Group(wgpu::BindGroup),
    DrawPipeline(wgpu::RenderPipeline),
    ComputePipeline(wgpu::ComputePipeline),
    Encoder(wgpu::CommandEncoder),
    Commands(wgpu::CommandBuffer),
    Blas(wgpu::Blas),
    Tlas(wgpu::Tlas),
    Read(#[allow(dead_code, reason = "held for the memory it maps")] wgpu::BufferView),
    Write(#[allow(dead_code, reason = "held for the memory it maps")] wgpu::BufferViewMut),
    Bytes(#[allow(dead_code, reason = "held for its memory")] Vec<u8>),
}

impl Thing {
    fn kind(&self) -> &'static str {
        match self {
            Thing::Shader(_) => "a shader",
            Thing::Buffer(_) => "a buffer",
            Thing::Texture(_) => "a texture",
            Thing::View(_) => "a texture view",
            Thing::Sampler(_) => "a sampler",
            Thing::QuerySet(_) => "a query set",
            Thing::GroupLayout(_) => "a bind group layout",
            Thing::PipelineLayout(_) => "a pipeline layout",
            Thing::Group(_) => "a bind group",
            Thing::DrawPipeline(_) => "a render pipeline",
            Thing::ComputePipeline(_) => "a compute pipeline",
            Thing::Encoder(_) => "an encoder",
            Thing::Commands(_) => "a command buffer",
            Thing::Blas(_) => "a shape rays are asked of",
            Thing::Tlas(_) => "a scene rays are asked of",
            Thing::Read(_) | Thing::Write(_) => "a mapped range",
            Thing::Bytes(_) => "an answer",
        }
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "a handful open at once, each touched a thousand times"
)]
enum Pass {
    Draw(wgpu::RenderPass<'static>),
    Compute(wgpu::ComputePass<'static>),
}

type Answer<T> = Result<T, String>;

/// Things by handle: the slot in the low half, in the high half how often it was used, from 1.
struct Slots<T> {
    slots: Vec<(u32, Option<T>)>,
    free: Vec<u32>,
}

impl<T> Slots<T> {
    const fn new() -> Slots<T> {
        Slots {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    fn put(&mut self, thing: T) -> Handle {
        let at = self.free.pop().unwrap_or_else(|| {
            self.slots.push((0, None));
            self.slots.len() as u32 - 1
        });
        let slot = &mut self.slots[at as usize];
        slot.0 += 1;
        slot.1 = Some(thing);
        u64::from(slot.0) << 32 | u64::from(at)
    }

    fn slot(&mut self, handle: Handle) -> Option<&mut Option<T>> {
        let (round, thing) = self.slots.get_mut(handle as u32 as usize)?;
        (*round == (handle >> 32) as u32 && thing.is_some()).then_some(thing)
    }

    fn get(&self, handle: Handle) -> Answer<&T> {
        match self.slots.get(handle as u32 as usize) {
            Some((round, Some(thing))) if *round == (handle >> 32) as u32 => Ok(thing),
            _ => Err(format!("{handle:#x} names nothing the device keeps")),
        }
    }

    fn get_mut(&mut self, handle: Handle) -> Answer<&mut T> {
        self.slot(handle)
            .and_then(Option::as_mut)
            .ok_or_else(|| format!("{handle:#x} names nothing the device keeps"))
    }

    fn take(&mut self, handle: Handle) -> Option<T> {
        let taken = self.slot(handle)?.take();
        // (a slot used four thousand million times is let go, so that no handle comes back)
        if handle >> 32 != u64::from(u32::MAX) {
            self.free.push(handle as u32);
        }
        taken
    }
}

struct Kept {
    things: Slots<Thing>,
    passes: Slots<Pass>,
    /// the frame's first failure
    failed: Option<String>,
    shown: Option<wgpu::Texture>,
    /// what was shown after that failure: a picture from before it, by a library that heard of it
    stands: Option<wgpu::Texture>,
    answered: Option<Vec<u8>>,
    /// what the frame's data lends
    lent: Option<Arc<dyn Lent + Send + Sync>>,
}

macro_rules! named {
    ($($name:ident: $kind:ident -> $answer:ty, $said:literal;)*) => {
        impl Kept {
            $(fn $name(&self, handle: Handle) -> Answer<&$answer> {
                match self.things.get(handle)? {
                    Thing::$kind(thing) => Ok(thing),
                    other => Err(format!("{handle:#x} is {}, not {}", other.kind(), $said)),
                }
            })*
        }
    };
}
named! {
    shader: Shader -> wgpu::ShaderModule, "a shader";
    buffer: Buffer -> wgpu::Buffer, "a buffer";
    texture: Texture -> wgpu::Texture, "a texture";
    view: View -> wgpu::TextureView, "a texture view";
    sampler: Sampler -> wgpu::Sampler, "a sampler";
    query_set: QuerySet -> wgpu::QuerySet, "a query set";
    group_layout: GroupLayout -> wgpu::BindGroupLayout, "a bind group layout";
    pipeline_layout: PipelineLayout -> wgpu::PipelineLayout, "a pipeline layout";
    blas: Blas -> wgpu::Blas, "a shape rays are asked of";
    tlas: Tlas -> wgpu::Tlas, "a scene rays are asked of";
}

/// What a kernel's frame left.
#[derive(Debug, Default)]
pub struct Frame {
    pub shown: Option<wgpu::Texture>,
    /// a [`data::Answer`]'s message
    pub answered: Option<Vec<u8>>,
}

/// One device's table, and everything libraries keep on it.
pub struct Host {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// the compiled pipelines kept between runs, where the device has such a cache
    cache: Option<wgpu::PipelineCache>,
    /// a pipeline was made since [`Host::made_pipelines`] was last asked
    made_pipelines: AtomicBool,
    kept: Mutex<Kept>,
}

impl Host {
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        cache: Option<wgpu::PipelineCache>,
    ) -> Host {
        Host {
            device,
            queue,
            cache,
            made_pipelines: AtomicBool::new(false),
            kept: Mutex::new(Kept {
                things: Slots::new(),
                passes: Slots::new(),
                failed: None,
                shown: None,
                stands: None,
                answered: None,
                lent: None,
            }),
        }
    }

    /// The picture that is to stand in the place of the last frame's, which failed: one its library showed after
    /// the failure, having asked `guest::refused`. None where it showed none.
    pub fn stands(&self) -> Option<wgpu::Texture> {
        self.kept().stands.take()
    }

    /// Whether a library made a pipeline since this was last asked: the cache then holds something
    /// new to keep.
    pub fn made_pipelines(&self) -> bool {
        self.made_pipelines.swap(false, Ordering::Relaxed)
    }

    /// The cache a pipeline is made with.
    fn cache(&self) -> Option<&wgpu::PipelineCache> {
        self.made_pipelines.store(true, Ordering::Relaxed);
        self.cache.as_ref()
    }

    /// The table, good for as long as this host stays where it is.
    pub fn table(&self) -> Table {
        Table {
            version: VERSION,
            context: std::ptr::from_ref(self).cast_mut().cast(),
            make,
            ask,
            free,
            fail,
            show,
            answer,
            bytes,
            digest,
            write_buffer,
            write_texture,
            map,
            mapped,
            unmap,
            poll,
            command,
            finish,
            submit,
            begin_draw,
            begin_compute,
            end_pass,
            set_pipeline,
            set_group,
            set_vertices,
            set_indices,
            set_viewport,
            set_scissor,
            set_blend_constant,
            draw,
            draw_indexed,
            dispatch,
            pass_timestamp,
        }
    }

    /// `texture` lent to a library, until [`Host::take_back`].
    pub fn lend(&self, texture: &wgpu::Texture) -> Handle {
        self.kept().things.put(Thing::Texture(texture.clone()))
    }

    pub fn take_back(&self, handle: Handle) {
        let taken = self.kept().things.take(handle);
        drop(taken);
    }

    /// How many things libraries keep here.
    pub fn count(&self) -> usize {
        let kept = self.kept();
        kept.things.slots.len() - kept.things.free.len()
    }

    /// A kernel's frame: `call` is handed nothing and calls the library, which draws through the
    /// table; what it showed and answered, or the first thing that failed, a call wgpu refused
    /// among them. A pass left open is ended. `lent` are the bytes its data names.
    pub fn frame(
        &self,
        lent: Arc<dyn Lent + Send + Sync>,
        call: impl FnOnce() -> i32,
    ) -> Result<Frame, String> {
        {
            let mut kept = self.kept();
            kept.lent = Some(lent);
            kept.stands = None;
        }
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let refused = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let status = call();
        let passes = {
            let mut kept = self.kept();
            std::mem::replace(&mut kept.passes, Slots::new())
        };
        let left_open = passes.slots.iter().any(|slot| slot.1.is_some());
        drop(passes);
        let refused = pollster::block_on(refused.pop());
        let memory = pollster::block_on(memory.pop());
        let mut kept = self.kept();
        let frame = Frame {
            shown: kept.shown.take(),
            answered: kept.answered.take(),
        };
        let failed = kept.failed.take();
        let lent = kept.lent.take();
        drop(kept);
        drop(lent);
        // (out of memory before what was refused: a texture the card had no room for is then
        // refused wherever it is used, and that says nothing of why)
        match (failed, memory.or(refused)) {
            (Some(why), _) => Err(why),
            (None, Some(error)) => Err(error.to_string()),
            (None, None) if status != 0 => Err(format!("it returned {status}")),
            (None, None) if left_open => Err("it left a pass open".to_string()),
            (None, None) => Ok(frame),
        }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fail(&self, why: String) {
        self.kept().failed.get_or_insert(why);
    }

    fn made(&self, asked: Make) -> Answer<Handle> {
        // (a compile takes seconds: nothing else the table does waits for one)
        let asked = match asked {
            Make::DrawPipeline(asked) => {
                let pipeline = self.compiled(|| self.draw_pipeline(&asked))?;
                return Ok(self.kept().things.put(Thing::DrawPipeline(pipeline)));
            }
            Make::ComputePipeline {
                label,
                layout,
                stage,
            } => {
                let pipeline =
                    self.compiled(|| self.compute_pipeline(label.as_deref(), layout, &stage))?;
                return Ok(self.kept().things.put(Thing::ComputePipeline(pipeline)));
            }
            // The card's memory: a buffer or texture it has no room for is not made, and the
            // library hears why, with the size it asked for, in place of a thing that every
            // later use of is refused.
            Make::Buffer(buffer) => {
                let size = buffer.size;
                let made = self.roomed(|| {
                    self.device
                        .create_buffer(&buffer.map_label(|label| label.as_deref()))
                });
                let buffer = made.map_err(|why| format!("a buffer of {size} bytes: {why}"))?;
                return Ok(self.kept().things.put(Thing::Buffer(buffer)));
            }
            Make::Texture(texture) => {
                let (size, levels) = (texture.size, texture.mip_level_count);
                let made = self.roomed(|| {
                    self.device
                        .create_texture(&texture.map_label_and_view_formats(
                            |label| label.as_deref(),
                            |formats| &formats[..],
                        ))
                });
                let texture = made.map_err(|why| {
                    format!(
                        "a texture of {} × {} × {}, {levels} level(s), {:?}: {why}",
                        size.width, size.height, size.depth_or_array_layers, texture.format
                    )
                })?;
                said_if_large(&texture);
                return Ok(self.kept().things.put(Thing::Texture(texture)));
            }
            Make::Blas { blas, sizes } => {
                let made = self.roomed(|| {
                    self.device
                        .create_blas(&blas.map_label(|label| label.as_deref()), sizes)
                });
                let blas = made.map_err(|why| format!("a shape rays are asked of: {why}"))?;
                return Ok(self.kept().things.put(Thing::Blas(blas)));
            }
            Make::Tlas(tlas) => {
                let places = tlas.max_instances;
                let made = self.roomed(|| {
                    self.device
                        .create_tlas(&tlas.map_label(|label| label.as_deref()))
                });
                let tlas = made.map_err(|why| {
                    format!("a scene of {places} places rays are asked of: {why}")
                })?;
                return Ok(self.kept().things.put(Thing::Tlas(tlas)));
            }
            other => other,
        };
        let device = &self.device;
        let mut kept = self.kept();
        let thing = match &asked {
            Make::Shader { label, source } => {
                Thing::Shader(device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: label.as_deref(),
                    source: wgpu::ShaderSource::Wgsl(source.as_str().into()),
                }))
            }
            Make::View { texture, view } => Thing::View(
                kept.texture(*texture)?
                    .create_view(&view.map_label(|label| label.as_deref())),
            ),
            Make::Sampler(sampler) => {
                Thing::Sampler(device.create_sampler(&sampler.map_label(|label| label.as_deref())))
            }
            Make::QuerySet(queries) => Thing::QuerySet(
                device.create_query_set(&queries.map_label(|label| label.as_deref())),
            ),
            Make::GroupLayout { label, entries } => Thing::GroupLayout(
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: label.as_deref(),
                    entries,
                }),
            ),
            Make::GroupLayoutOf { pipeline, index } => {
                Thing::GroupLayout(match kept.things.get(*pipeline)? {
                    Thing::DrawPipeline(pipeline) => pipeline.get_bind_group_layout(*index),
                    Thing::ComputePipeline(pipeline) => pipeline.get_bind_group_layout(*index),
                    other => {
                        return Err(format!("{pipeline:#x} is {}, not a pipeline", other.kind()));
                    }
                })
            }
            Make::PipelineLayout {
                label,
                groups,
                immediates,
            } => {
                let groups = groups
                    .iter()
                    .map(|group| group.map(|group| kept.group_layout(group)).transpose())
                    .collect::<Answer<Vec<_>>>()?;
                Thing::PipelineLayout(device.create_pipeline_layout(
                    &wgpu::PipelineLayoutDescriptor {
                        label: label.as_deref(),
                        bind_group_layouts: &groups,
                        immediate_size: *immediates,
                    },
                ))
            }
            Make::Group {
                label,
                layout,
                entries,
            } => {
                let entries = entries
                    .iter()
                    .map(|&(binding, bound)| {
                        let resource = match bound {
                            Bound::Buffer {
                                buffer,
                                offset,
                                size,
                            } => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: kept.buffer(buffer)?,
                                offset,
                                size,
                            }),
                            Bound::Sampler(sampler) => {
                                wgpu::BindingResource::Sampler(kept.sampler(sampler)?)
                            }
                            Bound::View(view) => {
                                wgpu::BindingResource::TextureView(kept.view(view)?)
                            }
                            Bound::Tlas(tlas) => kept.tlas(tlas)?.as_binding(),
                        };
                        Ok(wgpu::BindGroupEntry { binding, resource })
                    })
                    .collect::<Answer<Vec<_>>>()?;
                Thing::Group(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: label.as_deref(),
                    layout: kept.group_layout(*layout)?,
                    entries: &entries,
                }))
            }
            Make::DrawPipeline(_)
            | Make::ComputePipeline { .. }
            | Make::Buffer(_)
            | Make::Texture(_)
            | Make::Blas { .. }
            | Make::Tlas(_) => {
                unreachable!("made above")
            }
            Make::Encoder(label) => Thing::Encoder(device.create_command_encoder(
                &wgpu::CommandEncoderDescriptor {
                    label: label.as_deref(),
                },
            )),
        };
        Ok(kept.things.put(thing))
    }

    /// What `make` makes, or that the card is out of memory for it.
    fn roomed<Made>(&self, make: impl FnOnce() -> Made) -> Answer<Made> {
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let made = make();
        match pollster::block_on(memory.pop()) {
            Some(error) => Err(error.to_string()),
            None => Ok(made),
        }
    }

    /// The pipeline `compile` makes, or why the device refused it. A device keeps its errors for the
    /// thread they came from, and a library may compile on threads of its own, where no frame hears one.
    fn compiled<Pipeline>(&self, compile: impl FnOnce() -> Answer<Pipeline>) -> Answer<Pipeline> {
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let refused = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = compile();
        let refused = pollster::block_on(refused.pop());
        let memory = pollster::block_on(memory.pop());
        match memory.or(refused) {
            Some(error) => Err(error.to_string()),
            None => pipeline,
        }
    }

    fn compute_pipeline(
        &self,
        label: Option<&str>,
        layout: Option<Handle>,
        stage: &Stage,
    ) -> Answer<wgpu::ComputePipeline> {
        let (layout, module) = {
            let kept = self.kept();
            (kept.layout(layout)?, kept.shader(stage.module)?.clone())
        };
        Ok(self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label,
                layout: layout.as_ref(),
                module: &module,
                entry_point: stage.entry.as_deref(),
                compilation_options: stage.options(&stage.constants()),
                cache: self.cache(),
            }))
    }

    fn draw_pipeline(&self, asked: &DrawPipeline) -> Answer<wgpu::RenderPipeline> {
        let (layout, vertex_module, fragment_module) = {
            let kept = self.kept();
            let fragment = asked.fragment.as_ref();
            (
                kept.layout(asked.layout)?,
                kept.shader(asked.vertex.module)?.clone(),
                fragment
                    .map(|(stage, _)| kept.shader(stage.module).cloned())
                    .transpose()?,
            )
        };
        let buffers: Vec<Option<wgpu::VertexBufferLayout<'_>>> = asked
            .buffers
            .iter()
            .map(|buffer| {
                buffer.as_ref().map(|buffer| wgpu::VertexBufferLayout {
                    array_stride: buffer.stride,
                    step_mode: buffer.step,
                    attributes: &buffer.attributes,
                })
            })
            .collect();
        let vertex_constants = asked.vertex.constants();
        let fragment_constants = match &asked.fragment {
            Some((stage, _)) => stage.constants(),
            None => Vec::new(),
        };
        let fragment = asked.fragment.as_ref().zip(fragment_module.as_ref()).map(
            |((stage, targets), module)| wgpu::FragmentState {
                module,
                entry_point: stage.entry.as_deref(),
                compilation_options: stage.options(&fragment_constants),
                targets,
            },
        );
        Ok(self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: asked.label.as_deref(),
                layout: layout.as_ref(),
                vertex: wgpu::VertexState {
                    module: &vertex_module,
                    entry_point: asked.vertex.entry.as_deref(),
                    compilation_options: asked.vertex.options(&vertex_constants),
                    buffers: &buffers,
                },
                primitive: asked.primitive,
                depth_stencil: asked.depth_stencil.clone(),
                multisample: asked.multisample,
                fragment,
                multiview_mask: asked.multiview_mask,
                cache: self.cache(),
            }))
    }

    /// `work` done with the encoder `handle` and everything else kept: the encoder is out of its
    /// slot meanwhile.
    fn encoding<T>(
        &self,
        handle: Handle,
        work: impl FnOnce(&Kept, &mut wgpu::CommandEncoder) -> Answer<T>,
    ) -> Answer<T> {
        let mut kept = self.kept();
        kept.things.get(handle)?;
        let slot = handle as u32 as usize;
        let mut encoder = match kept.things.slots[slot].1.take() {
            Some(Thing::Encoder(encoder)) => encoder,
            other => {
                kept.things.slots[slot].1 = other;
                return Err(format!("{handle:#x} is not an encoder"));
            }
        };
        let done = work(&kept, &mut encoder);
        kept.things.slots[slot].1 = Some(Thing::Encoder(encoder));
        done
    }

    fn draw_begun(&self, encoder: Handle, asked: &DrawPass) -> Answer<Handle> {
        let pass = self.encoding(encoder, |kept, encoder| {
            let colours = asked
                .colours
                .iter()
                .map(|target| {
                    target
                        .as_ref()
                        .map(|target| kept.colour(target))
                        .transpose()
                })
                .collect::<Answer<Vec<_>>>()?;
            let depth_stencil_attachment = match &asked.depth {
                Some(target) => Some(wgpu::RenderPassDepthStencilAttachment {
                    view: kept.view(target.view)?,
                    depth_ops: target.depth,
                    stencil_ops: target.stencil,
                }),
                None => None,
            };
            let timestamp_writes = match asked.timestamps {
                Some((queries, begins, ends)) => Some(wgpu::RenderPassTimestampWrites {
                    query_set: kept.query_set(queries)?,
                    beginning_of_pass_write_index: begins,
                    end_of_pass_write_index: ends,
                }),
                None => None,
            };
            Ok(encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: asked.label.as_deref(),
                    color_attachments: &colours,
                    depth_stencil_attachment,
                    timestamp_writes,
                    occlusion_query_set: None,
                    multiview_mask: asked.multiview_mask,
                })
                .forget_lifetime())
        })?;
        Ok(self.kept().passes.put(Pass::Draw(pass)))
    }

    fn compute_begun(&self, encoder: Handle, asked: &ComputePass) -> Answer<Handle> {
        let pass = self.encoding(encoder, |kept, encoder| {
            let timestamp_writes = match asked.timestamps {
                Some((queries, begins, ends)) => Some(wgpu::ComputePassTimestampWrites {
                    query_set: kept.query_set(queries)?,
                    beginning_of_pass_write_index: begins,
                    end_of_pass_write_index: ends,
                }),
                None => None,
            };
            Ok(encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: asked.label.as_deref(),
                    timestamp_writes,
                })
                .forget_lifetime())
        })?;
        Ok(self.kept().passes.put(Pass::Compute(pass)))
    }
}

impl Kept {
    /// A pipeline's layout, where it has one of its own.
    fn layout(&self, layout: Option<Handle>) -> Answer<Option<wgpu::PipelineLayout>> {
        layout
            .map(|layout| self.pipeline_layout(layout).cloned())
            .transpose()
    }

    fn colour(&self, target: &ColourTarget) -> Answer<wgpu::RenderPassColorAttachment<'_>> {
        Ok(wgpu::RenderPassColorAttachment {
            view: self.view(target.view)?,
            depth_slice: target.depth_slice,
            resolve_target: match target.resolve_into {
                Some(view) => Some(self.view(view)?),
                None => None,
            },
            ops: target.operations,
        })
    }

    fn copied_texture(
        &self,
        place: &wgt::TexelCopyTextureInfo<Handle>,
    ) -> Answer<wgpu::TexelCopyTextureInfo<'_>> {
        Ok(wgpu::TexelCopyTextureInfo {
            texture: self.texture(place.texture)?,
            mip_level: place.mip_level,
            origin: place.origin,
            aspect: place.aspect,
        })
    }

    fn copied_buffer(
        &self,
        place: &wgt::TexelCopyBufferInfo<Handle>,
    ) -> Answer<wgpu::TexelCopyBufferInfo<'_>> {
        Ok(wgpu::TexelCopyBufferInfo {
            buffer: self.buffer(place.buffer)?,
            layout: place.layout,
        })
    }

    fn geometries<'a>(&'a self, asked: &'a Geometries) -> Answer<wgpu::BlasGeometries<'a>> {
        let named = |buffer: Option<Handle>| buffer.map(|buffer| self.buffer(buffer)).transpose();
        Ok(match asked {
            Geometries::Triangles(triangles) => wgpu::BlasGeometries::TriangleGeometries(
                triangles
                    .iter()
                    .map(|triangles| {
                        Ok(wgpu::BlasTriangleGeometry {
                            size: &triangles.size,
                            vertex_buffer: self.buffer(triangles.vertices)?,
                            first_vertex: triangles.first_vertex,
                            vertex_stride: triangles.stride,
                            index_buffer: named(triangles.indices)?,
                            first_index: triangles.first_index,
                            transform_buffer: named(triangles.transform)?,
                            transform_buffer_offset: triangles.transform_offset,
                        })
                    })
                    .collect::<Answer<_>>()?,
            ),
            Geometries::Boxes(boxes) => wgpu::BlasGeometries::AabbGeometries(
                boxes
                    .iter()
                    .map(|boxes| {
                        Ok(wgpu::BlasAabbGeometry {
                            size: &boxes.size,
                            stride: boxes.stride,
                            aabb_buffer: self.buffer(boxes.boxes)?,
                            primitive_offset: boxes.offset,
                        })
                    })
                    .collect::<Answer<_>>()?,
            ),
        })
    }

    /// The scene `asked` names, with what stands in it as the library says. (wgpu keeps that beside the
    /// scene's own handle, so a copy of it holds this build's, and the one kept here none.)
    fn placed(&self, asked: &Placed) -> Answer<wgpu::Tlas> {
        let mut tlas = self.tlas(asked.tlas)?.clone();
        let places = tlas
            .get_mut_slice(0..asked.instances.len())
            .ok_or("more stands in a scene than it has places")?;
        for (place, instance) in places.iter_mut().zip(&asked.instances) {
            *place = match instance {
                Some(instance) => Some(wgpu::TlasInstance::new(
                    self.blas(instance.blas)?,
                    instance.transform,
                    instance.custom_data,
                    instance.mask,
                    instance.intersection_index,
                    instance.flags,
                )),
                None => None,
            };
        }
        Ok(tlas)
    }

    fn command(&self, encoder: &mut wgpu::CommandEncoder, asked: &Command) -> Answer<()> {
        match asked {
            Command::CopyBuffer { from, to, size } => encoder.copy_buffer_to_buffer(
                self.buffer(from.0)?,
                from.1,
                self.buffer(to.0)?,
                to.1,
                *size,
            ),
            Command::CopyBufferToTexture { from, to, size } => encoder.copy_buffer_to_texture(
                self.copied_buffer(from)?,
                self.copied_texture(to)?,
                *size,
            ),
            Command::CopyTextureToBuffer { from, to, size } => encoder.copy_texture_to_buffer(
                self.copied_texture(from)?,
                self.copied_buffer(to)?,
                *size,
            ),
            Command::CopyTexture { from, to, size } => encoder.copy_texture_to_texture(
                self.copied_texture(from)?,
                self.copied_texture(to)?,
                *size,
            ),
            Command::ClearBuffer {
                buffer,
                offset,
                size,
            } => encoder.clear_buffer(self.buffer(*buffer)?, *offset, *size),
            Command::ClearTexture { texture, range } => {
                encoder.clear_texture(self.texture(*texture)?, range);
            }
            Command::Timestamp { queries, index } => {
                encoder.write_timestamp(self.query_set(*queries)?, *index);
            }
            Command::ResolveQueries {
                queries,
                first,
                count,
                to,
            } => encoder.resolve_query_set(
                self.query_set(*queries)?,
                *first..first.saturating_add(*count),
                self.buffer(to.0)?,
                to.1,
            ),
            Command::PushGroup(label) => encoder.push_debug_group(label),
            Command::PopGroup => encoder.pop_debug_group(),
            Command::BuildStructures { blases, tlases } => {
                let blases = blases
                    .iter()
                    .map(|(blas, geometry)| {
                        Ok(wgpu::BlasBuildEntry {
                            blas: self.blas(*blas)?,
                            geometry: self.geometries(geometry)?,
                        })
                    })
                    .collect::<Answer<Vec<_>>>()?;
                let tlases = tlases
                    .iter()
                    .map(|tlas| self.placed(tlas))
                    .collect::<Answer<Vec<_>>>()?;
                encoder.build_acceleration_structures(&blases, &tlases);
            }
        }
        Ok(())
    }
}

impl Stage {
    fn constants(&self) -> Vec<(&str, f64)> {
        self.constants
            .iter()
            .map(|(name, value)| (name.as_str(), *value))
            .collect()
    }

    fn options<'a>(&self, constants: &'a [(&'a str, f64)]) -> wgpu::PipelineCompilationOptions<'a> {
        wgpu::PipelineCompilationOptions {
            constants,
            zero_initialize_workgroup_memory: self.zeroed_workgroup_memory,
        }
    }
}

const NOTHING: Span = Span {
    at: std::ptr::null_mut(),
    count: 0,
    handle: 0,
};

/// `work` with the host behind `context`: what it answers, or `otherwise` with the reason kept as
/// the frame's failure, a panic's among them (none may cross into the library).
fn answered<T>(
    context: *mut c_void,
    otherwise: T,
    work: impl FnOnce(&'static Host) -> Answer<T>,
) -> T {
    // SAFETY: `context` is the pointer `Host::table` put beside these functions, and a host
    // outlives every library that was given its table.
    let host = unsafe { &*context.cast_const().cast::<Host>() };
    let why = match catch_unwind(AssertUnwindSafe(|| work(host))) {
        Ok(Ok(answer)) => return answer,
        Ok(Err(why)) => why,
        Err(panic) => panicked(&*panic),
    };
    host.fail(why);
    otherwise
}

/// A message read from the library's bytes.
///
/// # Safety
/// As [`given`].
unsafe fn read<'a, T: Deserialize<'a>>(at: *const u8, count: usize) -> Answer<T> {
    // SAFETY: the caller's promise.
    postcard::from_bytes(unsafe { given(at, count) })
        .map_err(|error| format!("a message that does not read: {error}"))
}

// Each function below is one of `Table`'s, where it is described; `context` is the host, and a
// pointer with a count beside it is the library's to keep good for the call.

unsafe extern "C" fn make(context: *mut c_void, at: *const u8, count: usize) -> Handle {
    // SAFETY: `at` and `count` are the call's own bytes.
    answered(context, 0, |host| host.made(unsafe { read(at, count) }?))
}

unsafe extern "C" fn ask(context: *mut c_void, at: *const u8, count: usize) -> Span {
    answered(context, NOTHING, |host| {
        let mut kept = host.kept();
        // SAFETY: `at` and `count` are the call's own bytes.
        let bytes = match unsafe { read(at, count) }? {
            Ask::Device => postcard::to_stdvec(&Device {
                features: host.device.features(),
                limits: host.device.limits(),
                info: host.device.adapter_info(),
                timestamp_period: host.queue.get_timestamp_period(),
            }),
            Ask::Texture(texture) => {
                let texture = kept.texture(texture)?;
                postcard::to_stdvec(&wgt::TextureDescriptor {
                    label: Label::None,
                    size: texture.size(),
                    mip_level_count: texture.mip_level_count(),
                    sample_count: texture.sample_count(),
                    dimension: texture.dimension(),
                    format: texture.format(),
                    usage: texture.usage(),
                    view_formats: Vec::<wgt::TextureFormat>::new(),
                    texture_binding_view_dimension: texture.texture_binding_view_dimension(),
                })
            }
        };
        let mut bytes = bytes.map_err(|error| error.to_string())?;
        let (at, count) = (bytes.as_mut_ptr(), bytes.len());
        let handle = kept.things.put(Thing::Bytes(bytes));
        Ok(Span { at, count, handle })
    })
}

unsafe extern "C" fn free(context: *mut c_void, handle: Handle) {
    answered(context, (), |host| {
        host.take_back(handle);
        Ok(())
    });
}

unsafe extern "C" fn fail(context: *mut c_void, at: *const u8, count: usize) {
    answered(context, (), |_| {
        // SAFETY: `at` and `count` are the call's own bytes.
        Err(String::from_utf8_lossy(unsafe { given(at, count) }).into_owned())
    });
}

unsafe extern "C" fn show(context: *mut c_void, texture: Handle) {
    answered(context, (), |host| {
        let mut kept = host.kept();
        let picture = kept.texture(texture)?.clone();
        if kept.failed.is_some() {
            kept.stands = Some(picture.clone());
        }
        kept.shown = Some(picture);
        Ok(())
    });
}

unsafe extern "C" fn answer(context: *mut c_void, at: *const u8, count: usize) {
    answered(context, (), |host| {
        // SAFETY: `at` and `count` are the call's own bytes.
        host.kept().answered = Some(unsafe { given(at, count) }.to_vec());
        Ok(())
    });
}

unsafe extern "C" fn bytes(context: *mut c_void, index: u32) -> Span {
    answered(context, NOTHING, |host| {
        let kept = host.kept();
        let Some(bytes) = kept.lent.as_ref().and_then(|lent| lent.bytes(index)) else {
            return Ok(NOTHING);
        };
        Ok(Span {
            // (read only: the library's side gives no other)
            at: bytes.as_ptr().cast_mut(),
            count: bytes.len(),
            handle: 0,
        })
    })
}

unsafe extern "C" fn digest(context: *mut c_void, index: u32, out: *mut u8) -> bool {
    answered(context, false, |host| {
        let lent = host.kept().lent.clone();
        let Some(digest) = lent.and_then(|lent| lent.digest(index)) else {
            return Ok(false);
        };
        // SAFETY: the caller's own 32 bytes.
        unsafe { out.copy_from_nonoverlapping(digest.as_ptr(), digest.len()) };
        Ok(true)
    })
}

unsafe extern "C" fn write_buffer(
    context: *mut c_void,
    buffer: Handle,
    offset: u64,
    at: *const u8,
    count: usize,
) {
    answered(context, (), |host| {
        let buffer = host.kept().buffer(buffer)?.clone();
        // SAFETY: `at` and `count` are the call's own bytes.
        host.queue
            .write_buffer(&buffer, offset, unsafe { given(at, count) });
        Ok(())
    });
}

unsafe extern "C" fn write_texture(
    context: *mut c_void,
    at: *const u8,
    count: usize,
    texels: *const u8,
    texels_count: usize,
) {
    answered(context, (), |host| {
        // SAFETY: both are the call's own bytes.
        let (asked, texels): (WriteTexture, _) =
            unsafe { (read(at, count)?, given(texels, texels_count)) };
        let kept = host.kept();
        host.queue.write_texture(
            kept.copied_texture(&asked.to)?,
            texels,
            asked.layout,
            asked.size,
        );
        Ok(())
    });
}

/// The pointer a library gave with its callback, handed back to it untouched.
struct Beside(*mut c_void);
// SAFETY: never read here; the library's own callback is called with it once, from whichever
// thread polls the device, which the table's contract says.
unsafe impl Send for Beside {}

unsafe extern "C" fn map(
    context: *mut c_void,
    buffer: Handle,
    start: u64,
    end: u64,
    writing: bool,
    callback: Mapped,
    beside: *mut c_void,
) {
    let beside = Beside(beside);
    answered(context, (), |host| {
        let buffer = host.kept().buffer(buffer)?.clone();
        let mode = if writing {
            wgpu::MapMode::Write
        } else {
            wgpu::MapMode::Read
        };
        buffer.map_async(mode, start..end, move |mapped| {
            let beside = beside;
            // SAFETY: the callback and its pointer as the library gave them, called once; wgpu
            // calls this whatever becomes of the map, before the host and so the library are gone.
            unsafe { callback(beside.0, mapped.is_ok()) };
        });
        Ok(())
    });
}

unsafe extern "C" fn mapped(
    context: *mut c_void,
    buffer: Handle,
    start: u64,
    end: u64,
    writing: bool,
) -> Span {
    answered(context, NOTHING, |host| {
        let mut kept = host.kept();
        let buffer = kept.buffer(buffer)?.clone();
        let (at, count, thing) = if writing {
            let mut view = buffer
                .get_mapped_range_mut(start..end)
                .map_err(|error| error.to_string())?;
            let at = view.slice(..).as_raw_element_ptr().as_ptr();
            (at, view.len(), Thing::Write(view))
        } else {
            let view = buffer
                .get_mapped_range(start..end)
                .map_err(|error| error.to_string())?;
            (view.as_ptr().cast_mut(), view.len(), Thing::Read(view))
        };
        let handle = kept.things.put(thing);
        Ok(Span { at, count, handle })
    })
}

unsafe extern "C" fn unmap(context: *mut c_void, buffer: Handle) {
    answered(context, (), |host| {
        let buffer = host.kept().buffer(buffer)?.clone();
        buffer.unmap();
        Ok(())
    });
}

unsafe extern "C" fn poll(context: *mut c_void, wait: bool, milliseconds: u64) -> u32 {
    answered(context, 3, |host| {
        // (nothing borrowed: a poll calls the library's map callbacks, which may call back)
        let how = if wait {
            wgpu::PollType::Wait {
                submission_index: None,
                timeout: (milliseconds != u64::MAX)
                    .then(|| std::time::Duration::from_millis(milliseconds)),
            }
        } else {
            wgpu::PollType::Poll
        };
        Ok(match host.device.poll(how) {
            Ok(wgpu::PollStatus::QueueEmpty) => 0,
            Ok(wgpu::PollStatus::WaitSucceeded) => 1,
            Ok(wgpu::PollStatus::Poll) => 2,
            Err(_) => 3,
        })
    })
}

unsafe extern "C" fn command(context: *mut c_void, encoder: Handle, at: *const u8, count: usize) {
    answered(context, (), |host| {
        // SAFETY: `at` and `count` are the call's own bytes.
        let asked = unsafe { read(at, count) }?;
        host.encoding(encoder, |kept, encoder| kept.command(encoder, &asked))
    });
}

unsafe extern "C" fn finish(context: *mut c_void, encoder: Handle) -> Handle {
    answered(context, 0, |host| {
        let mut kept = host.kept();
        let taken = match kept.things.get(encoder)? {
            Thing::Encoder(_) => kept.things.take(encoder),
            other => return Err(format!("{encoder:#x} is {}, not an encoder", other.kind())),
        };
        drop(kept);
        let Some(Thing::Encoder(taken)) = taken else {
            unreachable!("it was just seen to be an encoder");
        };
        let commands = taken.finish();
        Ok(host.kept().things.put(Thing::Commands(commands)))
    })
}

unsafe extern "C" fn submit(context: *mut c_void, at: *const Handle, count: usize) {
    answered(context, (), |host| {
        // SAFETY: `at` and `count` are the call's own handles.
        let commands = unsafe { given(at, count) }
            .iter()
            .map(|&handle| {
                let mut kept = host.kept();
                let taken = match kept.things.get(handle)? {
                    Thing::Commands(_) => kept.things.take(handle),
                    other => {
                        let kind = other.kind();
                        return Err(format!("{handle:#x} is {kind}, not a command buffer"));
                    }
                };
                match taken {
                    Some(Thing::Commands(commands)) => Ok(commands),
                    _ => unreachable!("it was just seen to be a command buffer"),
                }
            })
            .collect::<Answer<Vec<_>>>()?;
        host.queue.submit(commands);
        Ok(())
    });
}

unsafe extern "C" fn begin_draw(
    context: *mut c_void,
    encoder: Handle,
    at: *const u8,
    count: usize,
) -> Handle {
    answered(context, 0, |host| {
        // SAFETY: `at` and `count` are the call's own bytes.
        host.draw_begun(encoder, &unsafe { read(at, count) }?)
    })
}

unsafe extern "C" fn begin_compute(
    context: *mut c_void,
    encoder: Handle,
    at: *const u8,
    count: usize,
) -> Handle {
    answered(context, 0, |host| {
        // SAFETY: `at` and `count` are the call's own bytes.
        host.compute_begun(encoder, &unsafe { read(at, count) }?)
    })
}

unsafe extern "C" fn end_pass(context: *mut c_void, pass: Handle) {
    answered(context, (), |host| {
        let taken = host.kept().passes.take(pass);
        taken
            .map(drop)
            .ok_or_else(|| format!("{pass:#x} is no pass that is open"))
    });
}

unsafe extern "C" fn set_pipeline(context: *mut c_void, pass: Handle, pipeline: Handle) {
    answered(context, (), |host| {
        let Kept { things, passes, .. } = &mut *host.kept();
        match (passes.get_mut(pass)?, things.get(pipeline)?) {
            (Pass::Draw(pass), Thing::DrawPipeline(pipeline)) => pass.set_pipeline(pipeline),
            (Pass::Compute(pass), Thing::ComputePipeline(pipeline)) => pass.set_pipeline(pipeline),
            (_, other) => {
                return Err(format!(
                    "{pipeline:#x} is {}, not this pass's pipeline",
                    other.kind()
                ));
            }
        }
        Ok(())
    });
}

unsafe extern "C" fn set_group(
    context: *mut c_void,
    pass: Handle,
    index: u32,
    group: Handle,
    at: *const u32,
    count: usize,
) {
    answered(context, (), |host| {
        // SAFETY: `at` and `count` are the call's own offsets.
        let offsets = unsafe { given(at, count) };
        let Kept { things, passes, .. } = &mut *host.kept();
        let group = match group {
            0 => None,
            group => match things.get(group)? {
                Thing::Group(found) => Some(found),
                other => return Err(format!("{group:#x} is {}, not a bind group", other.kind())),
            },
        };
        match passes.get_mut(pass)? {
            Pass::Draw(pass) => pass.set_bind_group(index, group, offsets),
            Pass::Compute(pass) => pass.set_bind_group(index, group, offsets),
        }
        Ok(())
    });
}

/// `work` with the draw pass `pass`, and the buffer `buffer` where one is named.
fn drawing(
    context: *mut c_void,
    pass: Handle,
    buffer: Handle,
    work: impl FnOnce(&mut wgpu::RenderPass<'static>, Option<&wgpu::Buffer>) -> Answer<()>,
) {
    answered(context, (), |host| {
        let Kept { things, passes, .. } = &mut *host.kept();
        let buffer = match buffer {
            0 => None,
            buffer => match things.get(buffer)? {
                Thing::Buffer(found) => Some(found),
                other => return Err(format!("{buffer:#x} is {}, not a buffer", other.kind())),
            },
        };
        match passes.get_mut(pass)? {
            Pass::Draw(pass) => work(pass, buffer),
            Pass::Compute(_) => Err("a draw call in a compute pass".to_string()),
        }
    });
}

/// `size` bytes of `buffer` from `offset`, or all of it from there ([`THE_REST`]).
fn part(buffer: &wgpu::Buffer, offset: u64, size: u64) -> wgpu::BufferSlice<'_> {
    if size == THE_REST {
        buffer.slice(offset..)
    } else {
        buffer.slice(offset..offset.saturating_add(size))
    }
}

unsafe extern "C" fn set_vertices(
    context: *mut c_void,
    pass: Handle,
    slot: u32,
    buffer: Handle,
    offset: u64,
    size: u64,
) {
    drawing(context, pass, buffer, |pass, buffer| {
        pass.set_vertex_buffer(slot, buffer.map(|buffer| part(buffer, offset, size)));
        Ok(())
    });
}

unsafe extern "C" fn set_indices(
    context: *mut c_void,
    pass: Handle,
    buffer: Handle,
    wide: bool,
    offset: u64,
    size: u64,
) {
    drawing(context, pass, buffer, |pass, buffer| {
        let buffer = buffer.ok_or("no index buffer was named")?;
        let format = if wide {
            wgpu::IndexFormat::Uint32
        } else {
            wgpu::IndexFormat::Uint16
        };
        pass.set_index_buffer(part(buffer, offset, size), format);
        Ok(())
    });
}

unsafe extern "C" fn set_viewport(context: *mut c_void, pass: Handle, at: *const f32) {
    // SAFETY: the library gives six numbers: x, y, width, height and the two depths.
    let &[x, y, width, height, nearest, farthest] = (unsafe { given(at, 6) }) else {
        return answered(context, (), |_| Err("a viewport of no numbers".to_string()));
    };
    drawing(context, pass, 0, |pass, _| {
        pass.set_viewport(x, y, width, height, nearest, farthest);
        Ok(())
    });
}

unsafe extern "C" fn set_scissor(
    context: *mut c_void,
    pass: Handle,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) {
    drawing(context, pass, 0, |pass, _| {
        pass.set_scissor_rect(x, y, width, height);
        Ok(())
    });
}

unsafe extern "C" fn set_blend_constant(context: *mut c_void, pass: Handle, at: *const f64) {
    // SAFETY: the library gives four numbers: red, green, blue and alpha.
    let &[r, g, b, a] = (unsafe { given(at, 4) }) else {
        return answered(context, (), |_| Err("a colour of no numbers".to_string()));
    };
    drawing(context, pass, 0, |pass, _| {
        pass.set_blend_constant(wgpu::Color { r, g, b, a });
        Ok(())
    });
}

unsafe extern "C" fn draw(
    context: *mut c_void,
    pass: Handle,
    first: u32,
    end: u32,
    first_instance: u32,
    end_instance: u32,
) {
    drawing(context, pass, 0, |pass, _| {
        pass.draw(first..end, first_instance..end_instance);
        Ok(())
    });
}

unsafe extern "C" fn draw_indexed(
    context: *mut c_void,
    pass: Handle,
    first: u32,
    end: u32,
    base: i32,
    first_instance: u32,
    end_instance: u32,
) {
    drawing(context, pass, 0, |pass, _| {
        pass.draw_indexed(first..end, base, first_instance..end_instance);
        Ok(())
    });
}

unsafe extern "C" fn dispatch(context: *mut c_void, pass: Handle, x: u32, y: u32, z: u32) {
    answered(context, (), |host| {
        match host.kept().passes.get_mut(pass)? {
            Pass::Compute(pass) => pass.dispatch_workgroups(x, y, z),
            Pass::Draw(_) => return Err("a dispatch in a draw pass".to_string()),
        }
        Ok(())
    });
}

unsafe extern "C" fn pass_timestamp(
    context: *mut c_void,
    pass: Handle,
    queries: Handle,
    index: u32,
) {
    answered(context, (), |host| {
        let mut kept = host.kept();
        let queries = kept.query_set(queries)?.clone();
        match kept.passes.get_mut(pass)? {
            Pass::Draw(pass) => pass.write_timestamp(&queries, index),
            Pass::Compute(pass) => pass.write_timestamp(&queries, index),
        }
        Ok(())
    });
}

/// About how many bytes of the card `texture` takes: every level and sample of it, by its
/// format's texel (a depth format's as four bytes where it says none).
fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    let size = texture.size();
    let texel = u64::from(texture.format().block_copy_size(None).unwrap_or(4));
    let (wide, high) = texture.format().block_dimensions();
    let level = |level: u32| {
        let side = |whole: u32, block: u32| u64::from((whole >> level).max(1).div_ceil(block));
        side(size.width, wide) * side(size.height, high) * texel
    };
    (0..texture.mip_level_count()).map(level).sum::<u64>()
        * u64::from(size.depth_or_array_layers)
        * u64::from(texture.sample_count())
}

/// With `BROOD_GUI_GPU_MEMORY` set to a number of megabytes: each texture a library makes of at
/// least that much is said on standard error, for finding what fills a card.
fn said_if_large(texture: &wgpu::Texture) {
    static LEAST: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    let least = LEAST.get_or_init(|| {
        std::env::var("BROOD_GUI_GPU_MEMORY")
            .ok()
            .and_then(|megabytes| megabytes.parse::<u64>().ok())
    });
    let bytes = texture_bytes(texture);
    if least.is_some_and(|least| bytes >= least << 20) {
        let size = texture.size();
        eprintln!(
            "[gui-gpu] texture {} MB: {} × {} × {}, {} level(s), {} sample(s), {:?}",
            bytes >> 20,
            size.width,
            size.height,
            size.depth_or_array_layers,
            texture.mip_level_count(),
            texture.sample_count(),
            texture.format()
        );
    }
}
