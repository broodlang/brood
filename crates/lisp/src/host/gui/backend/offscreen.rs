//! OFFSCREEN PAINTING (ADR-609): a frame painted into memory by the window's own CPU
//! painter, with no display — the picture a test, an agent or a person reviewing a UI
//! change can look at.
//!
//! Nothing here paints. A picture is the window's path, called without a window: the
//! frame is bled to the edges as `RedrawRequested` bleeds it (`bleed::edge_bleed` over
//! `Margins::of`), rasterised by `paint::raster_frame` — `Renderer::grid_origin`,
//! `bleed::grid_cells`, the glyph rasteriser, the inset and the background all the ones
//! the window uses — and the canvas read back as RGBA. A layout rule changed in the
//! renderer changes the picture, which is the point: a picture taken by a second
//! painter would prove nothing about the first.
//!
//! The painter lives on a thread of its own (`brood-offscreen`), as the window's lives on
//! the GUI thread: the text engine (`Families`) is not `Send`, and keeping one engine
//! keeps its glyph cache and the families registered with it across pictures. It serves
//! two things:
//!
//! - `render`: one frame painted as a window of a given size and look would paint it
//!   (`gui/render-frame`) — no window opened, so it works headless, in a test, or beside
//!   a real window.
//! - HEADLESS PAINTING windows (`BROOD_GUI_HEADLESS=paint`): a headless window that keeps
//!   what a real one keeps — its font, inset, background, line height, the frames drawn
//!   to it — and measures its grid with the real cell metrics, so an app's real loop
//!   lays out for the grid the picture is painted on. `gui/capture` paints its last
//!   frame. A plain `BROOD_GUI_HEADLESS=1` window stays the fixed nominal grid with no
//!   font engine, as before.
//!
//! Under `BROOD_GUI_HEADLESS=gpu` (ADR-798) a headless painting window's frames are drawn
//! by the GPU painter instead: each window holds a `GpuWindow` whose target is a texture
//! (`GpuWindow::headless`), every frame drawn to the window is painted into it when the
//! thread is idle — a window's redraw, with no compositor to ask for one and nothing to
//! present — and `gui/capture` reads the texture back. The renderer, the layout and the
//! bleed stay the ones above.

use super::bleed::{self, Margins};
use super::fonts::default_families;
use super::paint::raster_frame;
use super::render::{CpuTexture, Renderer};
use super::rows;
use super::{
    DEFAULT_FAMILY, Families, RenderDefaults, TextAa, TextHinting, deliver, enter_gate,
    headless_gpu, resize_message,
};
use crate::core::sync::lock;
use crate::core::value;
#[cfg(feature = "gui-gpu")]
use crate::host::gui::gpu::GpuWindow;
use crate::host::gui::{FontChoice, FontInfo, FrameImage, Op, RenderSpec, TextureFilter};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};

/// What the offscreen thread is asked to do. The window requests mirror the GUI
/// thread's `UserEvent`s one for one, so a headless painting window takes the same
/// settings in the same order a real one does.
pub(super) enum Request {
    Open {
        id: u64,
        subscriber: u64,
        px: (u32, u32),
        size: Arc<Mutex<(u16, u16)>>,
        reply: Sender<Result<(), String>>,
    },
    Close {
        id: u64,
    },
    Draw {
        id: u64,
        ops: Vec<Op>,
    },
    Font {
        id: Option<u64>,
        family: Option<u32>,
        px: Option<f32>,
    },
    Inset(f32),
    Background(Option<[u8; 3]>),
    Foreground(Option<[u8; 3]>),
    LineHeight(f32),
    TextAa(TextAa),
    TextHinting(TextHinting),
    TextContrast(f32),
    Ligatures(bool),
    RegisterFamily {
        name: u32,
        faces: Box<[Vec<u8>; 4]>,
        paths: [String; 4],
    },
    RegisterInstalled {
        name: u32,
        family_name: String,
    },
    Texture {
        id: u64,
        tex: u32,
        rgba: Vec<u8>,
        w: u32,
        h: u32,
        filter: TextureFilter,
    },
    TextureFree {
        id: u64,
        tex: u32,
    },
    Mesh {
        id: u64,
        handle: u32,
        mesh: Arc<crate::host::gui::mesh::Mesh>,
    },
    MeshFree {
        id: u64,
        handle: u32,
    },
    Metrics {
        id: u64,
        px: Option<f32>,
        reply: Sender<Result<(u16, u16), String>>,
    },
    FontInfo {
        family: Option<u32>,
        reply: Sender<FontInfo>,
    },
    Capture {
        id: u64,
        reply: Sender<Result<FrameImage, String>>,
    },
    Posed {
        id: u64,
        scene: Box<crate::host::gui::mesh::Scene>,
        draws: Vec<usize>,
        reply: Sender<Result<crate::host::gui::scene_posed::Posed, String>>,
    },
    Kernel {
        id: u64,
        run: crate::host::gui::KernelRun,
        reply: Sender<Result<Vec<u8>, String>>,
    },
    Render {
        ops: Vec<Op>,
        spec: RenderSpec,
        reply: Sender<FrameImage>,
    },
}

/// The offscreen thread's request channel, started on first use. Behind a `Mutex`
/// because Brood processes on several worker threads send to it.
fn thread() -> Result<&'static Mutex<Sender<Request>>, String> {
    static T: OnceLock<Result<Mutex<Sender<Request>>, String>> = OnceLock::new();
    T.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("brood-offscreen".into())
            .spawn(move || serve(receiver))
            .map(|_| Mutex::new(sender))
            .map_err(|e| format!("gui: cannot start the offscreen painter: {e}"))
    })
    .as_ref()
    .map_err(|e| e.clone())
}

/// Hand `request` to the offscreen thread.
pub(super) fn send(request: Request) -> Result<(), String> {
    lock(thread()?)
        .send(request)
        .map_err(|_| "gui: the offscreen painter is gone".to_string())
}

/// Send a request built around a reply channel and wait for the answer.
pub(super) fn ask<T>(make: impl FnOnce(Sender<T>) -> Request) -> Result<T, String> {
    let (reply, answer) = mpsc::channel();
    send(make(reply))?;
    answer
        .recv()
        .map_err(|_| "gui: the offscreen painter did not reply".to_string())
}

/// A headless painting window: what the GUI thread's `Win` keeps that a picture needs.
struct Window {
    renderer: Renderer,
    subscriber: u64,
    px: (u32, u32),
    size: Arc<Mutex<(u16, u16)>>,
    frame: Vec<Op>,
    /// The texture the GPU draws this window's frames into, under `BROOD_GUI_HEADLESS=gpu`
    /// (ADR-798); `None` for a window the CPU painter paints when a picture is asked for.
    #[cfg(feature = "gui-gpu")]
    gpu: Option<Box<GpuWindow>>,
    /// The GPU target has not drawn the frame in hand yet: a frame arrived, or something
    /// it draws with changed. Drawn when the thread has nothing else to do (`paint_owed`),
    /// as a window's redraw is: frames drawn faster than the GPU paints them coalesce.
    #[cfg(feature = "gui-gpu")]
    owed: bool,
}

impl Window {
    /// The frame in hand is to be drawn again by the GPU target, where there is one.
    fn owe_paint(&mut self) {
        #[cfg(feature = "gui-gpu")]
        {
            self.owed = true;
        }
    }

    /// Draw the frame in hand on the GPU target, when one is owed: bled to the window's
    /// edges and painted by `GpuWindow::paint`, as `RedrawRequested` paints a window's —
    /// without the present (ADR-798).
    #[cfg(feature = "gui-gpu")]
    fn paint_owed(&mut self) {
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        if !std::mem::take(&mut self.owed) {
            return;
        }
        let margins = Margins::of(&self.renderer, self.px.0 as usize, self.px.1 as usize);
        let bled = bleed::edge_bleed(&self.frame, &margins);
        gpu.paint(bled.as_deref().unwrap_or(&self.frame), &mut self.renderer);
    }

    /// The window's picture (`gui/capture`): the frame the GPU target drew, read back from
    /// its texture, or the frame in hand painted by the CPU painter.
    fn capture(&mut self) -> Result<FrameImage, String> {
        let (w, h) = (self.px.0 as usize, self.px.1 as usize);
        #[cfg(feature = "gui-gpu")]
        if self.gpu.is_some() {
            self.paint_owed();
            let Some((_, _, rgb)) = self.gpu.as_ref().and_then(|gpu| gpu.frame_pixels()) else {
                return Err("gui: the GPU did not hand the window's frame back".to_string());
            };
            let mut rgba = Vec::with_capacity(w * h * 4);
            for [red, green, blue] in rgb.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[*red, *green, *blue, 255]);
            }
            return Ok(frame_image(&self.renderer, rgba, w, h));
        }
        Ok(picture(&mut self.renderer, &self.frame, w, h))
    }

    /// Re-measure the grid after a metric change and, when it moved, tell the app — the
    /// `[:resize cols rows]` a real window delivers (`publish_size`), so its loop lays
    /// out again for the grid the picture is painted on.
    fn publish_size(&self) {
        let grid = bleed::grid_cells(&self.renderer, self.px.0 as usize, self.px.1 as usize);
        let before = std::mem::replace(&mut *lock(&self.size), grid);
        if before != grid {
            deliver(self.subscriber, resize_message(grid.0, grid.1));
        }
    }
}

/// The thread's state: one text engine, the window defaults the `gui-*!` calls set,
/// the headless painting windows, and the installed families `render` has resolved.
struct Painter {
    families: Families,
    defaults: RenderDefaults,
    windows: HashMap<u64, Window>,
    installed: HashMap<String, u32>,
}

fn serve(requests: Receiver<Request>) {
    let painter = Painter {
        families: default_families(),
        defaults: RenderDefaults::default(),
        windows: HashMap::new(),
        installed: HashMap::new(),
    };
    // The loop ends only as the process exits, and what it hands back is never dropped: its
    // windows' devices stay as they are while the driver's exit handler takes its state down.
    let _kept = serve_requests(&requests, painter, enter_gate);
    // And the thread stays, holding the channel's other end: a process still drawing as the
    // program ends has its last frames queued unread, not an error to die of at exit.
    loop {
        std::thread::park();
    }
}

/// Handle `requests` with `painter` until the process is exiting (`gate` answers `None`, as
/// `enter_gate` does once the exit gate is shut) or nobody can send any more, and hand the
/// painter back UNDROPPED. A request that arrives after the gate shut is not handled, and
/// the painter's windows are not dropped either: dropping a `GpuWindow` destroys its device,
/// textures and pipelines, which is a call into a GPU driver whose own exit handler is
/// tearing the same state down on another thread — the segfault a program got that ended
/// while one of its processes was still drawing to a window the GPU draws (ADR-798: the
/// thread used to `return` here, and its painter went with it).
fn serve_requests<Gate>(
    requests: &Receiver<Request>,
    painter: Painter,
    gate: impl Fn() -> Option<Gate>,
) -> std::mem::ManuallyDrop<Painter> {
    let mut painter = std::mem::ManuallyDrop::new(painter);
    loop {
        // Nothing waiting: the GPU targets draw the frames they owe, then the thread sleeps
        // on the next request. A window's redraw, without a compositor to ask for it.
        let request = match requests.try_recv() {
            Ok(request) => request,
            Err(mpsc::TryRecvError::Disconnected) => return painter,
            Err(mpsc::TryRecvError::Empty) => {
                painter.paint_owed();
                match requests.recv() {
                    Ok(request) => request,
                    Err(_) => return painter,
                }
            }
        };
        // Once the process is exiting nothing more is painted: a GPU driver's exit handler
        // is tearing its state down (`exit_gate`).
        let Some(_gate) = gate() else {
            return painter;
        };
        painter.handle(request);
    }
}

impl Painter {
    /// A renderer at scale `scale` with the window defaults applied — `build_window`'s.
    fn renderer(&self, scale: f64) -> Renderer {
        let mut renderer = Renderer::new(scale, self.families.clone(), self.defaults.px);
        if let Some(family) = self.defaults.family {
            renderer.set_font(Some(family), None);
        }
        renderer.set_inset(self.defaults.inset);
        renderer.set_bg(self.defaults.bg);
        renderer.set_fg(self.defaults.fg);
        renderer.set_line_height(self.defaults.line_height);
        renderer.set_text_aa(self.defaults.text_aa);
        renderer.set_text_contrast(self.defaults.text_contrast);
        renderer.set_ligatures(self.defaults.ligatures);
        renderer
    }

    /// Apply `change` to every window's renderer and re-measure each grid.
    fn each_window(&mut self, change: impl Fn(&mut Renderer)) {
        for window in self.windows.values_mut() {
            change(&mut window.renderer);
            window.publish_size();
            window.owe_paint();
        }
    }

    /// Every GPU target draws the frame it owes (`Window::paint_owed`).
    fn paint_owed(&mut self) {
        #[cfg(feature = "gui-gpu")]
        {
            let Some(_gate) = enter_gate() else {
                return;
            };
            for window in self.windows.values_mut() {
                window.paint_owed();
            }
        }
    }

    /// The GPU target a new `width`×`height` window draws into under
    /// `BROOD_GUI_HEADLESS=gpu` (ADR-798), `None` for a window the CPU painter paints. An
    /// error when the GPU was asked for and cannot be had: a window that then opened would
    /// show the CPU painter's frame to someone who asked what the GPU draws.
    #[cfg(feature = "gui-gpu")]
    fn gpu_target(width: u32, height: u32) -> Result<Option<Box<GpuWindow>>, String> {
        if !headless_gpu() {
            return Ok(None);
        }
        GpuWindow::headless(width, height)
            .map(|gpu| Some(Box::new(gpu)))
            .map_err(|e| format!("gui: BROOD_GUI_HEADLESS=gpu: no GPU to draw with ({e})"))
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Open {
                id,
                subscriber,
                px,
                size,
                reply,
            } => {
                #[cfg(feature = "gui-gpu")]
                let gpu = match Self::gpu_target(px.0, px.1) {
                    Ok(gpu) => gpu,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                #[cfg(not(feature = "gui-gpu"))]
                if headless_gpu() {
                    let _ = reply.send(Err(
                        "gui: BROOD_GUI_HEADLESS=gpu needs a build with the GPU painter \
                         (--features gui-gpu)"
                            .to_string(),
                    ));
                    return;
                }
                let renderer = self.renderer(1.0);
                *lock(&size) = bleed::grid_cells(&renderer, px.0 as usize, px.1 as usize);
                self.windows.insert(
                    id,
                    Window {
                        renderer,
                        subscriber,
                        px,
                        size,
                        frame: Vec::new(),
                        #[cfg(feature = "gui-gpu")]
                        gpu,
                        #[cfg(feature = "gui-gpu")]
                        owed: true,
                    },
                );
                let _ = reply.send(Ok(()));
            }
            Request::Close { id } => {
                self.windows.remove(&id);
            }
            Request::Draw { id, ops } => {
                if let Some(window) = self.windows.get_mut(&id) {
                    // the rows the frame lays out (ADR-610), as `UserEvent::Draw` takes them
                    if window.renderer.set_layout(rows::frame_layout(&ops)) {
                        window.publish_size();
                    }
                    window.frame = ops;
                    window.owe_paint();
                }
            }
            Request::Font { id, family, px } => match id {
                Some(target) => {
                    if let Some(window) = self.windows.get_mut(&target) {
                        window.renderer.set_font(family, px);
                        window.publish_size();
                        window.owe_paint();
                    }
                }
                None => {
                    if let Some(family) = family {
                        self.defaults.family = Some(family);
                    }
                    if let Some(px) = px {
                        self.defaults.px = px.max(1.0);
                    }
                    self.each_window(|renderer| renderer.set_font(family, px));
                }
            },
            Request::Inset(px) => {
                self.defaults.inset = px.max(0.0);
                self.each_window(|renderer| renderer.set_inset(px));
            }
            Request::Background(rgb) => {
                self.defaults.bg = rgb;
                self.each_window(|renderer| renderer.set_bg(rgb));
            }
            Request::Foreground(rgb) => {
                self.defaults.fg = rgb;
                self.each_window(|renderer| renderer.set_fg(rgb));
            }
            Request::LineHeight(mult) => {
                self.defaults.line_height = mult;
                self.each_window(|renderer| renderer.set_line_height(mult));
            }
            Request::TextAa(mode) => {
                self.defaults.text_aa = mode;
                self.each_window(|renderer| renderer.set_text_aa(mode));
            }
            Request::TextHinting(mode) => {
                self.defaults.text_hinting = mode;
                self.each_window(|renderer| renderer.set_text_hinting(mode));
            }
            Request::TextContrast(gamma) => {
                self.defaults.text_contrast = gamma;
                self.each_window(|renderer| renderer.set_text_contrast(gamma));
            }
            Request::Ligatures(on) => {
                self.defaults.ligatures = on;
                self.each_window(|renderer| renderer.set_ligatures(on));
            }
            Request::RegisterFamily { name, faces, paths } => {
                self.families.borrow_mut().register(name, *faces, paths);
                self.each_window(Renderer::fonts_changed);
            }
            Request::RegisterInstalled { name, family_name } => {
                self.families
                    .borrow_mut()
                    .register_installed(name, &family_name);
                self.each_window(Renderer::fonts_changed);
            }
            Request::Texture {
                id,
                tex,
                rgba,
                w,
                h,
                filter,
            } => {
                if let Some(window) = self.windows.get_mut(&id) {
                    // on the device for a GPU target, in memory for the CPU painter: as a
                    // window keeps it (`UserEvent::Texture`)
                    #[cfg(feature = "gui-gpu")]
                    if let Some(gpu) = &mut window.gpu {
                        gpu.upload_texture(tex, &rgba, w, h, filter);
                        window.owe_paint();
                        return;
                    }
                    window
                        .renderer
                        .textures
                        .insert(tex, CpuTexture::new(w, h, rgba, filter));
                }
            }
            Request::TextureFree { id, tex } => {
                if let Some(window) = self.windows.get_mut(&id) {
                    #[cfg(feature = "gui-gpu")]
                    if let Some(gpu) = &mut window.gpu {
                        gpu.free_texture(tex);
                    }
                    window.renderer.textures.remove(&tex);
                    window.owe_paint();
                }
            }
            Request::Mesh { id, handle, mesh } => {
                if let Some(window) = self.windows.get_mut(&id) {
                    #[cfg(feature = "gui-gpu")]
                    if let Some(gpu) = &mut window.gpu {
                        gpu.upload_mesh(handle, &mesh);
                    }
                    #[cfg(not(feature = "gui-gpu"))]
                    let _ = (handle, mesh);
                    window.owe_paint();
                }
            }
            Request::MeshFree { id, handle } => {
                if let Some(window) = self.windows.get_mut(&id) {
                    #[cfg(feature = "gui-gpu")]
                    if let Some(gpu) = &mut window.gpu {
                        gpu.free_mesh(handle);
                    }
                    #[cfg(not(feature = "gui-gpu"))]
                    let _ = handle;
                    window.owe_paint();
                }
            }
            Request::Metrics { id, px, reply } => {
                let answer = match self.windows.get(&id) {
                    Some(window) => {
                        let metrics = match px {
                            Some(px) => window.renderer.metrics_at(px),
                            None => window.renderer.metrics(),
                        };
                        Ok((
                            metrics.cell_w.min(u16::MAX as usize) as u16,
                            metrics.cell_h.min(u16::MAX as usize) as u16,
                        ))
                    }
                    None => Err("gui window not open".to_string()),
                };
                let _ = reply.send(answer);
            }
            Request::FontInfo { family, reply } => {
                let family = family
                    .or(self.defaults.family)
                    .unwrap_or_else(|| value::intern(DEFAULT_FAMILY));
                let info = self.families.borrow().info(family, self.defaults.ligatures);
                let _ = reply.send(info);
            }
            Request::Capture { id, reply } => {
                let answer = match self.windows.get_mut(&id) {
                    Some(window) => window.capture(),
                    None => Err("gui window not open, or not a headless painting window \
                         (BROOD_GUI_HEADLESS=paint or =gpu)"
                        .to_string()),
                };
                let _ = reply.send(answer);
            }
            // (ADR-954: posed by the window's GPU, its meshes uploaded by the requests before)
            Request::Posed {
                id,
                scene,
                draws,
                reply,
            } => {
                let answer = match self.windows.get_mut(&id) {
                    #[cfg(feature = "gui-gpu")]
                    Some(window) if window.gpu.is_some() => window
                        .gpu
                        .as_mut()
                        .map_or_else(|| Err(String::new()), |gpu| gpu.posed(&scene, &draws)),
                    Some(_) => Err(posed_needs_gpu()),
                    None => Err("gui window not open".to_string()),
                };
                #[cfg(not(feature = "gui-gpu"))]
                let _ = (&scene, &draws);
                let _ = reply.send(answer);
            }
            // (ADR-987: run on the window's GPU, the textures uploaded by the requests before)
            Request::Kernel { id, run, reply } => {
                let answer = match self.windows.get_mut(&id) {
                    #[cfg(feature = "gui-gpu")]
                    Some(window) if window.gpu.is_some() => window
                        .gpu
                        .as_mut()
                        .map_or_else(|| Err(kernel_needs_gpu()), |gpu| gpu.kernel(&run)),
                    Some(_) => Err(kernel_needs_gpu()),
                    None => Err("gui window not open".to_string()),
                };
                #[cfg(not(feature = "gui-gpu"))]
                let _ = &run;
                let _ = reply.send(answer);
            }
            Request::Render { ops, spec, reply } => {
                let mut renderer = self.spec_renderer(&spec);
                let (w, h) = spec.size.unwrap_or((840, 560));
                let image = picture(
                    &mut renderer,
                    &ops,
                    w.clamp(1, MAX_EDGE) as usize,
                    h.clamp(1, MAX_EDGE) as usize,
                );
                let _ = reply.send(image);
            }
        }
    }

    /// A renderer set up as `spec` describes the window: the window defaults, then each
    /// setting `spec` names over them.
    fn spec_renderer(&mut self, spec: &RenderSpec) -> Renderer {
        let family = match &spec.font {
            Some(FontChoice::Registered(id)) => Some(*id),
            Some(FontChoice::Installed(name)) => Some(self.installed_family(name)),
            None => None,
        };
        let mut renderer = self.renderer(spec.scale.unwrap_or(1.0).clamp(0.25, 8.0));
        renderer.set_font(family, spec.px);
        if let Some(px) = spec.inset {
            renderer.set_inset(px);
        }
        if let Some(rgb) = spec.bg {
            renderer.set_bg(Some(rgb));
        }
        if let Some(rgb) = spec.fg {
            renderer.set_fg(Some(rgb));
        }
        if let Some(mult) = spec.line_height {
            renderer.set_line_height(mult);
        }
        if let Some(mode) = spec.text_aa {
            renderer.set_text_aa(mode);
        }
        if let Some(mode) = spec.text_hinting {
            renderer.set_text_hinting(mode);
        }
        if let Some(on) = spec.ligatures {
            renderer.set_ligatures(on);
        }
        renderer
    }

    /// The family keyword an installed family `name` is registered under here, by name
    /// as `gui-font-register`'s `:family-name` resolves one (the bundled mono standing
    /// in for a name not installed). Registered once per name.
    fn installed_family(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.installed.get(name) {
            return id;
        }
        let id = value::intern(&format!("%offscreen/{name}"));
        self.families.borrow_mut().register_installed(id, name);
        self.installed.insert(name.to_string(), id);
        id
    }
}

/// The largest picture edge, in pixels: a 16K frame is already past any screen, and the
/// bound keeps a wild `:width` from asking for a canvas the size of memory.
const MAX_EDGE: u32 = 16_384;

/// `frame` painted by `r` as a `w`×`h` window paints it: its rows laid out as the frame
/// declares (`Op::Seam`, ADR-610 — as `UserEvent::Draw` takes them), bled to the window's
/// edges as `RedrawRequested` bleeds it, then [`raster`].
pub(super) fn picture(r: &mut Renderer, frame: &[Op], w: usize, h: usize) -> FrameImage {
    r.set_layout(rows::frame_layout(frame));
    let margins = Margins::of(r, w, h);
    let bled = bleed::edge_bleed(frame, &margins);
    raster(r, bled.as_deref().unwrap_or(frame), w, h)
}

/// An already-bled `frame` rasterised whole by `r` into its canvas and read back as
/// RGBA, the caret shown. The retained frame is forgotten afterwards, so a window whose
/// canvas this was repaints everything at its next paint rather than trusting a canvas
/// the picture may have moved past what its surface shows.
pub(super) fn raster(r: &mut Renderer, frame: &[Op], w: usize, h: usize) -> FrameImage {
    let caret_hidden = std::mem::replace(&mut r.caret_hidden, false);
    raster_frame(r, frame, w, h, true);
    r.caret_hidden = caret_hidden;
    r.invalidate();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for &pixel in &r.retained.canvas[..w * h] {
        rgba.extend_from_slice(&[(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8, 255]);
    }
    frame_image(r, rgba, w, h)
}

/// The picture map's data for a `w`×`h` frame whose pixels are `rgba`, with the geometry
/// `r` laid it out by: the cell, the grid, its origin, the inset, the seam and every row's
/// top — the same whichever painter drew the pixels.
fn frame_image(r: &Renderer, rgba: Vec<u8>, w: usize, h: usize) -> FrameImage {
    let (origin_x, origin_y) = r.grid_origin(w, h);
    let grid = bleed::grid_cells(r, w, h);
    let map = r.rows(w, h);
    FrameImage {
        width: w as u32,
        height: h as u32,
        rgba,
        cell: (r.cell_w as u32, r.cell_h as u32),
        grid,
        origin: (origin_x as u32, origin_y as u32),
        inset: r.inset() as u32,
        seam: r.seam().filter(|&seam| seam < grid.1),
        row_tops: (0..=grid.1 as isize)
            .map(|row| map.y(row).clamp(0, u32::MAX as isize) as u32)
            .collect(),
    }
}

/// Why `gui/kernel` has no answer in a window the GPU does not draw (ADR-987).
pub(super) fn kernel_needs_gpu() -> String {
    "gui/kernel: no GPU draws this window (a kernel runs on the window's GPU: run headless with \
     BROOD_GUI_HEADLESS=gpu or in a GPU window)"
        .to_string()
}

/// Why `gui/posed` has no answer in a window the GPU does not draw (ADR-954): the posed skin is the
/// GPU's passes; the CPU's `gui/posed-positions` skins only, and is asked by name.
pub(super) fn posed_needs_gpu() -> String {
    "gui/posed: no GPU draws this window (the posed skin needs the GPU's passes: run headless with \
     BROOD_GUI_HEADLESS=gpu or in a GPU window; gui/posed-positions skins on the CPU, without them)"
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::gui::{Face, Op};

    const BACKGROUND: [u8; 3] = [10, 20, 30];
    const HEADER: [u8; 3] = [200, 40, 40];
    const BODY: [u8; 3] = [40, 200, 40];

    fn pixel(image: &FrameImage, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * image.width + x) * 4) as usize;
        [image.rgba[i], image.rgba[i + 1], image.rgba[i + 2]]
    }

    fn band(row: u16, h: u16, bg: [u8; 3], cols: u16) -> Op {
        Op::Rect {
            row,
            col: 0,
            w: cols,
            h,
            face: Face {
                bg: Some(bg),
                ..Face::default()
            },
            radius: 0.0,
        }
    }

    fn render(ops: Vec<Op>, inset: f32) -> FrameImage {
        let spec = RenderSpec {
            size: Some((400, 203)),
            inset: Some(inset),
            bg: Some(BACKGROUND),
            px: Some(15.0),
            ..RenderSpec::default()
        };
        ask(|reply| Request::Render { ops, spec, reply }).expect("the offscreen painter answers")
    }

    /// Row 0 starts at the window's top edge: a band on row 0 has its colour at pixel
    /// y = 0, with no strip of window background above it (ADR-508's 2026-11-05 rule).
    #[test]
    fn row_zero_paints_from_the_top_edge() {
        let cols = render(vec![Op::Clear], 6.0).grid.0;
        let image = render(vec![Op::Clear, band(0, 1, HEADER, cols)], 6.0);
        assert_eq!(image.origin.1, 0);
        assert_eq!(pixel(&image, image.width / 2, 0), HEADER);
        assert_eq!(pixel(&image, image.width / 2, image.cell.1 - 1), HEADER);
        assert_eq!(pixel(&image, image.width / 2, image.cell.1), BACKGROUND);
    }

    /// The inset is a margin on the left, right and bottom: a band that does not reach
    /// a grid edge leaves the margin in the window background, and the leftover height
    /// sits under the last row.
    #[test]
    fn the_inset_is_a_margin_left_right_and_below() {
        let rows = render(vec![Op::Clear], 6.0).grid.1;
        let inner = Op::Rect {
            row: 1,
            col: 1,
            w: 3,
            h: rows - 2,
            face: Face {
                bg: Some(BODY),
                ..Face::default()
            },
            radius: 0.0,
        };
        let image = render(vec![Op::Clear, inner], 6.0);
        assert_eq!(image.inset, 6);
        assert_eq!(image.origin, (6, 0));
        let (cell_w, cell_h) = image.cell;
        let grid_bottom = image.grid.1 as u32 * cell_h;
        assert!(image.height - grid_bottom >= image.inset, "{image:?}");
        // left margin and the first column are background, the band starts at column 1
        assert_eq!(pixel(&image, 2, cell_h + 2), BACKGROUND);
        assert_eq!(pixel(&image, 6 + cell_w - 1, cell_h + 2), BACKGROUND);
        assert_eq!(pixel(&image, 6 + cell_w, cell_h + 2), BODY);
        // below the grid: background all the way to the bottom edge
        assert_eq!(pixel(&image, 6 + cell_w, image.height - 1), BACKGROUND);
    }

    /// An `[:image …]` op paints its picture at PIXEL resolution inside its cell block
    /// (ADR-686): a picture of one-pixel stripes, drawn at its own size, keeps every stripe
    /// — which two pixels a cell (the half-block cells a terminal shows) could not — and
    /// nothing of it lands outside the block, which clips it.
    #[test]
    fn an_image_paints_at_pixel_resolution_inside_its_block() {
        use crate::host::picture::{Anchor, Fit, PictureRef, from_rgba};
        const RED: [u8; 3] = [250, 0, 0];
        const BLUE: [u8; 3] = [0, 0, 250];
        // 64×64: columns alternate red and blue, one pixel each
        let rgba: Vec<u8> = (0..64 * 64)
            .flat_map(|index| {
                let colour = if index % 2 == 0 { RED } else { BLUE };
                [colour[0], colour[1], colour[2], 255]
            })
            .collect();
        let picture = from_rgba(64, 64, &rgba).expect("a picture");
        let image_op = |fit| Op::Image {
            row: 1,
            col: 1,
            w: 3,
            h: 2,
            picture: PictureRef(picture.clone()),
            fit,
            anchor: Anchor::TopLeft,
        };
        let image = render(vec![Op::Clear, image_op(Fit::None)], 6.0);
        let cell_w = image.cell.0;
        let (left, top) = (image.origin.0 + cell_w, image.row_tops[1]);
        for x in 0..(3 * cell_w).min(64) {
            let expected = if x % 2 == 0 { RED } else { BLUE };
            assert_eq!(pixel(&image, left + x, top + 1), expected, "stripe {x}");
        }
        // clipped to the block: under it, and right of it, the background
        let block_w = 3 * cell_w;
        let block_bottom = image.row_tops[3];
        assert_eq!(pixel(&image, left + 1, block_bottom), BACKGROUND);
        if block_w < 64 {
            assert_eq!(pixel(&image, left + block_w, top + 1), BACKGROUND);
        }
        assert_eq!(pixel(&image, left - 1, top + 1), BACKGROUND);
        // fill: the block covered edge to edge
        let filled = render(vec![Op::Clear, image_op(Fit::Fill)], 6.0);
        assert_ne!(
            pixel(&filled, left + block_w - 1, block_bottom - 1),
            BACKGROUND
        );
        assert_eq!(pixel(&filled, left + block_w, block_bottom - 1), BACKGROUND);
    }

    /// A band that reaches the grid's edges continues through the margin to the window's
    /// (edge bleed, ADR-508): the picture went through the window's bleed, not around it.
    #[test]
    fn a_full_width_band_bleeds_into_the_margins() {
        let (cols, rows) = render(vec![Op::Clear], 6.0).grid;
        let last = rows - 1;
        let image = render(vec![Op::Clear, band(last, 1, BODY, cols)], 6.0);
        let y = image.cell.1 * last as u32 + 2;
        assert_eq!(pixel(&image, 0, y), BODY);
        assert_eq!(pixel(&image, image.width - 1, y), BODY);
        assert_eq!(pixel(&image, image.width / 2, image.height - 1), BODY);
    }

    /// A headless window the GPU draws (ADR-798), driven through the requests a program's
    /// `gui/open`, `gui/draw` and `gui/capture` send: before any frame the capture is the
    /// window's background, drawn by the GPU; a frame drawn to it is owed until the thread
    /// is idle, then painted once; and the capture is that frame read back from the GPU's
    /// texture, on the pixels the CPU painter lays the same frame out on. On a real device
    /// with no window, so it is skipped where the machine has no GPU (CI).
    #[cfg(feature = "gui-gpu")]
    #[test]
    fn a_gpu_window_captures_the_frame_the_gpu_drew() {
        const ID: u64 = 7;
        let (width, height) = (400u32, 203u32);
        let gpu = match GpuWindow::headless(width, height) {
            Ok(gpu) => gpu,
            Err(reason) => {
                eprintln!("no GPU to draw a headless window with ({reason}): skipped");
                return;
            }
        };
        let mut painter = Painter {
            families: default_families(),
            defaults: RenderDefaults::default(),
            windows: HashMap::new(),
            installed: HashMap::new(),
        };
        let mut renderer = painter.renderer(1.0);
        renderer.set_bg(Some(BACKGROUND));
        let grid = bleed::grid_cells(&renderer, width as usize, height as usize);
        painter.windows.insert(
            ID,
            Window {
                renderer,
                subscriber: 0,
                px: (width, height),
                size: Arc::new(Mutex::new(grid)),
                frame: Vec::new(),
                gpu: Some(Box::new(gpu)),
                owed: true,
            },
        );
        let capture = |painter: &mut Painter| {
            let (reply, answer) = mpsc::channel();
            painter.handle(Request::Capture { id: ID, reply });
            answer
                .recv()
                .expect("the painter answers")
                .expect("a picture")
        };
        let empty = capture(&mut painter);
        assert_eq!((empty.width, empty.height), (width, height));
        assert_eq!(pixel(&empty, width / 2, height / 2), BACKGROUND);
        assert!(
            !painter.windows[&ID].owed,
            "the capture painted what was owed"
        );

        let frame = vec![Op::Clear, band(1, 1, BODY, grid.0)];
        painter.handle(Request::Draw {
            id: ID,
            ops: frame.clone(),
        });
        assert!(painter.windows[&ID].owed, "a drawn frame is owed a paint");
        painter.paint_owed();
        assert!(
            !painter.windows[&ID].owed,
            "painted when the thread is idle"
        );
        let image = capture(&mut painter);
        let cpu = render_as(frame, width, height);
        assert_eq!(image.grid, cpu.grid);
        assert_eq!(image.row_tops, cpu.row_tops);
        let x = width / 2;
        for y in [
            0,
            image.row_tops[1],
            image.row_tops[2] - 1,
            image.row_tops[2],
        ] {
            assert_eq!(pixel(&image, x, y), pixel(&cpu, x, y), "pixel row {y}");
        }
        assert_eq!(pixel(&image, x, image.row_tops[1]), BODY);
        assert_eq!(pixel(&image, x, 0), BACKGROUND);
    }

    /// A painter holding one headless window (the CPU painter's), numbered 7.
    fn painter_with_a_window() -> Painter {
        let mut painter = Painter {
            families: default_families(),
            defaults: RenderDefaults::default(),
            windows: HashMap::new(),
            installed: HashMap::new(),
        };
        let renderer = painter.renderer(1.0);
        painter.windows.insert(
            7,
            Window {
                renderer,
                subscriber: 0,
                px: (400, 203),
                size: Arc::new(Mutex::new((1, 1))),
                frame: Vec::new(),
                #[cfg(feature = "gui-gpu")]
                gpu: None,
                #[cfg(feature = "gui-gpu")]
                owed: false,
            },
        );
        painter
    }

    /// The thread's loop as the process exits (ADR-798): a request that arrives once the exit
    /// gate is shut is not handled — the window it would close stays, undropped, in the
    /// painter the loop hands back, which is never dropped either (`ManuallyDrop`) — where
    /// the same request with the gate open closes the window. Dropping a window the GPU
    /// draws at that moment destroyed its device under the driver's own exit handler.
    #[test]
    fn a_request_after_the_exit_gate_shut_drops_nothing() {
        let (sender, requests) = mpsc::channel();
        sender.send(Request::Close { id: 7 }).unwrap();
        let kept = serve_requests(&requests, painter_with_a_window(), || None::<()>);
        assert!(kept.windows.contains_key(&7), "the window was dropped");

        // the gate open: the request is handled, and the loop ends when nobody can send
        sender.send(Request::Close { id: 7 }).unwrap();
        drop(sender);
        let kept = serve_requests(&requests, painter_with_a_window(), || Some(()));
        assert!(kept.windows.is_empty(), "the window was not closed");
    }

    /// `ops` as a `w`×`h` window with the default font and no inset paints them on the CPU.
    #[cfg(feature = "gui-gpu")]
    fn render_as(ops: Vec<Op>, w: u32, h: u32) -> FrameImage {
        let spec = RenderSpec {
            size: Some((w, h)),
            bg: Some(BACKGROUND),
            ..RenderSpec::default()
        };
        ask(|reply| Request::Render { ops, spec, reply }).expect("the offscreen painter answers")
    }

    /// A glyph's ink lands inside its cell: an `M` on row 1, column 2 darkens pixels in
    /// that cell and nowhere in the cells around it.
    #[test]
    fn a_glyph_inks_inside_its_cell() {
        let text = Op::Text {
            row: 1,
            col: 2,
            s: "M".into(),
            face: Face {
                fg: Some([255, 255, 255]),
                ..Face::default()
            },
        };
        let image = render(vec![Op::Clear, text], 6.0);
        let (cell_w, cell_h) = image.cell;
        let inked = |x0: u32, y0: u32| {
            (y0..y0 + cell_h)
                .flat_map(|y| (x0..x0 + cell_w).map(move |x| (x, y)))
                .filter(|&(x, y)| pixel(&image, x, y) != BACKGROUND)
                .count()
        };
        let (x, y) = (6 + 2 * cell_w, cell_h);
        assert!(inked(x, y) > 10, "the M left no ink in its cell");
        assert_eq!(inked(x - cell_w, y), 0, "ink in the cell before");
        assert_eq!(inked(x + cell_w, y), 0, "ink in the cell after");
        assert_eq!(inked(x, y - cell_h), 0, "ink in the cell above");
        assert_eq!(inked(x, y + cell_h), 0, "ink in the cell below");
    }

    // ---- the seam (ADR-610) ---------------------------------------------------------

    const ABOVE: [u8; 3] = [40, 40, 200];
    const MODE: [u8; 3] = [200, 200, 40];
    const ECHO: [u8; 3] = [40, 200, 200];

    /// A `w`×`h` picture at font size `px` (line height 1.4, inset 6) of `ops`.
    fn render_at(ops: Vec<Op>, w: u32, h: u32, px: f32) -> FrameImage {
        let spec = RenderSpec {
            size: Some((w, h)),
            inset: Some(6.0),
            bg: Some(BACKGROUND),
            px: Some(px),
            line_height: Some(1.4),
            ..RenderSpec::default()
        };
        ask(|reply| Request::Render { ops, spec, reply }).expect("the offscreen painter answers")
    }

    /// An editor's frame on a `cols`×`rows` grid with the seam at its mode line: a header
    /// band on row 0 (columns 1..4 only, so it does not bleed and its top shows), the body
    /// rows, the body's last row in its own colour (what the seam's gap must carry), the
    /// mode line on the seam row and the echo area on the last row.
    fn editor_frame(cols: u16, rows: u16, top_band: bool) -> Vec<Op> {
        let seam = rows - 2;
        vec![
            Op::Clear,
            Op::Seam {
                row: Some(seam),
                top_band,
            },
            Op::Rect {
                row: 0,
                col: 1,
                w: 3,
                h: 1,
                face: Face {
                    bg: Some(HEADER),
                    ..Face::default()
                },
                radius: 0.0,
            },
            band(1, seam - 2, BODY, cols),
            band(seam - 1, 1, ABOVE, cols),
            band(seam, 1, MODE, cols),
            band(rows - 1, 1, ECHO, cols),
        ]
    }

    /// THE LAYOUT PROPERTY, over every window height in one row's span and two font sizes,
    /// with row 0 a band and not: the last row ends exactly at the bottom inset; row 0 starts
    /// at y = 0 with the band and at the inset without; the leftover is painted by the row
    /// above the seam, so no pixel row of the window is left bare; and the hit-test gives the
    /// centre of every row back to that row, on both sides of the seam.
    #[test]
    fn the_seam_holds_the_leftover_at_every_height() {
        let x = 200u32;
        for px in [15.0f32, 21.0] {
            let cell_h = render_at(vec![Op::Clear], 400, 300, px).cell.1;
            for h in 300..300 + cell_h {
                for top_band in [true, false] {
                    // the grid for this layout: the seam op decides the top margin
                    let probe = vec![
                        Op::Clear,
                        Op::Seam {
                            row: None,
                            top_band,
                        },
                    ];
                    let (cols, rows) = render_at(probe, 400, h, px).grid;
                    let image = render_at(editor_frame(cols, rows, top_band), 400, h, px);
                    let at = |y: u32| pixel(&image, x, y);
                    let what = format!("px {px}, h {h}, top band {top_band}");
                    let tops = &image.row_tops;
                    let seam = rows - 2;
                    assert_eq!(image.seam, Some(seam), "{what}");
                    assert_eq!(tops.len(), rows as usize + 1, "{what}");
                    // the bottom: the last row ends on the inset, the inset is the echo's
                    assert_eq!(tops[rows as usize], h - 6, "{what}");
                    assert_eq!(at(h - 7), ECHO, "{what}");
                    assert_eq!(at(h - 6), ECHO, "{what}: the inset is bled echo");
                    assert_eq!(at(h - 1), ECHO, "{what}");
                    assert_eq!(at(h - 7 - cell_h), MODE, "{what}");
                    // the top: row 0 at y = 0 with a band, at the inset without
                    let top = if top_band { 0 } else { 6 };
                    assert_eq!(tops[0], top, "{what}");
                    assert_eq!(image.origin.1, top, "{what}");
                    let header_x = 6 + 2 * image.cell.0;
                    assert_eq!(pixel(&image, header_x, top), HEADER, "{what}");
                    if !top_band {
                        // the margin is the window's, above the header too: a band one row
                        // tall does not bleed up
                        assert_eq!(pixel(&image, 6, top - 1), BACKGROUND, "{what}");
                        assert_eq!(pixel(&image, header_x, 0), BACKGROUND, "{what}");
                        assert_eq!(pixel(&image, header_x, top - 1), BACKGROUND, "{what}");
                    }
                    // rows above the seam are top-anchored, the gap sits at the seam
                    for k in 0..seam as usize {
                        assert_eq!(tops[k], top + k as u32 * cell_h, "{what}: row {k}");
                    }
                    let gap_from = tops[seam as usize - 1] + cell_h;
                    let gap_to = tops[seam as usize];
                    assert!(gap_to - gap_from < cell_h, "{what}");
                    for y in gap_from..gap_to {
                        assert_eq!(at(y), ABOVE, "{what}: the gap at y {y}");
                    }
                    // no bare pixel row anywhere down the middle of the window below the
                    // header (which is three columns wide, so that its top shows)
                    for y in tops[1]..h {
                        assert_ne!(at(y), BACKGROUND, "{what}: bare window at y {y}");
                    }
                    // the hit-test inverts the same map
                    let mut renderer = Renderer::new(1.0, default_families(), px);
                    renderer.set_line_height(1.4);
                    renderer.set_inset(6.0);
                    renderer.set_layout(rows::Layout {
                        seam: Some(seam),
                        top_band,
                        partial: false,
                    });
                    for k in 0..rows as usize {
                        let centre = (tops[k] + tops[k + 1]) as f64 / 2.0;
                        let position = winit::dpi::PhysicalPosition::new(x as f64, centre);
                        let (_, row) =
                            super::super::px_to_cell(position, &renderer, 400, h as usize);
                        assert_eq!(row as usize, k, "{what}: the centre of row {k}");
                    }
                }
            }
        }
    }

    /// No seam is the old layout exactly: rows from the top edge, the leftover under the
    /// last row (other programs are untouched by ADR-610).
    #[test]
    fn without_a_seam_the_leftover_stays_under_the_last_row() {
        let image = render_at(vec![Op::Clear], 400, 307, 15.0);
        let cell_h = image.cell.1;
        let rows = image.grid.1 as u32;
        assert_eq!(image.seam, None);
        assert_eq!(
            image.row_tops,
            (0..=rows).map(|k| k * cell_h).collect::<Vec<_>>()
        );
    }

    const NEXT: [u8; 3] = [230, 120, 30];
    const NEXT_INK: [u8; 3] = [250, 250, 250];

    /// The next line of the body, on the seam's row: its background and ink tall enough to
    /// reach the top of the cell ("Ég|" — an accent over a capital, a bar to the top).
    fn next_line(seam: u16, cols: u16) -> Vec<Op> {
        vec![
            band(seam, 1, NEXT, cols),
            Op::Text {
                row: seam,
                col: 2,
                s: "Ég|ÉÉ|Ég".into(),
                face: Face {
                    fg: Some(NEXT_INK),
                    ..Face::default()
                },
            },
        ]
    }

    /// ADR-615, over every window height in one row's span and two font sizes: with the
    /// body's next line in an `AboveSeam` group, a strip under half a row is the phase-1
    /// picture exactly (and not `:partial` to the hit-test); from half a row up it is EXACTLY the top of that
    /// line as it paints with no seam at all (the same pixel rows, the same pixels — so its
    /// ink is there, clipped, not squashed or moved); everything above the strip and from the
    /// seam's row down is the phase-1 picture (nothing of the group leaks into the mode line
    /// or the echo area); and the hit-test gives the strip to the seam's row, flagged.
    #[test]
    fn the_strip_shows_the_next_line_from_half_a_row_at_every_height() {
        for px in [15.0f32, 21.0] {
            let cell_h = render_at(vec![Op::Clear], 400, 300, px).cell.1;
            let mut ink_seen = false;
            // (a height whose strip shows the line, one whose strip is too short to)
            let mut halves_seen = (false, false);
            for h in 300..300 + cell_h {
                let (cols, rows) = render_at(vec![Op::Clear], 400, h, px).grid;
                let seam = rows - 2;
                let seam_op = Op::Seam {
                    row: Some(seam),
                    top_band: true,
                };
                let chrome = |ops: &mut Vec<Op>| {
                    ops.push(band(seam, 1, MODE, cols));
                    ops.push(band(rows - 1, 1, ECHO, cols));
                };
                // phase 1: the body's last row stretched through the gap
                let mut phase1 = vec![Op::Clear, seam_op.clone(), band(0, seam, BODY, cols)];
                chrome(&mut phase1);
                // phase 2: the next line painted into it
                let mut phase2 = vec![
                    Op::Clear,
                    seam_op.clone(),
                    band(0, seam, BODY, cols),
                    Op::AboveSeam {
                        ops: next_line(seam, cols),
                    },
                ];
                chrome(&mut phase2);
                // the reference: the same body and next line with no seam — uniform rows
                let mut reference = vec![Op::Clear, band(0, seam, BODY, cols)];
                reference.extend(next_line(seam, cols));
                let (one, two, flat) = (
                    render_at(phase1, 400, h, px),
                    render_at(phase2, 400, h, px),
                    render_at(reference, 400, h, px),
                );
                let what = format!("px {px}, h {h}");
                assert_eq!(two.row_tops, one.row_tops, "{what}: the rows do not move");
                let strip_top = one.row_tops[seam as usize - 1] + cell_h;
                let strip_bottom = one.row_tops[seam as usize];
                assert_eq!(strip_top, flat.row_tops[seam as usize], "{what}");
                let row = |image: &FrameImage, y: u32| {
                    let from = (y * image.width * 4) as usize;
                    image.rgba[from..from + (image.width * 4) as usize].to_vec()
                };
                // the rule: the next line shows only in a strip at least half a row tall; under
                // that the strip is phase 1, pixel for pixel
                let shown = (strip_bottom - strip_top) * 2 >= cell_h;
                halves_seen.0 |= shown;
                halves_seen.1 |= !shown && strip_bottom > strip_top;
                for y in 0..h {
                    let in_strip = shown && (strip_top..strip_bottom).contains(&y);
                    let want = if in_strip { &flat } else { &one };
                    assert!(
                        row(&two, y) == row(want, y),
                        "{what}: pixel row {y} ({})",
                        if in_strip { "the strip" } else { "outside it" }
                    );
                    if in_strip {
                        ink_seen |= (0..400).any(|x| pixel(&two, x, y) == NEXT_INK);
                    }
                }
                // the hit-test: the strip is the seam's row, flagged; the mode line is not
                let mut renderer = Renderer::new(1.0, default_families(), px);
                renderer.set_line_height(1.4);
                renderer.set_inset(6.0);
                renderer.set_layout(rows::frame_layout(&[
                    seam_op.clone(),
                    Op::AboveSeam { ops: Vec::new() },
                ]));
                let map = renderer.rows(400, h as usize);
                for y in strip_top..strip_bottom {
                    let position = winit::dpi::PhysicalPosition::new(50.0, y as f64 + 0.5);
                    let (_, cell_row) =
                        super::super::px_to_cell(position, &renderer, 400, h as usize);
                    if shown {
                        assert_eq!(cell_row, seam, "{what}: strip pixel {y}");
                        assert!(map.in_strip(y as f64 + 0.5), "{what}: strip pixel {y}");
                    } else {
                        assert_eq!(cell_row, seam - 1, "{what}: phase-1 strip pixel {y}");
                        assert!(!map.in_strip(y as f64 + 0.5), "{what}: strip pixel {y}");
                    }
                }
                let below = strip_bottom as f64 + 0.5;
                assert!(!map.in_strip(below), "{what}");
                assert!(!map.in_strip(strip_top as f64 - 0.5), "{what}");
            }
            assert!(ink_seen, "px {px}: some strip showed the next line's ink");
            assert_eq!(halves_seen, (true, true), "px {px}: both sides of the rule");
        }
    }
}
