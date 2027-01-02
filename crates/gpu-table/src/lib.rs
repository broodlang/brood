//! A package's native library drawing on brood's GPU device (ADR-987).
//!
//! The library is built apart from brood, so no Rust type may cross: what crosses is [`Table`], a
//! versioned struct of plain C functions over integer handles. The calls a frame makes by the
//! thousand (set a pipeline, bind a group, draw) are functions of their own; what is made or
//! asked for more rarely crosses as bytes, [`Make`], [`Command`] and the two passes' descriptions,
//! which are wgpu's own serialisable types round handles.
//!
//! Over it the `guest` feature gives a library ordinary `wgpu` types (wgpu's `custom` backend), so
//! code written against `wgpu` runs unchanged; the `host` feature answers it from a real device.
//! Both sides live here so that they cannot disagree: the one number to keep is [`VERSION`].
//!
//! A wrong handle, bytes that do not read, or a call wgpu refuses fails the kernel's frame with the
//! reason; none of them ends the process. A library that writes outside its own memory can, as any
//! native code can, which is ADR-807's marks' and quarantine's to name.

use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use wgpu::wgt;

pub mod data;
#[cfg(feature = "guest")]
pub mod guest;
#[cfg(feature = "host")]
pub mod host;

/// What a library and brood must agree on: raised with any change to [`Table`], a message, or the
/// wgpu version whose types the messages are. A message added at the end of its enum, and sent only
/// where the device has the feature it is for, changes nothing a built library knows, and raises
/// nothing: the structures rays are asked of came so.
pub const VERSION: u32 = 3;

/// A vertex or index range's size that stands for all that is left of the buffer. (0 is a range
/// with nothing in it, which wgpu takes since 31.)
pub const THE_REST: u64 = u64::MAX;

/// One thing the host keeps for the library: never 0, and never used again once freed.
pub type Handle = u64;

/// A label as it crosses.
pub type Label = Option<String>;

/// Memory of the host's: good until `handle` is freed. `at` is null when there is none.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub at: *mut u8,
    pub count: usize,
    pub handle: Handle,
}

/// The host's functions. Each takes `context` first; a `u64` named for a thing is its handle.
#[repr(C)]
pub struct Table {
    pub version: u32,
    pub context: *mut c_void,
    /// A [`Make`] in bytes: the handle of what was made, 0 where it was refused.
    pub make: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> Handle,
    /// An [`Ask`] in bytes: its answer in bytes.
    pub ask: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> Span,
    pub free: unsafe extern "C" fn(*mut c_void, Handle),
    /// The kernel's frame fails with this reason (UTF-8).
    pub fail: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    /// The texture the frame shows.
    pub show: unsafe extern "C" fn(*mut c_void, Handle),
    /// A [`data::Answer`]'s message, for the program that asked for the frame.
    pub answer: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    /// The bytes at a place among those lent with this frame's `data`, good for the frame (see
    /// [`data`]); no `at` where there are none.
    pub bytes: unsafe extern "C" fn(*mut c_void, u32) -> Span,
    /// Their BLAKE3 digest, into 32 bytes; whether there are any.
    pub digest: unsafe extern "C" fn(*mut c_void, u32, *mut u8) -> bool,

    pub write_buffer: unsafe extern "C" fn(*mut c_void, Handle, u64, *const u8, usize),
    /// A [`WriteTexture`] in bytes, then the texels.
    pub write_texture: unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize),
    /// Map `start..end` of a buffer, for writing or reading; the callback is called once, with
    /// the pointer given beside it and whether the buffer is mapped.
    pub map: unsafe extern "C" fn(*mut c_void, Handle, u64, u64, bool, Mapped, *mut c_void),
    pub mapped: unsafe extern "C" fn(*mut c_void, Handle, u64, u64, bool) -> Span,
    pub unmap: unsafe extern "C" fn(*mut c_void, Handle),
    /// Poll the device, waiting for all its work when told to, for at most the milliseconds given
    /// (`u64::MAX`: for ever): 0 nothing left, 1 the wait is done, 2 polled, 3 it failed.
    pub poll: unsafe extern "C" fn(*mut c_void, bool, u64) -> u32,

    /// A [`Command`] in bytes, into an encoder.
    pub command: unsafe extern "C" fn(*mut c_void, Handle, *const u8, usize),
    /// An encoder's work as a command buffer; the encoder is spent.
    pub finish: unsafe extern "C" fn(*mut c_void, Handle) -> Handle,
    /// Submit command buffers, which are spent.
    pub submit: unsafe extern "C" fn(*mut c_void, *const Handle, usize),

    /// A [`DrawPass`] in bytes, begun in an encoder: the pass's handle, for the calls below.
    pub begin_draw: unsafe extern "C" fn(*mut c_void, Handle, *const u8, usize) -> Handle,
    /// A [`ComputePass`] in bytes, begun in an encoder.
    pub begin_compute: unsafe extern "C" fn(*mut c_void, Handle, *const u8, usize) -> Handle,
    pub end_pass: unsafe extern "C" fn(*mut c_void, Handle),
    pub set_pipeline: unsafe extern "C" fn(*mut c_void, Handle, Handle),
    /// A bind group (0: none) and its dynamic offsets.
    pub set_group: unsafe extern "C" fn(*mut c_void, Handle, u32, Handle, *const u32, usize),
    /// A vertex buffer (0: none) from `offset`, `size` bytes of it ([`THE_REST`]: all).
    pub set_vertices: unsafe extern "C" fn(*mut c_void, Handle, u32, Handle, u64, u64),
    /// An index buffer, of 32-bit indices or 16-bit ones, its range as for `set_vertices`.
    pub set_indices: unsafe extern "C" fn(*mut c_void, Handle, Handle, bool, u64, u64),
    pub set_viewport: unsafe extern "C" fn(*mut c_void, Handle, *const f32),
    pub set_scissor: unsafe extern "C" fn(*mut c_void, Handle, u32, u32, u32, u32),
    pub set_blend_constant: unsafe extern "C" fn(*mut c_void, Handle, *const f64),
    pub draw: unsafe extern "C" fn(*mut c_void, Handle, u32, u32, u32, u32),
    pub draw_indexed: unsafe extern "C" fn(*mut c_void, Handle, u32, u32, i32, u32, u32),
    pub dispatch: unsafe extern "C" fn(*mut c_void, Handle, u32, u32, u32),
    pub pass_timestamp: unsafe extern "C" fn(*mut c_void, Handle, Handle, u32),
}

/// A map's answer: the pointer given to `map`, and whether the buffer is mapped.
pub type Mapped = unsafe extern "C" fn(*mut c_void, bool);

/// The entry point a library exports for each kernel: `int32_t name(const table *, void **kept,
/// const uint8_t *data, size_t count, const uint64_t *lent, size_t lent_count)`, 0 when all is
/// well. `kept` is null at its first frame, and the kernel's to fill; called with a null `data` and
/// no table it frees what it kept.
pub type Entry = unsafe extern "C" fn(
    *const Table,
    *mut *mut c_void,
    *const u8,
    usize,
    *const Handle,
    usize,
) -> i32;

/// Something to make on the device.
#[derive(Debug, Serialize, Deserialize)]
pub enum Make {
    /// WGSL, always with wgpu's own checks of its bounds and loops.
    Shader {
        label: Label,
        source: String,
    },
    Buffer(wgt::BufferDescriptor<Label>),
    Texture(wgt::TextureDescriptor<Label, Vec<wgt::TextureFormat>>),
    View {
        texture: Handle,
        view: wgt::TextureViewDescriptor<Label>,
    },
    Sampler(wgt::SamplerDescriptor<Label>),
    QuerySet(wgt::QuerySetDescriptor<Label>),
    GroupLayout {
        label: Label,
        entries: Vec<wgt::BindGroupLayoutEntry>,
    },
    /// The layout wgpu worked out for a pipeline made with none.
    GroupLayoutOf {
        pipeline: Handle,
        index: u32,
    },
    PipelineLayout {
        label: Label,
        groups: Vec<Option<Handle>>,
        immediates: u32,
    },
    Group {
        label: Label,
        layout: Handle,
        entries: Vec<(u32, Bound)>,
    },
    DrawPipeline(Box<DrawPipeline>),
    ComputePipeline {
        label: Label,
        layout: Option<Handle>,
        stage: Stage,
    },
    Encoder(Label),
    /// Triangles or boxes for rays to be asked of ([`wgt::Features::EXPERIMENTAL_RAY_QUERY`]).
    Blas {
        blas: wgt::CreateBlasDescriptor<Label>,
        sizes: wgt::BlasGeometrySizeDescriptors,
    },
    /// Where such stand in a scene.
    Tlas(wgt::CreateTlasDescriptor<Label>),
}

/// What a bind group binds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Bound {
    Buffer {
        buffer: Handle,
        offset: u64,
        size: Option<wgt::BufferSize>,
    },
    Sampler(Handle),
    View(Handle),
    Tlas(Handle),
}

/// A shader's entry point and its settings.
#[derive(Debug, Serialize, Deserialize)]
pub struct Stage {
    pub module: Handle,
    pub entry: Option<String>,
    pub constants: Vec<(String, f64)>,
    pub zeroed_workgroup_memory: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DrawPipeline {
    pub label: Label,
    pub layout: Option<Handle>,
    pub vertex: Stage,
    pub buffers: Vec<Option<Vertices>>,
    pub primitive: wgt::PrimitiveState,
    pub depth_stencil: Option<wgt::DepthStencilState>,
    pub multisample: wgt::MultisampleState,
    pub fragment: Option<(Stage, Vec<Option<wgt::ColorTargetState>>)>,
    pub multiview_mask: Option<std::num::NonZeroU32>,
}

/// One vertex buffer's layout.
#[derive(Debug, Serialize, Deserialize)]
pub struct Vertices {
    pub stride: u64,
    pub step: wgt::VertexStepMode,
    pub attributes: Vec<wgt::VertexAttribute>,
}

/// Something to ask of the device.
#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    /// Answered with a [`Device`].
    Device,
    /// Answered with the texture's description.
    Texture(Handle),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub features: wgt::Features,
    pub limits: wgt::Limits,
    pub info: wgt::AdapterInfo,
    /// Nanoseconds a timestamp's tick.
    pub timestamp_period: f32,
}

/// A command of an encoder's own, outside its passes.
#[derive(Debug, Serialize, Deserialize)]
pub enum Command {
    CopyBuffer {
        from: (Handle, u64),
        to: (Handle, u64),
        size: Option<u64>,
    },
    CopyBufferToTexture {
        from: wgt::TexelCopyBufferInfo<Handle>,
        to: wgt::TexelCopyTextureInfo<Handle>,
        size: wgt::Extent3d,
    },
    CopyTextureToBuffer {
        from: wgt::TexelCopyTextureInfo<Handle>,
        to: wgt::TexelCopyBufferInfo<Handle>,
        size: wgt::Extent3d,
    },
    CopyTexture {
        from: wgt::TexelCopyTextureInfo<Handle>,
        to: wgt::TexelCopyTextureInfo<Handle>,
        size: wgt::Extent3d,
    },
    ClearBuffer {
        buffer: Handle,
        offset: u64,
        size: Option<u64>,
    },
    ClearTexture {
        texture: Handle,
        range: wgt::ImageSubresourceRange,
    },
    Timestamp {
        queries: Handle,
        index: u32,
    },
    ResolveQueries {
        queries: Handle,
        first: u32,
        count: u32,
        to: (Handle, u64),
    },
    PushGroup(String),
    PopGroup,
    /// Build what rays are asked of, the scenes after what stands in them.
    BuildStructures {
        blases: Vec<(Handle, Geometries)>,
        tlases: Vec<Placed>,
    },
}

/// What a [`Make::Blas`] is built of.
#[derive(Debug, Serialize, Deserialize)]
pub enum Geometries {
    Triangles(Vec<Triangles>),
    Boxes(Vec<Boxes>),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Triangles {
    pub size: wgt::BlasTriangleGeometrySizeDescriptor,
    pub vertices: Handle,
    pub first_vertex: u32,
    pub stride: u64,
    pub indices: Option<Handle>,
    pub first_index: Option<u32>,
    pub transform: Option<Handle>,
    pub transform_offset: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Boxes {
    pub size: wgt::BlasAABBGeometrySizeDescriptor,
    pub stride: u64,
    pub boxes: Handle,
    pub offset: u32,
}

/// A [`Make::Tlas`] and what stands in it, from its first place to the last one ever written.
#[derive(Debug, Serialize, Deserialize)]
pub struct Placed {
    pub tlas: Handle,
    pub instances: Vec<Option<Instance>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Instance {
    pub blas: Handle,
    pub transform: [f32; 12],
    pub custom_data: u32,
    pub mask: u8,
    pub intersection_index: u32,
    pub flags: wgt::AccelerationStructureInstanceFlags,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WriteTexture {
    pub to: wgt::TexelCopyTextureInfo<Handle>,
    pub layout: wgt::TexelCopyBufferLayout,
    pub size: wgt::Extent3d,
}

/// A query set, and the queries written as a pass begins and ends.
pub type PassTimestamps = Option<(Handle, Option<u32>, Option<u32>)>;

#[derive(Debug, Serialize, Deserialize)]
pub struct DrawPass {
    pub label: Label,
    pub colours: Vec<Option<ColourTarget>>,
    pub depth: Option<DepthTarget>,
    pub timestamps: PassTimestamps,
    pub multiview_mask: Option<std::num::NonZeroU32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ColourTarget {
    pub view: Handle,
    pub depth_slice: Option<u32>,
    pub resolve_into: Option<Handle>,
    pub operations: wgt::Operations<wgt::Color>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DepthTarget {
    pub view: Handle,
    pub depth: Option<wgt::Operations<f32>>,
    pub stencil: Option<wgt::Operations<u32>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ComputePass {
    pub label: Label,
    pub timestamps: PassTimestamps,
}

/// What a panic said.
#[cfg(any(feature = "guest", feature = "host"))]
pub(crate) fn panicked(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(said) = panic.downcast_ref::<String>() {
        said.clone()
    } else if let Some(said) = panic.downcast_ref::<&str>() {
        (*said).to_string()
    } else {
        "it panicked".to_string()
    }
}

/// `count` things at `at`, as the other side gave them.
///
/// # Safety
/// `at` is null, or good for `count` things for as long as the answer is used.
#[cfg(any(feature = "guest", feature = "host"))]
unsafe fn given<'a, T>(at: *const T, count: usize) -> &'a [T] {
    if at.is_null() || count == 0 {
        &[]
    } else {
        // SAFETY: the caller's promise.
        unsafe { std::slice::from_raw_parts(at, count) }
    }
}
