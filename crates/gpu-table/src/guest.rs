//! The package's side: `wgpu`'s own types over the host's [`Table`], and the [`Kernel`] a library
//! exports with [`export!`](crate::export).
//!
//! What no part of the table carries (surfaces, render bundles, ray tracing pipelines, indirect draws)
//! fails the frame with its name. Ray queries it does carry, where the device's features have them.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use wgpu::custom::*;

use crate::data::{self, Heap, Lent, Value};
use crate::*;

pub use wgpu;

macro_rules! call {
    ($host:expr, $name:ident $(, $given:expr)*) => {{
        let table = $host.0;
        // SAFETY: one of the table's own functions with its own context, as `Table` describes it;
        // what is pointed at is borrowed for the call.
        unsafe { (table.$name)(table.context $(, $given)*) }
    }};
}

/// A library's drawing, kept from frame to frame.
pub trait Kernel: Sized {
    /// Made at the first frame.
    fn new(gpu: &Gpu) -> Result<Self, String>;

    /// One frame of `data`, as the program gave it, with the pictures it lent.
    fn frame(&mut self, gpu: &Gpu, data: &[u8], lent: &[wgpu::Texture]) -> Result<(), String>;
}

/// The device brood lends.
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    host: Host,
}

impl Gpu {
    /// The picture this frame shows: a texture a shader can read (`TEXTURE_BINDING`).
    pub fn show(&self, shown: &wgpu::Texture) {
        call!(self.host, show, texture(shown.as_custom()));
    }

    /// What `gui/kernel` answers the program that asked for this frame.
    pub fn answer(&self, answer: &data::Answer) {
        let message = answer.written();
        call!(self.host, answer, message.as_ptr(), message.len());
    }

    /// The value this frame's `data` is, where the program gave anything but bytes.
    pub fn read<'a>(&'a self, data: &'a [u8]) -> Result<(Heap<'a>, Value), String> {
        data::read(data, self)
    }

    /// The host's own texture as one of wgpu's.
    fn lent(&self, texture: Handle) -> Result<wgpu::Texture, String> {
        let asked: wgt::TextureDescriptor<Label, Vec<wgt::TextureFormat>> =
            self.host.ask(&Ask::Texture(texture))?;
        // (wgpu makes a `Texture` of a custom backend's only through its device)
        LENT.set(Some(texture));
        Ok(self
            .device
            .create_texture(&asked.map_label_and_view_formats(|_| None, |formats| &formats[..])))
    }
}

/// The frame's own bytes, so a [`Heap`] of them is held no longer than the frame's `&Gpu`.
impl Lent for Gpu {
    fn bytes(&self, index: u32) -> Option<&[u8]> {
        let span = call!(self.host, bytes, index);
        // SAFETY: the host's bytes, unchanging and good for the frame, which `self` is lent for.
        (!span.at.is_null()).then(|| unsafe { given(span.at.cast_const(), span.count) })
    }

    fn digest(&self, index: u32) -> Option<[u8; 32]> {
        let mut digest = [0; 32];
        call!(self.host, digest, index, digest.as_mut_ptr()).then_some(digest)
    }
}

/// Something was refused since [`refused`] was last asked.
static REFUSED: AtomicBool = AtomicBool::new(false);

/// Whether the device refused to make something this library asked for since this was last asked, out of memory for the
/// most part: what was made of it then names nothing, and is to be let go, not kept. The frame has failed; what
/// [`Gpu::show`] is given from then on, a picture from before it, stands in its place.
pub fn refused() -> bool {
    REFUSED.swap(false, Ordering::Relaxed)
}

thread_local! {
    /// The lent texture the next `create_texture` names, instead of making one.
    static LENT: Cell<Option<Handle>> = const { Cell::new(None) };
    /// The bytes of the message being sent, kept between messages.
    static MESSAGE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// `fn $name` exported as an entry point that runs the [`Kernel`] `$kernel`.
#[macro_export]
macro_rules! export {
    ($name:ident, $kernel:ty) => {
        /// # Safety
        /// Called by the host alone, as `brood_gpu_table::Entry` says.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            table: *const $crate::Table,
            kept: *mut *mut std::ffi::c_void,
            data: *const u8,
            count: usize,
            lent: *const $crate::Handle,
            lent_count: usize,
        ) -> i32 {
            // SAFETY: passed on as they came.
            unsafe { $crate::guest::run::<$kernel>(table, kept, data, count, lent, lent_count) }
        }
    };
}

/// An entry point's work; see [`Entry`].
///
/// # Safety
/// The arguments are the host's, as [`Entry`] says.
pub unsafe fn run<K: Kernel>(
    table: *const Table,
    kept: *mut *mut c_void,
    data: *const u8,
    count: usize,
    lent: *const Handle,
    lent_count: usize,
) -> i32 {
    // SAFETY: the host's own slot for what this kernel keeps.
    let kept = unsafe { &mut *kept };
    if table.is_null() {
        let made = std::mem::replace(kept, std::ptr::null_mut()).cast::<(Gpu, K)>();
        if !made.is_null() {
            // SAFETY: made by `Box::into_raw` below, and taken out of its slot just now.
            let made = unsafe { Box::from_raw(made) };
            // (a panic may not cross; what it was dropping is lost)
            let _ = catch_unwind(AssertUnwindSafe(|| drop(made)));
        }
        return 0;
    }
    // SAFETY: the host keeps its table where it is for as long as this library keeps anything.
    let host = Host(unsafe { &*table });
    if host.0.version != VERSION {
        return -1;
    }
    let drawn = catch_unwind(AssertUnwindSafe(|| {
        if kept.is_null() {
            let gpu = Gpu {
                device: wgpu::Device::from_custom(OverDevice {
                    host,
                    asked: host.ask(&Ask::Device)?,
                }),
                queue: wgpu::Queue::from_custom(OverQueue {
                    host,
                    period: host.ask::<Device>(&Ask::Device)?.timestamp_period,
                }),
                host,
            };
            let kernel = K::new(&gpu)?;
            *kept = Box::into_raw(Box::new((gpu, kernel))).cast();
        }
        // SAFETY: this library's own, made above at its first frame; the host runs one frame at a
        // time.
        let (gpu, kernel) = unsafe { &mut *kept.cast::<(Gpu, K)>() };
        // SAFETY: the host's bytes and handles, good for the call.
        let (data, lent) = unsafe { (given(data, count), given(lent, lent_count)) };
        let lent = lent
            .iter()
            .map(|&texture| gpu.lent(texture))
            .collect::<Result<Vec<_>, _>>()?;
        kernel.frame(gpu, data, &lent)
    }));
    match drawn {
        Ok(Ok(())) => 0,
        Ok(Err(why)) => {
            host.fail(&why);
            1
        }
        Err(panic) => {
            host.fail(&panicked(&*panic));
            2
        }
    }
}

#[derive(Clone, Copy)]
struct Host(&'static Table);
// SAFETY: the table is functions and an address; the host's side of each locks what it keeps.
unsafe impl Send for Host {}
// SAFETY: as above.
unsafe impl Sync for Host {}

impl std::fmt::Debug for Host {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("brood's GPU table")
    }
}

impl Host {
    /// `message`'s bytes handed to `work`.
    fn said<T>(self, message: &impl Serialize, work: impl FnOnce(*const u8, usize) -> T) -> T {
        // (taken out for the call: what the host calls back may send a message of its own)
        let mut bytes = MESSAGE.take();
        bytes.clear();
        let bytes = postcard::to_extend(message, bytes).expect("a message of plain data");
        let answer = work(bytes.as_ptr(), bytes.len());
        MESSAGE.set(bytes);
        answer
    }

    fn make(self, asked: &Make) -> Kept {
        let handle = self.said(asked, |at, count| call!(self, make, at, count));
        if handle == 0 {
            REFUSED.store(true, Ordering::Relaxed);
        }
        Kept {
            host: self,
            handle,
            lent: false,
        }
    }

    fn ask<T: for<'a> Deserialize<'a>>(self, asked: &Ask) -> Result<T, String> {
        let answer = self.said(asked, |at, count| call!(self, ask, at, count));
        // SAFETY: the host's span, good until it is freed below.
        let read = postcard::from_bytes(unsafe { given(answer.at, answer.count) });
        call!(self, free, answer.handle);
        read.map_err(|error| format!("the host's answer does not read: {error}"))
    }

    fn fail(self, why: &str) {
        call!(self, fail, why.as_ptr(), why.len());
    }
}

/// Anything the host keeps for this library, freed with this.
#[derive(Debug)]
struct Kept {
    host: Host,
    handle: Handle,
    /// the host's own, lent for a frame: the host frees it
    lent: bool,
}

impl Drop for Kept {
    fn drop(&mut self) {
        if self.handle != 0 && !self.lent {
            call!(self.host, free, self.handle);
        }
    }
}

/// The handle of one of this library's own things: 0 for another backend's, which the host refuses.
fn handle(kept: Option<&Kept>) -> Handle {
    kept.map_or(0, |kept| kept.handle)
}

/// Fails the frame at something the table does not carry.
fn outside(what: &str) -> ! {
    panic!("brood's GPU table has no {what}")
}

#[derive(Debug)]
struct OverDevice {
    host: Host,
    asked: Device,
}
#[derive(Debug)]
struct OverQueue {
    host: Host,
    period: f32,
}
#[derive(Debug)]
struct Pass {
    host: Host,
    handle: Handle,
}
#[derive(Debug)]
struct Buffer {
    kept: Kept,
    size: u64,
    usage: wgpu::BufferUsages,
    /// it is mapped, or about to be, for writing
    writing: AtomicBool,
}
#[derive(Debug)]
struct Texture {
    kept: Kept,
    /// as it was asked for, or as the host describes one it lent
    asked: wgt::TextureDescriptor<(), ()>,
}
#[derive(Debug)]
struct QuerySet {
    kept: Kept,
    ty: wgpu::QueryType,
    count: u32,
}
#[derive(Debug)]
struct MappedRange {
    span: Span,
    _kept: Kept,
}
// SAFETY: mapped memory of the host's, read or written through `&self` or `&mut self` as any
// slice would be, and unmapped by the host once this is freed.
unsafe impl Send for MappedRange {}
// SAFETY: as above.
unsafe impl Sync for MappedRange {}
/// A command buffer, spent by its submission.
#[derive(Debug)]
struct Commands(Mutex<Option<Kept>>);

impl TextureViewInterface for Kept {}
impl SamplerInterface for Kept {}
impl BindGroupLayoutInterface for Kept {}
impl BindGroupInterface for Kept {}
impl TlasInterface for Kept {}
impl BlasInterface for Kept {
    fn prepare_compact_async(&self, _: BlasCompactCallback) {
        outside("compaction of what rays are asked of")
    }
    fn ready_for_compaction(&self) -> bool {
        false
    }
}
impl PipelineLayoutInterface for Kept {}
impl CommandBufferInterface for Commands {}
impl QuerySetInterface for QuerySet {
    fn destroy(&self) {}
    fn ty(&self) -> wgpu::QueryType {
        self.ty
    }
    fn count(&self) -> u32 {
        self.count
    }
}
impl TextureInterface for Texture {
    fn create_view(&self, asked: &wgpu::TextureViewDescriptor<'_>) -> DispatchTextureView {
        DispatchTextureView::custom(self.kept.host.make(&Make::View {
            texture: self.kept.handle,
            view: asked.map_label(|label| label.map(str::to_string)),
        }))
    }
    // (freed with the last of its own; nothing here is destroyed early)
    fn destroy(&self) {}
    fn size(&self) -> wgt::Extent3d {
        self.asked.size
    }
    fn mip_level_count(&self) -> u32 {
        self.asked.mip_level_count
    }
    fn sample_count(&self) -> u32 {
        self.asked.sample_count
    }
    fn dimension(&self) -> wgt::TextureDimension {
        self.asked.dimension
    }
    fn format(&self) -> wgt::TextureFormat {
        self.asked.format
    }
    fn usage(&self) -> wgt::TextureUsages {
        self.asked.usage
    }
    fn texture_binding_view_dimension(&self) -> Option<wgpu::TextureViewDimension> {
        self.asked.texture_binding_view_dimension
    }
}
impl ShaderModuleInterface for Kept {
    fn get_compilation_info(&self) -> Pin<Box<dyn ShaderCompilationInfoFuture>> {
        outside("shader compilation messages")
    }
}

impl Kept {
    fn group_layout(&self, index: u32) -> DispatchBindGroupLayout {
        DispatchBindGroupLayout::custom(self.host.make(&Make::GroupLayoutOf {
            pipeline: self.handle,
            index,
        }))
    }
}
impl RenderPipelineInterface for Kept {
    fn get_bind_group_layout(&self, index: u32) -> DispatchBindGroupLayout {
        self.group_layout(index)
    }
}
impl ComputePipelineInterface for Kept {
    fn get_bind_group_layout(&self, index: u32) -> DispatchBindGroupLayout {
        self.group_layout(index)
    }
    // (known under a feature the host does not ask for)
    fn get_subgroup_size(&self) -> Option<u32> {
        None
    }
}

/// The host's answer to a map, handed to wgpu's own callback.
unsafe extern "C" fn mapped(beside: *mut c_void, done: bool) {
    // SAFETY: the box `map_async` gave with this callback, which the host calls once.
    let callback = unsafe { Box::from_raw(beside.cast::<BufferMapCallback>()) };
    // (a panic may not cross into the host)
    let _ = catch_unwind(AssertUnwindSafe(|| {
        callback(done.then_some(()).ok_or(wgpu::BufferAsyncError));
    }));
}

impl BufferInterface for Buffer {
    fn map_async(&self, mode: wgpu::MapMode, range: Range<u64>, callback: BufferMapCallback) {
        let writing = matches!(mode, wgpu::MapMode::Write);
        self.writing.store(writing, Ordering::Relaxed);
        let beside = Box::into_raw(Box::new(callback)).cast();
        let Kept { host, handle, .. } = self.kept;
        call!(
            host,
            map,
            handle,
            range.start,
            range.end,
            writing,
            mapped,
            beside
        );
    }
    fn get_mapped_range(
        &self,
        range: Range<u64>,
    ) -> Result<DispatchBufferMappedRange, wgpu::MapRangeError> {
        let Kept { host, handle, .. } = self.kept;
        let writing = self.writing.load(Ordering::Relaxed);
        let span = call!(host, mapped, handle, range.start, range.end, writing);
        if span.at.is_null() && range.start != range.end {
            panic!("a buffer's range is not mapped");
        }
        Ok(DispatchBufferMappedRange::custom(MappedRange {
            span,
            _kept: Kept {
                host,
                handle: span.handle,
                lent: false,
            },
        }))
    }
    fn unmap(&self) {
        call!(self.kept.host, unmap, self.kept.handle);
    }
    fn destroy(&self) {}
    fn size(&self) -> u64 {
        self.size
    }
    fn usage(&self) -> wgpu::BufferUsages {
        self.usage
    }
}
impl BufferMappedRangeInterface for MappedRange {
    unsafe fn read_slice(&self) -> &[u8] {
        // SAFETY: the host's span, mapped until `_kept` is freed.
        unsafe { given(self.span.at, self.span.count) }
    }
    unsafe fn write_slice(&mut self) -> wgpu::WriteOnly<'_, [u8]> {
        let at = std::ptr::NonNull::new(self.span.at).unwrap_or(std::ptr::NonNull::dangling());
        // SAFETY: the host's span, mapped for writing until `_kept` is freed, and borrowed
        // uniquely with `self`.
        unsafe {
            wgpu::WriteOnly::new(std::ptr::NonNull::slice_from_raw_parts(at, self.span.count))
        }
    }
}

fn label(label: wgpu::Label<'_>) -> Label {
    label.map(str::to_string)
}

fn stage(
    module: &wgpu::ShaderModule,
    entry: Option<&str>,
    options: &wgpu::PipelineCompilationOptions<'_>,
) -> Stage {
    Stage {
        module: handle(module.as_custom()),
        entry: entry.map(str::to_string),
        constants: options
            .constants
            .iter()
            .map(|&(name, value)| (name.to_string(), value))
            .collect(),
        zeroed_workgroup_memory: options.zero_initialize_workgroup_memory,
    }
}

/// A buffer's handle.
fn buffer(buffer: Option<&Buffer>) -> Handle {
    buffer.map_or(0, |buffer| buffer.kept.handle)
}

/// A texture's handle.
fn texture(texture: Option<&Texture>) -> Handle {
    texture.map_or(0, |texture| texture.kept.handle)
}

/// A query set's handle.
fn queries(queries: Option<&QuerySet>) -> Handle {
    queries.map_or(0, |queries| queries.kept.handle)
}

impl DeviceInterface for OverDevice {
    fn features(&self) -> wgpu::Features {
        self.asked.features
    }
    fn limits(&self) -> wgpu::Limits {
        self.asked.limits.clone()
    }
    fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.asked.info.clone()
    }
    fn is_surface_supported(&self, _: &DispatchSurface) -> bool {
        false
    }
    fn queue(&self) -> DispatchQueue {
        DispatchQueue::custom(OverQueue {
            host: self.host,
            period: self.asked.timestamp_period,
        })
    }
    fn create_ray_tracing_pipeline(
        &self,
        _: &wgpu::RayTracingPipelineDescriptor<'_>,
    ) -> DispatchRayTracingPipeline {
        outside("ray tracing")
    }
    // (the host always checks a shader's bounds and loops, whatever is asked here)
    fn create_shader_module(
        &self,
        asked: wgpu::ShaderModuleDescriptor<'_>,
        _: wgpu::ShaderRuntimeChecks,
    ) -> DispatchShaderModule {
        let wgpu::ShaderSource::Wgsl(source) = asked.source else {
            outside("shaders but WGSL's");
        };
        DispatchShaderModule::custom(self.host.make(&Make::Shader {
            label: label(asked.label),
            source: source.into_owned(),
        }))
    }
    unsafe fn create_shader_module_passthrough(
        &self,
        _: &wgpu::ShaderModuleDescriptorPassthrough<'_>,
    ) -> DispatchShaderModule {
        outside("shaders but WGSL's")
    }
    fn create_bind_group_layout(
        &self,
        asked: &wgpu::BindGroupLayoutDescriptor<'_>,
    ) -> DispatchBindGroupLayout {
        DispatchBindGroupLayout::custom(self.host.make(&Make::GroupLayout {
            label: label(asked.label),
            entries: asked.entries.to_vec(),
        }))
    }
    fn create_bind_group(&self, asked: &wgpu::BindGroupDescriptor<'_>) -> DispatchBindGroup {
        let entries = asked
            .entries
            .iter()
            .map(|entry| {
                let bound = match &entry.resource {
                    wgpu::BindingResource::Buffer(bound) => Bound::Buffer {
                        buffer: buffer(bound.buffer.as_custom()),
                        offset: bound.offset,
                        size: bound.size,
                    },
                    wgpu::BindingResource::Sampler(sampler) => {
                        Bound::Sampler(handle(sampler.as_custom()))
                    }
                    wgpu::BindingResource::TextureView(view) => {
                        Bound::View(handle(view.as_custom()))
                    }
                    wgpu::BindingResource::AccelerationStructure(tlas) => {
                        Bound::Tlas(handle(tlas.as_custom()))
                    }
                    _ => outside("arrays of bindings"),
                };
                (entry.binding, bound)
            })
            .collect();
        DispatchBindGroup::custom(self.host.make(&Make::Group {
            label: label(asked.label),
            layout: handle(asked.layout.as_custom()),
            entries,
        }))
    }
    fn create_pipeline_layout(
        &self,
        asked: &wgpu::PipelineLayoutDescriptor<'_>,
    ) -> DispatchPipelineLayout {
        DispatchPipelineLayout::custom(
            self.host.make(&Make::PipelineLayout {
                label: label(asked.label),
                groups: asked
                    .bind_group_layouts
                    .iter()
                    .map(|group| group.map(|group| handle(group.as_custom())))
                    .collect(),
                immediates: asked.immediate_size,
            }),
        )
    }
    fn create_render_pipeline(
        &self,
        asked: &wgpu::RenderPipelineDescriptor<'_>,
    ) -> DispatchRenderPipeline {
        let vertex = &asked.vertex;
        DispatchRenderPipeline::custom(
            self.host.make(&Make::DrawPipeline(Box::new(DrawPipeline {
                label: label(asked.label),
                layout: asked.layout.map(|layout| handle(layout.as_custom())),
                vertex: stage(
                    vertex.module,
                    vertex.entry_point,
                    &vertex.compilation_options,
                ),
                buffers: vertex
                    .buffers
                    .iter()
                    .map(|buffer| {
                        buffer.as_ref().map(|buffer| Vertices {
                            stride: buffer.array_stride,
                            step: buffer.step_mode,
                            attributes: buffer.attributes.to_vec(),
                        })
                    })
                    .collect(),
                primitive: asked.primitive,
                depth_stencil: asked.depth_stencil.clone(),
                multisample: asked.multisample,
                fragment: asked.fragment.as_ref().map(|fragment| {
                    (
                        stage(
                            fragment.module,
                            fragment.entry_point,
                            &fragment.compilation_options,
                        ),
                        fragment.targets.to_vec(),
                    )
                }),
                multiview_mask: asked.multiview_mask,
            }))),
        )
    }
    fn create_mesh_pipeline(&self, _: &wgpu::MeshPipelineDescriptor<'_>) -> DispatchRenderPipeline {
        outside("mesh shaders")
    }
    fn create_compute_pipeline(
        &self,
        asked: &wgpu::ComputePipelineDescriptor<'_>,
    ) -> DispatchComputePipeline {
        DispatchComputePipeline::custom(self.host.make(&Make::ComputePipeline {
            label: label(asked.label),
            layout: asked.layout.map(|layout| handle(layout.as_custom())),
            stage: stage(asked.module, asked.entry_point, &asked.compilation_options),
        }))
    }
    unsafe fn create_pipeline_cache(
        &self,
        _: &wgpu::PipelineCacheDescriptor<'_>,
    ) -> DispatchPipelineCache {
        outside("pipeline cache (the host keeps its own, and uses it for every pipeline)")
    }
    fn create_buffer(&self, asked: &wgpu::BufferDescriptor<'_>) -> DispatchBuffer {
        DispatchBuffer::custom(Buffer {
            kept: self
                .host
                .make(&Make::Buffer(asked.map_label(|text| label(*text)))),
            size: asked.size,
            usage: asked.usage,
            writing: AtomicBool::new(asked.mapped_at_creation),
        })
    }
    fn create_texture(&self, asked: &wgpu::TextureDescriptor<'_>) -> DispatchTexture {
        let kept = match LENT.take() {
            Some(handle) => Kept {
                host: self.host,
                handle,
                lent: true,
            },
            None => {
                self.host
                    .make(&Make::Texture(asked.map_label_and_view_formats(
                        |text| label(*text),
                        |formats| formats.to_vec(),
                    )))
            }
        };
        DispatchTexture::custom(Texture {
            kept,
            asked: asked.map_label_and_view_formats(|_| (), |_| ()),
        })
    }
    fn create_external_texture(
        &self,
        _: &wgpu::ExternalTextureDescriptor<'_>,
        _: &[&wgpu::TextureView],
    ) -> DispatchExternalTexture {
        outside("external textures")
    }
    fn create_blas(
        &self,
        asked: &wgpu::CreateBlasDescriptor<'_>,
        sizes: wgpu::BlasGeometrySizeDescriptors,
    ) -> (Option<u64>, DispatchBlas) {
        let made = self.host.make(&Make::Blas {
            blas: asked.map_label(|text| label(*text)),
            sizes,
        });
        // (its address on the card, which only a scene built by hand names, stays the host's)
        (None, DispatchBlas::custom(made))
    }
    fn create_tlas(&self, asked: &wgpu::CreateTlasDescriptor<'_>) -> DispatchTlas {
        DispatchTlas::custom(
            self.host
                .make(&Make::Tlas(asked.map_label(|text| label(*text)))),
        )
    }
    fn create_sampler(&self, asked: &wgpu::SamplerDescriptor<'_>) -> DispatchSampler {
        DispatchSampler::custom(
            self.host
                .make(&Make::Sampler(asked.map_label(|text| label(*text)))),
        )
    }
    fn create_query_set(&self, asked: &wgpu::QuerySetDescriptor<'_>) -> DispatchQuerySet {
        DispatchQuerySet::custom(QuerySet {
            kept: self
                .host
                .make(&Make::QuerySet(asked.map_label(|text| label(*text)))),
            ty: asked.ty,
            count: asked.count,
        })
    }
    fn create_command_encoder(
        &self,
        asked: &wgpu::CommandEncoderDescriptor<'_>,
    ) -> DispatchCommandEncoder {
        DispatchCommandEncoder::custom(Encoder(self.host.make(&Make::Encoder(label(asked.label)))))
    }
    fn create_render_bundle_encoder(
        &self,
        _: &wgpu::RenderBundleEncoderDescriptor<'_>,
    ) -> DispatchRenderBundleEncoder {
        outside("render bundles")
    }
    fn set_device_lost_callback(&self, _: BoxDeviceLostCallback) {
        outside("lost device's callback")
    }
    fn on_uncaptured_error(&self, _: Arc<dyn wgpu::UncapturedErrorHandler>) {
        outside("error handler (a refused call fails the frame)")
    }
    fn push_error_scope(&self, _: wgpu::ErrorFilter) -> u32 {
        outside("error scopes (a refused call fails the frame)")
    }
    fn pop_error_scope(&self, _: u32) -> Pin<Box<dyn PopErrorScopeFuture>> {
        outside("error scopes (a refused call fails the frame)")
    }
    unsafe fn start_graphics_debugger_capture(&self) {}
    unsafe fn stop_graphics_debugger_capture(&self) {}
    fn poll(&self, how: wgt::PollType<u64>) -> Result<wgpu::PollStatus, wgpu::PollError> {
        // (a wait for one submission waits for them all)
        let (wait, milliseconds) = match how {
            wgt::PollType::Poll => (false, 0),
            wgt::PollType::Wait { timeout, .. } => (
                true,
                timeout.map_or(u64::MAX, |timeout| timeout.as_millis() as u64),
            ),
        };
        match call!(self.host, poll, wait, milliseconds) {
            0 => Ok(wgpu::PollStatus::QueueEmpty),
            1 => Ok(wgpu::PollStatus::WaitSucceeded),
            2 => Ok(wgpu::PollStatus::Poll),
            _ => Err(wgpu::PollError::Timeout),
        }
    }
    fn get_internal_counters(&self) -> wgpu::InternalCounters {
        Default::default()
    }
    fn generate_allocator_report(&self) -> Option<wgpu::AllocatorReport> {
        None
    }
    fn destroy(&self) {}
}

impl QueueInterface for OverQueue {
    fn write_buffer(&self, into: &DispatchBuffer, offset: u64, data: &[u8]) {
        let into = buffer(into.as_custom());
        call!(
            self.host,
            write_buffer,
            into,
            offset,
            data.as_ptr(),
            data.len()
        );
    }
    fn create_staging_buffer(&self, _: wgpu::BufferSize) -> Option<DispatchQueueWriteBuffer> {
        outside("write_buffer_with")
    }
    fn validate_write_buffer(&self, _: &DispatchBuffer, _: u64, _: wgpu::BufferSize) -> Option<()> {
        outside("write_buffer_with")
    }
    fn write_staging_buffer(&self, _: &DispatchBuffer, _: u64, _: DispatchQueueWriteBuffer) {
        outside("write_buffer_with")
    }
    fn write_texture(
        &self,
        into: wgpu::TexelCopyTextureInfo<'_>,
        data: &[u8],
        layout: wgpu::TexelCopyBufferLayout,
        size: wgpu::Extent3d,
    ) {
        let asked = WriteTexture {
            to: copied_texture(&into),
            layout,
            size,
        };
        self.host.said(&asked, |at, count| {
            call!(
                self.host,
                write_texture,
                at,
                count,
                data.as_ptr(),
                data.len()
            );
        });
    }
    fn submit(&self, commands: &mut dyn Iterator<Item = DispatchCommandBuffer>) -> Option<u64> {
        let handles: Vec<Handle> = commands
            .filter_map(|commands| {
                let commands = commands.as_custom::<Commands>()?;
                let kept = commands
                    .0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()?;
                // (spent by the submission, so not freed here)
                let handle = kept.handle;
                std::mem::forget(kept);
                Some(handle)
            })
            .collect();
        call!(self.host, submit, handles.as_ptr(), handles.len());
        // (a wait for one submission waits for them all: see `poll`)
        Some(0)
    }
    fn get_timestamp_period(&self) -> f32 {
        self.period
    }
    fn on_submitted_work_done(&self, _: BoxSubmittedWorkDoneCallback) {
        outside("submission's callback")
    }
    fn compact_blas(&self, _: &DispatchBlas) -> (Option<u64>, DispatchBlas) {
        outside("compaction of what rays are asked of")
    }
    fn present(&self, _: &DispatchSurfaceOutputDetail) {
        outside("surfaces")
    }
}

fn copied_texture(place: &wgpu::TexelCopyTextureInfo<'_>) -> wgt::TexelCopyTextureInfo<Handle> {
    wgt::TexelCopyTextureInfo {
        texture: texture(place.texture.as_custom()),
        mip_level: place.mip_level,
        origin: place.origin,
        aspect: place.aspect,
    }
}

fn copied_buffer(place: &wgpu::TexelCopyBufferInfo<'_>) -> wgt::TexelCopyBufferInfo<Handle> {
    wgt::TexelCopyBufferInfo {
        buffer: buffer(place.buffer.as_custom()),
        layout: place.layout,
    }
}

fn geometries(asked: &wgpu::BlasGeometries<'_>) -> Geometries {
    match asked {
        wgpu::BlasGeometries::TriangleGeometries(triangles) => Geometries::Triangles(
            triangles
                .iter()
                .map(|triangles| Triangles {
                    size: triangles.size.clone(),
                    vertices: buffer(triangles.vertex_buffer.as_custom()),
                    first_vertex: triangles.first_vertex,
                    stride: triangles.vertex_stride,
                    indices: triangles
                        .index_buffer
                        .map(|indices| buffer(indices.as_custom())),
                    first_index: triangles.first_index,
                    transform: triangles
                        .transform_buffer
                        .map(|transform| buffer(transform.as_custom())),
                    transform_offset: triangles.transform_buffer_offset,
                })
                .collect(),
        ),
        wgpu::BlasGeometries::AabbGeometries(boxes) => Geometries::Boxes(
            boxes
                .iter()
                .map(|boxes| Boxes {
                    size: boxes.size.clone(),
                    stride: boxes.stride,
                    boxes: buffer(boxes.aabb_buffer.as_custom()),
                    offset: boxes.primitive_offset,
                })
                .collect(),
        ),
    }
}

/// `tlas` with the places that were ever written, which is as far as wgpu itself builds.
fn placed(tlas: &wgpu::Tlas) -> Placed {
    let written = tlas.lowest_unmodified() as usize;
    Placed {
        tlas: handle(tlas.as_custom()),
        instances: tlas.get()[..written]
            .iter()
            .map(|instance| {
                instance.as_ref().map(|instance| Instance {
                    blas: handle(instance.blas_as_custom()),
                    transform: instance.transform,
                    custom_data: instance.custom_data,
                    mask: instance.mask,
                    intersection_index: instance.intersection_index,
                    flags: instance.flags,
                })
            })
            .collect(),
    }
}

#[derive(Debug)]
struct Encoder(Kept);

impl Encoder {
    fn command(&self, asked: &Command) {
        let Kept { host, handle, .. } = self.0;
        host.said(asked, |at, count| call!(host, command, handle, at, count));
    }
}

impl CommandEncoderInterface for Encoder {
    fn copy_buffer_to_buffer(
        &self,
        from: &DispatchBuffer,
        from_offset: u64,
        to: &DispatchBuffer,
        to_offset: u64,
        size: Option<u64>,
    ) {
        self.command(&Command::CopyBuffer {
            from: (buffer(from.as_custom()), from_offset),
            to: (buffer(to.as_custom()), to_offset),
            size,
        });
    }
    fn copy_buffer_to_texture(
        &self,
        from: wgpu::TexelCopyBufferInfo<'_>,
        to: wgpu::TexelCopyTextureInfo<'_>,
        size: wgpu::Extent3d,
    ) {
        self.command(&Command::CopyBufferToTexture {
            from: copied_buffer(&from),
            to: copied_texture(&to),
            size,
        });
    }
    fn copy_texture_to_buffer(
        &self,
        from: wgpu::TexelCopyTextureInfo<'_>,
        to: wgpu::TexelCopyBufferInfo<'_>,
        size: wgpu::Extent3d,
    ) {
        self.command(&Command::CopyTextureToBuffer {
            from: copied_texture(&from),
            to: copied_buffer(&to),
            size,
        });
    }
    fn copy_texture_to_texture(
        &self,
        from: wgpu::TexelCopyTextureInfo<'_>,
        to: wgpu::TexelCopyTextureInfo<'_>,
        size: wgpu::Extent3d,
    ) {
        self.command(&Command::CopyTexture {
            from: copied_texture(&from),
            to: copied_texture(&to),
            size,
        });
    }
    fn begin_compute_pass(&self, asked: &wgpu::ComputePassDescriptor<'_>) -> DispatchComputePass {
        let Kept {
            host,
            handle: encoder,
            ..
        } = self.0;
        let asked = ComputePass {
            label: label(asked.label),
            timestamps: asked.timestamp_writes.as_ref().map(|writes| {
                (
                    queries(writes.query_set.as_custom()),
                    writes.beginning_of_pass_write_index,
                    writes.end_of_pass_write_index,
                )
            }),
        };
        let handle = host.said(&asked, |at, count| {
            call!(host, begin_compute, encoder, at, count)
        });
        DispatchComputePass::custom(Pass { host, handle })
    }
    fn begin_ray_tracing_pass(
        &self,
        _: &wgpu::RayTracingPassDescriptor<'_>,
    ) -> DispatchRayTracingPass {
        outside("ray tracing")
    }
    fn begin_render_pass(&self, asked: &wgpu::RenderPassDescriptor<'_>) -> DispatchRenderPass {
        let Kept {
            host,
            handle: encoder,
            ..
        } = self.0;
        if asked.occlusion_query_set.is_some() {
            outside("occlusion queries");
        }
        let asked = DrawPass {
            label: label(asked.label),
            colours: asked
                .color_attachments
                .iter()
                .map(|target| {
                    target.as_ref().map(|target| ColourTarget {
                        view: handle(target.view.as_custom()),
                        depth_slice: target.depth_slice,
                        resolve_into: target.resolve_target.map(|view| handle(view.as_custom())),
                        operations: target.ops,
                    })
                })
                .collect(),
            depth: asked
                .depth_stencil_attachment
                .as_ref()
                .map(|target| DepthTarget {
                    view: handle(target.view.as_custom()),
                    depth: target.depth_ops,
                    stencil: target.stencil_ops,
                }),
            timestamps: asked.timestamp_writes.as_ref().map(|writes| {
                (
                    queries(writes.query_set.as_custom()),
                    writes.beginning_of_pass_write_index,
                    writes.end_of_pass_write_index,
                )
            }),
            multiview_mask: asked.multiview_mask,
        };
        let handle = host.said(&asked, |at, count| {
            call!(host, begin_draw, encoder, at, count)
        });
        DispatchRenderPass::custom(Pass { host, handle })
    }
    fn finish(&mut self) -> DispatchCommandBuffer {
        let host = self.0.host;
        // (the encoder is spent, so not freed here)
        let encoder = std::mem::take(&mut self.0.handle);
        DispatchCommandBuffer::custom(Commands(Mutex::new(Some(Kept {
            host,
            handle: call!(host, finish, encoder),
            lent: false,
        }))))
    }
    fn clear_texture(&self, cleared: &DispatchTexture, range: &wgpu::ImageSubresourceRange) {
        self.command(&Command::ClearTexture {
            texture: texture(cleared.as_custom()),
            range: *range,
        });
    }
    fn clear_buffer(&self, cleared: &DispatchBuffer, offset: u64, size: Option<u64>) {
        self.command(&Command::ClearBuffer {
            buffer: buffer(cleared.as_custom()),
            offset,
            size,
        });
    }
    fn insert_debug_marker(&self, _: &str) {}
    fn push_debug_group(&self, label: &str) {
        self.command(&Command::PushGroup(label.to_string()));
    }
    fn pop_debug_group(&self) {
        self.command(&Command::PopGroup);
    }
    fn write_timestamp(&self, set: &DispatchQuerySet, index: u32) {
        self.command(&Command::Timestamp {
            queries: queries(set.as_custom()),
            index,
        });
    }
    fn resolve_query_set(
        &self,
        set: &DispatchQuerySet,
        first: u32,
        count: u32,
        to: &DispatchBuffer,
        offset: u64,
    ) {
        self.command(&Command::ResolveQueries {
            queries: queries(set.as_custom()),
            first,
            count,
            to: (buffer(to.as_custom()), offset),
        });
    }
    fn mark_acceleration_structures_built<'a>(
        &self,
        _: &mut dyn Iterator<Item = &'a wgpu::Blas>,
        _: &mut dyn Iterator<Item = &'a wgpu::Tlas>,
    ) {
        outside("ray tracing")
    }
    fn build_acceleration_structures<'a>(
        &self,
        blases: &mut dyn Iterator<Item = &'a wgpu::BlasBuildEntry<'a>>,
        tlases: &mut dyn Iterator<Item = &'a wgpu::Tlas>,
    ) {
        self.command(&Command::BuildStructures {
            blases: blases
                .map(|entry| (handle(entry.blas.as_custom()), geometries(&entry.geometry)))
                .collect(),
            tlases: tlases.map(placed).collect(),
        });
    }
    fn transition_resources<'a>(
        &mut self,
        _: &mut dyn Iterator<Item = wgt::BufferTransition<&'a DispatchBuffer>>,
        _: &mut dyn Iterator<Item = wgt::TextureTransition<&'a DispatchTexture>>,
    ) {
        outside("transitions (the host works them out)")
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        // (0: the host refused to begin it, and has said why)
        if self.handle != 0 {
            call!(self.host, end_pass, self.handle);
        }
    }
}

impl Pass {
    fn group(&self, index: u32, group: Option<&DispatchBindGroup>, offsets: &[u32]) {
        let group = group.map_or(0, |group| handle(group.as_custom()));
        call!(
            self.host,
            set_group,
            self.handle,
            index,
            group,
            offsets.as_ptr(),
            offsets.len()
        );
    }
    fn timestamp(&self, set: &DispatchQuerySet, index: u32) {
        call!(
            self.host,
            pass_timestamp,
            self.handle,
            queries(set.as_custom()),
            index
        );
    }
}

impl ComputePassInterface for Pass {
    fn set_pipeline(&mut self, pipeline: &DispatchComputePipeline) {
        call!(
            self.host,
            set_pipeline,
            self.handle,
            handle(pipeline.as_custom())
        );
    }
    fn set_bind_group(&mut self, index: u32, group: Option<&DispatchBindGroup>, offsets: &[u32]) {
        self.group(index, group, offsets);
    }
    fn set_immediates(&mut self, _: u32, _: &[u8]) {
        outside("immediates")
    }
    fn insert_debug_marker(&mut self, _: &str) {}
    fn push_debug_group(&mut self, _: &str) {}
    fn pop_debug_group(&mut self) {}
    fn write_timestamp(&mut self, queries: &DispatchQuerySet, index: u32) {
        self.timestamp(queries, index);
    }
    fn begin_pipeline_statistics_query(&mut self, _: &DispatchQuerySet, _: u32) {
        outside("pipeline statistics")
    }
    fn end_pipeline_statistics_query(&mut self) {
        outside("pipeline statistics")
    }
    fn dispatch_workgroups(&mut self, x: u32, y: u32, z: u32) {
        call!(self.host, dispatch, self.handle, x, y, z);
    }
    fn dispatch_workgroups_indirect(&mut self, _: &DispatchBuffer, _: u64) {
        outside("indirect calls")
    }
    fn transition_resources<'a>(
        &mut self,
        _: &mut dyn Iterator<Item = wgt::BufferTransition<&'a DispatchBuffer>>,
        _: &mut dyn Iterator<Item = wgt::TextureTransition<&'a DispatchTextureView>>,
    ) {
        outside("transitions (the host works them out)")
    }
}

impl RenderPassInterface for Pass {
    fn set_pipeline(&mut self, pipeline: &DispatchRenderPipeline) {
        call!(
            self.host,
            set_pipeline,
            self.handle,
            handle(pipeline.as_custom())
        );
    }
    fn set_bind_group(&mut self, index: u32, group: Option<&DispatchBindGroup>, offsets: &[u32]) {
        self.group(index, group, offsets);
    }
    fn set_index_buffer(
        &mut self,
        indices: &DispatchBuffer,
        format: wgpu::IndexFormat,
        offset: u64,
        size: Option<wgpu::BufferAddress>,
    ) {
        let wide = matches!(format, wgpu::IndexFormat::Uint32);
        let size = size.unwrap_or(THE_REST);
        let indices = buffer(indices.as_custom());
        call!(
            self.host,
            set_indices,
            self.handle,
            indices,
            wide,
            offset,
            size
        );
    }
    fn set_vertex_buffer(
        &mut self,
        slot: u32,
        vertices: Option<&DispatchBuffer>,
        offset: u64,
        size: Option<wgpu::BufferAddress>,
    ) {
        let size = size.unwrap_or(THE_REST);
        let vertices = vertices.map_or(0, |vertices| buffer(vertices.as_custom()));
        call!(
            self.host,
            set_vertices,
            self.handle,
            slot,
            vertices,
            offset,
            size
        );
    }
    fn set_immediates(&mut self, _: u32, _: &[u8]) {
        outside("immediates")
    }
    fn set_blend_constant(&mut self, colour: wgpu::Color) {
        let colour = [colour.r, colour.g, colour.b, colour.a];
        call!(self.host, set_blend_constant, self.handle, colour.as_ptr());
    }
    fn set_scissor_rect(&mut self, x: u32, y: u32, width: u32, height: u32) {
        call!(self.host, set_scissor, self.handle, x, y, width, height);
    }
    fn set_viewport(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        nearest: f32,
        farthest: f32,
    ) {
        let numbers = [x, y, width, height, nearest, farthest];
        call!(self.host, set_viewport, self.handle, numbers.as_ptr());
    }
    fn set_stencil_reference(&mut self, _: u32) {
        outside("stencil references")
    }
    fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
        call!(
            self.host,
            draw,
            self.handle,
            vertices.start,
            vertices.end,
            instances.start,
            instances.end
        );
    }
    fn draw_indexed(&mut self, indices: Range<u32>, base: i32, instances: Range<u32>) {
        call!(
            self.host,
            draw_indexed,
            self.handle,
            indices.start,
            indices.end,
            base,
            instances.start,
            instances.end
        );
    }
    fn draw_mesh_tasks(&mut self, _: u32, _: u32, _: u32) {
        outside("mesh shaders")
    }
    fn draw_indirect(&mut self, _: &DispatchBuffer, _: u64) {
        outside("indirect calls")
    }
    fn draw_indexed_indirect(&mut self, _: &DispatchBuffer, _: u64) {
        outside("indirect calls")
    }
    fn draw_mesh_tasks_indirect(&mut self, _: &DispatchBuffer, _: u64) {
        outside("mesh shaders")
    }
    fn multi_draw_indirect(&mut self, _: &DispatchBuffer, _: u64, _: u32) {
        outside("indirect calls")
    }
    fn multi_draw_indexed_indirect(&mut self, _: &DispatchBuffer, _: u64, _: u32) {
        outside("indirect calls")
    }
    fn multi_draw_indirect_count(
        &mut self,
        _: &DispatchBuffer,
        _: u64,
        _: &DispatchBuffer,
        _: u64,
        _: u32,
    ) {
        outside("indirect calls")
    }
    fn multi_draw_mesh_tasks_indirect(&mut self, _: &DispatchBuffer, _: u64, _: u32) {
        outside("mesh shaders")
    }
    fn multi_draw_indexed_indirect_count(
        &mut self,
        _: &DispatchBuffer,
        _: u64,
        _: &DispatchBuffer,
        _: u64,
        _: u32,
    ) {
        outside("indirect calls")
    }
    fn multi_draw_mesh_tasks_indirect_count(
        &mut self,
        _: &DispatchBuffer,
        _: u64,
        _: &DispatchBuffer,
        _: u64,
        _: u32,
    ) {
        outside("mesh shaders")
    }
    fn insert_debug_marker(&mut self, _: &str) {}
    fn push_debug_group(&mut self, _: &str) {}
    fn pop_debug_group(&mut self) {}
    fn write_timestamp(&mut self, queries: &DispatchQuerySet, index: u32) {
        self.timestamp(queries, index);
    }
    fn begin_occlusion_query(&mut self, _: u32) {
        outside("occlusion queries")
    }
    fn end_occlusion_query(&mut self) {
        outside("occlusion queries")
    }
    fn begin_pipeline_statistics_query(&mut self, _: &DispatchQuerySet, _: u32) {
        outside("pipeline statistics")
    }
    fn end_pipeline_statistics_query(&mut self) {
        outside("pipeline statistics")
    }
    fn execute_bundles(&mut self, _: &mut dyn Iterator<Item = &DispatchRenderBundle>) {
        outside("render bundles")
    }
}
