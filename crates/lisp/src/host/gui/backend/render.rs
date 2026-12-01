//! The text renderer: a shared `cosmic-text` engine, the glyph/cluster cache, and the
//! software rasteriser that paints one cell (or one cluster, or a rounded rect, or the
//! cursor) into the frame buffer.

use super::hinted::{Hint, TextHinting};
use super::rows::RowMap;
use super::*;

// ---- rasterising the cell grid ------------------------------------------

/// A rasterised grapheme cluster, baked into a small RGBA canvas sized to its
/// cell span (`width`×`height` px, the cluster's `string/display-width` cells wide). For
/// a `color` cluster (emoji) the RGBA is the glyph's own colors; for a monochrome
/// cluster the RGB is white and only the alpha carries coverage, so the caller
/// recolors it with the face `fg` at blit time (syntax colors vary per op). A
/// `subpixel` cluster is monochrome too, but its R/G/B bytes are the coverage of each
/// colour channel's third of the pixel (LCD text) — recoloured per channel at blit time.
pub(crate) struct CachedGlyph {
    pub(crate) color: bool,
    pub(crate) subpixel: bool,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) rgba: Vec<u8>, // width*height*4, straight (non-premultiplied) alpha
}

/// One glyph of a run shaped at a pixel size (`Renderer::px_run`, ADR-833): its rasteriser
/// key (the font, the glyph, the size), where its bitmap's top left sits from the run's top
/// left, its size, and its pixels as `CachedGlyph`'s (white with the coverage in alpha, or a
/// colour glyph's own), empty when the caller already has them.
#[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
pub(crate) struct PxGlyph {
    pub(crate) key: cosmic_text::CacheKey,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) rgba: Vec<u8>,
    pub(crate) color: bool,
}

/// A run shaped at a pixel size: its width (pixels, by the font's advances) and its glyphs.
#[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
pub(crate) struct PxRun {
    pub(crate) width: f32,
    pub(crate) glyphs: Vec<PxGlyph>,
}

/// How monochrome text is anti-aliased (behind `gui-text-aa!`). `Gray` is one coverage
/// value per pixel; `Subpixel` renders three — one per colour channel, each shifted a
/// third of a pixel — tripling the horizontal resolution of every stem on an LCD panel
/// whose subpixels run R-G-B left to right (`Bgr` for the other order). `Auto` (the
/// default) is subpixel at a 1× scale, where text has the fewest pixels to spend and the
/// gain is plainest, and gray on HiDPI, where grayscale is already sharp and the
/// compositor may scale or rotate the surface (which turns subpixel fringes into colour
/// noise).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextAa {
    Auto,
    Gray,
    Subpixel,
    Bgr,
}

/// The grapheme-cluster part of a glyph-cache key. The vast majority of probes
/// are single chars (one per cell, one repaint per keystroke), so they key on a
/// `Char` and allocate nothing; only the rare multi-char cluster (ZWJ emoji,
/// flag, accented base+mark) takes the `Str` path and allocates a `Box<str>`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum ClusterKey {
    Char(char),
    Str(Box<str>),
}

impl ClusterKey {
    /// The cheapest key for a cluster: a lone char allocates nothing.
    fn of(g: &str) -> ClusterKey {
        let mut it = g.chars();
        match (it.next(), it.next()) {
            (Some(c), None) => ClusterKey::Char(c),
            _ => ClusterKey::Str(g.into()),
        }
    }
}

/// A glyph-cache key: the cluster, family, bold, italic, scale, subpixel and px bits
/// (`Renderer::cache`).
pub(super) type GlyphKey = (ClusterKey, u32, bool, bool, u16, bool, u32);

/// The glyph cache's map: probed once or twice per cluster drawn (12 000 a 1080p frame), with
/// keys no one chooses adversarially, so an FxHash-style multiply per word rather than SipHash.
pub(super) type GlyphMap<V> = HashMap<GlyphKey, V, std::hash::BuildHasherDefault<PaintHasher>>;

/// FxHash: each word folded in with a rotate, an xor and one multiply — the painter's maps
/// (the glyph cache, the blend tables), whose keys are its own.
#[derive(Default, Clone, Copy)]
pub(super) struct PaintHasher(u64);

impl PaintHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl std::hash::Hasher for PaintHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u16(&mut self, value: u16) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }
}

/// The raster target: a `w`×`h` framebuffer plus the half-open pixel rect
/// `[x0, x1) × [y0, y1)` the primitives may touch. Pixels outside it are left exactly
/// as they were — that is what lets a paint re-rasterise only the cell rows whose ops
/// changed (`paint::grid_damage`), or only the columns of a row a change reached
/// (`paint::strip_columns`), and trust the rest of the retained canvas.
pub(super) struct Canvas<'a> {
    /// The framebuffer's pixels from index `first` on: the whole of it, or (a band drawn on a
    /// thread of its own, `paint::draw_rects`) the rows that band owns. Pixel `i` of the
    /// framebuffer is `buf[i - first]`.
    pub(super) buf: &'a mut [u32],
    pub(super) first: usize,
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) x0: usize,
    pub(super) x1: usize,
    pub(super) y0: usize,
    pub(super) y1: usize,
}

impl<'a> Canvas<'a> {
    /// The whole framebuffer (the fuzz tests' target; a paint always goes by band).
    #[cfg(test)]
    pub(super) fn full(buf: &'a mut [u32], w: usize, h: usize) -> Self {
        Canvas::band(buf, w, h, 0, h)
    }

    /// The framebuffer with painting confined to rows `[y0, y1)` (clamped to it).
    pub(super) fn band(buf: &'a mut [u32], w: usize, h: usize, y0: usize, y1: usize) -> Self {
        Canvas::rect(buf, w, h, (0, y0), (w, y1))
    }

    /// The framebuffer with painting confined to the rect from `(x0, y0)` to `(x1, y1)`
    /// (clamped to it).
    pub(super) fn rect(
        buf: &'a mut [u32],
        w: usize,
        h: usize,
        (x0, y0): (usize, usize),
        (x1, y1): (usize, usize),
    ) -> Self {
        Canvas {
            buf,
            first: 0,
            w,
            h,
            x0: x0.min(w),
            x1: x1.min(w),
            y0: y0.min(h),
            y1: y1.min(h),
        }
    }

    /// The same columns, with painting further confined to rows `[y0, y1)` — a cell
    /// region's band inside whatever rect the paint is confined to.
    pub(super) fn narrowed(&mut self, y0: usize, y1: usize) -> Canvas<'_> {
        Canvas {
            buf: self.buf,
            first: self.first,
            w: self.w,
            h: self.h,
            x0: self.x0,
            x1: self.x1,
            y0: y0.max(self.y0).min(self.y1),
            y1: y1.min(self.y1),
        }
    }

    /// The rows of `[top, top + h)` that fall inside the band — the loop bounds every
    /// primitive clips to.
    #[inline]
    pub(super) fn rows(&self, top: usize, h: usize) -> std::ops::Range<usize> {
        let lo = top.max(self.y0);
        let hi = top.saturating_add(h).min(self.y1);
        lo..hi.max(lo)
    }

    /// The columns of `[left, left + w)` that fall inside the rect — `rows`' twin.
    #[inline]
    pub(super) fn cols(&self, left: usize, w: usize) -> std::ops::Range<usize> {
        let lo = left.max(self.x0);
        let hi = left.saturating_add(w).min(self.x1);
        lo..hi.max(lo)
    }

    /// Fill rows `[top, top + h)` of the rect with `color` — the clear.
    pub(super) fn fill_rows(&mut self, top: usize, h: usize, color: u32) {
        let w = self.w;
        let (x0, x1) = (self.x0, self.x1.max(self.x0));
        for y in self.rows(top, h) {
            let row = y * w - self.first;
            self.buf[row + x0..row + x1].fill(color);
        }
    }
}

/// The cell metrics one font size produces. The renderer holds the window's set, and
/// `Op::CellRegion` swaps in another for the span of its ops — which is how ONE FRAME
/// carries two text sizes (a per-buffer zoom).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct CellMetrics {
    pub(crate) px: f32,
    pub(crate) cell_w: usize,
    pub(crate) cell_h: usize,
    pub(super) baseline: i32,
    /// Where a lowercase letter's ink is centred, px from the cell's top — the baseline less
    /// half the x-height —, which is where a geometric mark is centred (ADR-516, ADR-611).
    pub(super) x_middle: f32,
}

pub(crate) struct Renderer {
    families: Families,
    pub(super) default_family: u32,
    base_px: f32,
    scale: f64,
    px: f32,
    pub(crate) cell_w: usize,
    pub(crate) cell_h: usize,
    baseline: i32,   // pixels from a cell's top to the text baseline
    x_middle: f32,   // where lowercase ink centres (`CellMetrics::x_middle`)
    base_inset: f32, // logical-px content margin before the grid (ADR-079); 0 = flush
    /// The seam row the frame being painted declared (`Op::Seam`, ADR-610): rows from it
    /// down are anchored to the bottom ([`Renderer::rows`]). Set from each frame that
    /// arrives (`set_layout`).
    seam: Option<u16>,
    /// Whether row 0 is a band (no margin above it) — `Op::Seam`'s `top_band`, true for a
    /// frame without one.
    top_band: bool,
    /// Whether the frame paints the leftover strip as content (`Op::AboveSeam`, ADR-615):
    /// the hit-test gives the strip to the seam's row ([`RowMap::in_strip`]).
    partial: bool,
    bg: Option<[u8; 3]>, // window background (clear/inset-margin fill); None = DEFAULT_BG
    fg: Option<[u8; 3]>, // default text colour (a face with no :fg); None = DEFAULT_FG
    line_height: f32,    // cell height as a multiple of the font px (`gui-line-height!`)
    text_aa: TextAa,     // how monochrome text is anti-aliased (`gui-text-aa!`)
    /// How outline glyphs are hinted (`gui/text-hinting`, ADR-730).
    text_hinting: TextHinting,
    /// The text contrast exponent γ (`gui-text-contrast!`): a glyph's partial coverage
    /// is lifted to `cov^(1/γ)` where the text is lighter than what it is drawn over, so γ
    /// is the perceptual gamma light-on-dark text is weighted at (`TextInk`, ADR-611). 1.0
    /// is no lift: the encoded lerp's weight.
    text_contrast: f32,
    /// `cov -> lifted cov` for the current `text_contrast`, 256 entries; identity at 1.0.
    cov_lut: Box<[u8; 256]>,
    /// The finished text blends by coverage, per (colour, ground, lift) pair: a rim pixel
    /// is a table read, not a `powf` (`BlendTable`).
    blend_tables: BlendTables,
    /// The blend tables of the threads a large paint draws its bands on, one set per band, kept
    /// between frames like `blend_tables` (`paint::draw_rects`).
    pub(super) band_tables: Vec<BlendTables>,
    /// Whether runs of punctuation are shaped as one unit, so a font's programming
    /// ligatures (`->`, `!=`, `===`) form (`gui-ligatures!`, ADR-442). Off by default.
    ligatures: bool,

    // Keyed by (cluster, family id, bold, italic, scale, subpixel, PX BITS): the same
    // cluster at a different family/style/scale/AA/size rasterises to a different baked
    // canvas. The px is in the key (as `f32::to_bits`, since f32 is not `Eq`) so entries for
    // DIFFERENT SIZES coexist. They did not before, which had two costs: a size change had
    // to clear the whole cache and re-rasterise every glyph on screen (the jank in a
    // continuous zoom), and two regions could never be drawn at two sizes in one frame —
    // which is what per-buffer zoom needs.
    pub(super) cache: GlyphMap<CachedGlyph>,

    /// `px bits -> CellMetrics`: shaping the reference glyph is not free and a
    /// frame with per-buffer zoom asks for the same handful of sizes on every paint. Dropped
    /// whenever the inputs to that shaping change (`recompute` clears it).
    metrics_memo: RefCell<HashMap<u32, CellMetrics>>,

    /// What the last paint left, which the next one diffs against (`paint`).
    pub(super) retained: RetainedFrame,
    /// Whether the frame's blinking caret is in its hidden half for THIS paint — set by the
    /// window from its blink clock before each paint (ADR-469). Both painters skip a hidden
    /// blinking caret.
    pub(crate) caret_hidden: bool,
    /// The textures a game uploaded (`gui/texture`), by handle, for the CPU painter's
    /// `[:sprite …]`: straight-alpha RGBA rows. The GPU target keeps its own copies on
    /// the device; a window has one or the other.
    pub(super) textures: HashMap<u32, CpuTexture>,
    /// The pictures `[:image …]` ops drew, resampled to the sizes this window drew them at
    /// (ADR-686) — what both painters sample, so a repaint resamples nothing.
    pub(crate) pictures: crate::host::picture::ScaledPictures,
    /// The window's particle emitters (`[:emitter …]`), stepped once per paint by whichever
    /// target paints, and the CPU painter's own copy of their particles.
    pub(crate) emitters: crate::host::gui::effects::EmitterBook,
    pub(super) cpu_particles: crate::host::gui::effects::CpuParticles,
    /// The meshes `gui-mesh` uploaded (ADR-786), for both targets.
    pub(crate) meshes: crate::host::gui::mesh::MeshBook,
    /// The last frame's `[:scene …]` ops rasterised by the CPU painter, each with its picture;
    /// a scene equal to one here is not rasterised again.
    pub(super) scene_pictures: Vec<(std::sync::Arc<crate::host::gui::mesh::Scene>, CpuTexture)>,
}

/// A texture as the CPU painter samples it: `w`×`h` straight-alpha RGBA bytes, and how a
/// sprite samples them (ADR-783).
pub(super) struct CpuTexture {
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) rgba: Vec<u8>,
    pub(super) filter: TextureFilter,
    /// A smooth texture's mip chain, which a scene samples it through (`mesh::mip_chain`);
    /// none for a nearest one.
    pub(super) mips: Vec<crate::host::gui::mesh::MipLevel>,
}

impl CpuTexture {
    /// `rgba` (`w`×`h` straight-alpha bytes) kept for the CPU painter, with its mip chain when
    /// it is smooth.
    pub(super) fn new(w: u32, h: u32, rgba: Vec<u8>, filter: TextureFilter) -> CpuTexture {
        let mips = match filter {
            TextureFilter::Smooth => crate::host::gui::mesh::mip_chain(&rgba, w, h, None),
            TextureFilter::Colour => crate::host::gui::mesh::colour_mip_chain(&rgba, w, h),
            TextureFilter::Coverage => crate::host::gui::mesh::mip_chain(
                &rgba,
                w,
                h,
                Some(crate::host::gui::mesh::COVERAGE_CUTOFF),
            ),
            // (data is read at its own size: no mip chain, ADR-817)
            TextureFilter::Nearest | TextureFilter::Data => Vec::new(),
        };
        CpuTexture {
            w,
            h,
            rgba,
            filter,
            mips,
        }
    }
}

impl Renderer {
    /// Rasterise the `[:scene …]` ops `frame` carries, wherever they stand (ADR-786), keeping
    /// the picture of a scene equal to one the last frame drew: the CPU painter's walk then
    /// draws each as a sprite ([`Renderer::scene_picture`]).
    pub(super) fn prepare_scenes(&mut self, frame: &[Op]) {
        // every scene the walk can meet, inside regions too, as the GPU's expand meets them
        fn collect<'f>(
            ops: &'f [Op],
            into: &mut Vec<&'f std::sync::Arc<crate::host::gui::mesh::Scene>>,
        ) {
            for op in ops {
                match op {
                    Op::Scene(scene) => into.push(scene),
                    Op::ScrollRegion { ops, .. }
                    | Op::CellRegion { ops, .. }
                    | Op::AboveSeam { ops } => collect(ops, into),
                    Op::Fragment(fragment) => collect(&fragment.0, into),
                    _ => {}
                }
            }
        }
        let mut scenes = Vec::new();
        collect(frame, &mut scenes);
        if scenes.is_empty() {
            self.scene_pictures.clear();
            return;
        }
        let mut old = std::mem::take(&mut self.scene_pictures);
        for scene in scenes {
            if let Some(at) = old.iter().position(|(seen, _)| seen == scene) {
                // kept under this frame's own allocation, which the walk looks it up by
                let (_, picture) = old.swap_remove(at);
                self.scene_pictures.push((scene.clone(), picture));
                continue;
            }
            let meshes = &self.meshes;
            let textures = &self.textures;
            let (w, h, rgba) =
                crate::host::gui::mesh::rasterize(scene, &|handle| meshes.get(handle), &|handle| {
                    textures
                        .get(&handle)
                        .map(|t| crate::host::gui::mesh::TextureRef {
                            w: t.w,
                            h: t.h,
                            rgba: &t.rgba,
                            levels: &t.mips,
                        })
                });
            self.scene_pictures.push((
                scene.clone(),
                CpuTexture::new(w, h, rgba, TextureFilter::Nearest),
            ));
        }
    }

    /// Forget the scene pictures after a mesh or a texture changed under a handle (ADR-786): a
    /// scene's spec names its meshes and textures by handle only, so an unchanged spec over a
    /// replaced mesh must be rasterised again, and the unchanged frame repainted. True when
    /// there was a picture to forget (the window then asks for a paint).
    pub(super) fn forget_scene_pictures(&mut self) -> bool {
        if self.scene_pictures.is_empty() {
            return false;
        }
        self.scene_pictures.clear();
        self.invalidate();
        true
    }

    /// The picture `prepare_scenes` made for `scene`.
    pub(super) fn scene_picture(
        &self,
        scene: &crate::host::gui::mesh::Scene,
    ) -> Option<&CpuTexture> {
        self.scene_pictures
            .iter()
            .find(|(seen, _)| std::ptr::eq(&**seen, scene))
            .map(|(_, picture)| picture)
    }

    pub(super) fn new(scale: f64, families: Families, base_px: f32) -> Self {
        let mut r = Renderer {
            families,
            default_family: value::intern(DEFAULT_FAMILY),
            base_px,
            scale,
            px: base_px,
            cell_w: 1,
            cell_h: 1,
            baseline: 0,
            x_middle: 0.0,
            base_inset: 0.0,
            seam: None,
            top_band: true,
            partial: false,
            bg: None,
            fg: None,
            line_height: LINE_HEIGHT,
            text_aa: TextAa::Auto,
            text_hinting: TextHinting::Auto,
            text_contrast: TEXT_CONTRAST,
            cov_lut: Box::new(contrast_lut(TEXT_CONTRAST)),
            blend_tables: BlendTables::default(),
            band_tables: Vec::new(),
            ligatures: false,
            cache: GlyphMap::default(),
            metrics_memo: RefCell::new(HashMap::new()),
            retained: RetainedFrame::default(),
            caret_hidden: false,
            textures: HashMap::new(),
            pictures: crate::host::picture::ScaledPictures::new(),
            emitters: Default::default(),
            cpu_particles: Default::default(),
            meshes: Default::default(),
            scene_pictures: Vec::new(),
        };
        r.recompute();
        r
    }

    /// The content inset in PHYSICAL pixels (the logical `base_inset` × HiDPI
    /// scale) — the margin on the grid's left, right and bottom, and above row 0 when row 0
    /// is not a band ([`Renderer::rows`]); every pixel↔cell conversion goes through the row
    /// map built from it, so the grid the renderer draws and the one the mouse hit-tests stay
    /// the same. 0 leaves the grid flush to the window edge (the default).
    pub(crate) fn inset(&self) -> usize {
        (self.base_inset * self.scale as f32).round().max(0.0) as usize
    }

    /// Build (and cache) a cluster's rasterised RGBA glyph and hand back a reference —
    /// the GPU backend uploads it to a texture atlas. Same key/build/cache path as
    /// `draw_cluster`, minus the CPU blit.
    ///
    /// `subpixel` asks for per-channel coverage (LCD text) — only when the GPU can blend it per
    /// channel ([`Renderer::lcd_order`]); a glyph with no outline still comes back grey,
    /// which `CachedGlyph::subpixel` says.
    // The `gui-gpu` glyph-atlas upload path calls this (`gui/gpu.rs`); it's unused in a
    // CPU-only `gui` build, so suppress dead-code only when `gui-gpu` is off.
    #[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
    pub(crate) fn cluster_glyph(
        &mut self,
        g: &str,
        family: Option<u32>,
        bold: bool,
        italic: bool,
        scale: u16,
        subpixel: bool,
    ) -> &CachedGlyph {
        let fid = family.unwrap_or(self.default_family);
        let key = (
            ClusterKey::of(g),
            fid,
            bold,
            italic,
            scale.max(1),
            subpixel,
            self.px.to_bits(),
        );
        if !self.cache.contains_key(&key) {
            let baked = self.build_cluster(g, fid, bold, italic, scale, subpixel);
            self.cache.insert(key.clone(), baked);
        }
        &self.cache[&key]
    }

    /// Shape run `s` in a face at a PIXEL size (`:text-px` with `:px`, ADR-833): laid out by
    /// the font's own advances (a proportional face reads as one, not a cell a cluster), each
    /// glyph rasterised at `px` physical pixels and hinted as the window says. Answers the
    /// run's width and its glyphs, each placed from the run's top left; a glyph `known` says
    /// is already uploaded comes back without its pixels (`rgba` empty).
    #[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
    pub(crate) fn px_run(
        &mut self,
        s: &str,
        family: Option<u32>,
        bold: bool,
        italic: bool,
        px: f32,
        known: &dyn Fn(&cosmic_text::CacheKey) -> bool,
    ) -> PxRun {
        let fid = family.unwrap_or(self.default_family);
        let hint = self.hint();
        let mut shared = self.families.borrow_mut();
        let shared = &mut *shared;
        let fam = shared.name_of(fid);
        let mut attrs = Attrs::new().family(Family::Name(fam.as_str()));
        if bold {
            attrs = attrs.weight(Weight::BOLD);
        }
        if italic {
            attrs = attrs.style(Style::Italic);
        }
        let px = px.max(1.0);
        let mut tb = CtBuffer::new(&mut shared.fs, Metrics::new(px, (px * 1.25).ceil()));
        tb.set_size(None, None);
        tb.set_text(s, &attrs, Shaping::Advanced, None);
        tb.shape_until_scroll(&mut shared.fs, false);
        let mut run = PxRun {
            width: 0.0,
            glyphs: Vec::new(),
        };
        let lines: Vec<(f32, f32, Vec<cosmic_text::LayoutGlyph>)> = tb
            .layout_runs()
            .map(|line| (line.line_y, line.line_w, line.glyphs.to_vec()))
            .collect();
        for (line_y, line_w, glyphs) in lines {
            run.width = run.width.max(line_w);
            for gl in &glyphs {
                let phys = gl.physical((0.0, line_y), 1.0);
                let hinted = shared
                    .hinted
                    .mask(&mut shared.fs, phys.cache_key, hint, 1.0);
                let img = match &hinted {
                    Some(img) => img.clone(),
                    None => match shared.swash.get_image(&mut shared.fs, phys.cache_key) {
                        Some(img) => img.clone(),
                        None => continue,
                    },
                };
                let (w, h) = (img.placement.width, img.placement.height);
                if w == 0 || h == 0 {
                    continue;
                }
                let color = matches!(img.content, SwashContent::Color);
                let rgba = if known(&phys.cache_key) {
                    Vec::new()
                } else {
                    match img.content {
                        SwashContent::Mask => {
                            img.data.iter().flat_map(|a| [255, 255, 255, *a]).collect()
                        }
                        SwashContent::Color => img.data.clone(),
                        SwashContent::SubpixelMask => continue,
                    }
                };
                run.glyphs.push(PxGlyph {
                    key: phys.cache_key,
                    x: phys.x + img.placement.left,
                    y: phys.y - img.placement.top,
                    w,
                    h,
                    rgba,
                    color,
                });
            }
        }
        run
    }

    /// The family a face without `:family` is drawn in — part of the GPU atlas's glyph
    /// key, since `gui-font!` changes it at the same px.
    #[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
    pub(crate) fn default_family(&self) -> u32 {
        self.default_family
    }

    /// The text contrast exponent γ (`gui-text-contrast!`) — the GPU shader's lift.
    #[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
    pub(crate) fn text_contrast(&self) -> f32 {
        self.text_contrast
    }

    /// Set the content inset (logical px). The cell metrics don't change — only the
    /// grid's origin and how many cells fit — so the caller recomputes the grid
    /// (`update_cells`) and repaints; no glyph-cache drop (unlike `set_font`).
    pub(super) fn set_inset(&mut self, px: f32) {
        self.base_inset = px.max(0.0);
        self.invalidate();
    }

    /// The window background colour — the fill for `Op::Clear`, the pre-clear, and
    /// (since it's outside every cell) the inset margin + the snap remainder. `None`
    /// falls back to `DEFAULT_BG`. Behind `gui-bg!`, so an app's padding matches its
    /// theme instead of showing the hardcoded default.
    pub(crate) fn bg(&self) -> [u8; 3] {
        self.bg.unwrap_or(DEFAULT_BG)
    }

    /// Set the window background (clear/inset-margin fill). No metric change — only a
    /// repaint — so the caller just requests a redraw.
    pub(super) fn set_bg(&mut self, rgb: Option<[u8; 3]>) {
        self.bg = rgb;
        self.invalidate();
    }

    /// The window's default text colour — what a text op whose face names no `:fg` is
    /// drawn in (and the ground of a reversed face that names none). `None` falls back to
    /// `DEFAULT_FG`. Behind `gui-fg!`, so a light theme's plain text is its own dark text,
    /// not the hardcoded light default (ADR-613).
    pub(crate) fn fg(&self) -> [u8; 3] {
        self.fg.unwrap_or(DEFAULT_FG)
    }

    /// Set the default text colour. A pure repaint, as [`Renderer::set_bg`].
    pub(super) fn set_fg(&mut self, rgb: Option<[u8; 3]>) {
        self.fg = rgb;
        self.invalidate();
    }

    /// The grid's top-left origin in PHYSICAL px: `(inset, top)`, where `top` is 0 when
    /// row 0 is a band and the inset when it is not ([`Renderer::rows`] has the rule).
    ///
    /// Why not centre horizontally on the leftover: it is `width % cell_w`, so it depends on
    /// the cell size, and a font-size zoom would slide the grid sideways on every step. The
    /// columns stay left-anchored; the leftover width sits beyond the last column.
    pub(crate) fn grid_origin(&self, _w_px: usize, _h_px: usize) -> (usize, usize) {
        (self.inset(), self.grid_top())
    }

    /// The pixel row grid row 0 starts at: the window's top edge when row 0 is a band (a
    /// header line, a tab bar), so the band is the top of the window, its text centred in
    /// its own row; the inset otherwise, so the first line of text has the margin the
    /// sides have (ADR-610, the second rule).
    pub(crate) fn grid_top(&self) -> usize {
        if self.top_band { 0 } else { self.inset() }
    }

    /// The rows of a `w_px`×`h_px` window as pixels — THE LAYOUT RULE, in one place
    /// ([`RowMap`], ADR-610, refining ADR-508):
    ///
    ///   - **The inset is a margin on the LEFT, RIGHT and BOTTOM**, and on the top only
    ///     when row 0 is not a band ([`Renderer::grid_top`]).
    ///   - **Rows above the frame's seam are anchored to the top, rows from it down to the
    ///     bottom**: the last row ends exactly at `h_px - inset`.
    ///   - **The leftover height** (up to a cell less a pixel; `rows` is a floor division)
    ///     **sits at the seam**, painted by the row above it — or under the last row when
    ///     the frame declares no seam.
    ///
    /// Why a seam, and not the old rules: a top margin of the inset plus half the leftover
    /// changed with the window and put a strip of window above a header line; the leftover
    /// all under the last row (2026-11-05) moved an editor's echo area off the bottom edge
    /// by 0..cell_h-1 pixels as the window resized. Every terminal policy leaves the
    /// leftover beside a chrome band; the seam puts it inside the text, as Emacs does.
    ///
    /// WM-independent (no window resize, so it works where `request_inner_size` is
    /// ignored), and the mouse hit-test (`px_to_cell`) inverts the same map
    /// ([`RowMap::row_at`]) so clicks stay aligned with what's painted.
    pub(crate) fn rows(&self, w_px: usize, h_px: usize) -> RowMap {
        let (_, rows) = super::bleed::grid_cells(self, w_px, h_px);
        RowMap::window(
            self.grid_top(),
            self.cell_h,
            rows,
            self.inset(),
            h_px,
            self.seam,
            self.partial,
        )
    }

    /// The seam this renderer paints with: the last frame's (`set_layout`).
    pub(crate) fn seam(&self) -> Option<u16> {
        self.seam
    }

    /// Take the layout a frame declares (`Op::Seam`, [`super::rows::frame_layout`]). Returns
    /// true when the GRID changed — row 0 became or stopped being a band, which moves the top
    /// margin and so the row count — so the caller re-publishes the window's size; a new seam
    /// alone moves pixels, not cells. A new band invalidates the retained frame; a new seam
    /// does not: the CPU painter diffs the frame against the rows the canvas was laid out on
    /// (`paint::resize_damage`), so only the rows the seam moved are drawn again.
    pub(crate) fn set_layout(&mut self, layout: super::rows::Layout) -> bool {
        let grid_changed = layout.top_band != self.top_band;
        if layout.seam != self.seam || grid_changed || layout.partial != self.partial {
            self.seam = layout.seam;
            self.top_band = layout.top_band;
            self.partial = layout.partial;
            if grid_changed {
                self.invalidate();
            }
        }
        grid_changed
    }

    /// Recompute the px size + cell metrics by shaping a reference glyph ('M') in
    /// the default family at the current size × HiDPI scale, dropping the cluster
    /// cache (baked at the old px). The grid stays uniform — a per-face
    /// `:family`/`:italic` only changes glyphs within the fixed cell.
    fn recompute(&mut self) {
        // Whole pixels per em: the rasteriser hints outlines to the pixel grid, and
        // hinting at a fractional ppem (15 px × a 1.25 HiDPI scale = 18.75) leaves stems
        // straddling pixels — soft, uneven text. Rounding keeps every glyph on the grid
        // the cell metrics already round to; the ≤0.5 px size error is invisible.
        self.px = (self.base_px * self.scale as f32).round().max(1.0);
        // The measured metrics depend on the family, the line height and the HiDPI scale —
        // all of which land here when they change, so this is where the memo is dropped.
        self.metrics_memo.borrow_mut().clear();
        // The cluster cache is NOT cleared: its key carries the px, so entries for the old
        // size stay valid and a zoom that returns to a size it has already drawn finds its
        // glyphs waiting. Clearing here is what made a continuous zoom re-rasterise every
        // glyph on every step. The retained FRAME is still stale — every cell moved — so
        // that is invalidated.
        self.invalidate();
        let metrics = self.metrics_for_px(self.px);
        self.set_metrics(metrics);
    }

    /// The cell metrics a given font size produces, in physical px: the cell width from the
    /// reference glyph ('M') shaped at that size, and the vertical metrics from the grid
    /// font's own tables by CSS's line box (`line_box`, ADR-611).
    ///
    /// Pure: it stores nothing. That is what lets ONE FRAME carry two sizes, which is what
    /// per-buffer zoom is: `Op::CellRegion` paints its ops with the metrics of its own px
    /// while the window keeps its own. `recompute` is this plus storing the result.
    pub(super) fn metrics_for_px(&self, px: f32) -> CellMetrics {
        let line_h = (px * self.line_height).round().max(1.0);
        // `name_of` returns owned data, so the immutable borrow ends on this
        // line — letting the `borrow_mut` below succeed (don't make it borrow).
        let fam = self.families.borrow().name_of(self.default_family);
        let mut shared = self.families.borrow_mut();
        let shared = &mut *shared;
        let metrics = Metrics::new(px, line_h);
        let mut tb = CtBuffer::new(&mut shared.fs, metrics);
        tb.set_size(Some(line_h * 4.0), Some(line_h * 2.0));
        let attrs = Attrs::new().family(Family::Name(fam.as_str()));
        tb.set_text("M", &attrs, Shaping::Advanced, None);
        tb.shape_until_scroll(&mut shared.fs, false);
        let mut cw = px;
        let mut font = None;
        if let Some(gl) = tb.layout_runs().next().and_then(|run| run.glyphs.first()) {
            cw = gl.w;
            font = Some((gl.font_id, gl.font_weight));
        }
        let vertical = font
            .and_then(|(id, weight)| shared.fs.get_font(id, weight))
            .and_then(|font| FontVertical::read(&font.as_swash()))
            .unwrap_or(FontVertical::FALLBACK);
        let (baseline, x_middle) = line_box(&vertical, px, line_h);
        CellMetrics {
            px,
            cell_w: cw.round().max(1.0) as usize,
            cell_h: line_h as usize,
            baseline,
            x_middle,
        }
    }

    /// The metrics currently in effect — what a scoped change restores.
    pub(crate) fn metrics(&self) -> CellMetrics {
        CellMetrics {
            px: self.px,
            cell_w: self.cell_w,
            cell_h: self.cell_h,
            baseline: self.baseline,
            x_middle: self.x_middle,
        }
    }

    /// The metrics a LOGICAL font size would produce (HiDPI applied here, and the px
    /// rounded to whole pixels for the same reason `recompute` rounds). Memoised: shaping
    /// the reference glyph is not free and a frame with per-buffer zoom asks for the same
    /// handful of sizes on every paint.
    pub(crate) fn metrics_at(&self, logical_px: f32) -> CellMetrics {
        // Clamped to a sane range before anything is shaped: the size comes from an app's
        // render op, and a 1e9-px cell would ask the shaper for a line box no machine has
        // the memory to lay out. NaN falls through `clamp` to the low end.
        let px = (logical_px.clamp(1.0, MAX_FONT_PX) * self.scale as f32)
            .round()
            .clamp(1.0, MAX_FONT_PX);
        let key = px.to_bits();
        if let Some(&metrics) = self.metrics_memo.borrow().get(&key) {
            return metrics;
        }
        let metrics = self.metrics_for_px(px);
        self.metrics_memo.borrow_mut().insert(key, metrics);
        metrics
    }

    /// Install `metrics` for the ops that follow — the caller restores what `metrics()`
    /// gave it. Nothing else is touched: the cluster cache is keyed by px, so both sizes'
    /// glyphs coexist and neither region's work throws the other's away.
    pub(crate) fn set_metrics(&mut self, metrics: CellMetrics) {
        self.px = metrics.px;
        self.cell_w = metrics.cell_w;
        self.cell_h = metrics.cell_h;
        self.baseline = metrics.baseline;
        self.x_middle = metrics.x_middle;
    }

    /// Adjust for a new HiDPI scale factor (then recompute metrics).
    pub(super) fn set_scale(&mut self, scale: f64) {
        self.scale = scale;
        self.recompute();
    }

    /// The HiDPI scale factor (physical px per logical px).
    pub(crate) fn scale(&self) -> f64 {
        self.scale
    }

    /// Set the cell height as a multiple of the font px (behind `gui-line-height!`),
    /// then recompute the grid: the row count changes, so the caller re-derives
    /// `(cols, rows)` and re-renders — the same path as `set_font`.
    pub(super) fn set_line_height(&mut self, mult: f32) {
        let next = if mult.is_finite() {
            mult.clamp(0.8, 3.0)
        } else {
            LINE_HEIGHT
        };
        // Unchanged is free — see `set_font`. This is the one that bit: a caller writing
        // font and line height together re-rasterised the window twice per change.
        if next == self.line_height {
            return;
        }
        self.line_height = next;
        // Unlike a size change, this one moves glyphs without changing the px the cluster
        // cache is keyed by: a cluster is baked in its cell box at its baseline, so the
        // old line height's would sit wrong in the new cell.
        self.cache.clear();
        self.recompute();
    }

    /// Start the installed-font scan in the background (`FontShared::prescan`).
    pub(super) fn prescan_fonts(&self) {
        self.families.borrow_mut().prescan();
    }

    /// Set how monochrome text is anti-aliased (behind `gui-text-aa!`). Drops the
    /// cluster cache (baked in the old mode) and the retained frame, so the next paint
    /// re-rasterises everything.
    pub(super) fn set_text_aa(&mut self, mode: TextAa) {
        self.text_aa = mode;
        self.cache.clear();
        self.invalidate();
    }

    /// Set how outline glyphs are hinted (behind `gui/text-hinting`, ADR-730). Drops the
    /// cluster cache and the retained frame, as a change of anti-aliasing does; the GPU atlas
    /// sees it through [`Renderer::font_generation`].
    pub(super) fn set_text_hinting(&mut self, mode: TextHinting) {
        self.text_hinting = mode;
        self.cache.clear();
        self.invalidate();
    }

    /// The hinting glyphs are drawn with right now: [`TextHinting`] resolved for this window's
    /// scale.
    pub(super) fn hint(&self) -> Hint {
        self.text_hinting.resolve(self.scale)
    }

    /// Set the text contrast exponent (behind `gui-text-contrast!`): γ in 0.5..3.0, 1.0
    /// no lift at all — the weight of the encoded lerp (`TextInk`, ADR-611). Rebuilds the coverage
    /// curve and forgets the retained frame; the glyph cache holds raw coverage and is
    /// untouched.
    pub(super) fn set_text_contrast(&mut self, gamma: f32) {
        self.text_contrast = if gamma.is_finite() {
            gamma.clamp(0.5, 3.0)
        } else {
            1.0
        };
        *self.cov_lut = contrast_lut(self.text_contrast);
        self.blend_tables.clear();
        self.band_tables.clear();
        self.invalidate();
    }

    /// A family was (re-)registered: the faces a keyword names may have changed, so drop
    /// every baked glyph, and re-measure the cell — when the window's own family is the
    /// one that moved, 'M' may be a different width now. (Before, re-registering the
    /// family a window already used kept the old font's cell: `set_font` with an
    /// unchanged keyword returns early, by design.)
    pub(super) fn fonts_changed(&mut self) {
        self.cache.clear();
        self.recompute();
    }

    /// What the glyphs are drawn from — the shared registration count, and the hinting —
    /// part of the GPU atlas key, which names a glyph by family KEYWORD and would otherwise
    /// keep a re-registered family's old glyphs, or glyphs hinted another way.
    #[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
    pub(crate) fn font_generation(&self) -> u64 {
        let hint = match self.hint() {
            Hint::None => 0,
            Hint::Light => 1,
            Hint::Normal => 2,
        };
        self.families.borrow().generation * 4 + hint
    }

    /// Shape runs of punctuation as one unit (`on`), so a font's ligatures form, or
    /// every grapheme cluster alone (the default). Behind `gui-ligatures!`. The glyph
    /// cache needs no flush — a ligature unit is a different key from its clusters — but
    /// the retained frame was cut into the other units, so it is forgotten.
    pub(super) fn set_ligatures(&mut self, on: bool) {
        if self.ligatures != on {
            self.ligatures = on;
            self.invalidate();
        }
    }

    /// Whether a `:text` op is cut into ligature units (`text_units`).
    pub(crate) fn ligatures(&self) -> bool {
        self.ligatures
    }

    /// The cell height as a multiple of the font px (`gui-line-height!`) — part of the GPU
    /// fragment key, since a cell region inside a fragment derives its cell from it.
    #[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
    pub(crate) fn line_height(&self) -> f32 {
        self.line_height
    }

    /// The subpixel order text is rasterised in right now: 0 none (grey), 1 R-G-B, 2 B-G-R —
    /// part of the GPU atlas key, since `gui-text-aa!` changes how the same cluster is baked.
    #[cfg_attr(not(feature = "gui-gpu"), allow(dead_code))]
    pub(crate) fn lcd_order(&self) -> u8 {
        match (self.subpixel_text(), self.text_aa) {
            (false, _) => 0,
            (true, TextAa::Bgr) => 2,
            (true, _) => 1,
        }
    }

    /// Whether text is rasterised per colour channel right now: the explicit mode, or
    /// under `Auto` only at a 1× scale (see `TextAa`).
    pub(super) fn subpixel_text(&self) -> bool {
        match self.text_aa {
            TextAa::Gray => false,
            TextAa::Subpixel | TextAa::Bgr => true,
            TextAa::Auto => (self.scale - 1.0).abs() < 1e-6,
        }
    }

    /// Forget the retained frame, so the next paint rasterises every row. For a
    /// metric change (font, inset, scale, line height) — `recompute` does it — and
    /// for anything else that changes how the same ops look (`set_bg`).
    pub(super) fn invalidate(&mut self) {
        self.retained.prev_ops.clear();
    }

    /// Set the global default cell font — family and/or pixel size — then
    /// recompute the grid. The whole-window knob behind `gui-font!`.
    /// Set the default family and/or base px size (behind `gui-font`). A call that changes
    /// NEITHER returns without touching anything: `recompute` drops the whole glyph cache
    /// and the retained frame, so a redundant set costs a full re-rasterisation of the
    /// window — and a caller that writes its font settings together (an editor applying a
    /// size step, which also writes the line height) paid that twice per step for a value
    /// that had not moved.
    pub(super) fn set_font(&mut self, family: Option<u32>, px: Option<f32>) {
        let new_family = family.unwrap_or(self.default_family);
        let new_px = px.map(|p| p.max(1.0)).unwrap_or(self.base_px);
        if new_family == self.default_family && new_px == self.base_px {
            return;
        }
        self.default_family = new_family;
        self.base_px = new_px;
        self.recompute();
    }

    /// Shape + rasterise grapheme cluster `g` (cosmic-text + swash) into a small
    /// RGBA canvas sized to its cell span, cached by (cluster, family, style,
    /// scale). A color cluster (emoji) keeps its own colors; a monochrome cluster
    /// stores coverage in the alpha with white RGB, so the caller recolors it.
    pub(super) fn build_cluster(
        &self,
        g: &str,
        fid: u32,
        bold: bool,
        italic: bool,
        scale: u16,
        subpixel: bool,
    ) -> CachedGlyph {
        let scale = scale.max(1) as usize;
        let px = (self.px * scale as f32).max(1.0);
        let cells = unit_cells(g).max(1);
        let cw = (self.cell_w * scale * cells).max(1);
        let ch = (self.cell_h * scale).max(1);
        let line_h = ch as f32;
        // The grid baseline (from the mono 'M', not this cluster's own line) so a
        // fallback glyph aligns with the surrounding text rather than floating to
        // wherever its own font's line metrics put it.
        let baseline = (self.baseline * scale as i32).max(0);
        // A geometric mark centres on the lowercase beside it as DRAWN: hinting snaps the
        // x-height to a whole row by the hinter's rules, which the font's numbers alone
        // (`x_middle`) do not predict. Measured before the families are borrowed below.
        let lowercase_middle = is_centred_symbol(g).then(|| {
            let x = self.build_cluster("x", fid, bold, italic, scale as u16, false);
            ink_rows(&x.rgba, x.width, x.height)
                .map_or(self.x_middle * scale as f32, |(first, last)| {
                    (first + last + 1) as f32 / 2.0
                })
        });
        let mut shared = self.families.borrow_mut();
        let shared = &mut *shared;
        let fam = shared.name_of(fid);
        // A glyph neither the family nor a bundled face has is drawn from an installed
        // font that has it, on the same baseline and in the same cell span (ADR-442).
        let fam = match shared.glyph_source(g, &fam, bold, italic) {
            GlyphSource::Family => fam,
            GlyphSource::Installed(name) => name,
            // A character no font has is a box holding its code in hex, in the cells the
            // layout gave it (ADR-650). One with no width (a stray joiner or format
            // character) or a control character keeps the old path: it draws nothing.
            GlyphSource::Missing => match missing_glyph_char(g) {
                Some(missing) => {
                    return CachedGlyph {
                        color: false,
                        subpixel: false,
                        width: cw,
                        height: ch,
                        rgba: hex_box(missing, cw, ch),
                    };
                }
                None => fam,
            },
        };
        // A ligature unit (several clusters, `text_units`) puts each cluster's glyph at
        // its own cell, not at the font's fractional pen position.
        let grid = is_ligature_unit(g).then_some((self.cell_w * scale) as i32);
        let attrs = |()| {
            let mut a = Attrs::new().family(Family::Name(fam.as_str()));
            if bold {
                a = a.weight(Weight::BOLD);
            }
            if italic {
                a = a.style(Style::Italic);
            }
            a
        };
        // Shape once at the text size to see whether the cluster fell back to a
        // *color* font (an emoji). Text/symbol glyphs are mono.
        let tb = shape_cluster(shared, g, attrs(()), px, cw as f32, line_h);
        let mut rgba = vec![0u8; cw * ch * 4];
        let (color, subpixel) = if first_glyph_is_color(shared, &tb) {
            // Emoji: render big enough to fill the cell block and center it — color
            // glyphs have no useful text baseline, so baseline-aligning them looks
            // low and cramped. Size to the smaller block dimension so the (square)
            // glyph fits its `cells`-wide span.
            let epx = ch.min(cw) as f32;
            let tb2 = shape_cluster(shared, g, attrs(()), epx, cw as f32, epx);
            composite_cluster(
                shared,
                &tb2,
                &mut rgba,
                cw,
                ch,
                Placement::Center,
                Hint::None,
            );
            (true, false)
        } else if subpixel
            && composite_cluster_subpixel(
                shared,
                &tb,
                &mut rgba,
                cw,
                ch,
                baseline,
                grid,
                self.text_aa == TextAa::Bgr,
                self.hint(),
            )
        {
            (false, true)
        } else {
            // Gray AA — also the fallback when a glyph has no outline to render per
            // channel (a bitmap-only font), so the cluster still appears.
            rgba.fill(0);
            composite_cluster(
                shared,
                &tb,
                &mut rgba,
                cw,
                ch,
                Placement::Baseline { y: baseline, grid },
                self.hint(),
            );
            (false, false)
        };
        // A geometric mark (a status dot) sits on the optical middle of the text beside it
        // (the middle of its lowercase), not where its font's design puts it (ADR-516,
        // ADR-611, ADR-730).
        if !color && let Some(middle) = lowercase_middle {
            centre_ink_vertically(&mut rgba, cw, ch, middle);
        }
        CachedGlyph {
            color,
            subpixel,
            width: cw,
            height: ch,
            rgba,
        }
    }

    /// The glyph-cache key of cluster `g` in this face at the current size and AA — `None`
    /// for a space, which draws nothing.
    pub(super) fn glyph_key(
        &self,
        g: &str,
        family: Option<u32>,
        bold: bool,
        italic: bool,
        scale: u16,
    ) -> Option<GlyphKey> {
        glyph_key(
            g,
            family.unwrap_or(self.default_family),
            bold,
            italic,
            scale,
            self.subpixel_text(),
            self.px,
        )
    }

    /// Build cluster `g`'s glyph into the cache if it is not there: the one step of a
    /// glyph's drawing that writes the renderer (`paint::prepare_ops` runs it before a
    /// frame's bands are drawn on threads, which only read the cache).
    pub(super) fn ensure_cluster(&mut self, key: &GlyphKey, g: &str) {
        if self.cache.contains_key(key) {
            return;
        }
        let t0 = Instant::now();
        let (_, family, bold, italic, scale, subpixel, _) = key;
        let baked = self.build_cluster(g, *family, *bold, *italic, *scale, *subpixel);
        PAINT_BUILD_NS.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        PAINT_MISSES.fetch_add(1, Ordering::Relaxed);
        self.cache.insert(key.clone(), baked);
    }

    /// What drawing a glyph reads of the renderer: its text contrast and lift curve.
    pub(super) fn glyph_ink_parts(&self) -> (f32, &[u8; 256]) {
        (self.text_contrast, &self.cov_lut)
    }

    /// Blit grapheme cluster `g` into the framebuffer at cell-pixel `(left, top)`,
    /// alpha-compositing over the cell background. A color cluster (emoji) draws in
    /// its own colors; a monochrome one is recolored with the face `fg`. The cluster
    /// occupies `string/display-width` cells (the caller advances the cursor to match).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_cluster(
        &mut self,
        canvas: &mut Canvas,
        left: usize,
        top: usize,
        g: &str,
        family: Option<u32>,
        bold: bool,
        italic: bool,
        scale: u16,
        fg: [u8; 3],
        clip_skip: usize,
    ) {
        let Some(key) = self.glyph_key(g, family, bold, italic, scale) else {
            return;
        };
        PAINT_CLUSTERS.fetch_add(1, Ordering::Relaxed);
        self.ensure_cluster(&key, g);
        let ink = GlyphInk {
            text_contrast: self.text_contrast,
            cov_lut: &self.cov_lut,
        };
        composite_glyph(
            canvas,
            &self.cache[&key],
            (left, top),
            fg,
            clip_skip,
            ink,
            &mut self.blend_tables,
        );
    }
}

/// The glyph-cache key of cluster `g` (`None` for a space, which draws nothing): the cluster,
/// family, style, scale, AA and px a glyph is baked at.
pub(super) fn glyph_key(
    g: &str,
    family: u32,
    bold: bool,
    italic: bool,
    scale: u16,
    subpixel: bool,
    px: f32,
) -> Option<GlyphKey> {
    if g == " " {
        return None;
    }
    // The common single-char cluster keys via `ClusterKey::Char` with no allocation; only a
    // rare multi-char cluster allocates (a `Box<str>`).
    Some((
        ClusterKey::of(g),
        family,
        bold,
        italic,
        scale.max(1),
        subpixel,
        px.to_bits(),
    ))
}

/// What compositing a glyph reads of the renderer: the text contrast γ and its lift curve.
#[derive(Clone, Copy)]
pub(super) struct GlyphInk<'a> {
    pub(super) text_contrast: f32,
    pub(super) cov_lut: &'a [u8; 256],
}

/// Composite the cached glyph `cg` at `(left, top)` in `fg`, its first `clip_skip` rows
/// skipped, through the blend tables `tables`: what `Renderer::draw_cluster` and a band's
/// painter (`paint::BandPainter`) both draw with, so a glyph is the same bytes on any thread.
#[allow(clippy::too_many_arguments)]
pub(super) fn composite_glyph(
    canvas: &mut Canvas,
    cg: &CachedGlyph,
    (left, top): (usize, usize),
    fg: [u8; 3],
    clip_skip: usize,
    glyph_ink: GlyphInk,
    tables: &mut BlendTables,
) {
    // `clip_skip` glyph rows from the top are above the clip boundary (the grid
    // origin); they're skipped and the remaining rows land at `top` onward. The
    // canvas rect clips the rest: pixels outside `[x0, x1) × [y0, y1)` are not touched.
    let (fb_w, y0, y1) = (canvas.w, canvas.y0, canvas.y1);
    let columns = canvas.cols(left, cg.width);
    // Text blends in linear light with its weight corrected to the encoded lerp's, and
    // lifted by `text_contrast` where it is lighter than the pixel it lands on (ADR-611,
    // `TextInk`); a colour glyph (emoji) is plain linear-light `blend`, never lifted.
    let lift = (glyph_ink.text_contrast != 1.0 && !cg.color).then_some(glyph_ink.cov_lut);
    let ink = TextInk::new(fg, lift);
    // The blend table of the ground last drawn over: along a glyph the ground is nearly
    // always one pixel value (the band it sits on), so the map is asked again only where
    // it changes.
    let mut table_ground = None;
    let mut table: Option<&mut BlendTable> = None;
    for ry in clip_skip..cg.height {
        let py = top + (ry - clip_skip);
        if py >= y1 {
            break;
        }
        if py < y0 {
            continue;
        }
        let row = py * fb_w - canvas.first;
        for pxx in columns.clone() {
            let rx = pxx - left;
            let i = (ry * cg.width + rx) * 4;
            let a = cg.rgba[i + 3];
            if a == 0 {
                continue;
            }
            let dst = &mut canvas.buf[row + pxx];
            if cg.color {
                *dst = blend(*dst, [cg.rgba[i], cg.rgba[i + 1], cg.rgba[i + 2]], a);
                continue;
            }
            if table_ground != Some(*dst) || table.is_none() {
                table = Some(tables.table(&ink, *dst));
                table_ground = Some(*dst);
            }
            let Some(current) = table.as_deref_mut() else {
                continue;
            };
            *dst = if cg.subpixel {
                ink.over_rgb_with(current, *dst, [cg.rgba[i], cg.rgba[i + 1], cg.rgba[i + 2]])
            } else {
                ink.over_with(current, *dst, a)
            };
        }
    }
}

/// Source-over composite a straight-alpha pixel into the RGBA cluster canvas at
/// `(x, y)` (a no-op off-canvas / at zero alpha). Used to bake a shaped cluster's
/// glyphs into one canvas before it's cached.
#[allow(clippy::too_many_arguments)]
pub(super) fn canvas_over(
    rgba: &mut [u8],
    cw: usize,
    ch: usize,
    x: i32,
    y: i32,
    sr: u8,
    sg: u8,
    sb: u8,
    sa: u8,
) {
    if sa == 0 || x < 0 || y < 0 || x >= cw as i32 || y >= ch as i32 {
        return;
    }
    let idx = (y as usize * cw + x as usize) * 4;
    let (sa, da) = (sa as u32, rgba[idx + 3] as u32);
    let out_a = sa + da * (255 - sa) / 255;
    if out_a == 0 {
        return;
    }
    let mix = |s: u8, d: u8| (((s as u32 * sa) + (d as u32 * da * (255 - sa) / 255)) / out_a) as u8;
    rgba[idx] = mix(sr, rgba[idx]);
    rgba[idx + 1] = mix(sg, rgba[idx + 1]);
    rgba[idx + 2] = mix(sb, rgba[idx + 2]);
    rgba[idx + 3] = out_a as u8;
}

/// The character a cluster no font draws is shown by (ADR-650): its first, when the cluster
/// takes a cell. A zero-width cluster (a stray joiner, a format character the glyphless
/// display left alone) or a control character is not boxed — it drew nothing before and
/// takes no cell to hold a box.
fn missing_glyph_char(g: &str) -> Option<char> {
    let first = g.chars().next()?;
    (unit_cells(g) > 0 && !first.is_control()).then_some(first)
}

/// The hex digits 0–F as 3×5 bitmaps, row-major from the top-left (bit 14) — the tiny face
/// a missing glyph's box writes its code point in, so the box never needs a font itself.
const HEX_DIGIT_BITMAPS: [u16; 16] = [
    0b111_101_101_101_111, // 0
    0b010_110_010_010_111, // 1
    0b111_001_111_100_111, // 2
    0b111_001_111_001_111, // 3
    0b101_101_111_001_001, // 4
    0b111_100_111_001_111, // 5
    0b111_100_111_101_111, // 6
    0b111_001_001_001_001, // 7
    0b111_101_111_101_111, // 8
    0b111_101_111_001_111, // 9
    0b111_101_111_101_101, // A
    0b110_101_110_101_110, // B
    0b111_100_100_100_111, // C
    0b110_101_101_101_110, // D
    0b111_100_111_100_111, // E
    0b111_100_111_100_100, // F
];

/// How a missing glyph's hex digits fit its box: each bitmap pixel `scale` px square,
/// `gap` px between digits, `pad` px between the digits and the box's lines, and whether
/// the box keeps its side lines (dropped only when a cell is too narrow for them and three
/// digits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HexBoxLayout {
    scale: usize,
    gap: usize,
    pad: usize,
    sides: bool,
}

impl HexBoxLayout {
    /// The roomiest layout of two rows of `per_row` digits in a `width`×`height` cell — the
    /// largest whole scale with a pixel of air round the digits, then tighter ones at the
    /// bitmap's own size — or `None` when not even that fits (the box is drawn empty). The
    /// box's top and bottom lines sit a pixel inside the cell, so stacked boxes stay apart.
    fn fit(per_row: usize, width: usize, height: usize) -> Option<Self> {
        let rows_width = |layout: &Self| per_row * 3 * layout.scale + (per_row - 1) * layout.gap;
        let room_height = height.saturating_sub(4);
        let scaled = (1..=8).rev().map(|scale| Self {
            scale,
            gap: scale,
            pad: 1,
            sides: true,
        });
        let tight = [(1, 0, true), (0, 0, true), (0, 0, false)].map(|(gap, pad, sides)| Self {
            scale: 1,
            gap,
            pad,
            sides,
        });
        scaled.chain(tight).find(|layout| {
            rows_width(layout) + 2 * layout.pad + if layout.sides { 2 } else { 0 } <= width
                && 11 * layout.scale + 2 * layout.pad <= room_height
        })
    }
}

/// A `width`×`height` coverage canvas (white, alpha 255 where inked) for a character no font
/// draws (ADR-650): a box filling its cells, a pixel in from the top and bottom, holding its
/// code point in hex on two rows — `03`/`78` for U+0378, `03F`/`FFD` for U+3FFFD — as Emacs
/// draws one and many terminals do. The caller recolours it with the face's foreground.
pub(super) fn hex_box(character: char, width: usize, height: usize) -> Vec<u8> {
    fn ink(rgba: &mut [u8], width: usize, height: usize, x: usize, y: usize) {
        if x < width && y < height {
            let index = (y * width + x) * 4;
            rgba[index..index + 4].copy_from_slice(&[255; 4]);
        }
    }
    let mut rgba = vec![0u8; width * height * 4];
    if width == 0 || height == 0 {
        return rgba;
    }
    let code = character as u32;
    let (digits, per_row) = if code <= 0xFFFF {
        (format!("{code:04X}"), 2)
    } else {
        (format!("{code:06X}"), 3)
    };
    let layout = HexBoxLayout::fit(per_row, width, height);
    let (top, bottom) = if height >= 6 {
        (1, height - 2)
    } else {
        (0, height - 1)
    };
    for x in 0..width {
        ink(&mut rgba, width, height, x, top);
        ink(&mut rgba, width, height, x, bottom);
    }
    if layout.is_none_or(|layout| layout.sides) {
        for y in top..=bottom {
            ink(&mut rgba, width, height, 0, y);
            ink(&mut rgba, width, height, width - 1, y);
        }
    }
    let Some(layout) = layout else {
        return rgba;
    };
    let scale = layout.scale;
    let block_width = per_row * 3 * scale + (per_row - 1) * layout.gap;
    let block_height = 11 * scale;
    let left = (width - block_width) / 2;
    let upper = top + (bottom + 1 - top - block_height) / 2;
    for (index, digit) in digits.chars().enumerate() {
        let bitmap = HEX_DIGIT_BITMAPS[digit.to_digit(16).unwrap_or(0) as usize];
        let digit_left = left + (index % per_row) * (3 * scale + layout.gap);
        let digit_top = upper + (index / per_row) * 6 * scale;
        for bit_row in 0..5 {
            for bit_column in 0..3 {
                if bitmap & (1 << (14 - (bit_row * 3 + bit_column))) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        ink(
                            &mut rgba,
                            width,
                            height,
                            digit_left + bit_column * scale + dx,
                            digit_top + bit_row * scale + dy,
                        );
                    }
                }
            }
        }
    }
    rgba
}

/// Whether cluster `g` is a geometric MARK rather than text: one character from Unicode's
/// Geometric Shapes block (`●` `■` `◆` `▲` `○` …) or the large circles and squares of
/// Miscellaneous Symbols and Arrows (`⬤` `⬛` `⭕`), or a check mark or cross from Dingbats
/// (`✓` `✔` `✗` `✘`, a gutter's pass and fail marks). These are drawn as status dots,
/// bullets and markers, which read as centred on the text beside them; their fonts place
/// them on the baseline at heights that differ from font to font (ADR-516, ADR-611). Box
/// drawing and block elements are not here: they fill their cell edge to edge already.
pub(super) fn is_centred_symbol(g: &str) -> bool {
    let mut chars = g.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    matches!(
        c,
        '\u{25A0}'..='\u{25FF}' | '\u{2B1B}'..='\u{2B2F}' | '\u{2B55}' | '\u{2713}'..='\u{2718}'
    )
}

/// The first and last rows of a baked `w`×`h` RGBA canvas that carry ink, or `None` for a
/// blank one. Ink is any pixel with coverage, so a gray glyph (coverage in the alpha) and a
/// subpixel one (coverage per channel) are measured alike.
pub(super) fn ink_rows(rgba: &[u8], w: usize, h: usize) -> Option<(usize, usize)> {
    let stride = w * 4;
    let inked = |row: &usize| {
        rgba[row * stride..(row + 1) * stride]
            .chunks(4)
            .any(|p| p[3] > 0 && p[..3].iter().any(|c| *c > 0))
    };
    Some(((0..h).find(inked)?, (0..h).rev().find(inked)?))
}

/// Move the rows of a baked `w`×`h` RGBA canvas so its ink is centred on `middle` (px from
/// the top: the optical middle of lowercase text, half an x-height above the baseline,
/// ADR-611) as near as whole rows and the canvas allow: ink never leaves it, so a mark too
/// tall to centre there ends up against the edge it was moving toward. A blank canvas is left as it is. The move
/// is a rotation of whole rows: the rows that wrap round are ones the ink leaves blank, since
/// it moves by at most the margin on the side it moves into.
fn centre_ink_vertically(rgba: &mut [u8], w: usize, h: usize, middle: f32) {
    let Some((first, last)) = ink_rows(rgba, w, h) else {
        return;
    };
    let ink_middle = (first + last + 1) as f32 / 2.0;
    let shift =
        ((middle - ink_middle).round() as i32).clamp(-(first as i32), (h - 1 - last) as i32);
    let stride = w * 4;
    if shift < 0 {
        rgba.rotate_left(shift.unsigned_abs() as usize * stride);
    } else {
        rgba.rotate_right(shift as usize * stride);
    }
}

/// Where a cluster's glyphs sit in its baked canvas. `Baseline { y, .. }` puts the text
/// baseline at row `y` (the shared grid baseline, so a fallback symbol aligns with
/// the surrounding text); with `grid: Some(cell_w)` each glyph is moved onto the cell of
/// the char it starts at (a ligature unit, `grid_shift`). `Center` ignores the baseline
/// and centers the glyph's bounding box in the canvas — for color emoji, which have no
/// useful text baseline.
pub(super) enum Placement {
    Baseline { y: i32, grid: Option<i32> },
    Center,
}

/// How far to move glyph `gl` of a ligature unit so it starts on its char's cell rather
/// than at the font's pen position: a unit is ASCII, one cell per byte, so the char at
/// byte `start` owns cell `start`. The font's advance is fractional and the cell is
/// rounded, so without this the pen drifts off the grid by up to half a pixel per char.
/// Zero when `grid` is `None` (a single cluster, placed exactly as before).
fn grid_shift(gl: &cosmic_text::LayoutGlyph, grid: Option<i32>) -> i32 {
    match grid {
        Some(cell_w) => gl.start as i32 * cell_w - gl.x.round() as i32,
        None => 0,
    }
}

/// The ASCII punctuation programming ligatures are made of (`->`, `!=`, `<=>`, `|>`,
/// `::`, `/*`, `&&`, `===`). Letters and digits are left out on purpose: a run of them is
/// a word, and caching every word as a unit would grow the glyph cache per identifier.
fn ligature_byte(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'/'
            | b':'
            | b';'
            | b'<'
            | b'='
            | b'>'
            | b'?'
            | b'@'
            | b'\\'
            | b'^'
            | b'_'
            | b'|'
            | b'~'
    )
}

/// The longest run shaped as one unit; a longer run (a `=====` rule) is cut into units
/// this long, so the glyph cache stays bounded by what the font can ligate.
const MAX_LIGATURE_RUN: usize = 8;

/// Whether `unit` is a ligature unit — two or more ligature bytes — rather than one
/// grapheme cluster. Unambiguous: every ASCII punctuation char is a cluster of its own.
pub(crate) fn is_ligature_unit(unit: &str) -> bool {
    unit.len() > 1 && unit.bytes().all(ligature_byte)
}

/// The cells a unit of `text_units` spans: one per byte for a ligature unit, the
/// cluster's own width otherwise.
pub(crate) fn unit_cells(unit: &str) -> usize {
    if is_ligature_unit(unit) {
        unit.len()
    } else {
        cluster_cells(unit)
    }
}

/// The cells a block caret over `text` covers (ADR-515): the text's width, at least one, so
/// the caret over a wide character covers both its cells.
pub(crate) fn caret_cells(text: &str) -> usize {
    unit_cells(text).max(1)
}

/// What a block caret at `(row, col)` draws over its solid fill (ADR-515): the text under it
/// as an ordinary text op, in its own face coloured `ground`, the window background
/// ([`Face::under_caret`]). Both painters draw the fill, `caret_cells` wide, then this.
pub(crate) fn caret_glyph(
    row: u16,
    col: u16,
    (text, face): &(String, crate::host::gui::Face),
    ground: [u8; 3],
) -> Op {
    Op::Text {
        row,
        col,
        s: text.clone(),
        face: face.under_caret(ground),
    }
}

/// The units a `:text` op is drawn in: its grapheme clusters, or with `ligatures` on,
/// its clusters with every run of two or more punctuation chars (`ligature_byte`) taken
/// as ONE unit, so the run is shaped together and the font's ligatures form. Each unit
/// is rasterised and cached as one canvas `unit_cells` wide, so a ligature spanning N
/// cells occupies exactly those N cells and the grid never moves.
pub(crate) fn text_units(text: &str, ligatures: bool) -> TextUnits<'_> {
    if ligatures {
        TextUnits::Ligated { text, at: 0 }
    } else {
        TextUnits::Clusters(text.graphemes(true))
    }
}

/// The iterator `text_units` returns.
pub(crate) enum TextUnits<'a> {
    Clusters(unicode_segmentation::Graphemes<'a>),
    Ligated { text: &'a str, at: usize },
}

impl<'a> Iterator for TextUnits<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        match self {
            TextUnits::Clusters(clusters) => clusters.next(),
            TextUnits::Ligated { text, at } => {
                let rest = &text[*at..];
                if rest.is_empty() {
                    return None;
                }
                let mut run = rest
                    .bytes()
                    .take_while(|byte| ligature_byte(*byte))
                    .count()
                    .min(MAX_LIGATURE_RUN);
                // A combining mark after the run belongs to its last char's cluster.
                if run >= 2 && rest[run - 1..].graphemes(true).next().map(str::len) != Some(1) {
                    run -= 1;
                }
                let unit = if run >= 2 {
                    &rest[..run]
                } else {
                    rest.graphemes(true).next().unwrap_or(rest)
                };
                *at += unit.len();
                Some(unit)
            }
        }
    }
}

/// Shape grapheme cluster `g` into a fresh cosmic-text buffer at `px` / line height
/// `line_h`, in family/style `attrs`. The layout box is generous so a wide glyph
/// isn't wrapped or clipped during shaping.
pub(super) fn shape_cluster(
    shared: &mut FontShared,
    g: &str,
    attrs: Attrs,
    px: f32,
    w: f32,
    line_h: f32,
) -> CtBuffer {
    let mut tb = CtBuffer::new(&mut shared.fs, Metrics::new(px.max(1.0), line_h.max(1.0)));
    tb.set_size(Some(w + px), Some(line_h + px));
    tb.set_text(g, &attrs, Shaping::Advanced, None);
    tb.shape_until_scroll(&mut shared.fs, false);
    tb
}

/// True if the cluster's first rasterised glyph is a *color* (emoji) bitmap — the
/// signal to size + center it rather than baseline-align it as text.
pub(super) fn first_glyph_is_color(shared: &mut FontShared, tb: &CtBuffer) -> bool {
    for run in tb.layout_runs() {
        for gl in run.glyphs.iter() {
            let phys = gl.physical((0.0, 0.0), 1.0);
            if let Some(img) = shared.swash.get_image(&mut shared.fs, phys.cache_key) {
                return matches!(img.content, SwashContent::Color);
            }
        }
    }
    false
}

/// Composite a shaped cluster's glyphs into the RGBA canvas `rgba` (`cw`×`ch`).
/// `Baseline` lays each glyph at its pen position on the shared baseline (text);
/// `Center` puts the glyph's bounding box in the middle of the canvas (emoji).
/// Color glyphs keep their own RGBA; mask glyphs store coverage as white + alpha
/// (the caller recolors them with the face fg).
pub(super) fn composite_cluster(
    shared: &mut FontShared,
    tb: &CtBuffer,
    rgba: &mut [u8],
    cw: usize,
    ch: usize,
    place: Placement,
    hint: Hint,
) {
    for run in tb.layout_runs() {
        for gl in run.glyphs.iter() {
            let phys = gl.physical((0.0, 0.0), 1.0);
            // an outline glyph hinted as the window says (ADR-730); a colour glyph as swash
            // draws it
            let hinted = shared
                .hinted
                .mask(&mut shared.fs, phys.cache_key, hint, 1.0);
            let img = match &hinted {
                Some(img) => img,
                None => match shared.swash.get_image(&mut shared.fs, phys.cache_key) {
                    Some(img) => img,
                    None => continue,
                },
            };
            let (iw, ih) = (img.placement.width as i32, img.placement.height as i32);
            let (ox, oy) = match place {
                Placement::Baseline { y, grid } => (
                    phys.x + img.placement.left + grid_shift(gl, grid),
                    y + phys.y - img.placement.top,
                ),
                Placement::Center => ((cw as i32 - iw) / 2, (ch as i32 - ih) / 2),
            };
            match img.content {
                SwashContent::Mask => {
                    for ry in 0..ih {
                        for rx in 0..iw {
                            let a = img.data[(ry * iw + rx) as usize];
                            canvas_over(rgba, cw, ch, ox + rx, oy + ry, 255, 255, 255, a);
                        }
                    }
                }
                SwashContent::Color => {
                    for ry in 0..ih {
                        for rx in 0..iw {
                            let i = ((ry * iw + rx) * 4) as usize;
                            canvas_over(
                                rgba,
                                cw,
                                ch,
                                ox + rx,
                                oy + ry,
                                img.data[i],
                                img.data[i + 1],
                                img.data[i + 2],
                                img.data[i + 3],
                            );
                        }
                    }
                }
                SwashContent::SubpixelMask => {}
            }
        }
    }
}

/// Composite a shaped cluster's glyphs into `rgba` as a **subpixel** mask: R/G/B carry
/// the coverage of each channel's third of the pixel (rasterised at 3× horizontal
/// resolution and LCD-filtered, `lcd_filter`, hinted like the gray path), A is the max
/// of the three so the blit's
/// "anything here?" test still works. `bgr` flips the channel order for a panel whose
/// subpixels run blue-first. Baseline-placed like text. Returns false — leaving `rgba`
/// untouched — if no glyph had an outline to render this way (a bitmap-only face),
/// so the caller can fall back to the gray mask.
pub(super) fn composite_cluster_subpixel(
    shared: &mut FontShared,
    tb: &CtBuffer,
    rgba: &mut [u8],
    cw: usize,
    ch: usize,
    baseline: i32,
    grid: Option<i32>,
    bgr: bool,
    hint: Hint,
) -> bool {
    let mut drew = false;
    for run in tb.layout_runs() {
        for gl in run.glyphs.iter() {
            let phys = gl.physical((0.0, 0.0), 1.0);
            let key = phys.cache_key;
            // The outline at THREE TIMES the horizontal resolution, one coverage per
            // subpixel, as FreeType does for LCD text — not three whole-pixel renders shifted a
            // third of a pixel apart (swash's own `Format::Subpixel`), which leaves every stem
            // edge a hard orange or blue fringe — hinted, offset and slanted exactly as the
            // gray glyph is (`HintedGlyphs::mask`), so it is the gray glyph with three
            // coverages. `lcd_filter` then spreads each subpixel over its neighbours.
            let Some(img) = shared
                .hinted
                .mask(&mut shared.fs, key, hint, LCD_OVERSAMPLE as f32)
            else {
                continue;
            };
            if img.data.len() < (img.placement.width * img.placement.height) as usize {
                continue;
            }
            let mask = lcd_filter(
                &img.data,
                img.placement.left,
                img.placement.width as usize,
                img.placement.height as usize,
                bgr,
            );
            let (iw, ih) = (mask.width as i32, img.placement.height as i32);
            let (ox, oy) = (
                phys.x + mask.left + grid_shift(gl, grid),
                baseline + phys.y - img.placement.top,
            );
            for ry in 0..ih {
                for rx in 0..iw {
                    let i = ((ry * iw + rx) * 3) as usize;
                    let (r, g, b) = (mask.rgb[i], mask.rgb[i + 1], mask.rgb[i + 2]);
                    let a = r.max(g).max(b);
                    if a == 0 {
                        continue;
                    }
                    let (x, y) = (ox + rx, oy + ry);
                    if x < 0 || y < 0 || x >= cw as i32 || y >= ch as i32 {
                        continue;
                    }
                    let idx = (y as usize * cw + x as usize) * 4;
                    // Per-channel union with what's there (two glyphs of one cluster
                    // may overlap — a base + combining mark): the max coverage wins.
                    rgba[idx] = rgba[idx].max(r);
                    rgba[idx + 1] = rgba[idx + 1].max(g);
                    rgba[idx + 2] = rgba[idx + 2].max(b);
                    rgba[idx + 3] = rgba[idx + 3].max(a);
                    drew = true;
                }
            }
        }
    }
    drew
}

pub(super) fn fill_cell(
    canvas: &mut Canvas,
    left: usize,
    top: usize,
    w: usize,
    h: usize,
    color: u32,
) {
    let fb_w = canvas.w;
    let columns = canvas.cols(left, w);
    if columns.is_empty() {
        return;
    }
    for y in canvas.rows(top, h) {
        let row = y * fb_w - canvas.first;
        canvas.buf[row + columns.start..row + columns.end].fill(color);
    }
}

/// Fill a sub-pixel-positioned rounded rectangle with `color` at `opacity` (0..1),
/// anti-aliased. The shape is a signed-distance field: the distance from each pixel
/// centre to the rect's rounded core (the rect inset by `radius` on every side)
/// gives a 1px coverage ramp at the edge, so corners and fractional edges read
/// smooth instead of stair-stepped. `radius == 0` is a sharp rect (full coverage
/// inside, just the opacity blend). Blends over whatever's already in `buf`
/// (`blend`), so a faded overlay shows the content beneath it. A dimension thinner than a
/// logical pixel is a hairline and snaps to whole device pixels first (`snap_hairline`).
#[allow(clippy::too_many_arguments)]
pub(super) fn fill_rrect(
    canvas: &mut Canvas,
    fx: f32,
    fy: f32,
    fw: f32,
    fh: f32,
    radius: f32,
    color: [u8; 3],
    opacity: f32,
    scale: f32,
) {
    if fw <= 0.0 || fh <= 0.0 || opacity <= 0.0 {
        return;
    }
    // A hairline — a dimension thinner than one LOGICAL pixel — snaps to a whole
    // number of device pixels (one per logical pixel, so 2 px at 2×) centred where it
    // was asked for. Otherwise a 0.45 px rule lands on 1 or 2 solid pixels depending on
    // which pixel boundary its fractional position straddles: uneven, and different
    // for every divider. Snapped, every hairline in a window is the same crisp line.
    let (fx, fw, fy, fh, radius) = snap_hairline(fx, fw, fy, fh, radius, scale);
    let (fb_w, fb_h) = (canvas.w, canvas.h);
    let base = opacity.clamp(0.0, 1.0) * 255.0;
    let r = radius.max(0.0).min(fw / 2.0).min(fh / 2.0);
    // The inner core the corners round around: the rect inset by `r` on each side.
    let (rx0, ry0) = (fx + r, fy + r);
    let (rx1, ry1) = (fx + fw - r, fy + fh - r);
    let x0 = (fx.floor().max(0.0) as usize).max(canvas.x0);
    let y0 = (fy.floor().max(0.0) as usize).max(canvas.y0);
    let x1 = ((fx + fw).ceil().max(0.0) as usize)
        .min(fb_w)
        .min(canvas.x1);
    let y1 = ((fy + fh).ceil().max(0.0) as usize)
        .min(fb_h)
        .min(canvas.y1);
    for py in y0..y1 {
        let cy = py as f32 + 0.5;
        let row = py * fb_w - canvas.first;
        for px in x0..x1 {
            let cx = px as f32 + 0.5;
            let dx = (rx0 - cx).max(cx - rx1).max(0.0);
            let dy = (ry0 - cy).max(cy - ry1).max(0.0);
            // Inside the straight body dx==dy==0 → full coverage; in a corner the
            // euclidean distance past the core gives the rounded falloff.
            let cov_f = if r <= 0.0 {
                1.0
            } else {
                (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0)
            };
            if cov_f <= 0.0 {
                continue;
            }
            let cov = (base * cov_f) as u32;
            if cov == 0 {
                continue;
            }
            let idx = row + px;
            canvas.buf[idx] = blend(canvas.buf[idx], color, cov.min(255) as u8);
        }
    }
}

/// The hairline rule behind `fill_rrect`: a rect dimension under one logical pixel
/// (`scale` device px) becomes exactly `max(1, round(scale))` device pixels, placed so
/// the requested centre is inside them; the snapped line is square-cornered (a
/// radius on a 1 px line only fades it). Both axes are checked independently, so a
/// thin vertical and a thin horizontal rule both snap. Returns the (possibly)
/// adjusted `(x, w, y, h, radius)`; a rect that isn't a hairline passes through.
pub(crate) fn snap_hairline(
    fx: f32,
    fw: f32,
    fy: f32,
    fh: f32,
    radius: f32,
    scale: f32,
) -> (f32, f32, f32, f32, f32) {
    let logical = scale.max(1.0);
    let hair = logical.round().max(1.0);
    let snap = |pos: f32, len: f32| -> (f32, f32) {
        let centre = pos + len / 2.0;
        ((centre - hair / 2.0).round(), hair)
    };
    let thin_w = fw < logical;
    let thin_h = fh < logical;
    if !thin_w && !thin_h {
        return (fx, fw, fy, fh, radius);
    }
    let (fx, fw) = if thin_w { snap(fx, fw) } else { (fx, fw) };
    let (fy, fh) = if thin_h { snap(fy, fh) } else { (fy, fh) };
    (fx, fw, fy, fh, 0.0)
}

/// Draw the text cursor at a cell per its `style`:
///   * `Block` — overlay 50% white on the whole cell, so the glyph under it
///     stays faintly visible (the terminal-style caret), plus a crisp solid
///     rim around the cell so the cursor reads unambiguously against any
///     background (a translucent fill alone sinks into a busy highlight —
///     e.g. the bracket-match block — and the eye loses which cell owns it);
///   * `Hollow` — the rim alone, thinner: an outline box, the cursor of a window
///     without focus (Emacs's and kitty's unfocused caret);
///   * `Bar` — a thin, solid vertical line on the cell's left edge (a modern
///     GUI insertion caret) that doesn't obscure the glyph;
///   * `Underline` — a thin solid rule along the cell bottom.
/// `color` is the op's caret colour: the block's wash and every solid stroke take
/// it; `None` keeps the defaults (a white wash, `CURSOR_FG` strokes).
/// The bar/underline thickness scales with the cell so it stays proportional on
/// HiDPI (≥2 physical px). They paint solid rather than a blend, so a 2px caret
/// reads crisply.
/// `draw_top`/`draw_bottom` are already clamped to the visible region `[oy, fb_h)`.
/// `cell_top` is the logical (unclipped) top of the cursor cell in framebuffer pixels;
/// it may be negative or above `oy` when the cursor is partially scrolled off the top.
/// Used for the rim's horizontal edges and the underline, which sit on the logical cell.
#[allow(clippy::too_many_arguments)]
pub(super) fn cursor_cell(
    canvas: &mut Canvas,
    left: usize,
    draw_top: usize,
    draw_bottom: usize,
    w: usize,
    h: usize,
    cell_top: isize,
    style: crate::host::gui::CursorStyle,
    color: Option<[u8; 3]>,
) {
    use crate::host::gui::CursorStyle;
    // The band clips the visible slice further; everything below derives from it.
    let draw_top = draw_top.max(canvas.y0);
    let draw_bottom = draw_bottom.min(canvas.y1);
    if draw_top >= draw_bottom {
        return;
    }
    let stroke = pack(color.unwrap_or(CURSOR_FG));
    let fb_w = canvas.w;
    // Every span below is computed on the unclipped cell, then cut to the canvas rect, so a
    // rect that holds half the caret paints exactly that half.
    let (clip_x0, clip_x1) = (canvas.x0, canvas.x1);
    let clip = |from: usize, to: usize| from.max(clip_x0)..to.min(clip_x1);
    match style {
        CursorStyle::Block | CursorStyle::Hollow => {
            let first = canvas.first;
            let buf = &mut *canvas.buf;
            if style == CursorStyle::Block {
                let wash = color.unwrap_or([0xff, 0xff, 0xff]);
                for y in draw_top..draw_bottom {
                    let row = y * fb_w - first;
                    for x in clip(left, (left + w).min(fb_w)) {
                        buf[row + x] = blend(buf[row + x], wash, 128);
                    }
                }
            }
            // The rim, scaled like the bar caret so it stays proportional on HiDPI.
            // Vertical edges span the visible slice; horizontal edges sit at the
            // LOGICAL cell top/bottom (cell_top may be off-screen when the cursor is
            // partially scrolled off).
            let t = cursor_rim(w, style);
            let x0 = left;
            let x1 = (left + w).min(fb_w);
            for y in draw_top..draw_bottom {
                let row = y * fb_w - first;
                for x in clip(x0, (x0 + t).min(fb_w)) {
                    buf[row + x] = stroke;
                }
                for x in clip(x1.saturating_sub(t), x1) {
                    buf[row + x] = stroke;
                }
            }
            let edges = [
                (cell_top, cell_top + t as isize),
                (cell_top + h as isize - t as isize, cell_top + h as isize),
            ];
            for (ey0, ey1) in edges {
                let y0 = ey0.max(draw_top as isize).max(0) as usize;
                let y1 = ey1.min(draw_bottom as isize).max(0) as usize;
                for y in y0..y1 {
                    let row = y * fb_w - first;
                    for x in clip(x0, x1) {
                        buf[row + x] = stroke;
                    }
                }
            }
        }
        CursorStyle::Bar => {
            let thickness = (w / 8).max(2);
            fill_cell(
                canvas,
                left,
                draw_top,
                thickness,
                draw_bottom - draw_top,
                stroke,
            );
        }
        CursorStyle::Underline => {
            let thickness = (h / 10).max(2);
            // Underline sits at the bottom of the logical cell regardless of clipping.
            let uy = (cell_top + h as isize).saturating_sub(thickness as isize);
            if uy >= 0 {
                let uy = uy as usize;
                if uy >= draw_top && uy < draw_bottom {
                    let visible = thickness.min(draw_bottom - uy);
                    fill_cell(canvas, left, uy, w, visible, stroke);
                }
            }
        }
    }
}

/// The rim thickness of a block or hollow cursor `w` px wide: a tenth of the cell
/// (never under 2 px) for a block, a twelfth (never under 1 px) for the hollow box,
/// which is an outline and reads as one only when thinner than the focused caret.
/// Shared with the GPU target (`gpu::cursor_quads`), so both paint the same box.
pub(crate) fn cursor_rim(w: usize, style: crate::host::gui::CursorStyle) -> usize {
    match style {
        crate::host::gui::CursorStyle::Hollow => (w / 12).max(1),
        _ => (w / 10).max(2),
    }
}

#[cfg(test)]
mod text_aa_tests {
    use super::*;

    /// A subpixel-rendered cluster carries three coverages per pixel that differ from
    /// one another somewhere along a stem's edge — the whole point of LCD text — and
    /// the gray path renders the same glyph as one coverage in the alpha.
    #[test]
    fn subpixel_text_renders_per_channel_coverage() {
        let mut r = Renderer::new(1.0, default_families(), 15.0);
        r.set_text_aa(TextAa::Subpixel);
        let sub = r.build_cluster("l", r.default_family, false, false, 1, true);
        assert!(sub.subpixel, "the subpixel path fell back to gray");
        let fringe = sub
            .rgba
            .chunks(4)
            .any(|p| p[3] > 0 && (p[0] != p[1] || p[1] != p[2]));
        assert!(fringe, "no per-channel coverage differences at all");
        let gray = r.build_cluster("l", r.default_family, false, false, 1, false);
        assert!(!gray.subpixel);
        assert!(gray.rgba.chunks(4).any(|p| p[3] > 0));
    }

    /// A subpixel glyph carries the same ink as its gray twin: the 3× raster and the
    /// filter move coverage between stripes, never add or lose it. A transform applied
    /// the wrong way round (offset scaled twice, the outline left at 1×) lands the glyph
    /// a third as wide or in the wrong place, and the ink no longer matches.
    #[test]
    fn subpixel_text_keeps_the_gray_glyphs_ink() {
        let mut r = Renderer::new(1.0, default_families(), 16.0);
        r.set_text_aa(TextAa::Subpixel);
        let ink = |rgba: &[u8], channels: &[usize]| -> f64 {
            rgba.chunks(4)
                .map(|p| channels.iter().map(|&c| p[c] as f64).sum::<f64>())
                .sum::<f64>()
                / channels.len() as f64
        };
        for glyph in ["l", "o", "W"] {
            let sub = r.build_cluster(glyph, r.default_family, false, false, 1, true);
            let gray = r.build_cluster(glyph, r.default_family, false, false, 1, false);
            assert!(sub.subpixel, "{glyph}: the subpixel path fell back to gray");
            let (lcd, alpha) = (ink(&sub.rgba, &[0, 1, 2]), ink(&gray.rgba, &[3]));
            let ratio = lcd / alpha;
            assert!(
                (0.85..1.15).contains(&ratio),
                "{glyph}: subpixel ink {lcd} vs gray {alpha}"
            );
        }
    }

    /// A solid run of subpixels stays solid through the filter: the weights sum to one.
    #[test]
    fn the_lcd_filter_keeps_a_solid_run_solid() {
        let mask = lcd_filter(&[255; 12], 0, 12, 1, false);
        // pixels 1 and 2 are wholly inside the run, two subpixels from either end
        assert_eq!(mask.left, -1);
        assert_eq!(&mask.rgb[2 * 3..3 * 3], &[255, 255, 255]);
    }

    /// One lit stripe — a stem edge covering the green third of a pixel — is shared with
    /// its neighbours, so the pixel reads near neutral instead of a saturated stripe, and
    /// the stripes two away get the filter's tail.
    #[test]
    fn the_lcd_filter_spreads_one_stripe_over_its_neighbours() {
        // subpixel 4 is pixel 1's green stripe
        let mask = lcd_filter(&[255], 4, 1, 1, false);
        assert_eq!(mask.left, 0);
        assert_eq!(&mask.rgb[3..6], &[77, 86, 77], "pixel 1: R G B");
        assert_eq!(mask.rgb[2], 8, "pixel 0's blue, two stripes left");
        assert_eq!(mask.rgb[6], 8, "pixel 2's red, two stripes right");
    }

    /// On a B-G-R panel the pixel's LEFT stripe is blue.
    #[test]
    fn the_lcd_filter_puts_the_left_stripe_in_blue_on_a_bgr_panel() {
        // subpixel 3 is pixel 1's left stripe
        let rgb = lcd_filter(&[255], 3, 1, 1, false);
        let bgr = lcd_filter(&[255], 3, 1, 1, true);
        assert_eq!(&rgb.rgb[3..6], &[86, 77, 8]);
        assert_eq!(&bgr.rgb[3..6], &[8, 77, 86]);
    }
}

#[cfg(test)]
mod text_contrast_tests {
    use super::*;

    /// The coverage curve: identity at γ = 1, a lift everywhere in between at γ > 1,
    /// monotone, and with 0 and 255 as fixed points so a glyph's interior and exterior
    /// never move.
    #[test]
    fn the_contrast_curve_lifts_partial_coverage_and_keeps_the_ends() {
        let flat = contrast_lut(1.0);
        assert!(
            (0..=255).all(|i| flat[i] == i as u8),
            "γ=1 must be the identity"
        );
        let lut = contrast_lut(1.6);
        assert_eq!((lut[0], lut[255]), (0, 255));
        // strictly above the identity through the body of the range; the last entries
        // round back onto it (254 → 254.4)
        assert!(
            (1..250).all(|i| lut[i] > i as u8) && (250..255).all(|i| lut[i] >= i as u8),
            "γ>1 must lift every partial coverage"
        );
        assert!(
            lut.windows(2).all(|w| w[0] <= w[1]),
            "the curve must be monotone"
        );
        assert!(
            lut[128] >= 160,
            "half coverage should lift markedly at γ=1.6: {}",
            lut[128]
        );
    }

    /// Text composites in the ENCODED space, so a partly covered pixel comes out at the
    /// fraction of the pixel the outline covers — 50% coverage of white on black is
    /// mid-grey, not the 188/255 a linear-light lerp produces. This is the whole
    /// difference between text that reads crisp and text that reads puffy, so it is
    /// pinned as numbers rather than left to the eye.
    #[test]
    fn text_composites_in_srgb_space_not_linear_light() {
        assert_eq!(blend_text(0x000000, [0xff; 3], 128) & 0xff, 128);
        assert_eq!(blend_text(0x000000, [0xff; 3], 64) & 0xff, 64);
        assert_eq!(blend_text(0xffffff, [0; 3], 128) & 0xff, 127);
        // the ends are exact, and the linear path (geometry, cursor) is left alone
        assert_eq!(blend_text(0x000000, [0xff; 3], 0), 0x000000);
        assert_eq!(blend_text(0x000000, [0xff; 3], 255), 0xffffff);
        assert!(
            blend(0x000000, [0xff; 3], 128) & 0xff > 180,
            "the linear-light blend must stay as it is for geometry"
        );
        // per-channel subpixel coverage lerps the same way, so a gray and an LCD glyph
        // side by side carry the same weight
        assert_eq!(
            blend_text_rgb(0x000000, [0xff; 3], [128, 128, 128]),
            0x808080
        );
        assert_eq!(
            blend_text_rgb(0x000000, [0xff; 3], [255, 128, 0]) & 0xffffff,
            0xff8000
        );
    }

    /// Ink (blue-channel sum) of the glyph `l` drawn in `fg` over a canvas of `ground`
    /// at contrast `gamma`.
    fn ink(r: &mut Renderer, gamma: f32, fg: [u8; 3], ground: u32) -> (u64, Vec<u32>) {
        r.set_text_contrast(gamma);
        let mut buf = vec![ground; 32 * 32];
        let mut canvas = Canvas::full(&mut buf, 32, 32);
        r.draw_cluster(&mut canvas, 2, 2, "l", None, false, false, 1, fg, 0);
        (buf.iter().map(|&p| (p & 0xff) as u64).sum(), buf)
    }

    /// The lift applies only where the text is lighter than its ground: white on black
    /// gains ink at γ > 1, and black on white renders identically at γ = 1 and γ = 1.8.
    #[test]
    fn the_lift_is_one_sided_light_on_dark_only() {
        let mut r = Renderer::new(1.0, default_families(), 15.0);
        r.set_text_aa(TextAa::Gray);
        let (plain, _) = ink(&mut r, 1.0, [0xff; 3], 0);
        let (lifted, _) = ink(&mut r, 1.8, [0xff; 3], 0);
        assert!(
            lifted > plain,
            "white on black should gain ink: {plain} -> {lifted}"
        );
        let (_, a) = ink(&mut r, 1.0, [0; 3], 0xffffff);
        let (_, b) = ink(&mut r, 1.8, [0; 3], 0xffffff);
        assert_eq!(a, b, "dark on light must be untouched by the lift");
    }

    fn rgb(pixel: u32) -> [u8; 3] {
        [(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]
    }

    /// The encoded lerp `TextInk` takes its weight from: plain bytes, per channel.
    fn encoded_lerp(ground: [u8; 3], fg: [u8; 3], cov: u8) -> [u8; 3] {
        let a = cov as u32;
        [0, 1, 2].map(|k| ((ground[k] as u32 * (255 - a) + fg[k] as u32 * a + 127) / 255) as u8)
    }

    /// Text blends in LINEAR light with the encoded lerp's weight (ADR-611, Ghostty's
    /// `linear-corrected`): over every pairing of bedit's colours and partial coverage, the
    /// result's luminance is the encoded lerp's (of the two luminances) within a byte's worth, while a pair of
    /// differing hues mixes in linear light, so the result is a different colour than the
    /// encoded lerp's.
    #[test]
    fn text_mixes_hue_in_linear_light_at_the_encoded_lerps_weight() {
        let colours: [[u8; 3]; 6] = [
            [0xcd, 0xd6, 0xf4], // text
            [0x1e, 0x1e, 0x2e], // base
            [0xf3, 0x8b, 0xa8], // red
            [0xa6, 0xe3, 0xa1], // green
            [0x89, 0xb4, 0xfa], // blue
            [0x45, 0x47, 0x5a], // surface
        ];
        let mut hue_moved = 0;
        for fg in colours {
            for ground in colours {
                for cov in [32u8, 96, 128, 160, 224] {
                    let out = rgb(blend_text(pack(ground), fg, cov));
                    let lerped = encoded_lerp(ground, fg, cov);
                    let c = cov as f32 / 255.0;
                    let (fg_luminance, ground_luminance) = (luminance(fg), luminance(ground));
                    let want = srgb_decode(
                        srgb_encode(fg_luminance) * c + srgb_encode(ground_luminance) * (1.0 - c),
                    );
                    let got = luminance(out);
                    assert!(
                        (got - want).abs() <= 0.004,
                        "{fg:?} over {ground:?} at {cov}: luminance {got}, the encoded lerp's \
                         {want}"
                    );
                    if out.iter().zip(lerped).any(|(a, b)| a.abs_diff(b) >= 3) {
                        hue_moved += 1;
                    }
                }
            }
        }
        assert!(
            hue_moved > 20,
            "only {hue_moved} blends mixed their hue apart from the encoded lerp"
        );
    }

    /// A blend table holds what the blend computes: every coverage over every ground, gray
    /// and per channel, lifted or not, reads back the bytes `over` and `over_rgb` write.
    #[test]
    fn a_blend_table_answers_the_blend_byte_for_byte() {
        let lut = contrast_lut(1.4);
        let mut tables = BlendTables::default();
        for (fg, lift) in [
            ([0xe6, 0xe1, 0xcf], Some(&lut)),
            ([0x20, 0x40, 0xa0], None),
            ([0xff, 0x00, 0x00], Some(&lut)),
        ] {
            let ink = TextInk::new(fg, lift);
            for ground in [0x00_1d_20_21u32, 0x00_ff_ff_ff, 0x00_30_80_30, 0] {
                for cov in 0..=255u8 {
                    let table = tables.table(&ink, ground);
                    assert_eq!(ink.over_with(table, ground, cov), ink.over(ground, cov));
                    let rgb_cov = [cov, cov.wrapping_mul(7), 255 - cov];
                    let table = tables.table(&ink, ground);
                    assert_eq!(
                        ink.over_rgb_with(table, ground, rgb_cov),
                        ink.over_rgb(ground, rgb_cov),
                        "fg {fg:?} ground {ground:06x} cov {rgb_cov:?}"
                    );
                }
            }
        }
    }

    /// `text_contrast` is the perceptual gamma light-on-dark text is weighted at: at γ ≈ 2.2
    /// white on black comes out at the luminance of its coverage — linear light's weight, a
    /// stem's light the same whatever pixel phase it lands on — and at 1.0 at the encoded
    /// lerp's, much less.
    #[test]
    fn the_contrast_gamma_moves_light_text_from_the_encoded_weight_to_linear_lights() {
        let lut = contrast_lut(2.2);
        let lifted = TextInk::new([0xff; 3], Some(&lut));
        let plain = TextInk::new([0xff; 3], None);
        for cov in [64u8, 128, 192] {
            let fraction = cov as f32 / 255.0;
            let linear_weight = luminance(rgb(lifted.over(0, cov)));
            assert!(
                (linear_weight - fraction).abs() < 0.03,
                "γ 2.2 at {cov}: luminance {linear_weight}, coverage {fraction}"
            );
            let encoded_weight = luminance(rgb(plain.over(0, cov)));
            assert!(
                (encoded_weight - srgb_decode(fraction)).abs() < 0.01
                    && encoded_weight < linear_weight - 0.05,
                "γ 1 at {cov}: luminance {encoded_weight}, γ 2.2's {linear_weight}"
            );
        }
    }
}

#[cfg(test)]
mod grid_stability_tests {
    use super::*;

    /// A size change must not move the grid sideways: centring the horizontal remainder
    /// (`width % cell_w`, which depends on the cell size) would slide the grid by up to
    /// half a cell on every font-size step.
    #[test]
    fn the_grid_does_not_slide_sideways_as_the_font_size_changes() {
        let mut r = Renderer::new(1.0, default_families(), 15.0);
        let (w, h) = (1913, 1077); // deliberately not a multiple of any cell size
        let xs: Vec<usize> = (10..=30)
            .map(|px| {
                r.set_font(None, Some(px as f32));
                r.grid_origin(w, h).0
            })
            .collect();
        assert!(
            xs.windows(2).all(|p| p[0] == p[1]),
            "the grid's x origin moved across sizes 10..30: {xs:?}"
        );
    }

    /// Row 0 starts at the window's top edge at every font size and inset, and the rows fill
    /// down to the bottom inset with less than a row left over: a header line on row 0 is the
    /// top of the window, with no strip of margin above it to show as a gap (the bug this rule
    /// replaced: the top margin was the inset plus half the leftover).
    #[test]
    fn row_zero_starts_at_the_top_edge_at_every_size() {
        let mut r = Renderer::new(1.0, default_families(), 15.0);
        let (w, h) = (1913, 1077);
        for inset in [0.0, 8.0, 12.0] {
            r.set_inset(inset);
            for px in 10..=30 {
                r.set_font(None, Some(px as f32));
                let (_, rows) = super::super::bleed::grid_cells(&r, w, h);
                assert_eq!(r.grid_origin(w, h).1, 0, "at {px} px, inset {inset}");
                let below = h - rows as usize * r.cell_h;
                assert!(
                    below >= r.inset() && below < r.inset() + r.cell_h,
                    "at {px} px, inset {inset}: {below} px below the last row"
                );
            }
        }
    }

    /// Setting a font or line height to what it already is must not recompute at all, and a
    /// size change must not throw away what is already rasterised. The cluster cache is keyed
    /// by px, so sizes coexist: a zoom no longer re-rasterises every glyph per step, and a
    /// zoom back to a size already drawn finds its glyphs waiting.
    #[test]
    fn the_cluster_cache_survives_a_size_change() {
        let mut r = Renderer::new(1.0, default_families(), 15.0);
        r.set_font(None, Some(20.0));
        let mut buf = vec![0u32; 32 * 32];
        {
            let mut canvas = Canvas::full(&mut buf, 32, 32);
            r.draw_cluster(&mut canvas, 0, 0, "M", None, false, false, 1, [0xff; 3], 0);
        }
        let warm = r.cache.len();
        assert!(warm > 0, "the cluster cache should have an entry to lose");

        r.set_font(None, Some(20.0)); // same size
        r.set_font(Some(r.default_family), None); // same family
        r.set_line_height(r.line_height); // same line height
        assert_eq!(r.cache.len(), warm, "an unchanged set disturbed the cache");

        // a real change keeps what is there and adds the new size beside it
        r.set_font(None, Some(21.0));
        {
            let mut canvas = Canvas::full(&mut buf, 32, 32);
            r.draw_cluster(&mut canvas, 0, 0, "M", None, false, false, 1, [0xff; 3], 0);
        }
        assert_eq!(r.cache.len(), warm + 1, "the old size was thrown away");

        // …and coming back finds the first entry still there, with nothing new baked
        r.set_font(None, Some(20.0));
        {
            let mut canvas = Canvas::full(&mut buf, 32, 32);
            r.draw_cluster(&mut canvas, 0, 0, "M", None, false, false, 1, [0xff; 3], 0);
        }
        assert_eq!(
            r.cache.len(),
            warm + 1,
            "returning to a drawn size re-rasterised it"
        );
    }
}

#[cfg(test)]
mod centred_symbol_tests {
    use super::*;

    fn glyph_ink(glyph: &CachedGlyph) -> Option<(usize, usize)> {
        ink_rows(&glyph.rgba, glyph.width, glyph.height)
    }

    /// A status dot (bedit's VCS state, a modified marker) and the geometric shapes like it
    /// mean "here is a mark", not text: they sit on the OPTICAL middle of the text beside
    /// them — the middle of its lowercase, half an x-height above the baseline (ADR-611) —
    /// wherever their font's design puts them on the baseline. DejaVu's sit low, and a taller
    /// line (`set_line_height`) made it plainer: the dot at the end of a mode line read as
    /// dropped below the text. Every size, two line heights, gray and subpixel: the mark's ink
    /// is centred within a pixel of an `x`'s, or — a mark too tall to move that far — lies
    /// against the cell's edge.
    #[test]
    fn a_geometric_symbol_is_centred_on_the_lowercase_beside_it() {
        let middle = |(first, last): (usize, usize)| (first + last + 1) as f32 / 2.0;
        for line_height in [1.0, 1.4] {
            for px in 10..=30 {
                for subpixel in [false, true] {
                    let mut r = Renderer::new(1.0, default_families(), px as f32);
                    r.set_line_height(line_height);
                    let x = r.build_cluster("x", r.default_family, false, false, 1, subpixel);
                    let x_middle = middle(glyph_ink(&x).expect("x drew no ink"));
                    for symbol in ["●", "■", "◆", "▲", "○", "◉", "✓", "✗"] {
                        let glyph =
                            r.build_cluster(symbol, r.default_family, false, false, 1, subpixel);
                        let (first, last) = glyph_ink(&glyph)
                            .unwrap_or_else(|| panic!("{symbol} at {px} px drew no ink"));
                        let against_an_edge = first == 0 || last == glyph.height - 1;
                        let off = middle((first, last)) - x_middle;
                        assert!(
                            off.abs() <= 1.0 || against_an_edge,
                            "{symbol} at {px} px, line height {line_height}, subpixel \
                             {subpixel}: its ink {first}..={last} is centred {off} px from x's"
                        );
                    }
                }
            }
        }
    }

    /// Text is not centred: a letter keeps its place on the baseline, so `x` and `g` still
    /// line up with each other after the symbols move.
    #[test]
    fn a_letter_stays_on_the_baseline() {
        let r = Renderer::new(1.0, default_families(), 15.0);
        let x = r.build_cluster("x", r.default_family, false, false, 1, false);
        let g = r.build_cluster("g", r.default_family, false, false, 1, false);
        let (x_top, x_bottom) = glyph_ink(&x).expect("x drew no ink");
        let (_, g_bottom) = glyph_ink(&g).expect("g drew no ink");
        assert!(g_bottom > x_bottom, "g's descender no longer drops below x");
        assert!(x_top > 0);
    }
}

#[cfg(test)]
mod missing_glyph_tests {
    //! ADR-650: a character no font has is a box holding its code point in hex.
    use super::*;

    fn inked(rgba: &[u8], width: usize, x: usize, y: usize) -> bool {
        rgba[(y * width + x) * 4 + 3] == 255
    }

    /// The digits drawn, read back from the canvas: each 3×5 cell of the layout compared
    /// with every bitmap.
    fn read_digits(rgba: &[u8], width: usize, height: usize, per_row: usize) -> String {
        let layout = HexBoxLayout::fit(per_row, width, height).expect("no layout fits");
        let scale = layout.scale;
        let block_width = per_row * 3 * scale + (per_row - 1) * layout.gap;
        let (top, bottom) = (1, height - 2);
        let left = (width - block_width) / 2;
        let upper = top + (bottom + 1 - top - 11 * scale) / 2;
        (0..2 * per_row)
            .map(|index| {
                let digit_left = left + (index % per_row) * (3 * scale + layout.gap);
                let digit_top = upper + (index / per_row) * 6 * scale;
                let mut bitmap = 0u16;
                for bit in 0..15 {
                    if inked(
                        rgba,
                        width,
                        digit_left + (bit % 3) * scale,
                        digit_top + (bit / 3) * scale,
                    ) {
                        bitmap |= 1 << (14 - bit);
                    }
                }
                let value = HEX_DIGIT_BITMAPS
                    .iter()
                    .position(|known| *known == bitmap)
                    .expect("a drawn digit matches no bitmap");
                char::from_digit(value as u32, 16)
                    .unwrap()
                    .to_ascii_uppercase()
            })
            .collect()
    }

    #[test]
    fn the_box_holds_the_code_point_two_rows_of_two_or_three_digits() {
        // a one-cell char at a 15 px font (a 9×21 cell): the box's lines on all four sides
        let narrow = hex_box('\u{0378}', 9, 21);
        assert!((0..9).all(|x| inked(&narrow, 9, x, 1) && inked(&narrow, 9, x, 19)));
        assert!((1..=19).all(|y| inked(&narrow, 9, 0, y) && inked(&narrow, 9, 8, y)));
        assert!(
            !inked(&narrow, 9, 4, 0),
            "the box keeps a pixel clear above it"
        );
        assert_eq!(read_digits(&narrow, 9, 21, 2), "0378");
        // a two-cell char beyond the BMP: six digits, three a row
        let wide = hex_box('\u{3FFFD}', 18, 21);
        assert_eq!(read_digits(&wide, 18, 21, 3), "03FFFD");
        // HiDPI: the digits grow with the cell
        let large = HexBoxLayout::fit(2, 18, 42).unwrap();
        assert!(large.scale >= 2);
        assert_eq!(read_digits(&hex_box('\u{E000}', 18, 42), 18, 42, 2), "E000");
    }

    #[test]
    fn a_cell_too_small_for_digits_still_gets_its_box() {
        assert_eq!(HexBoxLayout::fit(2, 4, 8), None);
        let tiny = hex_box('\u{0378}', 4, 8);
        assert!((0..4).all(|x| inked(&tiny, 4, x, 1)));
        assert!(!inked(&tiny, 4, 2, 3), "an empty box has nothing inside");
        // three digits in one narrow cell keep the top and bottom lines, not the sides
        let squeezed = HexBoxLayout::fit(3, 9, 21).unwrap();
        assert!(!squeezed.sides);
    }

    #[test]
    fn only_a_cluster_that_takes_a_cell_is_boxed() {
        assert_eq!(missing_glyph_char("\u{0378}"), Some('\u{0378}'));
        assert_eq!(missing_glyph_char("\u{200B}"), None);
        assert_eq!(missing_glyph_char("\u{7}"), None);
    }

    /// The renderer's own bake: a character no font reaches comes back as the box, in its
    /// layout width. U+10FFFD is private use (GNU Unifont draws even unassigned BMP code
    /// points); skipped where some installed font covers it anyway (a last-resort font).
    #[test]
    fn the_renderer_bakes_a_missing_glyph_as_its_box() {
        let r = Renderer::new(1.0, default_families(), 15.0);
        let name = r.families.borrow().name_of(r.default_family);
        let source = r
            .families
            .borrow_mut()
            .glyph_source("\u{10FFFD}", &name, false, false);
        if source != GlyphSource::Missing {
            eprintln!("skipped: an installed font draws U+10FFFD ({source:?})");
            return;
        }
        let baked = r.build_cluster("\u{10FFFD}", r.default_family, false, false, 1, false);
        assert_eq!(baked.width, r.cell_w);
        assert_eq!(
            baked.rgba,
            hex_box('\u{10FFFD}', baked.width, baked.height),
            "the bake is not the hex box"
        );
    }
}

#[cfg(test)]
mod px_run_tests {
    use super::*;

    /// Text at a pixel size (ADR-833) is laid out by the font's advances at that size: twice
    /// the size, twice the width; its glyphs rasterised at that size (a capital about as tall
    /// as its cap height there), placed from the run's top left, and a glyph already uploaded
    /// comes back without its pixels.
    #[test]
    fn pixel_sized_text_scales_with_its_size_and_skips_known_glyphs() {
        let mut r = Renderer::new(1.0, default_families(), 15.0);
        let small = r.px_run("Wave hello", None, false, false, 14.0, &|_| false);
        let large = r.px_run("Wave hello", None, false, false, 28.0, &|_| false);
        assert!(small.width > 0.0);
        let ratio = large.width / small.width;
        assert!((ratio - 2.0).abs() < 0.08, "width ratio {ratio}");
        // nine glyphs with ink (the space has none), each with its pixels
        assert_eq!(small.glyphs.len(), 9);
        assert!(
            small
                .glyphs
                .iter()
                .all(|g| g.rgba.len() == (g.w * g.h * 4) as usize)
        );
        // the capital W about 0.7 of the size tall at 28 px, and inside the run's line
        let w = &large.glyphs[0];
        assert!((15..=24).contains(&w.h), "W is {} px tall", w.h);
        assert!(w.y >= 0 && w.x >= 0);
        // the same run again with every glyph known: placed, but no pixels made
        let again = r.px_run("Wave hello", None, false, false, 14.0, &|_| true);
        assert_eq!(again.glyphs.len(), 9);
        assert!(again.glyphs.iter().all(|g| g.rgba.is_empty()));
    }
}
