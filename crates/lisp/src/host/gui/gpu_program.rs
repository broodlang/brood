//! GPU programs (ADR-984): a package's own WGSL, and what a frame asks of it, as data.
//!
//! MECHANISM only: brood checks a program, says what each of its entry points reads and writes,
//! and checks a frame's work against that before the frame is sent, so a mistake is an error in
//! the caller, naming it, and never wgpu's panic on the GUI thread. What a program is FOR (a glow,
//! a simulation, a renderer) is the package's.
//!
//! A program belongs to the process, not to a window: it is text until a window's painter makes a
//! pipeline of it (`gpu/programs.rs`). A frame's work (`Work`) names the textures, buffers and
//! passes it wants whole each frame; the painter keeps what did not change. So a package frees
//! nothing, and a frame means the same whatever was drawn before it.

use std::collections::BTreeMap;
use std::sync::Arc;

/// The widest a work's texture may be, each way: what every adapter brood asks for holds.
pub const MOST_SIDE: u32 = 8192;
/// The most bytes in one uniform buffer, and in one storage buffer (wgpu's default limits).
const MOST_UNIFORM: usize = 64 * 1024;
const MOST_STORAGE: usize = 128 * 1024 * 1024;
/// The most workgroups a compute pass may ask for, each way (wgpu's default limit).
const MOST_GROUPS: u32 = 65_535;

/// What a texture's texels are.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    /// Four 8-bit channels, 0 to 1.
    Rgba8,
    /// Four half floats: light, which passes 1.
    Rgba16Float,
}

impl Format {
    pub const ALL: [(&'static str, Format); 2] =
        [("rgba8", Format::Rgba8), ("rgba16f", Format::Rgba16Float)];
}

/// Which stage an entry point runs in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Vertex => "vertex",
            Stage::Fragment => "fragment",
            Stage::Compute => "compute",
        }
    }
}

/// What an entry point reads or writes at one `@binding`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    /// `texture_2d<f32>`
    Texture,
    /// `texture_multisampled_2d<f32>`: a picture a scene drew, sample by sample
    Samples,
    /// `texture_depth_2d`
    Depth,
    /// `texture_storage_2d<…>`
    Storage { format: Format },
    /// `sampler`
    Sampler,
    /// `var<uniform>`, at least so many bytes
    Uniform { least: u32 },
    /// `var<storage>`, at least so many bytes
    Buffer { least: u32, written: bool },
}

impl Slot {
    fn wants(self) -> &'static str {
        match self {
            Slot::Texture | Slot::Storage { .. } => "a texture",
            Slot::Samples => "a scene's samples",
            Slot::Depth => "a scene's depth",
            Slot::Sampler => "a sampler, :smooth or :nearest",
            Slot::Uniform { .. } | Slot::Buffer { .. } => "a buffer",
        }
    }
}

/// One number's kind in a uniform.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Number {
    Float,
    Signed,
    Unsigned,
}

/// How a uniform's value lies in its bytes, as the shader declares it, so a package states the
/// value and brood packs it.
#[derive(Clone, PartialEq, Debug)]
pub enum Shape {
    Scalar(Number),
    /// so many numbers, four bytes each, one after another
    Vector(usize, Number),
    /// columns of floats, each column starting `stride` bytes after the one before
    Matrix {
        columns: usize,
        rows: usize,
        stride: usize,
    },
    Array {
        count: usize,
        stride: usize,
        of: Box<Shape>,
    },
    /// each member's name, where it starts, and its shape
    Struct(Vec<(String, usize, Shape)>),
}

/// One entry point: its stage, and each binding of group 0 it uses.
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub stage: Stage,
    pub slots: BTreeMap<u32, Slot>,
}

/// A checked program.
#[derive(Debug)]
pub struct Program {
    pub id: u32,
    pub source: String,
    pub entries: BTreeMap<String, Entry>,
    /// Each variable of group 0 by the name the text gives it: its `@binding`, and a uniform's
    /// shape (`None` for anything else, or a uniform of a type a map cannot state).
    pub names: BTreeMap<String, (u32, Option<Shape>)>,
}

/// A resource bound at a pass's `@binding`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bound {
    /// the work's texture at this index
    Texture(usize),
    /// a picture the work is given where it runs, by its name (`Given`)
    Given(&'static str),
    /// the work's buffer at this index
    Buffer(usize),
    /// a sampler, clamped at the edges: linear, or the nearest texel
    Smooth,
    Nearest,
}

/// One step of a work.
#[derive(Clone, PartialEq, Debug)]
pub enum Pass {
    Draw {
        vertex: String,
        fragment: String,
        to: usize,
        /// what the target is cleared to first; `None` draws over what it holds
        clear: Option<[f32; 4]>,
        vertices: u32,
        instances: u32,
        bind: BTreeMap<u32, Bound>,
    },
    Compute {
        entry: String,
        groups: [u32; 3],
        bind: BTreeMap<u32, Bound>,
    },
}

/// The pictures a work is given where it runs: each one's name, and the kind a program reads it
/// as. A `[:gpu …]` op's work is given none.
pub type Given = [(&'static str, Slot)];

/// What a scene's `:finish` is given of what the scene drew, at its picture's size, linear and
/// exposed. What a scene has none of (hair, scattering skin) is one texel that changes nothing.
pub const FINISH_GIVEN: &Given = &[
    // its light, each pixel's samples averaged, hair and skin's spread light in it; with
    // `:temporal`, resolved over the frames
    ("light", Slot::Texture),
    // its light as drawn, sample by sample, with neither in it
    ("samples", Slot::Samples),
    // its `:fibres`: how much of what is behind them passes, and their colour, premultiplied
    ("fibre-transmittance", Slot::Texture),
    ("fibre-light", Slot::Texture),
    // its skin's scattering light (`:subsurface`) spread over the picture, as it was drawn, and
    // the skin's colour
    ("spread-light", Slot::Texture),
    ("unspread-light", Slot::Texture),
    ("skin-colour", Slot::Texture),
];

/// The name `given` is, if a work is given one so called anywhere.
pub fn given_name(given: &str) -> Option<&'static str> {
    let (name, _) = FINISH_GIVEN.iter().find(|(name, _)| *name == given)?;
    Some(name)
}

/// A texture a work asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub format: Format,
    /// whether a frame finds in it what the frame before left (nothing, all 0, the first time)
    pub kept: bool,
}

/// A buffer a work asks for.
#[derive(Clone, PartialEq, Debug)]
pub enum Buffer {
    /// holding these bytes as each frame starts
    Stated(Arc<[u8]>),
    /// so many bytes, in which a frame finds what the frame before left (all 0 the first time)
    Kept(usize),
}

impl Buffer {
    pub fn size(&self) -> usize {
        match self {
            Buffer::Stated(bytes) => bytes.len(),
            Buffer::Kept(size) => *size,
        }
    }
}

/// What a frame asks of a program: its textures and buffers, the passes
/// in order, and the texture shown.
#[derive(Clone, Debug)]
pub struct Work {
    pub program: Arc<Program>,
    pub textures: Vec<Texture>,
    pub buffers: Vec<Buffer>,
    pub passes: Vec<Pass>,
    pub show: usize,
}

impl PartialEq for Work {
    fn eq(&self, other: &Work) -> bool {
        self.program.id == other.program.id
            && self.textures == other.textures
            && self.buffers == other.buffers
            && self.passes == other.passes
            && self.show == other.show
    }
}

impl Work {
    /// Why this is no scene's `:finish`: what `refusal` says, or a picture too coarse for light.
    pub fn finish_refusal(&self) -> Option<String> {
        self.refusal(FINISH_GIVEN).or_else(|| {
            (self.textures[self.show].format != Format::Rgba16Float).then(|| {
                "a :finish shows linear light, so its :show is an :rgba16f texture".to_string()
            })
        })
    }

    /// Why this work cannot be done, if it cannot: an entry point, texture or buffer it names
    /// that is not there, or a binding that is not what the program reads. `given` is the
    /// pictures it is given where it runs.
    pub fn refusal(&self, given: &Given) -> Option<String> {
        self.checked(given).err()
    }

    fn checked(&self, given: &Given) -> Result<(), String> {
        for (index, Texture { width, height, .. }) in self.textures.iter().enumerate() {
            let fits = |side: &u32| (1..=MOST_SIDE).contains(side);
            if !fits(width) || !fits(height) {
                return Err(format!(
                    "texture {index} is {width} × {height}; each side is 1 to {MOST_SIDE}"
                ));
            }
        }
        for (index, buffer) in self.buffers.iter().enumerate() {
            let size = buffer.size();
            if size == 0 || size % 4 != 0 || size > MOST_STORAGE {
                return Err(format!(
                    "buffer {index} is {size} bytes; a buffer is whole 4-byte words, 4 to {MOST_STORAGE} bytes"
                ));
            }
        }
        if self.show >= self.textures.len() {
            return Err(format!(
                ":show is texture {}, and there are {}",
                self.show,
                self.textures.len()
            ));
        }
        for (index, pass) in self.passes.iter().enumerate() {
            self.pass_checked(pass, given)
                .map_err(|why| format!("pass {index}: {why}"))?;
        }
        Ok(())
    }

    fn pass_checked(&self, pass: &Pass, given: &Given) -> Result<(), String> {
        match pass {
            Pass::Draw {
                vertex,
                fragment,
                to,
                bind,
                ..
            } => {
                if *to >= self.textures.len() {
                    return Err(format!(
                        ":to is texture {to}, and there are {}",
                        self.textures.len()
                    ));
                }
                let vertex = self.entry(vertex, Stage::Vertex)?;
                let fragment = self.entry(fragment, Stage::Fragment)?;
                self.bound(&slots_of(&[vertex, fragment]), bind, Some(*to), given)
            }
            Pass::Compute {
                entry,
                groups,
                bind,
            } => {
                if groups.iter().any(|count| *count > MOST_GROUPS) {
                    return Err(format!(
                        ":groups are {groups:?}; each is 0 to {MOST_GROUPS}"
                    ));
                }
                let entry = self.entry(entry, Stage::Compute)?;
                self.bound(&entry.slots, bind, None, given)
            }
        }
    }

    fn entry(&self, name: &str, stage: Stage) -> Result<&Entry, String> {
        match self.program.entries.get(name) {
            Some(entry) if entry.stage == stage => Ok(entry),
            Some(entry) => Err(format!(
                "{name} is a {} entry point, and a {} one is wanted",
                entry.stage.name(),
                stage.name()
            )),
            None => {
                let names: Vec<&str> = self
                    .program
                    .entries
                    .iter()
                    .filter(|(_, entry)| entry.stage == stage)
                    .map(|(name, _)| name.as_str())
                    .collect();
                Err(format!(
                    "the program has no {} entry point {name:?}; it has {names:?}",
                    stage.name()
                ))
            }
        }
    }

    /// Each binding the pass uses is bound to what it is, and no texture is read by the pass
    /// that writes it.
    fn bound(
        &self,
        slots: &BTreeMap<u32, Slot>,
        bind: &BTreeMap<u32, Bound>,
        target: Option<usize>,
        given: &Given,
    ) -> Result<(), String> {
        let mut read = Vec::new();
        let mut written: Vec<usize> = target.into_iter().collect();
        let (mut buffers_read, mut buffers_written) = (Vec::new(), Vec::new());
        for (binding, slot) in slots {
            let Some(bound) = bind.get(binding) else {
                return Err(format!(
                    "nothing is bound at {binding}, which takes {}",
                    slot.wants()
                ));
            };
            match (*slot, *bound) {
                (slot, Bound::Given(name)) => match given.iter().find(|(each, _)| *each == name) {
                    Some((_, kind)) if *kind == slot => {}
                    Some((_, kind)) => {
                        return Err(format!(
                            "{binding} takes {}, and :{name} is {}",
                            slot.wants(),
                            kind.wants()
                        ));
                    }
                    None => {
                        let names: Vec<String> =
                            given.iter().map(|(each, _)| format!(":{each}")).collect();
                        return Err(match names.is_empty() {
                            true => {
                                format!("{binding} is :{name}, and this work is given no picture")
                            }
                            false => format!(
                                "{binding} is :{name}, and this work is given {}",
                                names.join(" ")
                            ),
                        });
                    }
                },
                (Slot::Texture | Slot::Storage { .. }, Bound::Texture(index)) => {
                    let Some(Texture { format, .. }) = self.textures.get(index) else {
                        return Err(format!(
                            "{binding} is texture {index}, and there are {}",
                            self.textures.len()
                        ));
                    };
                    match slot {
                        Slot::Storage { format: wanted } if wanted != format => {
                            return Err(format!(
                                "{binding} is a storage texture of {wanted:?}, and texture {index} is {format:?}"
                            ));
                        }
                        Slot::Storage { .. } => written.push(index),
                        _ => read.push(index),
                    }
                }
                (Slot::Sampler, Bound::Smooth | Bound::Nearest) => {}
                (Slot::Uniform { least } | Slot::Buffer { least, .. }, Bound::Buffer(index)) => {
                    let Some(size) = self.buffers.get(index).map(Buffer::size) else {
                        return Err(format!(
                            "{binding} is buffer {index}, and there are {}",
                            self.buffers.len()
                        ));
                    };
                    if size < least as usize {
                        return Err(format!(
                            "{binding} reads at least {least} bytes, and buffer {index} holds {size}"
                        ));
                    }
                    if matches!(slot, Slot::Uniform { .. }) && size > MOST_UNIFORM {
                        return Err(format!(
                            "{binding} is a uniform, at most {MOST_UNIFORM} bytes, and buffer {index} holds {size}"
                        ));
                    }
                    if matches!(slot, Slot::Buffer { written: true, .. }) {
                        buffers_written.push(index);
                    } else {
                        buffers_read.push(index);
                    }
                }
                _ => return Err(format!("{binding} takes {}", slot.wants())),
            }
        }
        clash("texture", &read, &written)?;
        clash("buffer", &buffers_read, &buffers_written)
    }
}

/// A resource one pass both reads and writes, or writes through two bindings, refused.
fn clash(what: &str, read: &[usize], written: &[usize]) -> Result<(), String> {
    for (at, index) in written.iter().enumerate() {
        if read.contains(index) || written[..at].contains(index) {
            return Err(format!(
                "{what} {index} is written by this pass and bound to it once more"
            ));
        }
    }
    Ok(())
}

/// Every binding these entry points use between them.
pub fn slots_of(entries: &[&Entry]) -> BTreeMap<u32, Slot> {
    entries
        .iter()
        .flat_map(|entry| entry.slots.iter().map(|(binding, slot)| (*binding, *slot)))
        .collect()
}

#[cfg(not(feature = "gui-gpu"))]
pub fn program(_source: &str) -> Result<u32, String> {
    Err("this brood was built without the GPU painter (gui-gpu), which runs GPU programs".into())
}

#[cfg(not(feature = "gui-gpu"))]
pub fn find(_id: u32) -> Option<Arc<Program>> {
    None
}

#[cfg(feature = "gui-gpu")]
pub use checking::{find, program};

#[cfg(feature = "gui-gpu")]
mod checking {
    use super::*;
    use std::sync::{Mutex, PoisonError};
    use wgpu::naga;

    /// Every program of the process, by its id (one more than its place). The same text is the
    /// same program, so a module loaded again, or every window's, makes no second one.
    static PROGRAMS: Mutex<Vec<Arc<Program>>> = Mutex::new(Vec::new());

    /// `%gpu-program`: the id of the program `source` is, checked the first time it is seen.
    pub fn program(source: &str) -> Result<u32, String> {
        let known = |programs: &[Arc<Program>]| {
            programs
                .iter()
                .find(|program| program.source == source)
                .map(|program| program.id)
        };
        if let Some(id) = known(&PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner)) {
            return Ok(id);
        }
        let (entries, names) = read(source)?;
        let mut programs = PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner);
        // (another process may have made it meanwhile)
        if let Some(id) = known(&programs) {
            return Ok(id);
        }
        let id = programs.len() as u32 + 1;
        programs.push(Arc::new(Program {
            id,
            source: source.to_string(),
            entries,
            names,
        }));
        Ok(id)
    }

    /// The program `id` names.
    pub fn find(id: u32) -> Option<Arc<Program>> {
        let programs = PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner);
        programs.get((id as usize).checked_sub(1)?).cloned()
    }

    type Names = BTreeMap<String, (u32, Option<Shape>)>;

    /// The entry points of `source` with what each uses, and its variables by name; or what is
    /// wrong with it: the compiler's own message, with its line.
    fn read(source: &str) -> Result<(BTreeMap<String, Entry>, Names), String> {
        let module =
            naga::front::wgsl::parse_str(source).map_err(|error| error.emit_to_string(source))?;
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .map_err(|error| error.emit_to_string(source))?;
        if !module.overrides.is_empty() {
            return Err("a program takes no `override`: put the number in the text".to_string());
        }
        let mut entries = BTreeMap::new();
        for (index, point) in module.entry_points.iter().enumerate() {
            let stage = match point.stage {
                naga::ShaderStage::Vertex => Stage::Vertex,
                naga::ShaderStage::Fragment => Stage::Fragment,
                naga::ShaderStage::Compute => Stage::Compute,
                other => return Err(format!("{}: no {other:?} stage here", point.name)),
            };
            if stage == Stage::Vertex {
                let buffered = point
                    .function
                    .arguments
                    .iter()
                    .any(|argument| takes_location(&module, argument));
                if buffered {
                    return Err(format!(
                        "{}: a vertex entry point takes no @location; read a storage buffer by @builtin(vertex_index)",
                        point.name
                    ));
                }
            }
            let uses = info.get_entry_point(index);
            let mut slots = BTreeMap::new();
            for (handle, variable) in module.global_variables.iter() {
                if uses[handle].is_empty() {
                    continue;
                }
                let Some(at) = &variable.binding else {
                    continue;
                };
                if at.group != 0 {
                    return Err(format!(
                        "{}: @group({}); a program's bindings are all in group 0",
                        point.name, at.group
                    ));
                }
                let slot = slot_of(&module, variable).ok_or_else(|| {
                    format!(
                        "{}: @binding({}) is none of texture_2d<f32>, texture_multisampled_2d<f32>, texture_depth_2d, texture_storage_2d (rgba8unorm or rgba16float, write), sampler, var<uniform> and var<storage>",
                        point.name, at.binding
                    )
                })?;
                slots.insert(at.binding, slot);
            }
            entries.insert(point.name.clone(), Entry { stage, slots });
        }
        let names = module
            .global_variables
            .iter()
            .filter_map(|(_, variable)| {
                let shape = (variable.space == naga::AddressSpace::Uniform)
                    .then(|| shape_of(&module, variable.ty))
                    .flatten();
                Some((variable.name.clone()?, (variable.binding?.binding, shape)))
            })
            .collect();
        Ok((entries, names))
    }

    fn shape_of(module: &naga::Module, ty: naga::Handle<naga::Type>) -> Option<Shape> {
        let number = |scalar: &naga::Scalar| match (scalar.kind, scalar.width) {
            (naga::ScalarKind::Float, 4) => Some(Number::Float),
            (naga::ScalarKind::Sint, 4) => Some(Number::Signed),
            (naga::ScalarKind::Uint, 4) => Some(Number::Unsigned),
            _ => None,
        };
        Some(match &module.types[ty].inner {
            naga::TypeInner::Scalar(scalar) => Shape::Scalar(number(scalar)?),
            naga::TypeInner::Vector { size, scalar } => {
                Shape::Vector(*size as usize, number(scalar)?)
            }
            naga::TypeInner::Matrix {
                columns,
                rows,
                scalar,
            } if number(scalar) == Some(Number::Float) => Shape::Matrix {
                columns: *columns as usize,
                rows: *rows as usize,
                // (a column of three starts where one of four would)
                stride: if *rows == naga::VectorSize::Bi { 8 } else { 16 },
            },
            naga::TypeInner::Array {
                base,
                size: naga::ArraySize::Constant(count),
                stride,
            } => Shape::Array {
                count: count.get() as usize,
                stride: *stride as usize,
                of: Box::new(shape_of(module, *base)?),
            },
            naga::TypeInner::Struct { members, .. } => Shape::Struct(
                members
                    .iter()
                    .map(|member| {
                        Some((
                            member.name.clone()?,
                            member.offset as usize,
                            shape_of(module, member.ty)?,
                        ))
                    })
                    .collect::<Option<_>>()?,
            ),
            _ => return None,
        })
    }

    fn takes_location(module: &naga::Module, argument: &naga::FunctionArgument) -> bool {
        let located = |binding: &Option<naga::Binding>| {
            matches!(binding, Some(naga::Binding::Location { .. }))
        };
        match &module.types[argument.ty].inner {
            naga::TypeInner::Struct { members, .. } => {
                members.iter().any(|member| located(&member.binding))
            }
            _ => located(&argument.binding),
        }
    }

    fn slot_of(module: &naga::Module, variable: &naga::GlobalVariable) -> Option<Slot> {
        let inner = &module.types[variable.ty].inner;
        match (variable.space, inner) {
            (naga::AddressSpace::Uniform, inner) => Some(Slot::Uniform {
                least: inner.size(module.to_ctx()),
            }),
            (naga::AddressSpace::Storage { access }, inner) => Some(Slot::Buffer {
                least: inner.size(module.to_ctx()),
                written: access.contains(naga::StorageAccess::STORE),
            }),
            (naga::AddressSpace::Handle, naga::TypeInner::Sampler { comparison: false }) => {
                Some(Slot::Sampler)
            }
            (
                naga::AddressSpace::Handle,
                naga::TypeInner::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class,
                },
            ) => match class {
                naga::ImageClass::Sampled {
                    kind: naga::ScalarKind::Float,
                    multi: false,
                } => Some(Slot::Texture),
                naga::ImageClass::Sampled {
                    kind: naga::ScalarKind::Float,
                    multi: true,
                } => Some(Slot::Samples),
                naga::ImageClass::Depth { multi: false } => Some(Slot::Depth),
                naga::ImageClass::Storage { format, access }
                    if *access == naga::StorageAccess::STORE =>
                {
                    let format = match format {
                        naga::StorageFormat::Rgba8Unorm => Format::Rgba8,
                        naga::StorageFormat::Rgba16Float => Format::Rgba16Float,
                        _ => return None,
                    };
                    Some(Slot::Storage { format })
                }
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(all(test, feature = "gui-gpu"))]
mod tests {
    use super::*;

    const SOURCE: &str = "
struct Settings { tint: vec4<f32> };
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var smooth_sampler: sampler;
@group(0) @binding(2) var<uniform> settings: Settings;
@group(0) @binding(3) var<storage, read_write> sums: array<u32>;
@vertex fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((index << 1u) & 2u) * 2.0 - 1.0, f32(index & 2u) * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs_plain() -> @location(0) vec4<f32> { return settings.tint; }
@fragment fn fs_copy(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return textureSampleLevel(picture, smooth_sampler, at.xy / 4.0, 0.0);
}
@compute @workgroup_size(1) fn cs_count() { sums[0] = 1u; }
";

    fn work(passes: Vec<Pass>) -> Work {
        let id = program(SOURCE).expect("a good program");
        Work {
            program: find(id).expect("it is kept"),
            textures: vec![
                Texture {
                    width: 4,
                    height: 4,
                    format: Format::Rgba8,
                    kept: false,
                };
                2
            ],
            buffers: vec![Buffer::Stated(Arc::from([0u8; 16])), Buffer::Kept(4)],
            passes,
            show: 0,
        }
    }

    fn draw(fragment: &str, to: usize, bind: &[(u32, Bound)]) -> Pass {
        Pass::Draw {
            vertex: "vs_full".into(),
            fragment: fragment.into(),
            to,
            clear: None,
            vertices: 3,
            instances: 1,
            bind: bind.iter().copied().collect(),
        }
    }

    #[test]
    fn one_text_is_one_program_and_a_wrong_one_names_its_line() {
        assert_eq!(program(SOURCE), program(SOURCE));
        let error = program("fn fine() {}\nfn broken( {}").expect_err("no WGSL");
        assert!(error.contains(":2:"), "{error}");
        let error = program("fn wrong() -> f32 { return 1u; }").expect_err("no such type");
        assert!(error.contains("wrong"), "{error}");
        assert!(find(0).is_none() && find(u32::MAX).is_none());
    }

    #[test]
    fn an_entry_point_asks_only_for_what_it_uses() {
        let program = work(Vec::new()).program;
        let slots = |name: &str| program.entries[name].slots.clone();
        assert!(slots("vs_full").is_empty());
        assert_eq!(
            slots("fs_plain"),
            BTreeMap::from([(2, Slot::Uniform { least: 16 })])
        );
        assert_eq!(
            slots("fs_copy"),
            BTreeMap::from([(0, Slot::Texture), (1, Slot::Sampler)])
        );
        assert_eq!(
            slots("cs_count"),
            BTreeMap::from([(
                3,
                Slot::Buffer {
                    least: 4,
                    written: true
                }
            )])
        );
    }

    #[test]
    fn work_the_program_cannot_do_is_refused_by_name() {
        let refused = |pass: Pass| work(vec![pass]).refusal(&[]).unwrap_or_default();
        let copy = |to, from| {
            draw(
                "fs_copy",
                to,
                &[(0, Bound::Texture(from)), (1, Bound::Smooth)],
            )
        };
        assert_eq!(refused(copy(1, 0)), "");
        assert_eq!(refused(draw("fs_plain", 0, &[(2, Bound::Buffer(0))])), "");
        for (pass, why) in [
            (copy(0, 0), "texture 0 is written by this pass"),
            (copy(1, 7), "0 is texture 7, and there are 2"),
            (copy(9, 0), ":to is texture 9"),
            (
                draw("fs_none", 0, &[]),
                "no fragment entry point \"fs_none\"",
            ),
            (
                draw("cs_count", 0, &[]),
                "cs_count is a compute entry point",
            ),
            (draw("fs_plain", 0, &[]), "nothing is bound at 2"),
            (
                draw("fs_plain", 0, &[(2, Bound::Smooth)]),
                "2 takes a buffer",
            ),
            (
                draw("fs_plain", 0, &[(2, Bound::Buffer(1))]),
                "at least 16 bytes",
            ),
            (
                draw(
                    "fs_copy",
                    0,
                    &[(0, Bound::Given("light")), (1, Bound::Smooth)],
                ),
                "given no picture",
            ),
        ] {
            let said = refused(pass);
            assert!(said.contains(why), "{why}: {said}");
        }
        let given = work(vec![draw(
            "fs_copy",
            0,
            &[(0, Bound::Given("light")), (1, Bound::Smooth)],
        )]);
        assert_eq!(given.refusal(FINISH_GIVEN), None);
        let samples = given
            .refusal(&[("light", Slot::Samples)])
            .unwrap_or_default();
        assert!(
            samples.contains("0 takes a texture, and :light is a scene's samples"),
            "{samples}"
        );
        let other = given.refusal(&[("depth", Slot::Depth)]).unwrap_or_default();
        assert!(
            other.contains("0 is :light, and this work is given :depth"),
            "{other}"
        );
    }
}
