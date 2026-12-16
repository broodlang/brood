//! GPU render target for the GUI window (the `gui-gpu` feature), on wgpu.
//!
//! Replaces the CPU softbuffer present + per-pixel blit with two instanced-quad
//! pipelines. Every op becomes quads: a solid-fill op (Clear / Rect / FRect / VSpans /
//! Cells / CellsRgb / Quad, a text op's cell background, a cursor, an underline) a
//! coloured quad, a glyph or a `Sprite` a textured one. The quads are drawn in op order
//! in **batches** — a run of consecutive solids is one instanced draw, a run of textured
//! quads from the same texture another — so a frame costs a handful of draw calls
//! whatever its op count, and a sprite drawn after a rect lands on top of it, as the CPU
//! painter's op order promises. Glyphs share one texture (an atlas the rasterised
//! clusters are packed into as they first appear), so a page of text is one batch, not
//! one draw per glyph. The swapchain presents MAILBOX by default (low latency, no
//! tearing), FIFO under `{:vsync true}`, and IMMEDIATE only under `{:vsync false}`, so a
//! sim that asks can still run at the rate its work allows (ADR-440).
//!
//! The op walk mirrors the CPU painter's (`paint::render_ops`) arm for arm — the same
//! grid origin, the same scroll shift, the same region metrics and clip band, the same
//! cursor geometry — so a frame lands on the same pixels whichever target paints it. A
//! rounded or sub-cell rect is a signed-distance field in the fragment shader, the same
//! 1 px coverage ramp `fill_rrect` computes per pixel; a clip band is a per-instance rect
//! the fragment shader discards outside of. Text is subpixel (LCD) where the CPU path's
//! would be — `gui-text-aa!`, `:auto` meaning at a 1× scale — in one pass with dual-source
//! blending where the adapter has it (the second fragment output is each channel's
//! coverage, `fs_tex_lcd`), else in three, one colour channel each (`LcdText`). The
//! blending otherwise matches: text and translucent geometry are drawn through an sRGB view
//! of the frame and blend in linear light, text with its alpha corrected to the encoded
//! lerp's weight and lifted by the contrast setting (`fs_tex_linear`, the CPU's `TextInk`,
//! ADR-611).
//!
//! A frame is re-walked, but not re-shaped: a text run's quads are kept and replayed
//! while it repeats (`RunCache`), an unchanged memoised fragment's instances are pushed
//! whole without walking its ops (`FragmentCache`, ADR-482), and the instance buffers are
//! written only where they changed (`changed_span`) — the GPU's answer to the CPU
//! painter's row diff.
//!
//! This module is MECHANISM only. It knows a quad, a texture, a UV rect, a tint and an
//! angle; what a sprite sheet is, how a line is a thin quad at an angle, which frame an
//! animation is on, are Brood (`std/gui.blsp` and the engine above it).
//!
//! wgpu, not OpenGL: the runtime is meant to run on Windows and macOS as well as Linux,
//! and the GLES 3.0 context the first prototype requested exists on neither (CGL is
//! desktop-GL only and deprecated; Windows needs ANGLE). wgpu picks Vulkan / Metal / DX12
//! per platform behind one code path — and is what an in-browser build would draw with.
//!
//! The children: `shaders` (the WGSL), `pipelines` (the shared pipeline builder and blend
//! states), `setup` (surface, device and pipeline assembly), `instances` (the growable
//! instance buffers and their diff), `frame_builder` (the frame's quads and batches),
//! `atlas` (the glyph atlas), `run_cache` and `fragment_cache` (the reuse), `text_runs`
//! (shaping a text run), `expand` (the op walk), `passes` (the render passes), `effects`
//! (lights, post-processing and particles), `scenes` (the 3D meshes and the `[:scene …]`
//! op, ADR-786) and `frame_dump` (the readback).

// the fit the shaped lights are lit and reflected by (ADR-896)
mod area_lights;
mod atlas;
mod auto_exposure;
mod bloom;
mod cords;
mod depth_of_field;
mod effects;
mod environment;
mod expand;
mod fibres;
mod finish;
mod fog;
mod fragment_cache;
mod frame_builder;
mod frame_dump;
mod instances;
mod local_exposure;
mod motion_blur;
mod passes;
mod pipelines;
// the pipelines' compiled code kept on disk between runs (ADR-953)
mod pipeline_cache;
mod run_cache;
mod scene_timer;
// the push-out net's count read back (ADR-839)
mod push_outs;
// a pressed draw's posed vertices read back for a probe (ADR-841)
mod displacement_reader;
mod gtao;
// the sky through the hair (ADR-958)
mod hair_sky;
mod posed_reader;
// the GPU programs a package brings (ADR-984)
mod programs;
mod resident_maps;
mod scenes;
mod setup;
mod shaders;
// the soft shadows from a screen-space mask (ADR-957)
mod shadow_mask;
mod ssgi;
mod ssr;
mod subsurface;
mod temporal;
mod text_runs;

#[cfg(test)]
mod reuse_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use setup::hardware_adapters;

use atlas::*;
use effects::*;
use expand::*;
use fragment_cache::*;
use frame_builder::*;
use frame_dump::*;
use instances::*;
use passes::*;
use pipelines::*;
use run_cache::*;
use scenes::*;
use setup::*;
use shaders::*;

use std::collections::HashMap;
use std::rc::Rc;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::Window;

use unicode_segmentation::UnicodeSegmentation;

use crate::host::gui::backend::{
    CURSOR_FG, Renderer, RowMap, caret_cells, caret_glyph, cursor_rim, holds_blinking_caret,
    luminance, paint_stall_ms, snap_hairline, text_px_width, text_units, unit_cells,
};
use crate::host::gui::effects::{EmitterStep, FrameEffects};
use crate::host::gui::{Align, CursorStyle, Face, MAX_PARTICLES, Op, TextureFilter};
// A raw tab advances to the next SCREEN stop of the fixed `TAB_WIDTH`, as the CPU painter's
// does (`backend.rs`): the painter cannot read a program's `*tab-width*` (ADR-537), so a
// program that wants its own width expands tabs before it paints (`string/expand-tabs`).
use crate::host::text_width::{TAB_WIDTH, cluster_cells, cluster_cells_at};

/// Which texture a run of textured quads samples: a glyph-atlas page, or a texture the
/// app uploaded for its sprites.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TexKey {
    Atlas(usize),
    User(u32),
    /// A picture an `[:image …]` op drew, at one size (`PictureTextures`, ADR-686).
    Picture(u32),
    /// The picture the frame's `n`th `[:scene …]` op rendered (ADR-786).
    Scene(u32),
    /// What the frame's `n`th `[:gpu …]` op shows (ADR-984).
    Work(u32),
}

/// A texture the app uploaded, bound for the textured pipeline.
struct GpuTexture {
    bind_group: wgpu::BindGroup,
    /// The texture itself, for a mesh material to sample (ADR-786).
    view: wgpu::TextureView,
    /// What `view` views, to copy its levels out of.
    texture: wgpu::Texture,
    /// A large mipmapped texture's whole chain, whose finest levels the device holds only while a
    /// draw asks for them (ADR-969).
    chain: Option<Box<resident_maps::ResidentChain>>,
    /// How its sprites sample it (ADR-783): a smooth texture is bound with the linear
    /// sampler and its texels are premultiplied, so its quads draw in `sprite_mode`'s mode.
    filter: TextureFilter,
}

/// The textured shader's mode for a sprite of a texture filtered `filter`: 0, a straight
/// colour texel, for a nearest one; 5, a premultiplied texel the shader turns back to
/// straight alpha after the filter has mixed it, for a smooth one (ADR-783).
fn sprite_mode(filter: TextureFilter) -> u32 {
    match filter {
        TextureFilter::Nearest | TextureFilter::Data => 0,
        TextureFilter::Smooth | TextureFilter::Coverage | TextureFilter::Colour => 5,
    }
}

/// `rgba` (straight-alpha RGBA bytes) with each colour channel multiplied by its alpha,
/// rounded — what a smooth texture keeps on the device, so the linear sampler mixes colour
/// weighted by coverage and a transparent texel's colour cannot fringe an edge (ADR-783).
fn premultiplied(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for [red, green, blue, alpha] in rgba.as_chunks::<4>().0 {
        let scale = |channel: &u8| ((*channel as u32 * *alpha as u32 + 127) / 255) as u8;
        out.extend_from_slice(&[scale(red), scale(green), scale(blue), *alpha]);
    }
    out
}

/// The textures `[:image …]` ops drew (ADR-686): each picture uploaded once per size it is
/// drawn at — already resampled to exactly those pixels, so the nearest sampler maps texel
/// to pixel — and the least recently used freed past a byte budget. A memoised fragment
/// replaying a picture's quads does not touch its entry, so the budget, not a frame's use,
/// decides what goes; a free bumps `texture_generation`, which makes every fragment expand
/// (and touch its pictures) again.
#[derive(Default)]
struct PictureTextures {
    textures: HashMap<u32, GpuTexture>,
    by_size: HashMap<([u8; 16], u32, u32), (u32, u64)>,
    bytes: usize,
    clock: u64,
    next_id: u32,
}

/// What one window keeps uploaded for its pictures, in bytes.
const PICTURE_TEXTURE_BUDGET: usize = 128 * 1024 * 1024;

/// How a device draws subpixel (LCD) text: in ONE pass with dual-source blending (each
/// channel weighed by its own coverage, `LCD_BLEND`), or in three, one per colour channel
/// under a write mask (`fs_tex_lcd_red` / `_green` / `_blue`) — the same result over any
/// destination, two more draws per run of LCD glyphs, and no adapter feature needed.
enum LcdText {
    DualSource(wgpu::RenderPipeline),
    PerChannel([wgpu::RenderPipeline; 3]),
}

/// Where a `GpuWindow`'s frames are drawn: the window's swapchain, or — for a headless
/// window drawn by the GPU (`BROOD_GUI_HEADLESS=gpu`, ADR-798) and the harness that checks
/// the GPU path on a real device, both with no window on anyone's screen — one texture of
/// the size and format a window would have. Field order matters: the surface was created
/// from the window's raw handles, so it must drop before the window — Rust drops fields in
/// declaration order.
enum Target {
    Window {
        surface: wgpu::Surface<'static>,
        window: Rc<Window>,
    },
    Offscreen {
        texture: wgpu::Texture,
    },
}

/// One open window's GPU state: the wgpu surface + device, the two instanced-quad
/// pipelines, the glyph atlas and the app's textures. Lives on the GUI thread. The target
/// comes first: it must drop before the device it was configured on.
pub struct GpuWindow {
    target: Target,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    configured: (u32, u32),
    /// An offscreen target's last frame on the queue (ADR-922): the next waits for it before it
    /// is submitted, as a window's swapchain (`desired_maximum_frame_latency` 1) holds the loop
    /// to the card. Without it a headless loop handed the card a frame a tick however long each
    /// took, the queue grew, and the scene timer's read-backs came back for one frame in forty.
    in_flight: Option<wgpu::SubmissionIndex>,
    /// The last paint was skipped because the swapchain had no image in time (`Timeout`),
    /// not because the window is hidden: the frame is still owed, so the window asks for
    /// another paint ([`GpuWindow::take_retry`]). An occluded window owes nothing.
    retry: bool,
    /// Swapchain timeouts in a row. Only the first asks for another paint: the acquire that
    /// times out has already blocked the GUI thread for wgpu's frame timeout, and a window
    /// that keeps timing out (hidden behind a vsync'd swapchain where nothing paces it) would
    /// otherwise hold every other window up a second at a time. The next frame the app draws
    /// tries again; a successful acquire resets the count.
    timeouts: u32,
    viewport_buffer: wgpu::Buffer,
    viewport_bind_group: wgpu::BindGroup,
    solid_pipeline: wgpu::RenderPipeline,
    /// The solid pipeline into the swapchain's sRGB view, for translucent and
    /// anti-aliased geometry (linear-light blending); `None` when the surface cannot be
    /// viewed in a second format, and then every quad blends in the encoded space.
    solid_linear_pipeline: Option<wgpu::RenderPipeline>,
    /// That sRGB view's format.
    linear_format: Option<wgpu::TextureFormat>,
    solid_instances: InstanceBuffer,
    tex_pipeline: wgpu::RenderPipeline,
    /// How subpixel text is drawn on this device (`LcdText`); `None`, should the driver reject
    /// both ways, draws every glyph grey.
    lcd: Option<LcdText>,
    /// The text pipelines into the sRGB view (`fs_tex_linear`, `fs_tex_lcd_linear` …): glyphs
    /// blend in linear light with the encoded lerp's weight, as the CPU painter's `TextInk`
    /// (ADR-611). `None` with no sRGB view, and then text blends in the encoded space.
    tex_linear_pipeline: Option<wgpu::RenderPipeline>,
    lcd_linear: Option<LcdText>,
    tex_layout: wgpu::BindGroupLayout,
    tex_instances: InstanceBuffer,
    sampler: wgpu::Sampler,
    /// The linear sampler a texture uploaded `{:filter :smooth}` is bound with (ADR-783).
    smooth_sampler: wgpu::Sampler,
    atlas: Vec<AtlasPage>,
    /// Cluster+face+px key → its atlas slot; `None` for a cluster that rasterised to
    /// nothing (or was too big for a page), remembered so it is not retried each frame.
    glyphs: HashMap<u64, Option<AtlasGlyph>>,
    /// A glyph of pixel-sized text (`:text-px` with `:px`, ADR-833) by its rasteriser key
    /// (font, glyph, size) → its atlas slot, as `glyphs`.
    px_glyphs: HashMap<cosmic_text::CacheKey, Option<AtlasGlyph>>,
    textures: HashMap<u32, GpuTexture>,
    /// The pictures `[:image …]` ops drew, each uploaded once per size it is drawn at.
    pictures: PictureTextures,
    viewport_layout: wgpu::BindGroupLayout,
    /// Lighting and post-processing, made the first time a frame asks for either.
    effects: Option<EffectsGpu>,
    /// The particle systems, made the first time a frame carries an emitter.
    particles: Option<ParticlesGpu>,
    /// The 3D meshes and the targets `[:scene …]` ops render into, made the first time a
    /// mesh is uploaded or a frame carries a scene (ADR-786).
    scenes: Option<MeshGpu>,
    /// The GPU programs' pipelines, and what each `[:gpu …]` op of the last frame keeps (ADR-984).
    programs: programs::Programs,
    works: Vec<Option<programs::Running>>,
    /// What `gui/posed` poses a stated scene with (ADR-954): scenes' passes of their own, on this
    /// device, lent the window's meshes for each call, so nothing a window's frames keep (their
    /// history, their lights, their reads) is touched. Made at the first call.
    posing: Option<MeshGpu>,
    /// The samples a pixel those scenes are drawn with: 8 where the adapter can, else 4
    /// (`scenes::scene_samples`, ADR-799).
    scene_samples: u32,
    /// Every text run the last frame drew, as quads — what a frame that repeats a run
    /// reuses instead of re-shaping it (`RunCache`, ADR-440).
    runs: RunCache,
    /// Every memoised fragment the last frame drew, as instances — what a frame that
    /// repeats one pushes whole instead of expanding it (`FragmentCache`, ADR-482).
    fragments: FragmentCache,
    /// Bumped by every texture upload and free: a fragment holding a sprite draws
    /// according to which textures exist, so it is part of the fragment key.
    texture_generation: u64,
    /// The most bytes of returning map levels written a frame (ADR-969).
    map_write_bytes: usize,
    /// Whether the run cache, the fragment cache and the partial instance upload are on —
    /// always, save in the headless harness, which draws one sequence both ways in one
    /// process.
    reuse: bool,
    /// Whether an unchanged fragment's quads are replayed (`expand_fragment`) — on with
    /// `reuse`; the harness turns it off alone, to compare replay against expansion with
    /// everything else the same.
    replay_fragments: bool,
    /// The last frame's fragment hits and misses (`FragmentCache`), read by the harness
    /// to see that a sequence it compares replayed anything at all.
    #[cfg(test)]
    last_fragments: (u32, u32),
}

impl Drop for GpuWindow {
    /// The device's pipeline cache let go with it (it is written after every frame that made
    /// a pipeline, so nothing is lost here).
    fn drop(&mut self) {
        pipeline_cache::close(&self.device);
    }
}

/// Whether a quad at `(x, y)` sized `w x h` could put any pixel inside a `fw x fh`
/// viewport.
///
/// The GPU would clip an off-screen quad away for free, but this path **buffers** every
/// quad before drawing — unlike the CPU painter, whose fills clip against the framebuffer
/// and cost nothing when off-screen. `Op::Cells` pushes one quad per live bit of a
/// caller-supplied bitboard, so without a cull a board far larger than the window grows
/// the instance buffer (60 bytes a quad) without bound instead of drawing nothing.
///
/// Written as a **positive** test on purpose: a frame is ordinary Brood data, so a
/// coordinate can be NaN, and every comparison against NaN is false. Phrased this way
/// that culls the quad; phrased as a negation it would buffer it.
fn quad_visible(x: f32, y: f32, w: f32, h: f32, fw: f32, fh: f32) -> bool {
    w > 0.0 && h > 0.0 && x + w > 0.0 && y + h > 0.0 && x < fw && y < fh
}

impl GpuWindow {
    /// Match the target to the current window size (called before each paint).
    pub fn resize(&mut self, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        if self.configured != (w, h) {
            self.config.width = w;
            self.config.height = h;
            match &mut self.target {
                Target::Window { surface, .. } => surface.configure(&self.device, &self.config),
                Target::Offscreen { texture } => {
                    *texture = offscreen_texture(&self.device, &self.config)
                }
            }
            self.configured = (w, h);
        }
    }

    /// Whether the last skipped paint is still owed (`retry`), clearing it: a frame skipped
    /// on a swapchain `Timeout` asks for another paint, or the image on screen stays the
    /// old one until something else draws.
    pub(crate) fn take_retry(&mut self) -> bool {
        std::mem::take(&mut self.retry)
    }

    /// The size the next frame is drawn at: the window's, or the offscreen texture's.
    fn target_size(&self) -> (u32, u32) {
        match &self.target {
            Target::Window { window, .. } => {
                let size = window.inner_size();
                (size.width.max(1), size.height.max(1))
            }
            Target::Offscreen { .. } => self.configured,
        }
    }

    /// The image to draw this frame into, and the swapchain image to present after —
    /// `None` for an offscreen target, which presents nothing. `None` altogether when the
    /// swapchain has no image to give (the frame is skipped).
    fn acquire(&mut self) -> Option<(wgpu::Texture, Option<wgpu::SurfaceTexture>)> {
        let surface = match &self.target {
            Target::Window { surface, .. } => surface,
            Target::Offscreen { texture } => return Some((texture.clone(), None)),
        };
        let frame_texture = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                // The swapchain went stale (a resize the OS has not told winit about yet,
                // a display change): reconfigure and try once more — nothing asks for
                // another paint, so a frame skipped here would leave the old image up.
                surface.configure(&self.device, &self.config);
                match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(t)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
                    _ => return None,
                }
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.timeouts += 1;
                self.retry = self.timeouts == 1;
                return None;
            }
            wgpu::CurrentSurfaceTexture::Occluded | wgpu::CurrentSurfaceTexture::Validation => {
                return None;
            }
        };
        self.timeouts = 0;
        Some((frame_texture.texture.clone(), Some(frame_texture)))
    }

    /// The offscreen target's last frame as RGB bytes, row by row (`read_frame`).
    #[cfg(test)]
    pub(crate) fn read_pixels(&self) -> Vec<u8> {
        self.frame_pixels()
            .expect("the offscreen frame reads back")
            .2
    }

    /// An offscreen target's last frame: its width, its height and its pixels as RGB bytes,
    /// row by row (`read_frame`) — what `gui/capture` hands back for a headless window the
    /// GPU draws (ADR-798). `None` for a window's swapchain, whose image is gone once
    /// presented, and when the device could not hand the frame back.
    pub(crate) fn frame_pixels(&self) -> Option<(u32, u32, Vec<u8>)> {
        let Target::Offscreen { texture } = &self.target else {
            return None;
        };
        let (w, h) = self.configured;
        read_frame(&self.device, &self.queue, texture, self.config.format, w, h)
            .map(|pixels| (w, h, pixels))
    }

    /// Turn the reuse (the run and fragment caches) on or off for this target alone — fragment
    /// replay with it.
    #[cfg(test)]
    pub(crate) fn set_reuse(&mut self, on: bool) {
        self.reuse = on;
        self.replay_fragments = on;
    }

    /// Turn fragment replay alone on or off, the run cache and partial upload as they are.
    #[cfg(test)]
    pub(crate) fn set_replay_fragments(&mut self, on: bool) {
        self.replay_fragments = on;
    }

    /// The last frame's fragment cache hits and misses.
    #[cfg(test)]
    pub(crate) fn last_fragments(&self) -> (u32, u32) {
        self.last_fragments
    }

    /// An empty `w`×`h` RGBA8 texture on the device, `mip_levels` levels deep, with the bind
    /// group the textured pipeline samples it through — by the nearest sampler, or the linear
    /// one for a smooth `filter`.
    fn create_texture(
        &self,
        w: u32,
        h: u32,
        filter: TextureFilter,
        mip_levels: u32,
    ) -> (wgpu::Texture, wgpu::BindGroup) {
        let sampler = match filter {
            TextureFilter::Nearest => &self.sampler,
            TextureFilter::Smooth
            | TextureFilter::Coverage
            | TextureFilter::Colour
            | TextureFilter::Data => &self.smooth_sampler,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: mip_levels.max(1),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                // (its levels copied to another of its size, ADR-969)
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        (texture, bind_group)
    }

    /// Write a straight-alpha RGBA bitmap into `texture` at `(x, y)` of its own size.
    fn write_rgba(&self, texture: &wgpu::Texture, x: u32, y: u32, rgba: &[u8], w: u32, h: u32) {
        self.write_level(texture, 0, rgba, w, h, (x, y));
    }

    /// Write an RGBA bitmap into mip level `level` of `texture`, at `at`.
    fn write_level(
        &self,
        texture: &wgpu::Texture,
        level: u32,
        rgba: &[u8],
        w: u32,
        h: u32,
        (x, y): (u32, u32),
    ) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }

    /// `gui-texture`: keep `rgba` (`w*h*4` straight-alpha bytes) on the device as texture
    /// `tex`, sampled per `filter` — a smooth texture premultiplied, for the linear sampler
    /// (ADR-783). A re-upload under a live handle replaces it, filter and all; a size that
    /// does not match the bytes is dropped (the Brood side validates, this is the backstop).
    pub fn upload_texture(&mut self, tex: u32, rgba: &[u8], w: u32, h: u32, filter: TextureFilter) {
        if w == 0 || h == 0 || rgba.len() as u64 != w as u64 * h as u64 * 4 {
            return;
        }
        match filter {
            // (data, ADR-817: its numbers as given, one level, read through the linear sampler)
            TextureFilter::Nearest | TextureFilter::Data => {
                let (texture, bind_group) = self.create_texture(w, h, filter, 1);
                self.write_rgba(&texture, 0, 0, rgba, w, h);
                self.keep_texture(tex, texture, bind_group, filter, None);
            }
            // with its mip chain, which a scene's meshes sample (`mesh::mip_chain`, as the CPU
            // painter keeps it)
            TextureFilter::Smooth | TextureFilter::Coverage | TextureFilter::Colour => {
                let coverage = (filter == TextureFilter::Coverage)
                    .then_some(crate::host::gui::mesh::COVERAGE_CUTOFF);
                let levels = if filter == TextureFilter::Colour {
                    crate::host::gui::mesh::colour_mip_chain(rgba, w, h)
                } else {
                    crate::host::gui::mesh::mip_chain(rgba, w, h, coverage)
                };
                let (texture, bind_group) =
                    self.create_texture(w, h, filter, levels.len() as u32 + 1);
                let levels: Vec<(Vec<u8>, u32, u32)> = std::iter::once((premultiplied(rgba), w, h))
                    .chain(
                        levels
                            .iter()
                            .map(|level| (premultiplied(&level.rgba), level.w, level.h)),
                    )
                    .collect();
                for (index, (rgba, w, h)) in levels.iter().enumerate() {
                    self.write_level(&texture, index as u32, rgba, *w, *h, (0, 0));
                }
                let chain = resident_maps::ResidentChain::of(levels);
                self.keep_texture(tex, texture, bind_group, filter, chain);
            }
        }
    }

    /// Keep `texture` as the app's texture `tex`.
    fn keep_texture(
        &mut self,
        tex: u32,
        texture: wgpu::Texture,
        bind_group: wgpu::BindGroup,
        filter: TextureFilter,
        chain: Option<Box<resident_maps::ResidentChain>>,
    ) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.textures.insert(
            tex,
            GpuTexture {
                bind_group,
                view,
                texture,
                chain,
                filter,
            },
        );
        self.texture_generation += 1;
    }

    /// The texture of `picture` at `width`×`height` for an `[:image …]` op (ADR-686): the
    /// one uploaded before at that size, or the picture resampled (through the renderer's
    /// `ScaledPictures`, which the CPU painter shares) and uploaded now. `None` past the
    /// device's largest texture.
    fn picture_texture(
        &mut self,
        renderer: &mut Renderer,
        picture: &std::sync::Arc<crate::host::picture::Picture>,
        width: u32,
        height: u32,
    ) -> Option<u32> {
        let largest = self.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > largest || height > largest {
            return None;
        }
        let pictures = &mut self.pictures;
        pictures.clock += 1;
        if let Some((id, used)) = pictures.by_size.get_mut(&(picture.key, width, height)) {
            *used = pictures.clock;
            return Some(*id);
        }
        // not resampled to this size yet (ADR-695): the stand-in's texture, at its own size —
        // the quad is drawn at the asked size, so the sampler stretches it until the exact
        // pixels land and `pictures_landed` makes every fragment expand again
        let scaled = renderer.pictures.get(picture, width, height);
        let scaled = scaled.image();
        let (width, height) = (scaled.width(), scaled.height());
        if width > largest || height > largest {
            return None;
        }
        let key = (picture.key, width, height);
        if let Some((id, used)) = self.pictures.by_size.get_mut(&key) {
            *used = self.pictures.clock;
            return Some(*id);
        }
        // resampled to exactly the drawn pixels already, so nearest maps texel to pixel
        let (texture, bind_group) = self.create_texture(width, height, TextureFilter::Nearest, 1);
        self.write_rgba(&texture, 0, 0, scaled.as_raw(), width, height);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let pictures = &mut self.pictures;
        let id = pictures.next_id;
        pictures.next_id = pictures.next_id.wrapping_add(1);
        pictures.textures.insert(
            id,
            GpuTexture {
                bind_group,
                view,
                texture,
                chain: None,
                filter: TextureFilter::Nearest,
            },
        );
        pictures.by_size.insert(key, (id, pictures.clock));
        pictures.bytes += width as usize * height as usize * 4;
        while pictures.bytes > PICTURE_TEXTURE_BUDGET && pictures.by_size.len() > 1 {
            let Some((oldest, (gone, _))) = pictures
                .by_size
                .iter()
                .filter(|(entry, _)| **entry != key)
                .min_by_key(|(_, (_, used))| *used)
                .map(|(entry, value)| (*entry, *value))
            else {
                break;
            };
            pictures.by_size.remove(&oldest);
            pictures.textures.remove(&gone);
            pictures.bytes -= oldest.1 as usize * oldest.2 as usize * 4;
        }
        self.texture_generation += 1;
        Some(id)
    }

    /// `gui-mesh`: keep `mesh` on the device under `handle` (ADR-786).
    pub fn upload_mesh(&mut self, handle: u32, mesh: &crate::host::gui::mesh::Mesh) {
        let (device, queue, samples) = (&self.device, &self.queue, self.scene_samples);
        self.scenes
            .get_or_insert_with(|| MeshGpu::new(device, queue, samples))
            .upload(device, queue, handle, mesh);
    }

    /// `gui/posed`: the stated `scene`'s `draws` as its posing pass places them (ADR-954), its
    /// meshes this window's: posed by scenes' passes of their own, the same pipelines a frame's,
    /// with nothing of the picture drawn (no light, no effect, a picture of 8 × 8), its posed
    /// vertices copied and read back before it answers. An error names a draw not posed (not
    /// pressed, or past the scene's draws) or a window with no mesh.
    pub fn posed(
        &mut self,
        scene: &crate::host::gui::mesh::Scene,
        draws: &[usize],
    ) -> Result<crate::host::gui::scene_posed::Posed, String> {
        let Some(window_scenes) = self.scenes.as_mut() else {
            return Err("this window has no mesh uploaded".to_string());
        };
        let (device, queue, samples) = (&self.device, &self.queue, self.scene_samples);
        let posing = self
            .posing
            .get_or_insert_with(|| MeshGpu::new(device, queue, samples));
        // (only what the posing reads: the picture's passes, and all they keep, left out)
        let stated = std::sync::Arc::new(crate::host::gui::mesh::Scene {
            x: 0.0,
            y: 0.0,
            w: 8.0,
            h: 8.0,
            lights: Vec::new(),
            probes: None,
            environment: None,
            ambient_occlusion: None,
            gtao: None,
            contact_shadows: None,
            ssr: None,
            ssgi: None,
            fog: None,
            depth_of_field: None,
            motion_blur: None,
            emitters: Vec::new(),
            auto_exposure: None,
            film_grain: None,
            chromatic_aberration: None,
            vignette: None,
            lens_flare: None,
            local_exposure: None,
            bloom: None,
            finish: None,
            accumulate: 1,
            cut: true,
            subsurface: false,
            temporal: false,
            ..scene.clone()
        });
        // (the window's meshes lent for the call, and given back whatever happens)
        std::mem::swap(&mut posing.meshes, &mut window_scenes.meshes);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gui/posed"),
        });
        posing.render(
            device,
            queue,
            &mut encoder,
            std::slice::from_ref(&stated),
            &self.textures,
            &self.tex_layout,
            &self.smooth_sampler,
            0,
        );
        queue.submit([encoder.finish()]);
        posing.after_submit();
        std::mem::swap(&mut posing.meshes, &mut window_scenes.meshes);
        // (its target kept for the next call: the ring and buffers made from the meshes, by their
        // uploads' serials, never a result: the contact depths are cleared every pass)
        let Some(LastPosed {
            posed: buffer,
            ranges,
            palette,
            palettes,
        }) = posing.last_posed.take()
        else {
            return Err("the scene posed nothing (no draw of it is pressed)".to_string());
        };
        let wanted: Vec<(usize, u32, u32)> = draws
            .iter()
            .map(|&draw| match ranges.get(draw).copied().flatten() {
                Some((start, count)) => Ok((draw, start, count)),
                None => Err(format!(
                    "draw {draw} is not posed (its material is not :deform, or the scene has {} draws)",
                    ranges.len()
                )),
            })
            .collect::<Result<_, _>>()?;
        // (each part copied into one read-back buffer: the draws' posed vertices, then the palettes)
        let mut parts: Vec<(&wgpu::Buffer, u64, u64)> = wanted
            .iter()
            .map(|&(_, start, count)| {
                (
                    &buffer,
                    u64::from(start) * POSED_BYTES,
                    u64::from(count) * POSED_BYTES,
                )
            })
            .collect();
        parts.extend(
            palettes
                .iter()
                .map(|&(start, count)| (&palette, u64::from(start) * 64, u64::from(count) * 64)),
        );
        let total: u64 = parts.iter().map(|&(_, _, size)| size).sum();
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gui/posed read-back"),
            size: total.max(4),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gui/posed copy"),
        });
        let mut at = 0u64;
        for &(source, offset, size) in &parts {
            if size > 0 {
                encoder.copy_buffer_to_buffer(source, offset, &read, at, size);
            }
            at += size;
        }
        queue.submit([encoder.finish()]);
        let slice = read.slice(..total.max(4));
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .map_err(|why| format!("the GPU did not finish: {why}"))?;
        receiver
            .recv()
            .map_err(|_| "the read-back was dropped".to_string())?
            .map_err(|why| format!("the read-back failed: {why}"))?;
        let view = slice
            .get_mapped_range()
            .map_err(|why| format!("the read-back could not be mapped: {why}"))?;
        let floats: Vec<f32> = view
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word))
            .collect();
        drop(view);
        read.unmap();
        let mut samples_out = Vec::with_capacity(wanted.len());
        let mut offset = 0usize;
        for &(draw, _, count) in &wanted {
            let words = count as usize * (POSED_BYTES as usize / 4);
            let mut positions = Vec::with_capacity(count as usize * 3);
            let mut normals = Vec::with_capacity(count as usize * 3);
            for vertex in floats[offset..offset + words].as_chunks::<20>().0 {
                positions.extend_from_slice(&vertex[0..3]);
                normals.extend_from_slice(&vertex[4..7]);
            }
            offset += words;
            samples_out.push(crate::host::gui::scene_posed::PosedSample {
                draw,
                positions,
                normals,
            });
        }
        let palettes_out = palettes
            .iter()
            .map(|&(_, count)| {
                let words = count as usize * 16;
                let palette = floats[offset..offset + words].to_vec();
                offset += words;
                palette
            })
            .collect();
        Ok(crate::host::gui::scene_posed::Posed {
            draws: samples_out,
            palettes: palettes_out,
        })
    }

    /// `gui-mesh-free`: drop mesh `handle` (a later draw naming it draws nothing).
    pub fn free_mesh(&mut self, handle: u32) {
        if let Some(scenes) = &mut self.scenes {
            scenes.meshes.remove(&handle);
        }
    }

    /// `gui-texture-free`: drop texture `tex` (a later `:sprite` naming it draws nothing).
    pub fn free_texture(&mut self, tex: u32) {
        self.textures.remove(&tex);
        self.texture_generation += 1;
    }

    /// The frame's `[:gpu …]` works done, each picture bound for the quad that shows it; what a
    /// work the frame no longer carries kept goes back.
    fn run_works(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        works: &[std::sync::Arc<crate::host::gui::gpu_program::Work>],
    ) {
        self.works.resize_with(works.len(), || None);
        for (work, running) in works.iter().zip(&mut self.works) {
            self.programs
                .prepare(&self.device, &self.queue, work, &[], running);
            if let Some(running) = running
                && running.shown.is_none()
            {
                running.shown = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("a gpu program's picture"),
                    layout: &self.tex_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(running.picture()),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.smooth_sampler),
                        },
                    ],
                }));
            }
            if let Some(running) = running {
                self.programs.encode(encoder, running);
            }
        }
    }

    /// A picture resampled off the GUI thread landed (ADR-695): a memoised fragment that drew
    /// its stand-in's texture expands again, and finds the exact size.
    pub fn pictures_landed(&mut self) {
        self.texture_generation += 1;
    }

    /// Draw one frame: expand the ops to quads in op order, upload, draw the batches,
    /// present. The cell pixel size and the grid origin come from the renderer — the
    /// same coordinate contract the CPU `paint` uses, so cell ops land on the same pixels
    /// whichever target paints them.
    pub(crate) fn paint(&mut self, frame: &[Op], renderer: &mut Renderer) -> Option<PaintTimes> {
        // `BROOD_GUI_TRACE=1` (or a `BROOD_STALL_MS` threshold): the same per-paint line the
        // CPU painter prints, split into this target's phases. Without it the GPU path —
        // the default in a `--with-gui-gpu` build — could not be measured at all.
        let trace = paint_stall_ms();
        let t0 = std::time::Instant::now();
        let (cw, ch) = (renderer.cell_w.max(1), renderer.cell_h.max(1));
        let (fw, fh) = self.target_size();
        self.resize(fw, fh);

        let (fwf, fhf) = (fw as f32, fh as f32);
        let mut fb = FrameBuilder::new(fwf, fhf);
        let (ox, _) = renderer.grid_origin(fw as usize, fh as usize);
        let grid = Grid {
            ox: ox as f32,
            rows: renderer.rows(fw as usize, fh as usize),
            cw: cw as f32,
            ch: ch as f32,
            scroll_dy: 0.0,
        };
        self.expand(&mut fb, renderer, frame, grid);
        let (run_hits, run_misses) = (self.runs.hits, self.runs.misses);
        let (fragment_hits, fragment_misses) = (self.fragments.hits, self.fragments.misses);
        #[cfg(test)]
        {
            self.last_fragments = (fragment_hits, fragment_misses);
        }
        self.runs.end_frame();
        self.fragments.end_frame();
        // The particles step once per paint, as the CPU painter's do; an emitter the frame
        // no longer carries still draws its last particles, at the end of the scene.
        let steps = renderer.emitters.step(frame);
        let fx = FrameEffects::of(frame);
        let at = fb.overlay_at.unwrap_or(fb.batches.len());
        let lingering: Vec<Batch> = steps
            .iter()
            .filter(|step| !step.present)
            .map(|step| Batch::Particles { id: step.id })
            .collect();
        let split = at + lingering.len();
        fb.batches.splice(at..at, lingering);
        let t_expand = std::time::Instant::now();

        self.queue.write_buffer(
            &self.viewport_buffer,
            0,
            as_bytes(&[fwf, fhf, contrast_exponent(renderer.text_contrast()), 0.0]),
        );
        let uploaded = self.solid_instances.upload_changed(
            &self.device,
            &self.queue,
            "solid instances",
            as_words(&fb.solids),
            self.reuse,
        ) + self.tex_instances.upload_changed(
            &self.device,
            &self.queue,
            "textured instances",
            &fb.texs,
            self.reuse,
        );
        if !steps.is_empty() {
            let format = self.config.format;
            self.particles
                .get_or_insert_with(|| {
                    ParticlesGpu::new(&self.device, format, &self.viewport_layout)
                })
                .sync(&self.device, &self.queue, &steps);
        }
        if fx.any() {
            self.prepare_effects(&fx, fw, fh);
        }
        let t_upload = std::time::Instant::now();

        let (frame_texture, surface_texture) = self.acquire()?;
        // acquiring the next swapchain image is where a vsync'd present waits for the display
        let t_acquire = std::time::Instant::now();
        let view = frame_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // The same image viewed as sRGB, for the geometry that blends in linear light.
        let linear_view = self.linear_format.map(|format| {
            frame_texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                ..Default::default()
            })
        });
        let bg = renderer.bg();
        let background = wgpu::Color {
            r: bg[0] as f64 / 255.0,
            g: bg[1] as f64 / 255.0,
            b: bg[2] as f64 / 255.0,
            a: 1.0,
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        // the frame's 3D scenes, each into its own target, before the passes that draw their
        // pictures (ADR-786); an accumulated still's rounds before the last each drawn and
        // submitted on their own, so each reads its own round's uniforms (ADR-869)
        let rounds = fb
            .scenes
            .iter()
            .map(|scene| scene.accumulate)
            .max()
            .unwrap_or(1)
            .max(1);
        if !fb.scenes.is_empty() {
            let sprites: Vec<u32> = fb
                .batches
                .iter()
                .filter_map(|batch| match batch {
                    Batch::Tex {
                        key: TexKey::User(tex),
                        ..
                    } => Some(*tex),
                    _ => None,
                })
                .collect();
            self.settle_maps(&fb.scenes, &sprites);
            let (device, queue, samples) = (&self.device, &self.queue, self.scene_samples);
            let scenes = self
                .scenes
                .get_or_insert_with(|| MeshGpu::new(device, queue, samples));
            // (offscreen, the auto exposure steps by the frame rate, ADR-905)
            scenes.offscreen = matches!(self.target, Target::Offscreen { .. });
            for round in 0..rounds - 1 {
                let mut round_encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("accumulated still's round"),
                    });
                scenes.render(
                    device,
                    queue,
                    &mut round_encoder,
                    &fb.scenes,
                    &self.textures,
                    &self.tex_layout,
                    &self.smooth_sampler,
                    round,
                );
                queue.submit([round_encoder.finish()]);
                // (each round's reads and timestamps let go as a frame's are)
                scenes.after_submit();
            }
            scenes.render(
                device,
                queue,
                &mut encoder,
                &fb.scenes,
                &self.textures,
                &self.tex_layout,
                &self.smooth_sampler,
                rounds - 1,
            );
        } else if let Some(scenes) = &mut self.scenes {
            // no scene this frame: their targets go back
            scenes.targets.clear();
        }
        self.run_works(&mut encoder, &fb.works);
        if let Some(particles) = &self.particles {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("particle step"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&particles.step_pipeline);
            for emitter in particles.emitters.values() {
                pass.set_bind_group(0, &emitter.step_group, &[]);
                pass.dispatch_workgroups(emitter.capacity.div_ceil(64), 1, 1);
            }
        }
        let passes = match self.effects.as_ref().and_then(|e| e.targets.as_ref()) {
            Some(targets) if fx.any() => {
                let effects = self.effects.as_ref().expect("targets are effects'");
                // the scene, lit, then the overlay: all into the scene texture
                // An effects frame blends in the encoded space throughout: its scene
                // target is one format, and the passes over it are light, not text.
                self.draw_pass(
                    &mut encoder,
                    &targets.scene,
                    None,
                    Some(background),
                    &fb.batches[..split],
                );
                if let Some(ambient) = fx.ambient {
                    let ambient = wgpu::Color {
                        r: ambient[0] as f64 / 255.0,
                        g: ambient[1] as f64 / 255.0,
                        b: ambient[2] as f64 / 255.0,
                        a: 1.0,
                    };
                    let mut pass =
                        render_pass(&mut encoder, "light map", &targets.light, Some(ambient));
                    pass.set_pipeline(&effects.light_pipeline);
                    pass.set_bind_group(0, &self.viewport_bind_group, &[]);
                    pass.set_vertex_buffer(0, effects.light_instances.buffer.slice(..));
                    pass.draw(0..4, 0..fx.lights.len() as u32);
                    drop(pass);
                    let mut pass = render_pass(&mut encoder, "lighting", &targets.scene, None);
                    pass.set_pipeline(&effects.multiply_pipeline);
                    pass.set_bind_group(0, &targets.multiply, &[]);
                    pass.draw(0..3, 0..1);
                }
                self.draw_pass(
                    &mut encoder,
                    &targets.scene,
                    None,
                    None,
                    &fb.batches[split..],
                );
                if fx.bloom.is_some() {
                    for (label, target, group, pipeline) in [
                        (
                            "bloom bright pass",
                            &targets.bloom_a,
                            &targets.bright,
                            &effects.bright_pipeline,
                        ),
                        (
                            "bloom blur across",
                            &targets.bloom_b,
                            &targets.across,
                            &effects.blur_pipeline,
                        ),
                        (
                            "bloom blur down",
                            &targets.bloom_a,
                            &targets.down,
                            &effects.blur_pipeline,
                        ),
                    ] {
                        let mut pass =
                            render_pass(&mut encoder, label, target, Some(wgpu::Color::BLACK));
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, group, &[]);
                        pass.draw(0..3, 0..1);
                    }
                }
                let mut pass = render_pass(&mut encoder, "final", &view, Some(wgpu::Color::BLACK));
                pass.set_pipeline(&effects.final_pipeline);
                pass.set_bind_group(0, &targets.composite, &[]);
                pass.draw(0..3, 0..1);
                drop(pass);
                1
            }
            _ => self.draw_pass(
                &mut encoder,
                &view,
                linear_view.as_ref(),
                Some(background),
                &fb.batches,
            ),
        };
        // (offscreen, one frame on the card at a time, as a window's swapchain allows, ADR-922)
        if let (Target::Offscreen { .. }, Some(before)) = (&self.target, self.in_flight.take()) {
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(before),
                timeout: None,
            });
        }
        let submitted = self.queue.submit(std::iter::once(encoder.finish()));
        if matches!(self.target, Target::Offscreen { .. }) {
            self.in_flight = Some(submitted);
        }
        let t_submit = std::time::Instant::now();
        // the scene timestamps and read-backs this frame wrote: read at a later frame
        if let Some(scenes) = self.scenes.as_mut() {
            scenes.after_submit();
        }
        // (the pipelines this frame made, kept on disk for the next run: `pipeline_cache`)
        pipeline_cache::save(&self.device);
        if let Some(path) = dump_path() {
            dump_frame(
                &self.device,
                &self.queue,
                &frame_texture,
                self.config.format,
                fw,
                fh,
                frame_tag(frame),
                rounds,
                path,
            );
        }
        if let Some(surface_texture) = surface_texture {
            // Paced by the compositor (ADR-726): asked only now, with a frame really going
            // out — a frame callback asked for a paint that presents nothing would never
            // come, and winit would hold every later redraw for it.
            // (an offscreen target presents nothing, and has no surface texture to)
            if let Target::Window { window, .. } = &self.target {
                window.pre_present_notify();
            }
            self.queue.present(surface_texture);
        }
        let t_present = std::time::Instant::now();
        let micros =
            |a: std::time::Instant, b: std::time::Instant| b.duration_since(a).as_micros() as u64;
        let times = PaintTimes {
            encode_us: micros(t0, t_expand),
            upload_us: micros(t_expand, t_upload),
            acquire_us: micros(t_upload, t_acquire),
            submit_us: micros(t_acquire, t_submit),
            present_us: micros(t_submit, t_present),
        };
        if let Some(ms) = trace
            && t_present.duration_since(t0).as_millis() >= ms
        {
            // runs: text runs replayed / shaped; frags: memoised fragments pushed whole / expanded; up: instance bytes written (a frame that
            // changed one line writes that line's tail, not the page); passes: render
            // passes (more than one only where an app's textures or particles and text interleave); lcd:
            // how this device draws subpixel text (`LcdText`).
            let lcd = match &self.lcd {
                Some(LcdText::DualSource(_)) => "dual-source",
                Some(LcdText::PerChannel(_)) => "per-channel",
                None => "none",
            };
            eprintln!(
                "[gui-paint-gpu] {}us: fb={fw}x{fh} ops={} batches={} passes={passes} \
                 runs={run_hits}/{} frags={fragment_hits}/{} up={uploaded}B lcd={lcd} | encode={}us \
                 upload={}us acquire={}us submit={}us present={}us",
                micros(t0, t_present),
                frame.len(),
                fb.batches.len(),
                run_hits + run_misses,
                fragment_hits + fragment_misses,
                times.encode_us,
                times.upload_us,
                times.acquire_us,
                times.submit_us,
                times.present_us,
            );
            // the card's own time on the scenes of a frame a few before this one (ADR-801)
            if !fb.scenes.is_empty()
                && let Some(sample) = crate::host::gui::scene_gpu_times::scene_gpu_times().last()
            {
                eprintln!(
                    "[gui-scene-gpu] shadow={:.0}us scene={:.0}us contacts={:.0}us fibres={:.0}us environment={:.0}us depth-of-field={:.0}us motion-blur={:.0}us auto-exposure={:.0}us probes={:.0}us scenes={}",
                    sample.shadow_us,
                    sample.scene_us,
                    sample.contacts_us,
                    sample.fibres_us,
                    sample.environment_us,
                    sample.depth_of_field_us,
                    sample.motion_blur_us,
                    sample.auto_exposure_us,
                    sample.probes_us,
                    sample.scenes
                );
            }
        }
        Some(times)
    }
}

/// Where one GPU paint's time went, in microseconds —
/// what the input-to-present trace splits a latency sample by (ADR-440). `encode` is the
/// op walk (shaping the runs that changed), `upload` the instance writes, `acquire`
/// waiting for a swapchain image (where a FIFO present blocks), `submit` recording and
/// submitting the passes, `present` handing the image to the compositor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PaintTimes {
    pub(crate) encode_us: u64,
    pub(crate) upload_us: u64,
    pub(crate) acquire_us: u64,
    pub(crate) submit_us: u64,
    pub(crate) present_us: u64,
}

impl PaintTimes {
    /// The phases in `gui::PAINT_PHASES` order.
    pub(crate) fn phases(self) -> [u64; 5] {
        [
            self.encode_us,
            self.upload_us,
            self.acquire_us,
            self.submit_us,
            self.present_us,
        ]
    }
}

fn as_bytes(v: &[f32]) -> &[u8] {
    // SAFETY: `f32` has no padding or invalid bit patterns; the slice covers exactly the
    // floats' storage.
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

fn as_bytes_u32(v: &[u32]) -> &[u8] {
    // SAFETY: as `as_bytes`.
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

fn as_words(v: &[f32]) -> &[u32] {
    // SAFETY: `f32` and `u32` have the same size and alignment, and every bit pattern is
    // a valid `u32`; the slice covers exactly the floats' storage.
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u32, v.len()) }
}

/// The shader's contrast exponent for a `gui-text-contrast!` γ: `1/γ`, the power the
/// lifted coverage is raised to (`contrast_lut`'s curve, computed per fragment).
fn contrast_exponent(gamma: f32) -> f32 {
    if gamma.is_finite() {
        1.0 / gamma.clamp(0.5, 3.0)
    } else {
        1.0
    }
}
