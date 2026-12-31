//! A package's native kernels drawing on a window's device (ADR-987): one of each entry point a
//! window, with all it keeps on the device, run by a frame's `[:kernel …]` op or by `gui/kernel`.

use std::ffi::c_void;

use brood_gpu_table::Table;
use brood_gpu_table::host::{Frame, Host};

use super::GpuWindow;
use crate::host::gui::KernelRun;
use crate::host::native::Drawing;

/// One entry point of a library, with what it keeps.
///
/// THE FIELDS' ORDER IS THEIR DROP ORDER, and it matters: `drawing` may hold the last
/// reference to its library, and letting it go unloads the library's code. The host's things
/// can call back into that code as they go (a buffer mapped with the library's callback is
/// answered when it is destroyed), so `host` and `table` go first and `drawing` last.
struct Running {
    library: u64,
    entry: String,
    /// the kernel's own, freed by it
    kept: *mut c_void,
    // (boxed: the kernel keeps the table's address, and the table the host's)
    table: Box<Table>,
    host: Box<Host>,
    /// last: see above
    drawing: Drawing,
}

impl Running {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        library: u64,
        entry: &str,
        drawing: Drawing,
    ) -> Running {
        let cache = super::pipeline_cache::of(device);
        let host = Box::new(Host::new(device.clone(), queue.clone(), cache));
        Running {
            library,
            entry: entry.to_string(),
            drawing,
            kept: std::ptr::null_mut(),
            table: Box::new(host.table()),
            host,
        }
    }

    fn frame(&mut self, run: &KernelRun, pictures: &[&wgpu::Texture]) -> Result<Frame, String> {
        let lent: Vec<_> = pictures
            .iter()
            .map(|picture| self.host.lend(picture))
            .collect();
        let (drawing, table, kept) = (&self.drawing, &raw const *self.table, &mut self.kept);
        let frame = self.host.frame(run.lent.clone(), || {
            // SAFETY: the slot is this entry's own, and the table and its host live in this
            // `Running` until its drop has had the kernel free what it kept.
            unsafe { drawing.call(table, kept, run.data.as_bytes(), &lent) }
        });
        for handle in lent {
            self.host.take_back(handle);
        }
        frame.map_err(|why| format!("kernel `{}`: {why}", self.entry))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: no table: the kernel frees what it kept in its own slot, the host still here.
        unsafe {
            self.drawing
                .call(std::ptr::null(), &mut self.kept, &[], &[])
        };
    }
}

/// What one `[:kernel …]` op shows.
#[derive(Default)]
struct Showing {
    picture: Option<Shown>,
    /// why it last drew nothing, said once
    failed: Option<String>,
}

/// A texture, bound for the quad that draws it.
struct Shown {
    texture: wgpu::Texture,
    bound: wgpu::BindGroup,
}

/// The kernels of one window.
#[derive(Default)]
pub(super) struct Kernels {
    running: Vec<Running>,
    showing: Vec<Showing>,
    /// what the last kernel run, which failed, shows in its frame's place (`Host::stands`)
    stands: Option<wgpu::Texture>,
}

impl Kernels {
    pub(super) fn shown(&self, index: usize) -> Option<&wgpu::BindGroup> {
        Some(&self.showing.get(index)?.picture.as_ref()?.bound)
    }
}

/// Why `texture` cannot be shown as a sprite is, if it cannot.
fn not_shown(texture: &wgpu::Texture) -> Option<&'static str> {
    if !texture
        .usage()
        .contains(wgpu::TextureUsages::TEXTURE_BINDING)
    {
        Some("a texture without TEXTURE_BINDING")
    } else if texture.dimension() != wgpu::TextureDimension::D2
        || texture.depth_or_array_layers() != 1
        || texture.sample_count() != 1
    {
        Some("a texture that is not one flat picture")
    } else if texture.format().sample_type(None, None)
        != Some(wgpu::TextureSampleType::Float { filterable: true })
    {
        Some("a texture of a format that is not filtered")
    } else {
        None
    }
}

impl GpuWindow {
    /// `gui/kernel`: `run` now, and its answer, empty if none.
    pub fn kernel(&mut self, run: &KernelRun) -> Result<Vec<u8>, String> {
        self.run_kernel(run)
            .map(|frame| frame.answered.unwrap_or_default())
    }

    /// `run`, its kernel made at its first. A library closed since goes first, with all its kernels
    /// kept.
    fn run_kernel(&mut self, run: &KernelRun) -> Result<Frame, String> {
        self.kernels
            .running
            .retain(|running| running.drawing.is_open(running.library));
        let at = match self
            .kernels
            .running
            .iter()
            .position(|running| running.library == run.library && running.entry == run.entry)
        {
            Some(at) => at,
            None => {
                let drawing = Drawing::find(run.library, &run.entry)?;
                self.add_kernel(run.library, &run.entry, drawing)
            }
        };
        let pictures = run
            .pictures
            .iter()
            .map(|id| {
                self.textures
                    .get(id)
                    .map(|picture| &picture.texture)
                    .ok_or_else(|| format!("kernel `{}`: no texture {id}", run.entry))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let running = &mut self.kernels.running[at];
        let frame = running.frame(run, &pictures);
        self.kernels.stands = running.host.stands();
        if running.host.made_pipelines() {
            // (marks the window's cache as having something new to write)
            super::pipeline_cache::of(&self.device);
        }
        frame
    }

    /// `drawing` run from now on as `entry` of `library`; where it stands.
    pub(in crate::host::gui) fn add_kernel(
        &mut self,
        library: u64,
        entry: &str,
        drawing: Drawing,
    ) -> usize {
        let running = Running::new(&self.device, &self.queue, library, entry, drawing);
        self.kernels.running.push(running);
        self.kernels.running.len() - 1
    }

    /// The frame's `[:kernel …]` ops run, each one's work submitted before the frame's own, and what
    /// each shows bound.
    pub(super) fn draw_kernels(&mut self, runs: &[std::sync::Arc<KernelRun>]) {
        self.kernels
            .showing
            .resize_with(runs.len(), Showing::default);
        for (index, run) in runs.iter().enumerate() {
            let shown = self.run_kernel(run).and_then(|frame| {
                let refused = frame.shown.as_ref().and_then(not_shown);
                match refused {
                    Some(why) => Err(format!("kernel `{}` showed {why}", run.entry)),
                    None => Ok(frame.shown),
                }
            });
            let mut showing = std::mem::take(&mut self.kernels.showing[index]);
            let (texture, failed) = match shown {
                Ok(texture) => (texture, None),
                // (a library that heard of the failure may have shown its last good picture)
                Err(why) => (
                    self.kernels
                        .stands
                        .take()
                        .filter(|it| not_shown(it).is_none()),
                    Some(why),
                ),
            };
            if let Some(why) = &failed
                && showing.failed != failed
            {
                let instead = if texture.is_some() {
                    "its last picture stands"
                } else {
                    "it draws nothing"
                };
                eprintln!("brood gui: {why}; {instead} (ADR-987)");
            }
            showing.failed = failed;
            showing.picture = texture.map(|texture| match showing.picture.take() {
                Some(kept) if kept.texture == texture => kept,
                _ => self.bound_kernel(texture),
            });
            self.kernels.showing[index] = showing;
        }
    }

    fn bound_kernel(&self, texture: wgpu::Texture) -> Shown {
        let view = texture.create_view(&Default::default());
        let bound = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("a kernel's picture"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.smooth_sampler),
                },
            ],
        });
        Shown { texture, bound }
    }
}
