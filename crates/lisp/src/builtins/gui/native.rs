//! The windowed frontend: these primitives translate Brood `Value`s to and from the plain
//! `gui::Op` / `gui::Key` / `gui::Face` the backend speaks.

use crate::core::heap::Heap;
use crate::core::value::{self, EnvId, Value};
use crate::error::{LispError, LispResult};

use crate::builtins::args::{arg, expect_bigint, expect_int, expect_string};
use crate::builtins::bytes::collect_bytes;
use crate::builtins::display::*;
use crate::builtins::numeric::num_to_f64;

mod fragments;

// ---- the GUI frontend (ADR-046, feature "gui") ------------------------------
//
// `gui-*` mirror `term-*`: a second frontend that paints the *same* render-op
// protocol (a frame is the same Brood data) to a native window and reads keys
// back in the same encoding. The window/loop machinery lives in `crate::host::gui`
// (behind the `gui` feature); these primitives just translate Brood `Value`s ⇄
// the plain `gui::Op`/`gui::Key`/`gui::Face` the backend speaks. A composite
// "broadcast" display in std/tool/observer.blsp drives term + gui (+ remote later)
// from one frame — so the frontends can't drift. Without the `gui` feature the
// backend functions return an error naming how to build it in (see `gui::NOT_COMPILED`).

/// Resolve a face map (`{:fg :red :bg :blue :bold true :reverse true}`) into the
/// plain `gui::Face` the backend renders. A non-map face is the default face.
pub(in crate::builtins) fn gui_face(heap: &Heap, face: Value) -> crate::host::gui::Face {
    let mut f = crate::host::gui::Face::default();
    let Some(read) = read_face(heap, face) else {
        return f;
    };
    let Value::Map(id) = face else { return f };
    let k = &*FACE_KEYS;
    f.fg = read.fg.and_then(|v| face_rgb(heap, v));
    f.bg = read.bg.and_then(|v| face_rgb(heap, v));
    f.bold = read.bold;
    f.italic = read.italic;
    f.reverse = read.reverse;
    if let Some(underline) = read.underline {
        f.underline = true;
        f.underline_rgb = underline.colour.and_then(|v| face_rgb(heap, v));
        f.underline_wave = underline.wave;
    }
    // `:family` is a keyword naming a registered font family; carry its interned
    // id so the renderer can pick the matching font set (`:mono` / unknown → default).
    f.family = match heap.map_get(id, k.family) {
        Some(Value::Keyword(s)) => Some(s),
        _ => None,
    };
    // `:scale n` (GUI only, ADR-079): draw the op's text n× larger, in an n×n cell
    // block. Clamp to 1..=GUI_MAX_SCALE — a non-positive value falls back to the
    // default 1, and the cap bounds the per-op framebuffer work + glyph cache.
    if let Some(Value::Int(n)) = heap.map_get(id, k.scale) {
        f.scale = n.clamp(1, GUI_MAX_SCALE as i64) as u16;
    }
    f
}

/// Upper bound on a face's `:scale` (a `:scale 3` glyph already covers 9 cells; the
/// cap keeps a stray huge value from blowing up framebuffer work + the glyph cache).
const GUI_MAX_SCALE: u16 = 16;
/// The most Delta Mush passes a material may ask for (`:mush`, ADR-951): each is one dispatch over
/// the scene's cages, and ten on a base mesh smooth as forty on the mesh it is subdivided into.
const MUSH_STEPS_MOST: u32 = 64;

/// Read a window-id argument (the integer `gui-open` returned) for the windowed
/// primitives. Negative ids clamp to 0 (no such window → a clean "not open" error).
pub(in crate::builtins) fn gui_window_id(
    heap: &Heap,
    who: &str,
    v: Value,
) -> Result<u64, LispError> {
    Ok(expect_int(heap, who, v)?.max(0) as u64)
}

/// `(gui-open)` / `(gui-open title)` — open a new native window and return its integer
/// id, optionally with a title-bar string (else a default `brood observer #id`). Its
/// key/mouse input is delivered to the **calling process's mailbox** (ADR-059), so the
/// observer parks in `(receive)` rather than pinning a worker in a blocking poll.
/// Starts the GUI thread on the first call; each call is an independent window.
pub(in crate::builtins) fn gui_open(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let spec = window_spec(args, heap)?;
    let id =
        crate::host::gui::open(crate::process::self_pid(), spec).map_err(LispError::runtime)?;
    Ok(Value::int(id as i64))
}

/// The `WindowSpec` `gui-open`'s arguments ask for: its title, size and opts map, read and
/// checked here, before any window exists.
fn window_spec(args: &[Value], heap: &Heap) -> Result<crate::host::gui::WindowSpec, LispError> {
    let title = match arg(args, 0) {
        Value::Nil => None,
        v => Some(expect_string(heap, "%gui-open", v)?),
    };
    let size = match arg(args, 1) {
        Value::Nil => None,
        w => Some((
            expect_int(heap, "%gui-open", w)? as f64,
            expect_int(heap, "%gui-open", arg(args, 2))? as f64,
        )),
    };
    // 4th arg: an opts map of build-time window attributes.
    //   :decorations false — a borderless window, for an app that draws its own chrome
    //     and would otherwise sit under a redundant OS title bar.
    //   :app-id "name"     — the desktop application id (Wayland `app_id` / X11
    //     `WM_CLASS`), matched against the installed `name.desktop` entry; without it
    //     the desktop can't identify the window and paints its generic fallback icon.
    // Absent (every pre-existing caller) means decorated, with no app id — as before.
    let opts = match arg(args, 3) {
        Value::Map(id) => Some(id),
        _ => None,
    };
    let decorations = match opts.and_then(|id| heap.map_get(id, value::kw("decorations"))) {
        Some(v) => crate::eval::truthy(v),
        None => true,
    };
    // An EMPTY app id is rejected rather than passed on: the desktop would take it as
    // an id that matches no entry, so the window would open with the generic fallback
    // icon and nothing would say why. `nil` (or an absent key) is the honest way to
    // say "no id" and stays allowed.
    let app_id = match opts.and_then(|id| heap.map_get(id, value::kw("app-id"))) {
        Some(Value::Nil) | None => None,
        Some(v) => {
            let name = expect_string(heap, "%gui-open", v)?;
            if name.is_empty() {
                return Err(LispError::runtime(
                    "%gui-open: :app-id must not be empty — it names the .desktop entry \
                     the desktop matches this window to (pass nil for no app id)",
                ));
            }
            Some(name)
        }
    };
    //   :input :pixels     — mouse messages carry the pointer in physical pixels and
    //     `[:resize w h]` the pixel size; `:move`/`:drag` fire per pixel of motion.
    //   :vsync true        — present in step with the monitor (FIFO; the GPU target only).
    //   :vsync false       — the work-bound rate, tearing allowed (IMMEDIATE).
    //   absent             — low latency without tearing (MAILBOX, else FIFO).
    let pixel_input = matches!(
        opts.and_then(|id| heap.map_get(id, value::kw("input"))),
        Some(Value::Keyword(s)) if s == value::intern("pixels")
    );
    let vsync = opts
        .and_then(|id| heap.map_get(id, value::kw("vsync")))
        .filter(|v| !matches!(v, Value::Nil))
        .map(crate::eval::truthy);
    //   :key-repeat :os    — the OS auto-repeat reaches the app as presses of the held key
    //     (at most one undelivered at a time); `:app` (the default) drops it (ADR-086).
    //   :ime false         — no input method in this window (on by default).
    //   :wheel :glide      — a wheel notch glides; `:lines` (the default) scrolls its
    //     three lines at once (ADR-441).
    let keyword_option = |key: &str, allowed: &[&str]| -> Result<Option<String>, LispError> {
        match opts.and_then(|id| heap.map_get(id, value::kw(key))) {
            None | Some(Value::Nil) => Ok(None),
            Some(Value::Keyword(name)) if allowed.contains(&value::symbol_name_ref(name)) => {
                Ok(Some(value::symbol_name(name)))
            }
            Some(_) => Err(LispError::runtime(format!(
                "%gui-open: :{key} is one of {}",
                allowed
                    .iter()
                    .map(|name| format!(":{name}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ))),
        }
    };
    let key_repeat = match keyword_option("key-repeat", &["app", "os"])?.as_deref() {
        Some("os") => crate::host::gui::KeyRepeat::Os,
        _ => crate::host::gui::KeyRepeat::App,
    };
    let wheel = match keyword_option("wheel", &["lines", "glide"])?.as_deref() {
        Some("glide") => crate::host::gui::WheelMode::Glide,
        _ => crate::host::gui::WheelMode::Lines,
    };
    let ime = match opts.and_then(|id| heap.map_get(id, value::kw("ime"))) {
        Some(v) => crate::eval::truthy(v),
        None => true,
    };
    //   :option-meta :left  — which Option key is Meta on macOS; the other composes
    //     (`:right`, `:both`, `:none`; ADR-541). Elsewhere Alt is Meta and AltGr AltGr.
    let option_meta =
        match keyword_option("option-meta", &["left", "right", "both", "none"])?.as_deref() {
            Some("right") => crate::host::gui::OptionMeta::Right,
            Some("both") => crate::host::gui::OptionMeta::Both,
            Some("none") => crate::host::gui::OptionMeta::None,
            _ => crate::host::gui::OptionMeta::Left,
        };
    //   :present-events true — `[:presented t-ns]` after each successful present, the
    //     clock a game paces its frames by; off unless asked.
    let present_events = opts
        .and_then(|id| heap.map_get(id, value::kw("present-events")))
        .is_some_and(crate::eval::truthy);
    Ok(crate::host::gui::WindowSpec {
        title,
        size,
        decorations,
        app_id,
        pixel_input,
        vsync,
        key_repeat,
        ime,
        wheel,
        option_meta,
        present_events,
    })
}

/// `(%gui-size-px id)` — window `id`'s inner size as `[w h]` in PHYSICAL pixels.
pub(in crate::builtins) fn gui_size_px(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-size-px", arg(args, 0))?;
    let (w, h) = crate::host::gui::size_px(id).map_err(LispError::runtime)?;
    Ok(heap.alloc_vector2(Value::int(w as i64), Value::int(h as i64)))
}

/// `(%gui-refresh-hz id)` — the refresh rate of window `id`'s monitor in hertz, or nil
/// when the platform does not say (and headless).
pub(in crate::builtins) fn gui_refresh_hz(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-refresh-hz", arg(args, 0))?;
    let hertz = crate::host::gui::refresh_hz(id).map_err(LispError::runtime)?;
    Ok(hertz.map_or(Value::Nil, Value::float))
}

/// `(%gui-scene-refusal id)` — the error `gui-draw` would refuse a `[:scene …]` op for window
/// `id` with (ADR-909), or nil when the window draws scenes (ADR-967).
pub(in crate::builtins) fn gui_scene_refusal(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let id = gui_window_id(heap, "%gui-scene-refusal", arg(args, 0))?;
    let refusal = crate::host::gui::scene_refusal(id).map_err(LispError::runtime)?;
    Ok(refusal.map_or(Value::Nil, |why| heap.alloc_string_owned(why)))
}

/// `(%gui-settle id)` — window `id`'s app finished a turn with nothing new to draw (ADR-444).
pub(in crate::builtins) fn gui_settle(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-settle", arg(args, 0))?;
    crate::host::gui::settle(id).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(%gui-latency id)` — window `id`'s recent input-to-present samples, oldest first, as
/// maps of milliseconds (and `:input`, `:key` or `:pointer`, ADR-612): `:total` (input to present) and `:paint` (the paint's share),
/// plus the GPU paint's `:encode` `:upload` `:acquire` `:submit` `:present` phases when
/// the GPU target drew it (ADR-440). GC-safe: a builtin never fires GC mid-execution,
/// so the maps stay live until the vector holds them.
pub(in crate::builtins) fn gui_latency(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-latency", arg(args, 0))?;
    let samples = crate::host::gui::latency(id).map_err(LispError::runtime)?;
    let ms = |us: u64| Value::float(us as f64 / 1000.0);
    let mut maps = Vec::with_capacity(samples.len());
    for sample in samples {
        let mut pairs = vec![
            (value::kw("total"), ms(sample.total_us)),
            (value::kw("paint"), ms(sample.paint_us)),
            (
                value::kw("input"),
                value::kw(match sample.input {
                    crate::host::gui::InputKind::Key => "key",
                    crate::host::gui::InputKind::Pointer => "pointer",
                }),
            ),
        ];
        if let Some(split) = sample.split {
            for (name, us) in crate::host::gui::PAINT_PHASES.into_iter().zip(split) {
                pairs.push((value::kw(name), ms(us)));
            }
        }
        maps.push(heap.map_from_pairs(pairs));
    }
    Ok(heap.alloc_vector(maps))
}

/// `(%gui-latency-histogram id)` — window `id`'s input-to-present distribution since it
/// opened, `{:key h :pointer h}`, each `h` a `{:count n :max-us n :buckets {upper-us n}}` —
/// a bucket's key its largest value in microseconds, so two histograms add bucket by bucket
/// (ADR-612). Percentiles are std's (`gui/latency-percentiles`), over this data. GC-safe as
/// `gui_latency` is.
pub(in crate::builtins) fn gui_latency_histogram(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let id = gui_window_id(heap, "%gui-latency-histogram", arg(args, 0))?;
    let (keys, pointer) = crate::host::gui::latency_histograms(id).map_err(LispError::runtime)?;
    let count = |n: u64| Value::int(n as i64);
    let mut histogram = |h: &crate::host::gui::LatencyHistogram| {
        let buckets: Vec<_> = h
            .buckets()
            .map(|(upper_us, n)| (count(upper_us), count(n)))
            .collect();
        let buckets = heap.map_from_pairs(buckets);
        heap.map_from_pairs(vec![
            (value::kw("count"), count(h.count)),
            (value::kw("max-us"), count(h.max_us)),
            (value::kw("buckets"), buckets),
        ])
    };
    let keys = histogram(&keys);
    let pointer = histogram(&pointer);
    Ok(heap.map_from_pairs(vec![
        (value::kw("key"), keys),
        (value::kw("pointer"), pointer),
    ]))
}

/// `(%gui-key-repeat? id)` — whether the last key press window `id`'s app took from its
/// mailbox was an OS auto-repeat (ADR-612); false for a window not open.
pub(in crate::builtins) fn gui_key_repeat(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-key-repeat?", arg(args, 0))?;
    Ok(Value::boolean(crate::host::gui::key_repeat(id)))
}
/// `(gui-key-repeats id)` — how window `id`'s held keys have repeated since it opened:
/// `{:delivered n :dropped n :delay ms :interval ms}`, `:delay` and `:interval` the
/// desktop's as the last key that repeated showed them (nil before any has).
pub(in crate::builtins) fn gui_key_repeats(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let id = gui_window_id(heap, "%gui-key-repeats", arg(args, 0))?;
    let repeats = crate::host::gui::key_repeats(id).map_err(LispError::runtime)?;
    let ms = |us: Option<u64>| us.map_or(Value::nil(), |us| Value::float(us as f64 / 1000.0));
    let count = |n: u64| Value::int(n as i64);
    Ok(heap.map_from_pairs(vec![
        (value::kw("delivered"), count(repeats.delivered)),
        (value::kw("dropped"), count(repeats.dropped)),
        (value::kw("delay"), ms(repeats.delay_us)),
        (value::kw("interval"), ms(repeats.interval_us)),
    ]))
}

/// `(%gui-texture id tex rgba w h filter)` — upload `rgba` (`w*h*4` bytes, row-major
/// straight alpha, a bytes value or a vector of ints) as texture `tex` of window `id`,
/// sampled per `filter` (`:nearest` or `:smooth`, ADR-783). The handle
/// is the CALLER's (Brood allocates it — `gui/texture` — so a sprite sheet's size can be
/// remembered beside it without a round trip here), which is why this takes it rather
/// than returns it. The dimensions are validated against the byte count before any
/// narrowing cast, as `gui-icon!` does: a mismatch is a clean error, never a texture
/// that lies about its size.
pub(in crate::builtins) fn gui_texture(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-texture", arg(args, 0))?;
    let tex_i = expect_int(heap, "%gui-texture", arg(args, 1))?;
    let rgba = collect_bytes("%gui-texture", arg(args, 2), heap)?;
    let w_i = expect_int(heap, "%gui-texture", arg(args, 3))?;
    let h_i = expect_int(heap, "%gui-texture", arg(args, 4))?;
    let filter = texture_filter(heap, arg(args, 5))?;
    let Ok(tex) = u32::try_from(tex_i) else {
        return Err(LispError::runtime(format!(
            "%gui-texture: texture handle must be a non-negative int, got {tex_i}"
        )));
    };
    let (w, h) = match (u32::try_from(w_i), u32::try_from(h_i)) {
        (Ok(w), Ok(h))
            if w > 0
                && h > 0
                && (w as u64)
                    .checked_mul(h as u64)
                    .and_then(|n| n.checked_mul(4))
                    == Some(rgba.len() as u64) =>
        {
            (w, h)
        }
        _ => {
            return Err(LispError::runtime(format!(
                "%gui-texture: {w_i}x{h_i} needs {} bytes of rgba, got {}",
                (w_i.max(0) as u64)
                    .saturating_mul(h_i.max(0) as u64)
                    .saturating_mul(4),
                rgba.len()
            )));
        }
    };
    crate::host::gui::texture(id, tex, rgba, w, h, filter).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// A texture's sampling filter from its keyword: `:nearest`, `:smooth` (ADR-783), `:coverage`
/// (smooth, its mips keeping their coverage), `:colour` (smooth, its mips averaged in linear
/// light, ADR-868) or `:data`. Anything else is a clean error naming them, never
/// a silent nearest.
fn texture_filter(heap: &Heap, given: Value) -> Result<crate::host::gui::TextureFilter, LispError> {
    use crate::host::gui::TextureFilter;
    match given {
        Value::Keyword(name) if value::symbol_name_ref(name) == "nearest" => {
            Ok(TextureFilter::Nearest)
        }
        Value::Keyword(name) if value::symbol_name_ref(name) == "smooth" => {
            Ok(TextureFilter::Smooth)
        }
        Value::Keyword(name) if value::symbol_name_ref(name) == "coverage" => {
            Ok(TextureFilter::Coverage)
        }
        Value::Keyword(name) if value::symbol_name_ref(name) == "colour" => {
            Ok(TextureFilter::Colour)
        }
        Value::Keyword(name) if value::symbol_name_ref(name) == "data" => Ok(TextureFilter::Data),
        other => Err(LispError::wrong_type(
            heap,
            "%gui-texture",
            "a filter, :nearest, :smooth, :coverage, :colour or :data",
            other,
        )),
    }
}

/// `(%gui-sound id snd rate channels pcm)` — keep `pcm` (interleaved PCM16 little-endian
/// bytes: a bytes value or a vector of 0-255 ints) at `rate` Hz with `channels` channels as
/// sound `snd` of window `id`, for its `[:sound …]` ops. The handle is the caller's
/// (`gui/sound` allocates it in Brood beside the sound's length), as `%gui-texture`'s is.
pub(in crate::builtins) fn gui_sound(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-sound", arg(args, 0))?;
    let snd_i = expect_int(heap, "%gui-sound", arg(args, 1))?;
    let rate_i = expect_int(heap, "%gui-sound", arg(args, 2))?;
    let channels_i = expect_int(heap, "%gui-sound", arg(args, 3))?;
    let pcm = collect_bytes("%gui-sound", arg(args, 4), heap)?;
    let Ok(snd) = u32::try_from(snd_i) else {
        return Err(LispError::runtime(format!(
            "%gui-sound: sound handle must be a non-negative int, got {snd_i}"
        )));
    };
    if !(1..=384_000).contains(&rate_i) || !(1..=2).contains(&channels_i) {
        return Err(LispError::runtime(format!(
            "%gui-sound: rate must be 1..384000 Hz and channels 1 or 2, got {rate_i} Hz × {channels_i}"
        )));
    }
    if pcm.len() % 2 != 0 {
        return Err(LispError::runtime(format!(
            "%gui-sound: PCM16 needs an even byte count, got {}",
            pcm.len()
        )));
    }
    crate::host::gui::sound(id, snd, rate_i as u32, channels_i as u16, pcm)
        .map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(%gui-sound-free id snd)` — forget sound `snd` of window `id`.
pub(in crate::builtins) fn gui_sound_free(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-sound-free", arg(args, 0))?;
    let snd_i = expect_int(heap, "%gui-sound-free", arg(args, 1))?;
    let Ok(snd) = u32::try_from(snd_i) else {
        return Ok(Value::nil());
    };
    crate::host::gui::sound_free(id, snd).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(%gui-input! id mode)` — deliver window `id`'s mouse input in `:pixels` or `:cells`
/// from now on (the `{:input …}` open option, switchable); the window then reports its
/// size in that unit. Anything but `:pixels` means cells.
pub(in crate::builtins) fn gui_input(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-input!", arg(args, 0))?;
    let pixels = matches!(arg(args, 1), Value::Keyword(s) if s == value::intern("pixels"));
    crate::host::gui::input_mode(id, pixels).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(%gui-texture-free id tex)` — release texture `tex` of window `id`.
pub(in crate::builtins) fn gui_texture_free(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let id = gui_window_id(heap, "%gui-texture-free", arg(args, 0))?;
    let tex_i = expect_int(heap, "%gui-texture-free", arg(args, 1))?;
    let Ok(tex) = u32::try_from(tex_i) else {
        return Ok(Value::nil());
    };
    crate::host::gui::texture_free(id, tex).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(%gui-compiled?)` — was this runtime built with the GUI backend? The predicate an
/// app asks BEFORE a `gui/*` call it means to skip headlessly, instead of calling and
/// catching — a catch around a `gui/*` call swallows an unbound symbol just as readily
/// as the missing backend, hiding a rename.
pub(in crate::builtins) fn gui_compiled_p(_: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    Ok(Value::boolean(cfg!(feature = "gui")))
}

/// `(gui-close id)` — close window `id` (the teardown for `gui-open`; idempotent).
pub(in crate::builtins) fn gui_close(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-close", arg(args, 0))?;
    fragments::forget(id);
    crate::host::gui::close(id).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-title! id text)` — set window `id`'s OS title-bar text at runtime.
pub(in crate::builtins) fn gui_title(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-title!", arg(args, 0))?;
    let title = expect_string(heap, "%gui-title!", arg(args, 1))?;
    crate::host::gui::title(id, title).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-icon! id rgba w h)` — set window `id`'s taskbar/title-bar icon from raw RGBA
/// pixels (a vector of `w*h*4` byte ints, row-major).
pub(in crate::builtins) fn gui_icon(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-icon!", arg(args, 0))?;
    let w_i = expect_int(heap, "%gui-icon!", arg(args, 2))?;
    let h_i = expect_int(heap, "%gui-icon!", arg(args, 3))?;
    let rgba: Vec<u8> = match arg(args, 1) {
        Value::Vector(vid) => heap
            .vector(vid)
            .iter()
            .map(|v| match v {
                Value::Int(i) => *i as u8,
                _ => 0,
            })
            .collect(),
        _ => {
            return Err(LispError::runtime(
                "%gui-icon!: rgba must be a vector of bytes".to_string(),
            ));
        }
    };
    // Validate BEFORE the narrowing cast, and against the buffer we actually have:
    // `expect_int(..)? as u32` truncates silently (4294967296 arrives as 0), and the
    // backend reads `w * h * 4` bytes out of `rgba`, so a dimension that doesn't match
    // the pixel count is a malformed icon at best. A caller mistake must be a clean
    // catchable error, never a cast that lies about the size.
    // `checked_mul`, not `*`: `w * h * 4` at u64 still overflows for two dimensions near
    // `u32::MAX` (their product fits, the ×4 does not), and an overflow in the *check* is a
    // debug-assertions panic on whatever thread this runs on — the exact class of
    // uncatchable failure this validation was added to prevent. An overflow is `None`,
    // which can never equal `Some(len)`, so it rejects.
    let (w, h) = match (u32::try_from(w_i), u32::try_from(h_i)) {
        (Ok(w), Ok(h))
            if (w as u64)
                .checked_mul(h as u64)
                .and_then(|px| px.checked_mul(4))
                == Some(rgba.len() as u64) =>
        {
            (w, h)
        }
        _ => {
            return Err(LispError::runtime(format!(
                "%gui-icon!: w*h*4 must equal the rgba byte count (w={w_i}, h={h_i}, {} bytes)",
                rgba.len()
            )));
        }
    };
    crate::host::gui::icon(id, rgba, w, h).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-focus id)` — raise window `id` and give it OS keyboard focus (un-minimising
/// it). Lets an app surface an already-open singleton window instead of opening a
/// duplicate. Errors only if `id` isn't a live window.
pub(in crate::builtins) fn gui_focus(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-focus", arg(args, 0))?;
    crate::host::gui::focus(id).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-grab-cursor id on)` — confine the pointer to window `id` while `on` is
/// truthy, release it otherwise.
pub(in crate::builtins) fn gui_grab_cursor(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let id = gui_window_id(heap, "%gui-grab-cursor", arg(args, 0))?;
    let on = crate::eval::truthy(arg(args, 1));
    crate::host::gui::grab(id, on).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(%gui-busy id on)` — show window `id`'s busy cursor for a loop on another node (ADR-491).
pub(in crate::builtins) fn gui_busy(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-busy", arg(args, 0))?;
    let on = crate::eval::truthy(arg(args, 1));
    crate::host::gui::busy(id, on).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-fullscreen! id on)` — make window `id` borderless-fullscreen (`on` truthy)
/// or restore it to a normal window.
pub(in crate::builtins) fn gui_fullscreen(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-fullscreen!", arg(args, 0))?;
    let on = crate::eval::truthy(arg(args, 1));
    crate::host::gui::fullscreen(id, on).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-minimize! id)` — iconify window `id`. The counterpart of `gui-maximize!`
/// for an app that draws its own window controls, which a borderless window
/// (`gui-open` with `{:decorations false}`) must.
pub(in crate::builtins) fn gui_minimize(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-minimize!", arg(args, 0))?;
    crate::host::gui::minimize(id).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-drag-move id)` — hand window `id` to the window manager for an interactive
/// move, for the rest of the currently-held press.
///
/// This is what a borderless window needs to stay movable: with no OS title bar
/// there is nothing to grab, so the app nominates a region of its own chrome (a
/// browser's tab strip) and calls this when a press lands there.
pub(in crate::builtins) fn gui_drag_move(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-drag-move", arg(args, 0))?;
    crate::host::gui::drag_move(id).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-drag-resize id dir)` — hand window `id` to the window manager for an
/// interactive resize from `dir`: `:north` `:south` `:east` `:west` `:north-east`
/// `:north-west` `:south-east` `:south-west`. The window-frame counterpart of
/// `gui-drag-move`, for a borderless window that draws its own edges.
pub(in crate::builtins) fn gui_drag_resize(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let id = gui_window_id(heap, "%gui-drag-resize", arg(args, 0))?;
    let dir = match arg(args, 1) {
        Value::Keyword(sym) => value::symbol_name(sym),
        v => expect_string(heap, "%gui-drag-resize", v)?,
    };
    crate::host::gui::drag_resize(id, &dir).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-maximize! id on)` — maximise window `id` (`on` truthy) or restore it,
/// keeping the title bar / decorations (unlike fullscreen).
pub(in crate::builtins) fn gui_maximize(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-maximize!", arg(args, 0))?;
    let on = crate::eval::truthy(arg(args, 1));
    crate::host::gui::maximize(id, on).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-size id)` — window `id`'s size as `[cols rows]` (character cells), same
/// shape as `term-size`.
pub(in crate::builtins) fn gui_size(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-size", arg(args, 0))?;
    let (cols, rows) = crate::host::gui::size(id).map_err(LispError::runtime)?;
    Ok(heap.alloc_vector2(Value::int(cols as i64), Value::int(rows as i64)))
}

pub(in crate::builtins) fn gui_cell_size(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-cell-size", arg(args, 0))?;
    let px = match arg(args, 1) {
        Value::Nil => None,
        v => Some(num_to_f64(heap, "%gui-cell-size", v)? as f32),
    };
    let (cell_w, cell_h) = crate::host::gui::cell_size(id, px).map_err(LispError::runtime)?;
    Ok(heap.alloc_vector2(Value::int(cell_w as i64), Value::int(cell_h as i64)))
}

/// `(gui-held-key id)` — the keystroke window `id` currently sees as physically held (the
/// same value its press delivered: a key, or `[:text "…"]` for a keystroke that typed
/// several characters), or nil when none. Tracked from press/release
/// transitions, not winit's unreliable `ke.repeat`, so it's the source of truth a
/// consumer-paced key repeat polls to stop the instant the key is up — making a
/// missed key-up unable to cause runaway repeat (ADR-086).
pub(in crate::builtins) fn gui_held_key(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-held-key", arg(args, 0))?;
    match crate::host::gui::held_key(id).map_err(LispError::runtime)? {
        Some(crate::host::gui::Keystroke::Key(k)) => Ok(gui_key_to_value(heap, k)),
        Some(crate::host::gui::Keystroke::Text(text)) => {
            let text = heap.alloc_string(&text);
            Ok(heap.alloc_vector2(value::kw("text"), text))
        }
        None => Ok(Value::nil()),
    }
}

/// `(gui-draw id frame)` — paint a frame (the same op vector `term-draw` takes) to
/// window `id`. Parses the ops into plain `gui::Op`s (it has heap access) and ships
/// them to the GUI thread. Unknown ops are skipped (forward-compatible).
/// Interned tag symbols shared between `gui_draw` and `parse_gui_ops`.
struct GuiOpTags {
    clear_t: value::Symbol,
    memo_t: value::Symbol,
    text_t: value::Symbol,
    cursor_t: value::Symbol,
    cursor_zone_t: value::Symbol,
    col_resize_t: value::Symbol,
    row_resize_t: value::Symbol,
    pointer_t: value::Symbol,
    vspans_t: value::Symbol,
    cells_t: value::Symbol,
    cells_rgb_t: value::Symbol,
    scroll_region_t: value::Symbol,
    cell_region_t: value::Symbol,
    rect_t: value::Symbol,
    image_t: value::Symbol,
    frect_t: value::Symbol,
    quad_t: value::Symbol,
    sprite_t: value::Symbol,
    text_px_t: value::Symbol,
    sound_t: value::Symbol,
    music_t: value::Symbol,
    ambience_t: value::Symbol,
    tag_t: value::Symbol,
    ambient_t: value::Symbol,
    light_t: value::Symbol,
    overlay_t: value::Symbol,
    bloom_t: value::Symbol,
    crt_t: value::Symbol,
    emitter_t: value::Symbol,
    scene_t: value::Symbol,
    kernel_t: value::Symbol,
    burst_t: value::Symbol,
    seam_t: value::Symbol,
    above_seam_t: value::Symbol,
    translate_t: value::Symbol,
    /// The first op the parse refused rather than skipped, and why: `%gui-draw` raises it
    /// instead of drawing the frame.
    refusal: std::cell::RefCell<Option<String>>,
}
impl GuiOpTags {
    fn new() -> Self {
        Self {
            clear_t: value::intern("clear"),
            memo_t: value::intern("ui/memo"),
            text_t: value::intern("text"),
            cursor_t: value::intern("cursor"),
            cursor_zone_t: value::intern("cursor-zone"),
            col_resize_t: value::intern("col-resize"),
            row_resize_t: value::intern("row-resize"),
            pointer_t: value::intern("pointer"),
            vspans_t: value::intern("vspans"),
            cells_t: value::intern("cells"),
            cells_rgb_t: value::intern("cells-rgb"),
            scroll_region_t: value::intern("scroll-region"),
            cell_region_t: value::intern("cell-region"),
            rect_t: value::intern("rect"),
            image_t: value::intern("image"),
            frect_t: value::intern("frect"),
            quad_t: value::intern("quad"),
            sprite_t: value::intern("sprite"),
            text_px_t: value::intern("text-px"),
            sound_t: value::intern("sound"),
            music_t: value::intern("music"),
            ambience_t: value::intern("ambience"),
            tag_t: value::intern("tag"),
            ambient_t: value::intern("ambient"),
            light_t: value::intern("light"),
            overlay_t: value::intern("overlay"),
            bloom_t: value::intern("bloom"),
            crt_t: value::intern("crt"),
            emitter_t: value::intern("emitter"),
            scene_t: value::intern("scene"),
            kernel_t: value::intern("kernel"),
            burst_t: value::intern("burst"),
            seam_t: value::intern("seam"),
            above_seam_t: value::intern("above-seam"),
            translate_t: value::intern("translate"),
            refusal: std::cell::RefCell::new(None),
        }
    }

    /// Keep `why` as the frame's refusal, unless an op before refused it already.
    fn refuse(&self, why: String) {
        self.refusal.borrow_mut().get_or_insert(why);
    }

    /// Why the parse refused the frame, if it did, as the error `who` raises.
    fn refused(&self, who: &str) -> Result<(), LispError> {
        match self.refusal.borrow_mut().take() {
            Some(why) => Err(LispError::runtime(format!("{who}: {why}"))),
            None => Ok(()),
        }
    }
}

/// `text` drawn from column `col`, clipped at the window's left edge as the terminal's
/// `put_text` clips it: the clusters left of column 0 dropped and a wide one the edge cuts
/// drawn as a blank, so the text that is left starts at column 0 — `None` when none is. At a
/// column of 0 or more, the text as it is. The terminal and the window agree on where a
/// `[:text row -2 …]` lands, where clamping the column painted the whole string from 0.
fn clip_text_left(text: String, col: i64) -> Option<String> {
    use unicode_segmentation::UnicodeSegmentation;
    if col >= 0 {
        return Some(text);
    }
    let mut at = col;
    for (start, cluster) in text.grapheme_indices(true) {
        if at >= 0 {
            return Some(text[start..].to_string());
        }
        let end = at + crate::host::text_width::cluster_cells(cluster) as i64;
        if end > 0 {
            // a wide cluster cut by the edge: its visible cell is a blank
            let rest = &text[start + cluster.len()..];
            return Some(format!("{}{rest}", " ".repeat(end as usize)));
        }
        at = end;
    }
    None
}

/// Parse a sequence of already-tagged op tuples into `gui::Op`s. Called recursively
/// for the inner ops of a `ScrollRegion`. Malformed or unknown ops are skipped.
fn parse_gui_ops(
    heap: &Heap,
    parsed: Vec<(value::Symbol, Vec<Value>)>,
    tags: &GuiOpTags,
    pass: &mut fragments::FragmentPass,
) -> Vec<crate::host::gui::Op> {
    // A ratio or decimal reads as its float — `/` is exact in Brood (ADR-196), so a
    // frame built with `(/ w 2)` carries a ratio, which must not silently read as 0.
    let num = |v: Value| -> f32 {
        match v {
            Value::Int(n) => n as f32,
            Value::Float(f) => f as f32,
            Value::Ratio(_) | Value::Decimal(_) | Value::BigInt(_) => {
                num_to_f64(heap, "%gui-draw", v)
                    .map(|f| f as f32)
                    .unwrap_or(0.0)
            }
            _ => 0.0,
        }
    };
    let mut ops = Vec::with_capacity(parsed.len());
    for (tag, parts) in parsed {
        if tag == tags.clear_t {
            ops.push(crate::host::gui::Op::Clear);
        } else if tag == tags.memo_t {
            // `[:ui/memo key deps ops reused?]` — a memoised view fragment, drawn with its
            // marker by a display that takes them (ADR-470): last frame's parse when the
            // loop reused it, else its ops parsed here.
            fragments::parse_marker(heap, &parts, pass, &mut ops, |heap, items, pass| {
                parse_gui_ops(heap, tagged_ops(heap, items), tags, pass)
            });
        } else if tag == tags.cursor_t {
            let Ok(row_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(col_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            // off the window's top or left edge: no caret, as the terminal skips it
            if row_i < 0 || col_i < 0 {
                continue;
            }
            let style = cursor_style_from(parts.get(3).copied().unwrap_or(Value::nil()));
            // `[:cursor row col style color]`: the colour a face colour takes (a
            // keyword, `[r g b]` or `"#rrggbb"`); absent, nil or unreadable is the
            // painters' default. The style slot may be nil to colour a block.
            let color = parts.get(4).and_then(|v| face_rgb(heap, *v));
            // `[:cursor row col style colour blink]`: a blink the window animates itself
            // (ADR-469), `{:interval ms :blinks n}`; absent or unreadable is steady.
            let blink = parts.get(5).and_then(|v| cursor_blink_from(heap, *v));
            // `[:cursor row col style colour blink under face]`: the text under the caret and
            // the face it is painted in, which a block draws over its solid fill (ADR-515);
            // absent, nil or not a string is none, and an absent face is the default one.
            let under_face = gui_face(heap, parts.get(7).copied().unwrap_or(Value::nil()));
            let under = parts
                .get(6)
                .and_then(|v| expect_string(heap, "%gui-draw", *v).ok())
                .filter(|s| !s.is_empty())
                .map(|s| (s, under_face));
            ops.push(crate::host::gui::Op::Cursor {
                row: clamp_u16(row_i),
                col: clamp_u16(col_i),
                style,
                color,
                blink,
                under,
            });
        } else if tag == tags.rect_t {
            let Ok(row_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(col_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            let Ok(w_i) = expect_int(heap, "%gui-draw", arg(&parts, 3)) else {
                continue;
            };
            let Ok(h_i) = expect_int(heap, "%gui-draw", arg(&parts, 4)) else {
                continue;
            };
            // the part left of or above the window is cut off, as the terminal's `fill` clips
            // it — a clamped origin moved the whole panel down or right by what was off-screen
            let (row_i, h_i) = (row_i.max(0), h_i.saturating_add(row_i.min(0)));
            let (col_i, w_i) = (col_i.max(0), w_i.saturating_add(col_i.min(0)));
            if w_i <= 0 || h_i <= 0 {
                continue;
            }
            let face = gui_face(heap, parts.get(5).copied().unwrap_or(Value::nil()));
            // Optional 7th element: a corner radius in cell units. Absent (every
            // existing frame) means 0.0 — a square panel, byte-for-byte the old
            // behaviour.
            let radius = match parts.get(6).copied() {
                Some(v @ (Value::Int(_) | Value::Float(_))) => num(v),
                _ => 0.0,
            };
            ops.push(crate::host::gui::Op::Rect {
                row: clamp_u16(row_i),
                col: clamp_u16(col_i),
                w: clamp_u16(w_i),
                h: clamp_u16(h_i),
                face,
                radius,
            });
        } else if tag == tags.image_t {
            // `[:image row col w h source opts]` (ADR-686): decoded here, through the content
            // cache, so the GUI thread only resamples and paints; one that does not read is skipped.
            if let Some(image) = read_image_op(heap, &parts) {
                ops.push(crate::host::gui::Op::Image {
                    row: clamp_u16(image.row),
                    col: clamp_u16(image.col),
                    w: clamp_u16(image.w),
                    h: clamp_u16(image.h),
                    picture: crate::host::picture::PictureRef(image.picture),
                    fit: image.fit,
                    anchor: image.anchor,
                });
            }
        } else if tag == tags.frect_t {
            let x = num(arg(&parts, 1));
            let y = num(arg(&parts, 2));
            let w = num(arg(&parts, 3));
            let h = num(arg(&parts, 4));
            let face = gui_face(heap, parts.get(5).copied().unwrap_or(Value::nil()));
            let opacity = match parts.get(6).copied() {
                Some(v @ (Value::Int(_) | Value::Float(_))) => num(v),
                _ => 1.0,
            };
            let radius = num(parts.get(7).copied().unwrap_or(Value::nil()));
            ops.push(crate::host::gui::Op::FRect {
                x,
                y,
                w,
                h,
                face,
                opacity,
                radius,
            });
        } else if tag == tags.text_t {
            let Ok(row_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(col_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            let Ok(s) = expect_string(heap, "%gui-draw", arg(&parts, 3)) else {
                continue;
            };
            // a row above the window paints nothing, and a column left of it clips the
            // text at the edge, as the terminal's `put_text` does (never clamped to 0, which
            // painted the op over row 0 or from column 0)
            if row_i < 0 {
                continue;
            }
            let Some(s) = clip_text_left(s, col_i) else {
                continue;
            };
            let face = gui_face(heap, parts.get(4).copied().unwrap_or(Value::nil()));
            ops.push(crate::host::gui::Op::Text {
                row: clamp_u16(row_i),
                col: clamp_u16(col_i),
                s,
                face,
            });
        } else if tag == tags.cursor_zone_t {
            let Ok(x_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(y_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            let Ok(w_i) = expect_int(heap, "%gui-draw", arg(&parts, 3)) else {
                continue;
            };
            let Ok(h_i) = expect_int(heap, "%gui-draw", arg(&parts, 4)) else {
                continue;
            };
            let shape = match parts.get(5) {
                Some(Value::Keyword(s)) if *s == tags.col_resize_t => {
                    Some(crate::host::gui::CursorShape::ColResize)
                }
                Some(Value::Keyword(s)) if *s == tags.row_resize_t => {
                    Some(crate::host::gui::CursorShape::RowResize)
                }
                Some(Value::Keyword(s)) if *s == tags.pointer_t => {
                    Some(crate::host::gui::CursorShape::Pointer)
                }
                _ => None,
            };
            if let Some(shape) = shape {
                ops.push(crate::host::gui::Op::CursorZone {
                    x: clamp_u16(x_i),
                    y: clamp_u16(y_i),
                    w: clamp_u16(w_i),
                    h: clamp_u16(h_i),
                    shape,
                });
            }
        } else if tag == tags.vspans_t {
            let Ok(row0_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(col0_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            let col_vals: Vec<Value> = match arg(&parts, 3) {
                Value::Vector(id) => heap.vector(id).to_vec(),
                _ => Vec::new(),
            };
            let mut cols = Vec::with_capacity(col_vals.len());
            for cv in col_vals {
                let seg_vals: Vec<Value> = match cv {
                    Value::Vector(id) => heap.vector(id).to_vec(),
                    _ => Vec::new(),
                };
                let mut segs = Vec::with_capacity(seg_vals.len());
                for sv in seg_vals {
                    let s: Vec<Value> = match sv {
                        Value::Vector(id) => heap.vector(id).to_vec(),
                        _ => continue,
                    };
                    if s.len() >= 2 {
                        let Ok(h) = expect_int(heap, "%gui-draw", s[0]) else {
                            continue;
                        };
                        segs.push((clamp_u16(h), span_color(heap, s[1])));
                    }
                }
                cols.push(segs);
            }
            ops.push(crate::host::gui::Op::VSpans {
                row0: clamp_u16(row0_i),
                col0: clamp_u16(col0_i),
                cols,
            });
        } else if tag == tags.cells_t {
            let Ok(row0_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(col0_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            let Ok(w_i) = expect_int(heap, "%gui-draw", arg(&parts, 3)) else {
                continue;
            };
            let Ok(asp_i) = expect_int(heap, "%gui-draw", arg(&parts, 4)) else {
                continue;
            };
            let bytes = match arg(&parts, 5) {
                Value::Str(id) => match heap.local_shared_blob(id) {
                    Some(blob) => blob.as_bytes().to_vec(),
                    None => heap.string(id).as_bytes().to_vec(),
                },
                v => match expect_bigint(heap, "%gui-draw", v) {
                    Ok(b) => b.magnitude().to_bytes_le(),
                    Err(_) => continue,
                },
            };
            let color = span_color(heap, arg(&parts, 6));
            ops.push(crate::host::gui::Op::Cells {
                row0: clamp_u16(row0_i),
                col0: clamp_u16(col0_i),
                // Clamp BEFORE the narrowing cast: `w_i.max(1) as u32` truncates
                // afterwards, so 4294967296 came through the guard as 0.
                w: clamp_extent(w_i).max(1) as u32,
                aspect: clamp_u16(asp_i).max(1),
                bytes,
                color,
            });
        } else if tag == tags.cells_rgb_t {
            let Ok(row0_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(col0_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            let Ok(w_i) = expect_int(heap, "%gui-draw", arg(&parts, 3)) else {
                continue;
            };
            let Ok(asp_i) = expect_int(heap, "%gui-draw", arg(&parts, 4)) else {
                continue;
            };
            let bytes = match arg(&parts, 5) {
                Value::Str(id) => match heap.local_shared_blob(id) {
                    Some(blob) => blob.as_bytes().to_vec(),
                    None => heap.string(id).as_bytes().to_vec(),
                },
                v => match expect_bigint(heap, "%gui-draw", v) {
                    Ok(b) => b.magnitude().to_bytes_le(),
                    Err(_) => continue,
                },
            };
            let mut colors = std::collections::HashMap::new();
            if let Value::Map(mid) = arg(&parts, 6) {
                for (k, v) in heap.map_entries(mid) {
                    if let (Value::Int(idx), Some(p)) = (k, heap.as_bigint(v)) {
                        let bits: u64 = (&p).try_into().unwrap_or(0);
                        colors.insert(
                            idx as u64,
                            [
                                (bits & 4095) as u8,
                                ((bits >> 12) & 4095) as u8,
                                ((bits >> 24) & 4095) as u8,
                            ],
                        );
                    }
                }
            }
            let default = span_color(heap, arg(&parts, 7)).unwrap_or([229, 229, 229]);
            ops.push(crate::host::gui::Op::CellsRgb {
                row0: clamp_u16(row0_i),
                col0: clamp_u16(col0_i),
                // Clamp BEFORE the narrowing cast: `w_i.max(1) as u32` truncates
                // afterwards, so 4294967296 came through the guard as 0.
                w: clamp_extent(w_i).max(1) as u32,
                aspect: clamp_u16(asp_i).max(1),
                bytes,
                colors,
                default,
            });
        } else if tag == tags.translate_t {
            // [:translate drow dcol inner-ops] — the inner ops moved drow rows down and dcol
            // columns right, resolved here into ops at absolute cells (ADR-728): nothing past
            // the parse knows the block was there.
            // a malformed block is skipped, as every op here is: no error is built to be dropped
            let (Some(drow), Some(dcol)) = (arg(&parts, 1).as_int(), arg(&parts, 2).as_int())
            else {
                continue;
            };
            let (Ok(drow), Ok(dcol)) = (i32::try_from(drow), i32::try_from(dcol)) else {
                continue;
            };
            // the ops a list or a vector: `ui-memo-at` hands its one marker as a list, as
            // `ui-memo` answers it
            if let Some(items) = heap.list_or_vector_items(arg(&parts, 3)) {
                let inner_ops = parse_gui_ops(heap, tagged_ops(heap, items), tags, pass);
                pass.push_translated(inner_ops, drow, dcol, &mut ops);
            }
        } else if tag == tags.scroll_region_t {
            // [:scroll-region dy-frac inner-ops] — shift inner ops upward by dy_frac ×
            // cell_h pixels. Self-resetting block; ops outside are unaffected. ADR-114.
            let dy_frac = num(arg(&parts, 1));
            let inner_val = arg(&parts, 2);
            if let Ok(inner_parsed) = frame_ops(heap, inner_val, "%gui-draw", "scroll-region ops") {
                let inner_ops = parse_gui_ops(heap, inner_parsed, tags, pass);
                ops.push(crate::host::gui::Op::ScrollRegion {
                    dy_frac,
                    ops: inner_ops,
                });
            }
        } else if tag == tags.cell_region_t {
            // [:cell-region x y w h px inner-ops] — paint the inner ops with the cell
            // metrics of `px`, inside the parent-cell rect [x y w h], positioned in the
            // region's OWN cell space. Self-restoring like scroll-region; this is what lets
            // one frame carry two text sizes (a per-buffer zoom).
            let Ok(x_i) = expect_int(heap, "%gui-draw", arg(&parts, 1)) else {
                continue;
            };
            let Ok(y_i) = expect_int(heap, "%gui-draw", arg(&parts, 2)) else {
                continue;
            };
            let Ok(w_i) = expect_int(heap, "%gui-draw", arg(&parts, 3)) else {
                continue;
            };
            let Ok(h_i) = expect_int(heap, "%gui-draw", arg(&parts, 4)) else {
                continue;
            };
            let px = num(arg(&parts, 5));
            if !(px.is_finite() && px >= 1.0) {
                continue;
            }
            if let Ok(inner_parsed) =
                frame_ops(heap, arg(&parts, 6), "%gui-draw", "cell-region ops")
            {
                let inner_ops = parse_gui_ops(heap, inner_parsed, tags, pass);
                ops.push(crate::host::gui::Op::CellRegion {
                    x: clamp_u16(x_i),
                    y: clamp_u16(y_i),
                    w: clamp_extent(w_i),
                    h: clamp_extent(h_i),
                    px,
                    ops: inner_ops,
                });
            }
        } else if tag == tags.quad_t {
            // `[:quad x y w h color]` / `[:quad x y w h color rot]` /
            // `[:quad x y w h color rot radius]` / `[… radius outline]` — pixel space; a
            // radius (≥ 0) draws it rounded and anti-aliased, an outline as a band (ADR-832).
            let x = num(arg(&parts, 1));
            let y = num(arg(&parts, 2));
            let w = num(arg(&parts, 3));
            let h = num(arg(&parts, 4));
            let Some(color) = rgba_of(heap, arg(&parts, 5)) else {
                continue;
            };
            let rot = num(parts.get(6).copied().unwrap_or(Value::nil()));
            let radius = match parts.get(7).copied() {
                Some(v) if !matches!(v, Value::Nil) => num(v),
                _ => -1.0,
            };
            let outline = num(parts.get(8).copied().unwrap_or(Value::nil()));
            ops.push(crate::host::gui::Op::Quad {
                x,
                y,
                w,
                h,
                color,
                rot,
                radius,
                outline,
            });
        } else if tag == tags.text_px_t {
            // `[:text-px x y s face]` — pixel space; the face may carry `:align`.
            let x = num(arg(&parts, 1));
            let y = num(arg(&parts, 2));
            let Ok(s) = expect_string(heap, "%gui-draw", arg(&parts, 3)) else {
                continue;
            };
            let face_v = parts.get(4).copied().unwrap_or(Value::nil());
            let face = gui_face(heap, face_v);
            let align = match face_v {
                Value::Map(id) => match heap.map_get(id, value::kw("align")) {
                    Some(Value::Keyword(k)) if k == value::intern("center") => {
                        crate::host::gui::Align::Center
                    }
                    Some(Value::Keyword(k)) if k == value::intern("right") => {
                        crate::host::gui::Align::Right
                    }
                    _ => crate::host::gui::Align::Left,
                },
                _ => crate::host::gui::Align::Left,
            };
            // (`:px` in the face: drawn at that many pixels by its font's own advances,
            // ADR-833; without it the cell font's run)
            let px = match face_v {
                Value::Map(id) => heap.map_get(id, value::kw("px")).map(num).unwrap_or(0.0),
                _ => 0.0,
            };
            ops.push(crate::host::gui::Op::TextPx {
                x,
                y,
                s,
                face,
                align,
                px,
            });
        } else if tag == tags.sound_t {
            // `[:sound id]` / `[:sound id vol]` / `[:sound id vol pan]` /
            // `[:sound id vol pan key]` — a handle that is not a non-negative int is not a
            // sound; an absent or non-number volume is the default (0), an absent pan the
            // centre, and a key that is not an int no key (the sound plays every frame
            // that carries it, as before keys).
            let Value::Int(snd) = arg(&parts, 1) else {
                continue;
            };
            let Ok(id) = u32::try_from(snd) else {
                continue;
            };
            let number_at = |index: usize| match parts.get(index).copied() {
                Some(v @ (Value::Int(_) | Value::Float(_))) => num(v),
                _ => 0.0,
            };
            let key = match parts.get(4).copied() {
                Some(Value::Int(key)) => Some(key),
                _ => None,
            };
            ops.push(crate::host::gui::Op::Sound {
                id,
                vol: number_at(2),
                pan: number_at(3),
                key,
            });
        } else if tag == tags.music_t || tag == tags.ambience_t {
            // `[:music id]` / `[:music id vol]`, and `[:ambience …]` the same — read
            // exactly as `[:sound …]` is.
            let Value::Int(snd) = arg(&parts, 1) else {
                continue;
            };
            let Ok(id) = u32::try_from(snd) else {
                continue;
            };
            let vol = match parts.get(2).copied() {
                Some(v @ (Value::Int(_) | Value::Float(_))) => num(v),
                _ => 0.0,
            };
            ops.push(if tag == tags.music_t {
                crate::host::gui::Op::Music { id, vol }
            } else {
                crate::host::gui::Op::Ambience { id, vol }
            });
        } else if tag == tags.tag_t {
            // `[:tag n]`: the frame's name for `BROOD_GUI_DUMP` (ADR-851); a tag that is not
            // an integer names nothing.
            if let Value::Int(n) = arg(&parts, 1) {
                ops.push(crate::host::gui::Op::Tag(n));
            }
        } else if tag == tags.ambient_t {
            // `[:ambient color]` — a colour lighting cannot read is no lighting.
            let Some(color) = face_rgb(heap, arg(&parts, 1)) else {
                continue;
            };
            ops.push(crate::host::gui::Op::Ambient { color });
        } else if tag == tags.light_t {
            // `[:light x y radius color]` / `… intensity` (default 1).
            let Some(color) = face_rgb(heap, arg(&parts, 4)) else {
                continue;
            };
            let intensity = match parts.get(5).copied() {
                Some(v @ (Value::Int(_) | Value::Float(_) | Value::Ratio(_))) => num(v),
                _ => 1.0,
            };
            ops.push(crate::host::gui::Op::Light {
                x: num(arg(&parts, 1)),
                y: num(arg(&parts, 2)),
                radius: num(arg(&parts, 3)),
                color,
                intensity,
            });
        } else if tag == tags.seam_t {
            // `[:seam row]` / `[:seam row {:top-band b}]` (ADR-610): row a non-negative int or
            // nil (no seam); `:top-band` true unless the map says false or nil.
            let row = match arg(&parts, 1) {
                Value::Int(n) => u16::try_from(n.max(0)).ok(),
                _ => None,
            };
            let top_band = match parts.get(2).copied() {
                Some(Value::Map(opts)) => heap
                    .map_get(opts, value::kw("top-band"))
                    .is_none_or(crate::eval::truthy),
                _ => true,
            };
            ops.push(crate::host::gui::Op::Seam { row, top_band });
        } else if tag == tags.above_seam_t {
            // `[:above-seam ops]` (ADR-615): ops on the rows above the seam carried on past it,
            // cut off at the seam — what lands on its row shows in the leftover strip.
            if let Ok(inner_parsed) = frame_ops(heap, arg(&parts, 1), "%gui-draw", "above-seam ops")
            {
                let inner_ops = parse_gui_ops(heap, inner_parsed, tags, pass);
                ops.push(crate::host::gui::Op::AboveSeam { ops: inner_ops });
            }
        } else if tag == tags.overlay_t {
            ops.push(crate::host::gui::Op::Overlay);
        } else if tag == tags.bloom_t {
            // `[:bloom threshold intensity radius]`; a missing one takes its default.
            let or = |k: usize, default: f32| match parts.get(k).copied() {
                Some(v @ (Value::Int(_) | Value::Float(_) | Value::Ratio(_))) => num(v),
                _ => default,
            };
            ops.push(crate::host::gui::Op::Bloom {
                threshold: or(1, 0.7),
                intensity: or(2, 0.8),
                radius: or(3, 8.0),
            });
        } else if tag == tags.crt_t {
            // `[:crt scanlines curvature vignette]`; a missing one takes its default.
            let or = |k: usize, default: f32| match parts.get(k).copied() {
                Some(v @ (Value::Int(_) | Value::Float(_) | Value::Ratio(_))) => num(v),
                _ => default,
            };
            ops.push(crate::host::gui::Op::Crt {
                scanlines: or(1, 0.25),
                curvature: or(2, 0.15),
                vignette: or(3, 0.3),
            });
        } else if tag == tags.emitter_t {
            // `[:emitter id x y opts]` — a handle that is not a non-negative int is not an
            // emitter; every key of `opts` is optional.
            let Value::Int(id) = arg(&parts, 1) else {
                continue;
            };
            let Ok(id) = u32::try_from(id) else {
                continue;
            };
            let spec = emitter_spec(heap, arg(&parts, 4), &num);
            ops.push(crate::host::gui::Op::Emitter {
                id,
                x: num(arg(&parts, 2)),
                y: num(arg(&parts, 3)),
                spec,
            });
        } else if tag == tags.scene_t {
            // `[:scene x y w h spec]` — meshes in 3D over a pixel rect (ADR-786); a spec without
            // a 16-number `:camera` is not a scene.
            // A malformed light is refused, not skipped (ADR-788): the frame is not drawn.
            match scene_spec(
                heap,
                [
                    num(arg(&parts, 1)),
                    num(arg(&parts, 2)),
                    num(arg(&parts, 3)),
                    num(arg(&parts, 4)),
                ],
                arg(&parts, 5),
                &num,
            ) {
                Ok(Some(scene)) => {
                    ops.push(crate::host::gui::Op::Scene(std::sync::Arc::new(scene)))
                }
                Ok(None) => {}
                Err(why) => tags.refuse(format!("a [:scene …] op: {why}")),
            }
        } else if tag == tags.kernel_t {
            // `[:kernel x y w h kernel]` — the picture a native kernel draws over a pixel rect
            // (ADR-987); one that is malformed refuses the frame, as a malformed light does.
            match kernel_run(heap, arg(&parts, 5)) {
                Ok(run) => ops.push(crate::host::gui::Op::Kernel {
                    x: num(arg(&parts, 1)),
                    y: num(arg(&parts, 2)),
                    w: num(arg(&parts, 3)),
                    h: num(arg(&parts, 4)),
                    run: std::sync::Arc::new(run),
                }),
                Err(why) => tags.refuse(format!("a [:kernel …] op: {why}")),
            }
        } else if tag == tags.burst_t {
            // `[:burst id count]`.
            let (Value::Int(id), Value::Int(count)) = (arg(&parts, 1), arg(&parts, 2)) else {
                continue;
            };
            let (Ok(id), Ok(count)) = (u32::try_from(id), u32::try_from(count)) else {
                continue;
            };
            ops.push(crate::host::gui::Op::Burst {
                id,
                count: count.min(crate::host::gui::MAX_PARTICLES),
            });
        } else if tag == tags.sprite_t {
            // `[:sprite tex x y w h]` with optional `uv` (`[u0 v0 du dv]`, default the
            // whole texture), `tint` (default opaque white) and `rot` (default 0) —
            // pixel space. A texture handle that is not a non-negative int is not a
            // sprite; a `uv` of the wrong shape means the whole texture.
            let Value::Int(tex) = arg(&parts, 1) else {
                continue;
            };
            let Ok(tex) = u32::try_from(tex) else {
                continue;
            };
            let x = num(arg(&parts, 2));
            let y = num(arg(&parts, 3));
            let w = num(arg(&parts, 4));
            let h = num(arg(&parts, 5));
            let uv = match parts.get(6).copied() {
                Some(Value::Vector(vid)) if heap.vector(vid).len() == 4 => {
                    let xs = heap.vector(vid);
                    [num(xs[0]), num(xs[1]), num(xs[2]), num(xs[3])]
                }
                _ => [0.0, 0.0, 1.0, 1.0],
            };
            let tint = parts
                .get(7)
                .copied()
                .and_then(|v| rgba_of(heap, v))
                .unwrap_or([255, 255, 255, 255]);
            let rot = num(parts.get(8).copied().unwrap_or(Value::nil()));
            ops.push(crate::host::gui::Op::Sprite {
                tex,
                x,
                y,
                w,
                h,
                uv,
                tint,
                rot,
            });
        }
    }
    ops
}

/// A pixel-space op's colour: a face colour (`:red`, `[r g b]`, `"#rrggbb"`, via the
/// shared `face_rgb`) read as opaque, or an explicit `[r g b a]` vector (each channel
/// clamped to 0..255) for a translucent quad. `None` for anything else — the op is
/// skipped, the frame's forward-compatibility rule.
pub(in crate::builtins) fn rgba_of(heap: &Heap, v: Value) -> Option<[u8; 4]> {
    if let Value::Vector(id) = v {
        let xs = heap.vector(id);
        if xs.len() == 4 {
            let chan = |k: usize| match xs[k] {
                Value::Int(n) => n.clamp(0, 255) as u8,
                Value::Float(f) => f.clamp(0.0, 255.0) as u8,
                _ => 0,
            };
            return Some([chan(0), chan(1), chan(2), chan(3)]);
        }
    }
    face_rgb(heap, v).map(|[r, g, b]| [r, g, b, 255])
}

/// An `[:emitter …]` op's options map read onto `EmitterSpec`'s defaults: `:rate`, `:life`
/// `[min max]`, `:speed [min max]`, `:angle`, `:spread`, `:gravity [gx gy]`, `:drag`,
/// `:size [birth death]`, `:color` / `:color-end` (a face colour or `[r g b a]`),
/// `:blend :add`, `:shape :square`, `:max`. A key of the wrong shape keeps its default;
/// every number is clamped to something drawable.
fn emitter_spec(
    heap: &Heap,
    opts: Value,
    num: &dyn Fn(Value) -> f32,
) -> crate::host::gui::EmitterSpec {
    use crate::host::gui::{EmitterSpec, MAX_PARTICLES};
    let mut spec = EmitterSpec::default();
    let Value::Map(map) = opts else {
        return spec;
    };
    let get = |key: &str| heap.map_get(map, value::kw(key));
    let number = |key: &str| match get(key) {
        Some(v @ (Value::Int(_) | Value::Float(_) | Value::Ratio(_))) => Some(num(v)),
        _ => None,
    };
    let pair = |key: &str| match get(key) {
        Some(Value::Vector(id)) if heap.vector(id).len() == 2 => {
            let xs = heap.vector(id);
            Some([num(xs[0]), num(xs[1])])
        }
        Some(v @ (Value::Int(_) | Value::Float(_) | Value::Ratio(_))) => Some([num(v), num(v)]),
        _ => None,
    };
    let finite = |x: f32, lo: f32, hi: f32| if x.is_finite() { x.clamp(lo, hi) } else { lo };
    if let Some(rate) = number("rate") {
        spec.rate = finite(rate, 0.0, 1_000_000.0);
    }
    if let Some([a, b]) = pair("life") {
        spec.life = [finite(a, 0.001, 600.0), finite(b, 0.001, 600.0)];
    }
    if let Some([a, b]) = pair("speed") {
        spec.speed = [finite(a, -1e6, 1e6), finite(b, -1e6, 1e6)];
    }
    if let Some(angle) = number("angle") {
        spec.angle = finite(angle, -1e3, 1e3);
    }
    if let Some(spread) = number("spread") {
        spec.spread = finite(spread, 0.0, std::f32::consts::TAU);
    }
    if let Some([gx, gy]) = pair("gravity") {
        spec.gravity = [finite(gx, -1e6, 1e6), finite(gy, -1e6, 1e6)];
    }
    if let Some(drag) = number("drag") {
        spec.drag = finite(drag, 0.0, 1e3);
    }
    if let Some([a, b]) = pair("size") {
        spec.size = [finite(a, 0.0, 4096.0), finite(b, 0.0, 4096.0)];
    }
    if let Some(color) = get("color").and_then(|v| rgba_of(heap, v)) {
        spec.color = color;
        // without a :color-end, fade the same colour out
        spec.color_end = [color[0], color[1], color[2], 0];
    }
    if let Some(color) = get("color-end").and_then(|v| rgba_of(heap, v)) {
        spec.color_end = color;
    }
    if let Some(Value::Keyword(k)) = get("blend") {
        spec.additive = k == value::intern("add");
    }
    if let Some(Value::Keyword(k)) = get("shape") {
        spec.square = k == value::intern("square");
    }
    if let Some(Value::Int(max)) = get("max") {
        spec.max = max.clamp(1, MAX_PARTICLES as i64) as u32;
    }
    spec
}

/// A scene key that is a map of settings, each a number in its range (`:local-exposure`, ADR-857;
/// `:bloom`, ADR-860): absent, nil or false is none; `true` and `{}` the defaults; each key it
/// names read over its default. Refused (`Err`) when it names a key it does not take, a number is
/// out of range or not a number, or it is another shape: a mistake would change the whole
/// picture without a word. `shape` is its map as the refusal shows it.
/// `:skin-shadows`' settings (ADR-930), or the default where the key is absent.
fn skin_shadows_of(
    heap: &Heap,
    given: Option<Value>,
) -> Result<crate::host::gui::mesh::SkinShadows, String> {
    let mut read = crate::host::gui::mesh::SkinShadows::default();
    let shape = ":skin-shadows is {:taps n :lifted bool} (n a whole number 4 … 32)";
    let settings = match given {
        None | Some(Value::Nil) => return Ok(read),
        Some(Value::Map(settings)) => settings,
        Some(given) => {
            return Err(format!(
                "{shape}, not {}",
                crate::syntax::printer::print(heap, given)
            ));
        }
    };
    for (item_key, item) in heap.map_entries(settings) {
        let key_name = match item_key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        match (key_name, item) {
            ("taps", Value::Int(taps)) if (4..=32).contains(&taps) => read.taps = taps as u32,
            ("lifted", Value::Bool(lifted)) => read.lifted = lifted,
            _ => {
                return Err(format!(
                    "{shape}, not {}",
                    crate::syntax::printer::print(heap, Value::Map(settings))
                ));
            }
        }
    }
    Ok(read)
}

fn settings_map<const COUNT: usize>(
    heap: &Heap,
    num: &dyn Fn(Value) -> f32,
    given: Option<Value>,
    key: &str,
    ranges: &[(&str, f32, f32); COUNT],
    defaults: [f32; COUNT],
    shape: &str,
) -> Result<Option<[f32; COUNT]>, String> {
    let settings = match given {
        None | Some(Value::Nil) | Some(Value::Bool(false)) => return Ok(None),
        Some(Value::Bool(true)) => return Ok(Some(defaults)),
        Some(Value::Map(settings)) => settings,
        Some(given) => {
            return Err(format!(
                ":{key} is {shape} or true, not {}",
                crate::syntax::printer::print(heap, given)
            ));
        }
    };
    let mut read = defaults;
    for (item_key, item) in heap.map_entries(settings) {
        let key_name = match item_key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        let Some(slot) = ranges.iter().position(|(name, _, _)| *name == key_name) else {
            let names: Vec<String> = ranges
                .iter()
                .map(|(name, _, _)| format!(":{name}"))
                .collect();
            return Err(format!(
                ":{key} has no {}; it takes {}",
                crate::syntax::printer::print(heap, item_key),
                names.join(" ")
            ));
        };
        let (_, low, top) = ranges[slot];
        let is_number = matches!(
            item,
            Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
        );
        if !is_number || !num(item).is_finite() || !(low..=top).contains(&num(item)) {
            return Err(format!(
                ":{key}'s :{key_name} is a number {low} … {top}, not {}",
                crate::syntax::printer::print(heap, item)
            ));
        }
        read[slot] = num(item);
    }
    Ok(Some(read))
}

/// A scene's `:depth-of-field {:focus f :aperture n :sensor mm :blades n}` read (ADR-902,
/// `mesh::DepthOfField`): absent, nil or false is none; `true` and `{}` the defaults. `:focus` is a
/// distance in metres along the camera's axis, a point `[x y z]` in the world or `:auto` (what the
/// middle of the picture shows); `:aperture` an f-number 0.7 … 64; `:sensor` the sensor's width in
/// millimetres 1 … 100; `:blades` 0 (a round aperture) or a whole number 3 … 16. Anything else is
/// refused (`Err` naming the key and what it takes): a lens read wrongly would blur the picture
/// wrongly without a word.
fn depth_of_field_spec(
    heap: &Heap,
    num: &dyn Fn(Value) -> f32,
    given: Option<Value>,
) -> Result<Option<crate::host::gui::mesh::DepthOfField>, String> {
    use crate::host::gui::mesh::{DepthOfField, Focus};
    const SHAPE: &str = "{:focus metres|[x y z]|:auto :aperture f-number :sensor mm :blades n}";
    let settings = match given {
        None | Some(Value::Nil) | Some(Value::Bool(false)) => return Ok(None),
        Some(Value::Bool(true)) => return Ok(Some(DepthOfField::default())),
        Some(Value::Map(settings)) => settings,
        Some(other) => {
            return Err(format!(
                ":depth-of-field is {SHAPE} or true, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    let is_number = |candidate: &Value| {
        matches!(
            candidate,
            Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
        )
    };
    // (a number in `low … top`, or why not)
    let number = |key: &str, item: Value, low: f32, top: f32| -> Result<f32, String> {
        if is_number(&item) && num(item).is_finite() && (low..=top).contains(&num(item)) {
            return Ok(num(item));
        }
        Err(format!(
            ":depth-of-field's :{key} is a number {low} … {top}, not {}",
            crate::syntax::printer::print(heap, item)
        ))
    };
    let mut lens = DepthOfField::default();
    for (item_key, item) in heap.map_entries(settings) {
        let name = match item_key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        match name {
            "focus" => {
                let wrong = || {
                    format!(
                        ":depth-of-field's :focus is metres 0.01 … 100000, a point [x y z] or \
                         :auto, not {}",
                        crate::syntax::printer::print(heap, item)
                    )
                };
                lens.focus = match item {
                    Value::Keyword(symbol) if value::symbol_name_ref(symbol) == "auto" => {
                        Focus::Auto
                    }
                    Value::Vector(id) => {
                        let items = heap.vector(id);
                        if items.len() != 3
                            || !items
                                .iter()
                                .all(|item| is_number(item) && num(*item).is_finite())
                        {
                            return Err(wrong());
                        }
                        Focus::Point([num(items[0]), num(items[1]), num(items[2])])
                    }
                    _ if is_number(&item)
                        && num(item).is_finite()
                        && (0.01..=100000.0).contains(&num(item)) =>
                    {
                        Focus::Distance(num(item))
                    }
                    _ => return Err(wrong()),
                };
            }
            // (f/0.7, the fastest lens made, to f/64)
            "aperture" => lens.aperture = number(name, item, 0.7, 64.0)?,
            "sensor" => lens.sensor = number(name, item, 1.0, 100.0)?,
            "blades" => {
                let blades = number(name, item, 0.0, 16.0)?;
                if blades.fract() != 0.0 || (1.0..3.0).contains(&blades) {
                    return Err(format!(
                        ":depth-of-field's :blades is 0 (round) or a whole number 3 … 16, not {}",
                        crate::syntax::printer::print(heap, item)
                    ));
                }
                lens.blades = blades as u32;
            }
            _ => {
                return Err(format!(
                    ":depth-of-field has no {}; it takes :focus :aperture :sensor :blades",
                    crate::syntax::printer::print(heap, item_key)
                ));
            }
        }
    }
    Ok(Some(lens))
}

/// Whether `given` is a map that names `key`.
fn names_key(heap: &Heap, given: Option<Value>, key: &str) -> bool {
    match given {
        Some(Value::Map(settings)) => heap.map_entries(settings).into_iter().any(|(item_key, _)| {
            matches!(item_key, Value::Keyword(symbol) if value::symbol_name_ref(symbol) == key)
        }),
        _ => false,
    }
}

/// A scene's `:physical-camera {:iso n :shutter seconds :aperture f-number :frame-rate f}` read (ADR-904,
/// `mesh::PhysicalCamera`): absent, nil or false is none; `true` and `{}` the defaults; `:iso` 1 … 1 000 000,
/// `:shutter` seconds 0.000001 … 3600, `:aperture` an f-number 0.7 … 64 (`:depth-of-field`'s
/// range), `:frame-rate` 1 … 1000. Its lens is shared, so with `depth_of_field` and `motion_blur`
/// (each read, and the value it was read from) it returns all three agreed: the aperture given by
/// either key is both's (each's default where neither gives it), and the shutter given as a time
/// here or as a share of the frame by `:motion-blur` is both's (`time × frame rate`). Refused
/// (`Err`) when malformed, when the two keys give one value two ways, or when the shutter is open
/// longer than a frame while `:motion-blur` is on: the lens read wrongly would expose or blur the
/// picture wrongly without a word.
#[allow(clippy::type_complexity)]
fn physical_camera_spec(
    heap: &Heap,
    num: &dyn Fn(Value) -> f32,
    given: Option<Value>,
    (depth_of_field, depth_of_field_given): (
        Option<crate::host::gui::mesh::DepthOfField>,
        Option<Value>,
    ),
    (motion_blur, motion_blur_given): (Option<crate::host::gui::mesh::MotionBlur>, Option<Value>),
) -> Result<
    (
        Option<crate::host::gui::mesh::PhysicalCamera>,
        Option<crate::host::gui::mesh::DepthOfField>,
        Option<crate::host::gui::mesh::MotionBlur>,
    ),
    String,
> {
    use crate::host::gui::mesh::PhysicalCamera;
    let defaults = PhysicalCamera::default();
    let Some([iso, shutter, aperture, frame_rate]) = settings_map(
        heap,
        num,
        given,
        "physical-camera",
        &[
            ("iso", 1.0, 1_000_000.0),
            ("shutter", 0.000_001, 3600.0),
            ("aperture", 0.7, 64.0),
            ("frame-rate", 1.0, 1000.0),
        ],
        [
            defaults.iso,
            defaults.shutter,
            defaults.aperture,
            defaults.frame_rate,
        ],
        "{:iso n :shutter seconds :aperture f-number :frame-rate f}",
    )?
    else {
        return Ok((None, depth_of_field, motion_blur));
    };
    let mut camera = PhysicalCamera {
        iso,
        shutter,
        aperture,
        frame_rate,
    };
    // the aperture: the camera's where it gives one, else `:depth-of-field`'s where that does
    let camera_aperture = names_key(heap, given, "aperture");
    let mut depth_of_field = depth_of_field;
    if let Some(lens) = depth_of_field.as_mut() {
        if names_key(heap, depth_of_field_given, "aperture") {
            if camera_aperture && (lens.aperture - camera.aperture).abs() > 1e-4 {
                return Err(format!(
                    ":physical-camera's :aperture {} and :depth-of-field's {} are one lens's; give it once",
                    camera.aperture, lens.aperture
                ));
            }
            camera.aperture = lens.aperture;
        } else {
            lens.aperture = camera.aperture;
        }
    }
    // the shutter: the camera's time where it gives one, else `:motion-blur`'s share where that
    // gives one (its time the share over the frame rate)
    let camera_shutter = names_key(heap, given, "shutter");
    let mut motion_blur = motion_blur;
    if let Some(blur) = motion_blur.as_mut() {
        if names_key(heap, motion_blur_given, "shutter") {
            if camera_shutter && (blur.shutter - camera.shutter_share()).abs() > 1e-3 {
                return Err(format!(
                    ":physical-camera's :shutter {} s at {} frames a second is {} of a frame, and \
                     :motion-blur's :shutter {}: one shutter; give it once",
                    camera.shutter,
                    camera.frame_rate,
                    camera.shutter_share(),
                    blur.shutter
                ));
            }
            camera.shutter = blur.shutter / camera.frame_rate;
        } else if camera.shutter_share() > 1.0 + 1e-4 {
            return Err(format!(
                ":physical-camera's :shutter {} s is open longer than a frame at {} frames a second, \
                 which :motion-blur cannot draw",
                camera.shutter, camera.frame_rate
            ));
        } else {
            blur.shutter = camera.shutter_share().min(1.0);
        }
    }
    Ok((Some(camera), depth_of_field, motion_blur))
}

/// A scene's `:auto-exposure {:compensation stops :min ev100 :max ev100 :low share :high share
/// :brighter rate :darker rate}` read (ADR-905, `mesh::AutoExposure`): absent, nil or false is
/// none; `true` and `{}` the defaults; `:compensation` −10 … 10 stops, `:min` and `:max` EV100
/// −20 … 30 with `:min` at most `:max`, `:low` and `:high` shares 0 … 1 with `:low` below `:high`,
/// `:brighter` and `:darker` rates 0.01 … 100 a second. Anything else is refused (`Err` naming the
/// key and what it takes): a meter read wrongly would expose every frame wrongly without a word.
fn auto_exposure_spec(
    heap: &Heap,
    num: &dyn Fn(Value) -> f32,
    given: Option<Value>,
) -> Result<Option<crate::host::gui::mesh::AutoExposure>, String> {
    use crate::host::gui::mesh::AutoExposure;
    let defaults = AutoExposure::default();
    let Some([compensation, min, max, low, high, brighter, darker]) = settings_map(
        heap,
        num,
        given,
        "auto-exposure",
        &[
            ("compensation", -10.0, 10.0),
            ("min", -20.0, 30.0),
            ("max", -20.0, 30.0),
            ("low", 0.0, 1.0),
            ("high", 0.0, 1.0),
            ("brighter", 0.01, 100.0),
            ("darker", 0.01, 100.0),
        ],
        [
            defaults.compensation,
            defaults.min,
            defaults.max,
            defaults.low,
            defaults.high,
            defaults.brighter,
            defaults.darker,
        ],
        "{:compensation stops :min ev100 :max ev100 :low share :high share :brighter rate \
         :darker rate}",
    )?
    else {
        return Ok(None);
    };
    if min > max {
        return Err(format!(
            ":auto-exposure's :min {min} is above its :max {max}"
        ));
    }
    if low >= high {
        return Err(format!(
            ":auto-exposure's :low {low} is not below its :high {high}"
        ));
    }
    Ok(Some(AutoExposure {
        compensation,
        min,
        max,
        low,
        high,
        brighter,
        darker,
    }))
}

/// A scene's `:fog {:density d :albedo [r g b] :anisotropy g :height metres :falloff f
/// :emission [r g b]}` read (ADR-900, `mesh::Fog`): absent, nil or false is none; `true` and `{}`
/// the light haze of `Fog::default`; each key in its range, the colours three numbers each.
/// Anything else is refused (`Err` naming the key and what it takes): a medium read wrongly would
/// fog a room wrongly without a word.
fn fog_spec(
    heap: &Heap,
    num: &dyn Fn(Value) -> f32,
    given: Option<Value>,
) -> Result<Option<crate::host::gui::mesh::Fog>, String> {
    use crate::host::gui::mesh::Fog;
    const SHAPE: &str = "{:density d :albedo [r g b] :anisotropy g :height metres :falloff f \
                         :emission [r g b]}";
    let settings = match given {
        None | Some(Value::Nil) | Some(Value::Bool(false)) => return Ok(None),
        Some(Value::Bool(true)) => return Ok(Some(Fog::default())),
        Some(Value::Map(settings)) => settings,
        Some(other) => {
            return Err(format!(
                ":fog is {SHAPE} or true, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    let is_number = |candidate: &Value| {
        matches!(
            candidate,
            Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
        )
    };
    // (a number in `low … top`, or why not)
    let number = |key: &str, item: Value, low: f32, top: f32| -> Result<f32, String> {
        if is_number(&item) && num(item).is_finite() && (low..=top).contains(&num(item)) {
            return Ok(num(item));
        }
        Err(format!(
            ":fog's :{key} is a number {low} … {top}, not {}",
            crate::syntax::printer::print(heap, item)
        ))
    };
    // (three numbers each in `low … top`, or why not)
    let colour = |key: &str, item: Value, low: f32, top: f32| -> Result<[f32; 3], String> {
        let wrong = || {
            format!(
                ":fog's :{key} is [r g b], each a number {low} … {top}, not {}",
                crate::syntax::printer::print(heap, item)
            )
        };
        let Value::Vector(id) = item else {
            return Err(wrong());
        };
        let items = heap.vector(id);
        if items.len() != 3
            || !items.iter().all(|channel| {
                is_number(channel)
                    && num(*channel).is_finite()
                    && (low..=top).contains(&num(*channel))
            })
        {
            return Err(wrong());
        }
        Ok([num(items[0]), num(items[1]), num(items[2])])
    };
    let mut fog = Fog::default();
    for (item_key, item) in heap.map_entries(settings) {
        let name = match item_key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        match name {
            // (up to ten per metre: a tenth of a metre's sight)
            "density" => fog.density = number(name, item, 0.0, 10.0)?,
            "albedo" => fog.albedo = colour(name, item, 0.0, 1.0)?,
            // (short of ±1, where the phase is a single direction)
            "anisotropy" => fog.anisotropy = number(name, item, -0.95, 0.95)?,
            "height" => fog.height = number(name, item, -10000.0, 10000.0)?,
            "falloff" => fog.falloff = number(name, item, 0.0, 100.0)?,
            "emission" => fog.emission = colour(name, item, 0.0, 1000.0)?,
            _ => {
                return Err(format!(
                    ":fog has no {}; it takes :density :albedo :anisotropy :height :falloff \
                     :emission",
                    crate::syntax::printer::print(heap, item_key)
                ));
            }
        }
    }
    Ok(Some(fog))
}

/// A scene's `:probes {:origin [x y z] :spacing [sx sy sz] :counts [nx ny nz] :sh numbers :bias m
/// :reach [x0 y0 z0 x1 y1 z1]}` read (ADR-861): `:sh` is nx·ny·nz × 27 numbers (each probe's
/// nine coefficients in `:ambient-sh`'s order, `r g b` each), a vector or little-endian f32
/// bytes; `:bias` 0.1 m and `:reach` the nodes' box grown by half a spacing by default. Absent
/// or nil: none. Anything malformed is refused (`Err` naming the key and what it takes), never
/// dropped: a grid read wrongly would light a room wrongly without a word.
fn probes_spec(
    heap: &Heap,
    given: Option<Value>,
    num: &dyn Fn(Value) -> f32,
) -> Result<Option<crate::host::gui::mesh::Probes>, String> {
    use crate::host::gui::mesh::{MAX_PROBES, Probes};
    const SHAPE: &str = "{:origin [x y z] :spacing [sx sy sz] :counts [nx ny nz] :sh numbers \
                         :bias metres :reach [x0 y0 z0 x1 y1 z1]}";
    let settings = match given {
        None | Some(Value::Nil) => return Ok(None),
        Some(Value::Map(settings)) => settings,
        Some(other) => {
            return Err(format!(
                ":probes is {SHAPE}, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    const KEYS: [&str; 10] = [
        "origin", "spacing", "counts", "sh", "bias", "reach", "next", "mix", "relight", "moments",
    ];
    for (item_key, _) in heap.map_entries(settings) {
        let name = match item_key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        if !KEYS.contains(&name) {
            return Err(format!(
                ":probes has no {}; it takes :origin :spacing :counts :sh :bias :reach :next :mix :relight :moments",
                crate::syntax::printer::print(heap, item_key)
            ));
        }
    }
    let get = |key: &str| heap.map_get(settings, value::kw(key));
    let is_number = |candidate: &Value| {
        matches!(
            candidate,
            Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
        )
    };
    // `count` finite numbers under `key`, or why not
    let numbers = |key: &str, count: usize, what: &str| -> Result<Vec<f32>, String> {
        let wrong = |given: &str| format!(":probes :{key} is {what}, not {given}");
        let Some(given) = get(key) else {
            return Err(wrong("absent"));
        };
        let Value::Vector(id) = given else {
            return Err(wrong(&crate::syntax::printer::print(heap, given)));
        };
        let items = heap.vector(id);
        if items.len() != count || !items.iter().all(is_number) {
            return Err(wrong(&crate::syntax::printer::print(heap, given)));
        }
        let values: Vec<f32> = items.iter().map(|item| num(*item)).collect();
        if !values.iter().all(|number| number.is_finite()) {
            return Err(wrong(&crate::syntax::printer::print(heap, given)));
        }
        Ok(values)
    };
    let origin = numbers("origin", 3, "[x y z], metres")?;
    let spacing = numbers(
        "spacing",
        3,
        "[sx sy sz], metres between probes, each above 0",
    )?;
    if spacing.iter().any(|metres| *metres <= 0.0) {
        return Err(format!(
            ":probes :spacing is [sx sy sz], metres between probes, each above 0, not {spacing:?}"
        ));
    }
    let counts_what =
        format!("[nx ny nz], whole numbers of probes, each 1 or more, at most {MAX_PROBES} in all");
    let counts: Vec<u32> = match get("counts") {
        Some(Value::Vector(id))
            if heap.vector(id).len() == 3
                && heap
                    .vector(id)
                    .iter()
                    .all(|item| matches!(item, Value::Int(count) if *count >= 1 && *count <= MAX_PROBES as i64)) =>
        {
            heap.vector(id)
                .iter()
                .map(|item| match item {
                    Value::Int(count) => *count as u32,
                    _ => 0,
                })
                .collect()
        }
        Some(other) => {
            return Err(format!(
                ":probes :counts is {counts_what}, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
        None => return Err(format!(":probes :counts is {counts_what}, not absent")),
    };
    let total: usize = counts.iter().map(|count| *count as usize).product();
    if total > MAX_PROBES {
        return Err(format!(
            ":probes :counts is {counts_what}, not {counts:?} ({total} probes)"
        ));
    }
    let wanted = total * 27;
    // `:sh`'s numbers, or `:next`'s (ADR-862): `total` probes × 27, a vector or f32 bytes, finite
    let read_coefficients = |given: Option<Value>, label: &str| -> Result<Vec<f32>, String> {
        let sh: Vec<f32> = match given {
            Some(Value::Bytes(id)) => {
                let bytes = heap.bytes(id).as_bytes();
                if bytes.len() != wanted * 4 {
                    return Err(format!(
                        "{label} is {total} probes × 27 = {wanted} numbers ({} f32 bytes), not {} bytes",
                        wanted * 4,
                        bytes.len()
                    ));
                }
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|word| f32::from_le_bytes(*word))
                    .collect()
            }
            Some(Value::Vector(id)) => {
                let items = heap.vector(id);
                if items.len() != wanted || !items.iter().all(is_number) {
                    return Err(format!(
                        "{label} is {total} probes × 27 = {wanted} numbers, not a vector of {} items{}",
                        items.len(),
                        if items.iter().all(is_number) {
                            ""
                        } else {
                            " not all numbers"
                        }
                    ));
                }
                items.iter().map(|item| num(*item)).collect()
            }
            Some(other) => {
                return Err(format!(
                    "{label} is {total} probes × 27 = {wanted} numbers (a vector or f32 bytes), not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
            None => {
                return Err(format!(
                    "{label} is {total} probes × 27 = {wanted} numbers (a vector or f32 bytes), not absent"
                ));
            }
        };
        if let Some(at) = sh.iter().position(|number| !number.is_finite()) {
            return Err(format!("{label}'s number {at} is not finite ({})", sh[at]));
        }
        Ok(sh)
    };
    let sh = read_coefficients(get("sh"), ":probes :sh")?;
    // `:next {:sh numbers}` and `:mix` 0 … 1 (ADR-862): a second grid of the same counts, each
    // coefficient drawn `mix` of the way from `:sh`'s to it, so a game blends between two bakes
    // every frame by a uniform alone
    let next = match get("next") {
        None | Some(Value::Nil) => None,
        Some(Value::Map(next_map)) => {
            for (item_key, _) in heap.map_entries(next_map) {
                if !matches!(item_key, Value::Keyword(symbol) if value::symbol_name_ref(symbol) == "sh")
                {
                    return Err(format!(
                        ":probes :next has no {}; it takes :sh",
                        crate::syntax::printer::print(heap, item_key)
                    ));
                }
            }
            Some(read_coefficients(
                heap.map_get(next_map, value::kw("sh")),
                ":probes :next :sh",
            )?)
        }
        Some(other) => {
            return Err(format!(
                ":probes :next is {{:sh numbers}}, the next grid of the same counts, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    let mix = match get("mix") {
        None => 0.0,
        Some(item) if next.is_none() => {
            return Err(format!(
                ":probes :mix draws toward :next, which it has not (:mix {})",
                crate::syntax::printer::print(heap, item)
            ));
        }
        Some(item) if is_number(&item) && (0.0..=1.0).contains(&num(item)) => num(item),
        Some(other) => {
            return Err(format!(
                ":probes :mix is a number 0 … 1, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    let bias = match get("bias") {
        None => 0.1,
        Some(item) if is_number(&item) && num(item).is_finite() && num(item) >= 0.0 => num(item),
        Some(other) => {
            return Err(format!(
                ":probes :bias is 0 or more metres, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    let origin = [origin[0], origin[1], origin[2]];
    let spacing = [spacing[0], spacing[1], spacing[2]];
    let counts = [counts[0], counts[1], counts[2]];
    let reach = match get("reach") {
        None => Probes::default_reach(origin, spacing, counts),
        Some(_) => {
            let what = "[x0 y0 z0 x1 y1 z1], its low corner then its high one";
            let box_numbers = numbers("reach", 6, what)?;
            if (0..3).any(|axis| box_numbers[axis] > box_numbers[axis + 3]) {
                return Err(format!(":probes :reach is {what}, not {box_numbers:?}"));
            }
            std::array::from_fn(|index| box_numbers[index])
        }
    };
    let relight = relight_spec(heap, get("relight"), total, num)?;
    // `:moments` (ADR-950): what each probe sees round it, `PROBE_MOMENT_FLOATS` numbers a
    // probe (`gui/probe-moments` makes them from a bake's rays), a vector or f32 bytes, finite
    let moments = match get("moments") {
        None | Some(Value::Nil) => None,
        Some(given) => {
            let wanted = total * crate::host::gui::mesh::PROBE_MOMENT_FLOATS;
            let what = format!(
                ":probes :moments is {total} probes × {} = {wanted} numbers (a vector or f32 bytes, gui/probe-moments')",
                crate::host::gui::mesh::PROBE_MOMENT_FLOATS
            );
            let values: Vec<f32> = match given {
                Value::Bytes(id) if heap.bytes(id).as_bytes().len() == wanted * 4 => heap
                    .bytes(id)
                    .as_bytes()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|word| f32::from_le_bytes(*word))
                    .collect(),
                Value::Vector(id)
                    if heap.vector(id).len() == wanted && heap.vector(id).iter().all(is_number) =>
                {
                    heap.vector(id).iter().map(|item| num(*item)).collect()
                }
                Value::Bytes(id) => {
                    return Err(format!(
                        "{what}, not {} bytes",
                        heap.bytes(id).as_bytes().len()
                    ));
                }
                other => {
                    return Err(format!(
                        "{what}, not {}",
                        crate::syntax::printer::print(heap, other)
                    ));
                }
            };
            if let Some(at) = values.iter().position(|number| !number.is_finite()) {
                return Err(format!(
                    ":probes :moments' number {at} is not finite ({})",
                    values[at]
                ));
            }
            Some(std::sync::Arc::from(values))
        }
    };
    Ok(Some(Probes {
        origin,
        spacing,
        counts,
        sh: std::sync::Arc::from(sh),
        next: next.map(std::sync::Arc::from),
        mix,
        bias,
        reach,
        relight,
        moments,
    }))
}

/// `:probes :relight {:patches numbers :transfer numbers}` (ADR-948), for a grid of `probes`:
/// `:patches` nine numbers a patch (its centre, unit normal and linear albedo), at most
/// `MAX_RELIGHT_PATCHES`; `:transfer` eleven a record (a probe, a patch, the nine weights its rays
/// gave that patch), any order. Each a vector or little-endian f32 bytes. Absent or nil: none.
/// Malformed, refused naming what it takes.
fn relight_spec(
    heap: &Heap,
    given: Option<Value>,
    probes: usize,
    num: &dyn Fn(Value) -> f32,
) -> Result<Option<std::sync::Arc<crate::host::gui::mesh::Relight>>, String> {
    use crate::host::gui::mesh::{MAX_RELIGHT_PATCHES, Relight};
    const SHAPE: &str = "{:patches numbers :transfer numbers}";
    let settings = match given {
        None | Some(Value::Nil) => return Ok(None),
        Some(Value::Map(settings)) => settings,
        Some(other) => {
            return Err(format!(
                ":probes :relight is {SHAPE}, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    for (item_key, _) in heap.map_entries(settings) {
        let name = match item_key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        if name != "patches" && name != "transfer" {
            return Err(format!(
                ":probes :relight has no {}; it takes :patches :transfer",
                crate::syntax::printer::print(heap, item_key)
            ));
        }
    }
    // a key's numbers, a whole number of `width`-number records, finite
    let records = |key: &str, width: usize, what: &str| -> Result<Vec<f32>, String> {
        let wrong = |given: String| format!(":probes :relight :{key} is {what}, not {given}");
        let numbers: Vec<f32> = match heap.map_get(settings, value::kw(key)) {
            Some(Value::Bytes(id)) => {
                let bytes = heap.bytes(id).as_bytes();
                if !bytes.len().is_multiple_of(width * 4) {
                    return Err(wrong(format!("{} bytes", bytes.len())));
                }
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|word| f32::from_le_bytes(*word))
                    .collect()
            }
            Some(Value::Vector(id)) => {
                let items = heap.vector(id);
                let numeric = items.iter().all(|item| {
                    matches!(
                        item,
                        Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
                    )
                });
                if !numeric || !items.len().is_multiple_of(width) {
                    return Err(wrong(format!("a vector of {} items", items.len())));
                }
                items.iter().map(|item| num(*item)).collect()
            }
            Some(other) => return Err(wrong(crate::syntax::printer::print(heap, other))),
            None => return Err(wrong("absent".to_string())),
        };
        if let Some(at) = numbers.iter().position(|number| !number.is_finite()) {
            return Err(wrong(format!("number {at} {}", numbers[at])));
        }
        Ok(numbers)
    };
    let patch_numbers = records(
        "patches",
        12,
        &format!(
            "twelve numbers a patch (centre, normal, albedo, its own light), at most \
             {MAX_RELIGHT_PATCHES} patches"
        ),
    )?;
    let patch_count = patch_numbers.len() / 12;
    if patch_count > MAX_RELIGHT_PATCHES {
        return Err(format!(
            ":probes :relight :patches is at most {MAX_RELIGHT_PATCHES} patches, not {patch_count}"
        ));
    }
    let patches: Vec<[f32; 12]> = patch_numbers.as_chunks::<12>().0.to_vec();
    let transfer = records(
        "transfer",
        11,
        "eleven numbers a record (a probe, a patch, nine weights)",
    )?;
    let mut entries: Vec<(u32, u32, [f32; 9])> = Vec::with_capacity(transfer.len() / 11);
    for (index, record) in transfer.as_chunks::<11>().0.iter().enumerate() {
        let (probe, patch) = (record[0], record[1]);
        let whole = |number: f32, below: usize| {
            number >= 0.0 && number.fract() == 0.0 && (number as usize) < below
        };
        if !whole(probe, probes) || !whole(patch, patch_count) {
            return Err(format!(
                ":probes :relight :transfer's record {index} names probe {probe} and patch {patch}: \
                 a probe is a whole number below {probes}, a patch below {patch_count}"
            ));
        }
        entries.push((
            probe as u32,
            patch as u32,
            std::array::from_fn(|weight| record[2 + weight]),
        ));
    }
    entries.sort_by_key(|(probe, _, _)| *probe);
    let mut offsets = vec![0u32; probes + 1];
    for (probe, _, _) in &entries {
        offsets[*probe as usize + 1] += 1;
    }
    for index in 0..probes {
        offsets[index + 1] += offsets[index];
    }
    Ok(Some(std::sync::Arc::new(Relight {
        patches: patches.into(),
        offsets: offsets.into(),
        entries: entries
            .into_iter()
            .map(|(_, patch, weights)| (patch, weights))
            .collect(),
    })))
}

/// The last `:environment`'s texels read from its bytes (ADR-892), by their digest and size: a
/// game hands the same bytes frame after frame, and 24 MB read and checked each frame would cost
/// more than the frame.
type EnvironmentTexels = ([u8; 32], u32, u32, std::sync::Arc<[f32]>);
static LAST_ENVIRONMENT: std::sync::Mutex<Option<EnvironmentTexels>> = std::sync::Mutex::new(None);

/// A scene's `:environment {:width w :height h :rgb bytes :intensity i :rotation radians
/// :background roughness}` read (ADR-892): an equirectangular map `width` a power of two 16 …
/// 2048 wide and half as high, `:rgb` its texels as little-endian f32 bytes, three a texel, row
/// by row from straight up, each finite and 0 or more; `:intensity` (1) scales it and `:rotation`
/// (0) turns it about the vertical; `:background` (ADR-893; absent or nil: not drawn) draws it
/// where nothing is, prefiltered to that roughness 0 … 1. Absent or nil: none. Anything malformed is refused, naming the key and what it
/// takes: a map read wrongly would light the whole scene wrongly without a word.
fn environment_spec(
    heap: &Heap,
    given: Option<Value>,
    num: &dyn Fn(Value) -> f32,
) -> Result<Option<crate::host::gui::mesh::Environment>, String> {
    use crate::host::gui::mesh::{Environment, MAX_ENVIRONMENT_WIDTH, MIN_ENVIRONMENT_WIDTH};
    const SHAPE: &str =
        "{:width w :height h :rgb f32-bytes :intensity i :rotation radians :background roughness}";
    let settings = match given {
        None | Some(Value::Nil) => return Ok(None),
        Some(Value::Map(settings)) => settings,
        Some(other) => {
            return Err(format!(
                ":environment is {SHAPE}, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    for (item_key, _) in heap.map_entries(settings) {
        let name = match item_key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        if ![
            "width",
            "height",
            "rgb",
            "intensity",
            "rotation",
            "background",
        ]
        .contains(&name)
        {
            return Err(format!(
                ":environment has no {}; it takes :width :height :rgb :intensity :rotation \
                 :background",
                crate::syntax::printer::print(heap, item_key)
            ));
        }
    }
    let get = |key: &str| heap.map_get(settings, value::kw(key));
    let shown = |item: Option<Value>| {
        item.map_or("absent".to_string(), |item| {
            crate::syntax::printer::print(heap, item)
        })
    };
    let width = match get("width") {
        Some(Value::Int(width))
            if (i64::from(MIN_ENVIRONMENT_WIDTH)..=i64::from(MAX_ENVIRONMENT_WIDTH))
                .contains(&width)
                && (width as u64).is_power_of_two() =>
        {
            width as u32
        }
        other => {
            return Err(format!(
                ":environment :width is a power of two {MIN_ENVIRONMENT_WIDTH} … \
                 {MAX_ENVIRONMENT_WIDTH}, not {}",
                shown(other)
            ));
        }
    };
    let height = match get("height") {
        Some(Value::Int(height)) if height == i64::from(width / 2) => width / 2,
        other => {
            return Err(format!(
                ":environment :height is half its :width ({}), not {}",
                width / 2,
                shown(other)
            ));
        }
    };
    let wanted = width as usize * height as usize * 3;
    let blob = match get("rgb") {
        Some(Value::Bytes(id)) if heap.bytes(id).len() == wanted * 4 => heap.bytes(id),
        Some(Value::Bytes(id)) => {
            return Err(format!(
                ":environment :rgb is {width} × {height} × 3 = {wanted} f32 numbers ({} bytes), \
                 not {} bytes",
                wanted * 4,
                heap.bytes(id).len()
            ));
        }
        other => {
            return Err(format!(
                ":environment :rgb is {width} × {height} × 3 = {wanted} numbers as little-endian \
                 f32 bytes, not {}",
                shown(other)
            ));
        }
    };
    let number = |key: &str, default: f32, low: f32, top: f32, what: &str| match get(key) {
        None => Ok(default),
        Some(item)
            if matches!(
                item,
                Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
            ) && num(item).is_finite()
                && (low..=top).contains(&num(item)) =>
        {
            Ok(num(item))
        }
        Some(item) => Err(format!(
            ":environment :{key} is {what}, not {}",
            crate::syntax::printer::print(heap, item)
        )),
    };
    let intensity = number("intensity", 1.0, 0.0, 1.0e6, "a number 0 … 1000000")?;
    let rotation = number("rotation", 0.0, -1.0e3, 1.0e3, "an angle in radians")?;
    // (drawn where nothing is, ADR-893: the roughness it is prefiltered to; nil as absent)
    let background = match get("background") {
        None | Some(Value::Nil) => None,
        Some(_) => Some(number(
            "background",
            0.0,
            0.0,
            1.0,
            "a roughness 0 … 1 it is drawn at where nothing is (0 the map itself)",
        )?),
    };
    let digest = blob.digest();
    let mut last = LAST_ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let radiance = match last.as_ref() {
        Some((kept, kept_width, kept_height, texels))
            if *kept == digest && (*kept_width, *kept_height) == (width, height) =>
        {
            texels.clone()
        }
        _ => {
            let texels: Vec<f32> = blob
                .as_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| f32::from_le_bytes(*word))
                .collect();
            if let Some(at) = texels
                .iter()
                .position(|number| !number.is_finite() || *number < 0.0)
            {
                return Err(format!(
                    ":environment :rgb's number {at} is not a finite number 0 or more ({})",
                    texels[at]
                ));
            }
            let texels: std::sync::Arc<[f32]> = std::sync::Arc::from(texels);
            *last = Some((digest, width, height, texels.clone()));
            texels
        }
    };
    Ok(Some(Environment {
        width,
        height,
        radiance,
        digest,
        intensity,
        rotation,
        background,
    }))
}

/// The most times `:accumulate` draws a still (ADR-869).
const MAX_ACCUMULATE: i64 = 256;

/// A `[:scene x y w h spec]` op's spec read into a `mesh::Scene` (ADR-786): `:camera` (16
/// numbers, a column-major view-projection with clip depth 0 … 1 — required), `:eye [x y z]`,
/// `:lights` (up to `MAX_LIGHTS`, each directional, point or spot — [`light_spec`], ADR-788),
/// `:ambient-sh` (nine `[r g b]` spherical-harmonic coefficients, ADR-793), `:probes` (a grid of
/// such coefficients that lights a room by where a surface stands, ADR-861 — [`probes_spec`]),
/// `:environment` (an equirectangular HDR map, the scene's whole ambient, ADR-892 —
/// [`environment_spec`]; with none of the three the scene has no ambient light, and `:sky` /
/// `:ground` are refused, ADR-909), `:exposure` (compensation: a multiplier on the
/// `:physical-camera`'s exposure, or on 1 with none, ADR-909), `:tone` (the curve it is shown
/// by: `:aces-luminance`, the default, `:agx` or `:pbr-neutral`, ADR-917), `:background
/// [r g b a]` (0 … 1, transparent by default), `:ambient-occlusion {:radius m :strength s}`
/// (or `true`: folds and corners darken the ambient light — off by default), `:local-exposure
/// {:highlights c :shadows c :detail d :blur b}` (or `true`: each pixel's exposure moved by the
/// light round it, ADR-857 — off by default; refused when malformed), `:bloom {:threshold stops
/// :knee k :intensity i :radius r}` (or `true`: the light above the threshold scattered round it
/// before it is toned, ADR-860 — off by default; refused when malformed), `:accumulate n` (a
/// still drawn n times, its shadows' taps turned and the picture moved by part of a pixel each time,
/// and averaged, ADR-869 — 1 by default; refused unless 1 … 256), `:cut true` (the picture's first
/// after a cut: its temporal history, kept light and adapted exposure from the frames before are not
/// used, ADR-907 — off by default; refused unless true or false), `:subsurface true` (a skin's
/// diffuse light scattered across the screen by the skin profile, ADR-870 — off by default;
/// refused unless true or false), `:temporal true` (the picture resolved over time by each
/// surface's motion, ADR-884 — off by default) or `:temporal {:scale s}` (drawn at s of its size,
/// 0.5 … 1, and rebuilt whole over time, ADR-901; refused when malformed), `:palettes`
/// (joint matrices, 16 numbers each: a vector of numbers or f32 bytes per skeleton) and `:draws [{:mesh h :model [16] :palette i
/// :morphs [[target weight] …] :material {…} :loose {:palette j :amount a}} …]` (`:loose`: a `:deform`
/// draw's soft skin drawn toward palette j by its softness × a, ADR-812). Colours and light are linear. A key of the
/// wrong shape keeps its default and a draw without a mesh handle is dropped — except the
/// lights, `:ambient-sh`, `:probes`, `:environment`, and a material's `:cast-shadow`, `:lobes`, `:scatter` and `:detail`
/// keys (ADR-797) and its `:eye` (ADR-796), where a mistake would light the scene wrongly
/// without a word: those are
/// refused (`Err`, which `%gui-draw` raises).
/// No 16-number `:camera` is no scene (`Ok(None)`).
fn scene_spec(
    heap: &Heap,
    rect: [f32; 4],
    spec: Value,
    num: &dyn Fn(Value) -> f32,
) -> Result<Option<crate::host::gui::mesh::Scene>, String> {
    use crate::host::gui::mesh::{
        AmbientOcclusion, Bloom, ContactShadows, DEFAULT_OCCLUSION_RADIUS, Draw, Gtao,
        LocalExposure, Loose, MAX_DETAIL_SCALE, MAX_DETAIL_STRENGTH, MAX_EMITTERS, MAX_SCATTER,
        Material, SPECULAR_TO_F0, Scene, Ssgi, Ssr, Surface,
    };
    let Value::Map(map) = spec else {
        return Ok(None);
    };
    let is_number = |candidate: Value| {
        matches!(
            candidate,
            Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
        )
    };
    let finite = |number: f32| if number.is_finite() { number } else { 0.0 };
    let numbers = |given: Option<Value>, count: usize| -> Option<Vec<f32>> {
        match given {
            Some(Value::Vector(id))
                if heap.vector(id).len() == count
                    && heap.vector(id).iter().all(|item| is_number(*item)) =>
            {
                Some(
                    heap.vector(id)
                        .iter()
                        .map(|item| finite(num(*item)))
                        .collect(),
                )
            }
            _ => None,
        }
    };
    let three = |given: Option<Value>, default: [f32; 3]| {
        numbers(given, 3).map_or(default, |values| [values[0], values[1], values[2]])
    };
    let matrix = |given: Option<Value>| {
        numbers(given, 16).map(|values| {
            let mut out = [0.0f32; 16];
            out.copy_from_slice(&values);
            out
        })
    };
    let get = |within, key: &str| heap.map_get(within, value::kw(key));
    let Some(view_proj) = matrix(get(map, "camera")) else {
        return Ok(None);
    };
    let lights = lights_spec(heap, get(map, "lights"), num)?;
    let palettes = match get(map, "palettes") {
        Some(Value::Vector(id)) => heap
            .vector(id)
            .iter()
            .map(|palette| {
                let values: Vec<f32> = match palette {
                    Value::Vector(numbers_id) => heap
                        .vector(*numbers_id)
                        .iter()
                        .map(|item| num(*item))
                        .collect(),
                    Value::Bytes(bytes_id) => heap
                        .bytes(*bytes_id)
                        .as_bytes()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|word| f32::from_le_bytes(*word))
                        .collect(),
                    _ => Vec::new(),
                };
                // whole joints only, every number finite
                let whole = values.len() / 16 * 16;
                let values: Vec<f32> = values[..whole]
                    .iter()
                    .map(|number| finite(*number))
                    .collect();
                std::sync::Arc::from(values)
            })
            .collect(),
        _ => Vec::new(),
    };
    let material_of = |given: Option<Value>| -> Result<Material, String> {
        let mut material = Material::default();
        let Some(Value::Map(material_map)) = given else {
            return Ok(material);
        };
        let number = |key: &str| match get(material_map, key) {
            Some(item) if is_number(item) => Some(num(item)).filter(|value| value.is_finite()),
            _ => None,
        };
        let handle = |key: &str| match get(material_map, key) {
            Some(Value::Int(handle)) => u32::try_from(handle).ok(),
            _ => None,
        };
        if let Some(Value::Keyword(surface)) = get(material_map, "surface") {
            material.surface = match value::symbol_name_ref(surface) {
                "skin" => Surface::Skin,
                "cutout" => Surface::Cutout,
                "blend" => Surface::Blend,
                "hair" => Surface::Hair,
                "strands" | "fibres" => Surface::Strands,
                "eye" => Surface::Eye,
                _ => Surface::Standard,
            };
            material.fibres = value::symbol_name_ref(surface) == "fibres";
        }
        material.base = handle("base");
        material.normal = handle("normal");
        material.occlusion = handle("occlusion");
        // the detail tile and its settings (ADR-797), each refused when malformed: a tile
        // dropped or read at the wrong size is skin gone smooth again without a word
        material.detail = match get(material_map, "detail") {
            None | Some(Value::Nil) => None,
            Some(Value::Int(given)) if u32::try_from(given).is_ok() => u32::try_from(given).ok(),
            Some(given) => {
                return Err(format!(
                    "a material's :detail is a texture handle (a whole number, 0 or more), not {}",
                    crate::syntax::printer::print(heap, given)
                ));
            }
        };
        // a skin's regions map (ADR-826): a texture handle, refused when not one
        material.regions = match get(material_map, "regions") {
            None | Some(Value::Nil) => None,
            Some(Value::Int(given)) if u32::try_from(given).is_ok() => u32::try_from(given).ok(),
            Some(given) => {
                return Err(format!(
                    "a material's :regions is a texture handle (a whole number, 0 or more), not {}",
                    crate::syntax::printer::print(heap, given)
                ));
            }
        };
        // a `:fibres` surface's melanin map (ADR-880): a texture handle, refused when not one
        material.melanin_map = match get(material_map, "melanin-map") {
            None | Some(Value::Nil) => None,
            Some(Value::Int(given)) if u32::try_from(given).is_ok() => u32::try_from(given).ok(),
            Some(given) => {
                return Err(format!(
                    "a material's :melanin-map is a texture handle (a whole number, 0 or more), not {}",
                    crate::syntax::printer::print(heap, given)
                ));
            }
        };
        // and its dye (ADR-880): linear [r g b], each 0 … 1, refused when not
        material.dye_color = match get(material_map, "dye-color") {
            None | Some(Value::Nil) => None,
            Some(given) => match numbers(Some(given), 3) {
                Some(colour) if colour.iter().all(|channel| (0.0..=1.0).contains(channel)) => {
                    Some([colour[0], colour[1], colour[2]])
                }
                _ => {
                    return Err(format!(
                        "a material's :dye-color is three numbers from 0 to 1 (linear r g b), not {}",
                        crate::syntax::printer::print(heap, given)
                    ));
                }
            },
        };
        // a skin's expression wrinkles (ADR-817): `{:compress h :stretch h :masks [h h] :weights
        // [8 numbers from -1 to 1]}`, refused whole when any part is wrong
        material.wrinkles = match get(material_map, "wrinkles") {
            None | Some(Value::Nil) => None,
            Some(Value::Map(wrinkles)) => {
                let texture = |key: &str| match get(wrinkles, key) {
                    Some(Value::Int(given)) => u32::try_from(given).ok(),
                    _ => None,
                };
                let masks: Option<Vec<u32>> = match get(wrinkles, "masks") {
                    Some(Value::Vector(masks_id)) if heap.vector(masks_id).len() == 2 => heap
                        .vector(masks_id)
                        .iter()
                        .map(|item| match item {
                            Value::Int(given) => u32::try_from(*given).ok(),
                            _ => None,
                        })
                        .collect(),
                    _ => None,
                };
                let weights = numbers(get(wrinkles, "weights"), 8)
                    .filter(|weights| weights.iter().all(|weight| (-1.0..=1.0).contains(weight)));
                let uv = match get(wrinkles, "uv") {
                    None | Some(Value::Nil) => Some(0u32),
                    Some(Value::Int(set @ (0 | 1))) => Some(set as u32),
                    _ => None,
                };
                match (texture("compress"), texture("stretch"), masks, weights, uv) {
                    (Some(compress), Some(stretch), Some(masks), Some(weights), Some(uv)) => {
                        Some(crate::host::gui::mesh::Wrinkles {
                            compress,
                            stretch,
                            masks: [masks[0], masks[1]],
                            weights: std::array::from_fn(|zone| weights[zone]),
                            uv,
                        })
                    }
                    _ => {
                        return Err(format!(
                            "a material's :wrinkles is {{:compress h :stretch h :masks [h h] :weights [8 numbers from -1 to 1] :uv 0 or 1}} (texture handles; :uv the UV set, 0 by default), not {}",
                            crate::syntax::printer::print(heap, Value::Map(wrinkles))
                        ));
                    }
                }
            }
            Some(given) => {
                return Err(format!(
                    "a material's :wrinkles is a map {{:compress :stretch :masks :weights}}, not {}",
                    crate::syntax::printer::print(heap, given)
                ));
            }
        };
        // a skin's flush (ADR-876): `{:map h :weights [4 numbers from 0 to 1] :color [r g b]}`,
        // refused whole when any part is wrong
        material.flush = match get(material_map, "flush") {
            None | Some(Value::Nil) => None,
            Some(Value::Map(flush)) => {
                let map = match get(flush, "map") {
                    Some(Value::Int(given)) => u32::try_from(given).ok(),
                    _ => None,
                };
                let weights = numbers(get(flush, "weights"), 4)
                    .filter(|weights| weights.iter().all(|weight| (0.0..=1.0).contains(weight)));
                let color = numbers(get(flush, "color"), 3)
                    .filter(|color| color.iter().all(|part| (0.0..=1.0).contains(part)));
                let uv = match get(flush, "uv") {
                    None | Some(Value::Nil) => Some(0u32),
                    Some(Value::Int(set @ (0 | 1))) => Some(set as u32),
                    _ => None,
                };
                match (map, weights, color, uv) {
                    (Some(map), Some(weights), Some(color), Some(uv)) => {
                        Some(crate::host::gui::mesh::Flush {
                            map,
                            weights: std::array::from_fn(|zone| weights[zone]),
                            color: std::array::from_fn(|part| color[part]),
                            uv,
                        })
                    }
                    _ => {
                        return Err(format!(
                            "a material's :flush is {{:map h :weights [4 numbers from 0 to 1] :color [r g b, each 0 to 1] :uv 0 or 1}} (a texture handle; :uv the UV set, 0 by default), not {}",
                            crate::syntax::printer::print(heap, Value::Map(flush))
                        ));
                    }
                }
            }
            Some(given) => {
                return Err(format!(
                    "a material's :flush is a map {{:map :weights :color}}, not {}",
                    crate::syntax::printer::print(heap, given)
                ));
            }
        };
        let repeats = |given: f32| given > 0.0 && given <= MAX_DETAIL_SCALE;
        material.detail_scale = match get(material_map, "detail-scale") {
            None | Some(Value::Nil) => material.detail_scale,
            Some(given) if is_number(given) && repeats(num(given)) => [num(given); 2],
            Some(given) => match numbers(Some(given), 2) {
                Some(scale) if repeats(scale[0]) && repeats(scale[1]) => [scale[0], scale[1]],
                _ => {
                    return Err(format!(
                        "a material's :detail-scale is how many times its :detail tile repeats across the UV square, a number or [u v] above 0 and at most {MAX_DETAIL_SCALE}, not {}",
                        crate::syntax::printer::print(heap, given)
                    ));
                }
            },
        };
        material.detail_size = match get(material_map, "detail-size") {
            None | Some(Value::Nil) => None,
            Some(given) if is_number(given) && num(given) > 0.0 && num(given).is_finite() => {
                Some(num(given))
            }
            Some(given) => {
                return Err(format!(
                    "a material's :detail-size is how large its :detail tile is on the surface, in the mesh's units, a number above 0, not {}",
                    crate::syntax::printer::print(heap, given)
                ));
            }
        };
        let within = |key: &str, most: f32, what: &str| -> Result<Option<f32>, String> {
            match get(material_map, key) {
                None | Some(Value::Nil) => Ok(None),
                Some(given) if is_number(given) && (0.0..=most).contains(&num(given)) => {
                    Ok(Some(num(given)))
                }
                Some(given) => Err(format!(
                    "a material's :{key} is {what}, a number from 0 to {most}, not {}",
                    crate::syntax::printer::print(heap, given)
                )),
            }
        };
        if let Some(strength) = within(
            "detail-strength",
            MAX_DETAIL_STRENGTH,
            "what its :detail normal's slope is multiplied by (1: as baked)",
        )? {
            material.detail_strength = strength;
        }
        if let Some(cavity) = within(
            "detail-cavity",
            1.0,
            "how much its :detail tile's cavity damps the specular (1: all of it)",
        )? {
            material.detail_cavity = cavity;
        }
        if let Some(color) = numbers(get(material_map, "color"), 4) {
            material.color = [color[0], color[1], color[2], color[3]];
        } else if let Some(color) = numbers(get(material_map, "color"), 3) {
            material.color = [color[0], color[1], color[2], 1.0];
        }
        if let Some(roughness) = number("roughness") {
            material.roughness = roughness.clamp(0.0, 1.0);
        }
        if let Some(specular) = number("specular") {
            material.specular = specular.clamp(0.0, 1.0 / SPECULAR_TO_F0);
        }
        // how far light travels under a `:skin` surface (ADR-794): a multiple of human skin's
        // on a mesh in metres. Its old meaning, the wrapped light's colour, is refused by name,
        // so a material written for the wrapped diffuse says what to change instead of drawing
        // differently in silence.
        material.scatter = match get(material_map, "scatter") {
            None | Some(Value::Nil) => None,
            Some(given) if is_number(given) && (0.0..=MAX_SCATTER).contains(&num(given)) => {
                Some(num(given))
            }
            Some(given) => {
                return Err(format!(
                    "a material's :scatter is how far light travels under a :skin surface, a number from 0 (none) to {MAX_SCATTER} (1: human skin on a mesh in metres), not {}; the scattered light's colour is skin's own now, not a colour to give",
                    crate::syntax::printer::print(heap, given)
                ));
            }
        };
        // a clear layer over the surface (ADR-795), refused when malformed: a wet lip drawn dry
        // says nothing. (`:rim` is gone with the same decision — the surroundings reflected at
        // a grazing angle are the rim — and is now a key a material does not have: ignored.)
        material.coat = match get(material_map, "coat") {
            None | Some(Value::Nil) => None,
            Some(given) => match numbers(Some(given), 2) {
                Some(coat) if (0.0..=1.0).contains(&coat[0]) && (0.0..=1.0).contains(&coat[1]) => {
                    Some([coat[0], coat[1]])
                }
                _ => {
                    return Err(format!(
                        "a material's :coat is [strength roughness], a clear layer over the surface, each 0 … 1, not {}",
                        crate::syntax::printer::print(heap, given)
                    ));
                }
            },
        };
        if let Some(cutoff) = number("cutoff") {
            material.cutoff = cutoff.clamp(0.0, 1.0);
        }
        // a `:strands` surface's width, metres: one number, or [root tip]
        if let Some(width) = number("width") {
            material.strand_width = [width.max(0.0); 2];
        } else if let Some(widths) = numbers(get(material_map, "width"), 2) {
            material.strand_width = [widths[0].max(0.0), widths[1].max(0.0)];
        }
        // a hair surface's two highlights' shifts along its normal, [first second], and its
        // second highlight's colour, linear [r g b] (ADR-799; as before when not given)
        if let Some(shift) = numbers(get(material_map, "shift"), 2) {
            material.hair_shift = [shift[0].clamp(-1.0, 1.0), shift[1].clamp(-1.0, 1.0)];
        }
        if let Some(sheen) = numbers(get(material_map, "sheen"), 3) {
            material.sheen = Some([sheen[0].max(0.0), sheen[1].max(0.0), sheen[2].max(0.0)]);
        }
        // the albedo of what surrounds the surface, linear [r g b] (ADR-831): the ambient its
        // occlusion takes away comes back in part, bounced off that colour (GTAO's multi-bounce);
        // as before when not given
        // a cloth's sheen, [r g b roughness] (ADR-836; glTF's KHR_materials_sheen colour and
        // roughness): the colour kept to 0 … 1, the roughness to 0.07 … 1
        // what shades skin under it at millimetres (ADR-837): `:contact-caster true`
        if let Some(Value::Bool(caster)) = get(material_map, "contact-caster") {
            material.contact_caster = caster;
        }
        if let Some(sheen) = numbers(get(material_map, "sheen-cloth"), 4) {
            material.sheen_cloth = Some([
                sheen[0].clamp(0.0, 1.0),
                sheen[1].clamp(0.0, 1.0),
                sheen[2].clamp(0.0, 1.0),
                sheen[3].clamp(0.07, 1.0),
            ]);
        }
        if let Some(surroundings) = numbers(get(material_map, "surroundings"), 3) {
            material.surroundings = Some([
                surroundings[0].clamp(0.0, 1.0),
                surroundings[1].clamp(0.0, 1.0),
                surroundings[2].clamp(0.0, 1.0),
            ]);
        }
        if let Some(cavity) = number("cavity") {
            material.cavity = cavity.clamp(0.0, 1.0);
        }
        material.lobes = match get(material_map, "lobes") {
            None | Some(Value::Nil) => None,
            Some(given) => match numbers(Some(given), 3) {
                Some(lobes)
                    if lobes[0] > 0.0 && lobes[1] > 0.0 && (0.0..=1.0).contains(&lobes[2]) =>
                {
                    Some([lobes[0], lobes[1], lobes[2]])
                }
                _ => {
                    return Err(format!(
                        "a material's :lobes is [rough-a rough-b mix], the roughness multipliers above 0 and the mix 0 … 1, not {}",
                        crate::syntax::printer::print(heap, given)
                    ));
                }
            },
        };
        material.double_sided =
            matches!(get(material_map, "double-sided"), Some(Value::Bool(true)));
        // its skin pressed by the scene's `:contacts` (ADR-805)
        material.deform = matches!(get(material_map, "deform"), Some(Value::Bool(true)));
        // and its skinned surface smoothed by Delta Mush over its mesh's cage, `:mush` passes (ADR-951)
        material.mush = match get(material_map, "mush") {
            Some(Value::Int(steps)) if material.deform => {
                u32::try_from(steps.clamp(0, i64::from(MUSH_STEPS_MOST))).unwrap_or(0)
            }
            _ => 0,
        };
        // a garment (ADR-839): with `:deform`, pushed out of the scene's garment contacts
        material.garment = matches!(get(material_map, "garment"), Some(Value::Bool(true)));
        // and the mesh's garment cover in force over her skin (ADR-839)
        material.covered = matches!(get(material_map, "covered"), Some(Value::Bool(true)));
        // and the draw whose skin carries it, by its index in the scene's `:draws` (ADR-846)
        material.carried_by = match get(material_map, "carried-by") {
            Some(Value::Int(index)) if index >= 0 => Some(index as usize),
            _ => None,
        };
        // and a garment's stretch read from its second UV set (ADR-840)
        material.stretch_from_uv2 = matches!(
            get(material_map, "stretch-from-uv2"),
            Some(Value::Bool(true))
        );
        // and its knit's cover and layers (ADR-840)
        if let Some(cover) = number("knit-cover") {
            material.knit_cover = cover.clamp(0.0, 1.0);
        }
        if let Some(layers) = number("knit-layers") {
            material.knit_layers = layers.clamp(1.0, 8.0);
        }
        // how far off her a knit may stand and still let her skin through (ADR-842)
        if let Some(reach) = number("knit-contact") {
            material.knit_contact = reach.clamp(0.0005, 0.05);
        }
        // what shows through it, drawn opaque and mixed toward what is behind (ADR-842)
        if let Some(share) = number("see-through") {
            material.see_through = share.clamp(0.0, 1.0);
        }
        // and its stretch shown as a diagnostic (ADR-842)
        material.show_stretch =
            matches!(get(material_map, "show-stretch"), Some(Value::Bool(true)));
        // a `:fibres` surface's `:density`: how much of its baked hair count dims its light (a
        // number from 0; 0.4 without it); refused when not, as a wrong one would light hair
        // wrongly without a word
        material.fibre_density = match get(material_map, "density") {
            None => 0.4,
            Some(item) if is_number(item) && num(item).is_finite() && num(item) >= 0.0 => num(item),
            Some(other) => {
                return Err(format!(
                    "a material's :density is a number from 0, not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        // a `:fibres` surface's `:shadow-keep`: the share of the light a strand blocks in its shadow, 0 … 1
        // (ADR-813 d); the default without one, refused when not a share
        // a `:fibres` surface's look (ADR-825): each key a number in its range, its default without
        for (slot, key, low, high) in [
            (0usize, "scatter-strength", 0.0, 4.0),
            (1, "scatter-depth", 0.0, 4.0),
            (2, "colour-spread", 0.0, 0.5),
            (3, "tip-lighten", 0.0, 1.0),
        ] {
            if let Some(item) = get(material_map, key) {
                if !is_number(item) || !(low..=high).contains(&num(item)) {
                    return Err(format!(
                        "a material's :{key} is a number from {low} to {high}, not {}",
                        crate::syntax::printer::print(heap, item)
                    ));
                }
                material.fibre_look[slot] = num(item);
            }
        }
        for (slot, key, low, high) in [
            (0usize, "cuticle-tilt", 0.0, 0.2),
            (1, "roughness-spread", 0.0, 1.0),
            (2, "absorption", 0.0, 400.0),
            (3, "scatter-through", 0.0, 1.0),
        ] {
            if let Some(item) = get(material_map, key) {
                if !is_number(item) || !(low..=high).contains(&num(item)) {
                    return Err(format!(
                        "a material's :{key} is a number from {low} to {high}, not {}",
                        crate::syntax::printer::print(heap, item)
                    ));
                }
                material.fibre_cut[slot] = num(item);
            }
        }
        // a `:fibres` surface's `:back-scatter` (ADR-882)
        if let Some(item) = get(material_map, "back-scatter") {
            if !is_number(item) || !(0.0..=2.0).contains(&num(item)) {
                return Err(format!(
                    "a material's :back-scatter is a number from 0 to 2, not {}",
                    crate::syntax::printer::print(heap, item)
                ));
            }
            material.back_scatter = num(item);
        }
        // a `:fibres` surface's `:strand-lod`: fewer, wider strands where they are thin on screen
        // (ADR-881)
        // (`true` thins below a pixel; a number, below that many pixels)
        material.strand_lod = match get(material_map, "strand-lod") {
            None | Some(Value::Nil) | Some(Value::Bool(false)) => 0.0,
            Some(Value::Bool(true)) => crate::host::gui::mesh::STRAND_LOD_PIXELS,
            Some(Value::Int(pixels)) if pixels >= 0 => pixels as f32,
            Some(Value::Float(pixels)) if pixels >= 0.0 && pixels.is_finite() => pixels as f32,
            Some(other) => {
                return Err(format!(
                    "a material's :strand-lod is true, false or the pixels below which strands thin, not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        // how far it is seen from, which says how much of its maps the device holds (ADR-969)
        material.map_level = match get(material_map, "map-level") {
            None | Some(Value::Nil) => 0,
            Some(Value::Int(level)) if (0..=3).contains(&level) => level as u8,
            Some(other) => {
                return Err(format!(
                    "a material's :map-level is 0, 1, 2 or 3, not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        // whether its strands are kept out of the scene's `:keep-off` capsules (ADR-890 as
        // amended): only a draw that says so, so a head's hair is and her lashes are not
        material.keep_off = match get(material_map, "keep-off") {
            None | Some(Value::Nil) | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) => true,
            Some(other) => {
                return Err(format!(
                    "a material's :keep-off is true or false, not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        material.fibre_shadow_keep = match get(material_map, "shadow-keep") {
            None => crate::host::gui::mesh::DEFAULT_FIBRE_SHADOW_KEEP,
            Some(item) if is_number(item) && (0.0..=1.0).contains(&num(item)) => num(item),
            Some(other) => {
                return Err(format!(
                    "a material's :shadow-keep is a share from 0 to 1, not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        // planes its strands never pass (ADR-813): `[[px py pz nx ny nz] …]`, a point on
        // each and its normal toward the side the strands keep to; refused when malformed, so
        // hair is never left passing glass without a word
        material.clamp_planes = match get(material_map, "clamp-planes") {
            None => Vec::new(),
            Some(Value::Vector(planes_id)) => {
                let planes = heap.vector(planes_id).to_vec();
                if planes.len() > crate::host::gui::mesh::MAX_CLAMP_PLANES {
                    return Err(format!(
                        "a material's :clamp-planes holds at most {} planes",
                        crate::host::gui::mesh::MAX_CLAMP_PLANES
                    ));
                }
                let mut read = Vec::with_capacity(planes.len());
                for plane in planes {
                    let numbers: Vec<f32> = match plane {
                        Value::Vector(plane_id) => heap
                            .vector(plane_id)
                            .iter()
                            .filter(|item| is_number(**item))
                            .map(|item| num(*item))
                            .collect(),
                        _ => Vec::new(),
                    };
                    let length = numbers.get(3..6).map_or(0.0, |normal| {
                        (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2])
                            .sqrt()
                    });
                    if numbers.len() != 6
                        || numbers.iter().any(|number| !number.is_finite())
                        || length < 1e-6
                    {
                        return Err(format!(
                            "a material's :clamp-planes are each [px py pz nx ny nz], a point and a normal, not {}",
                            crate::syntax::printer::print(heap, plane)
                        ));
                    }
                    let normal = [
                        numbers[3] / length,
                        numbers[4] / length,
                        numbers[5] / length,
                    ];
                    read.push([
                        normal[0],
                        normal[1],
                        normal[2],
                        normal[0] * numbers[0] + normal[1] * numbers[1] + normal[2] * numbers[2],
                    ]);
                }
                read
            }
            Some(other) => {
                return Err(format!(
                    "a material's :clamp-planes is a vector of [px py pz nx ny nz], not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        // lit by nothing, and drawn round the eye at the far plane (ADR-856): each true or false
        let flag = |key: &str| match get(material_map, key) {
            None | Some(Value::Nil) | Some(Value::Bool(false)) => Ok(false),
            Some(Value::Bool(true)) => Ok(true),
            Some(other) => Err(format!(
                "a material's :{key} is true or false, not {}",
                crate::syntax::printer::print(heap, other)
            )),
        };
        material.unlit = flag("unlit")?;
        material.occlusion_shadows = flag("occlusion-shadows")?;
        // (true unless it says false, ADR-878)
        material.contact_shadows = match get(material_map, "contact-shadows") {
            None | Some(Value::Nil) | Some(Value::Bool(true)) => true,
            Some(Value::Bool(false)) => false,
            Some(other) => {
                return Err(format!(
                    "a material's :contact-shadows is true or false, not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        material.distant = flag("distant")?;
        if material.distant && !material.unlit {
            return Err(
                "a material's :distant is for an :unlit one (a sky), drawn round the eye".into(),
            );
        }
        // (an unlit surface casts no shadow unless it says so: a sky's dome would shadow the world)
        material.cast_shadow = match get(material_map, "cast-shadow") {
            None => !material.unlit,
            Some(Value::Bool(true)) => true,
            Some(Value::Bool(false)) => false,
            Some(other) => {
                return Err(format!(
                    "a material's :cast-shadow is true or false, not {}",
                    crate::syntax::printer::print(heap, other)
                ));
            }
        };
        // an eye's optics (ADR-796): read and checked on any surface, used by `:eye` alone,
        // which is nothing without them
        material.eye = eye_spec(heap, get(material_map, "eye"), num)?;
        if material.surface == Surface::Eye && material.eye.is_none() {
            return Err(
                "an :eye surface needs its :eye: {:eyes [{:centre [x y z] :axis [x y z] :iris-uv [u v]} …] :iris-uv-radius r}, where its eyes are in the mesh at rest and their irises in its texture"
                    .to_string(),
            );
        }
        Ok(material)
    };
    let draws = match get(map, "draws") {
        Some(Value::Vector(id)) => heap
            .vector(id)
            .iter()
            .filter_map(|draw| {
                let Value::Map(draw_map) = draw else {
                    return None;
                };
                let Some(Value::Int(mesh)) = get(*draw_map, "mesh") else {
                    return None;
                };
                let mesh = u32::try_from(mesh).ok()?;
                let material = match material_of(get(*draw_map, "material")) {
                    Ok(material) => material,
                    Err(why) => return Some(Err(why)),
                };
                let palette = match get(*draw_map, "palette") {
                    Some(Value::Int(index)) => usize::try_from(index).ok(),
                    _ => None,
                };
                let mut morphs: Vec<(u32, f32)> = match get(*draw_map, "morphs") {
                    Some(Value::Vector(morphs_id)) => heap
                        .vector(morphs_id)
                        .iter()
                        .filter_map(|pair| match pair {
                            Value::Vector(pair_id) if heap.vector(*pair_id).len() == 2 => {
                                let items = heap.vector(*pair_id);
                                match items[0] {
                                    Value::Int(target) => u32::try_from(target)
                                        .ok()
                                        .map(|target| (target, num(items[1]))),
                                    _ => None,
                                }
                            }
                            _ => None,
                        })
                        .filter(|(_, weight)| weight.is_finite() && *weight != 0.0)
                        .collect(),
                    _ => Vec::new(),
                };
                morphs.sort_by(|left, right| right.1.abs().total_cmp(&left.1.abs()));
                // `:loose {:palette i :amount a}`: its soft flesh lagging its bones (ADR-812)
                let loose = match get(*draw_map, "loose") {
                    Some(Value::Map(settings)) => {
                        match (get(settings, "palette"), get(settings, "amount")) {
                            (Some(Value::Int(index)), Some(amount))
                                if is_number(amount) && num(amount).is_finite() =>
                            {
                                usize::try_from(index).ok().map(|palette| Loose {
                                    palette,
                                    amount: num(amount).max(0.0),
                                })
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                Some(Ok(Draw {
                    loose,
                    mesh,
                    model: matrix(get(*draw_map, "model")).unwrap_or([
                        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
                        1.0,
                    ]),
                    palette,
                    morphs,
                    material,
                }))
            })
            .collect::<Result<Vec<Draw>, String>>()?,
        _ => Vec::new(),
    };
    let exposure = match get(map, "exposure") {
        Some(item) if is_number(item) && num(item).is_finite() => num(item).max(0.0),
        _ => 1.0,
    };
    // `:tone :agx` (… `mesh::Tone::ALL`, ADR-917): the curve its exposed light is shown by
    let tone = match get(map, "tone") {
        None | Some(Value::Nil) => crate::host::gui::mesh::Tone::default(),
        Some(given) => {
            let name = match given {
                Value::Keyword(symbol) => value::symbol_name_ref(symbol),
                _ => "",
            };
            match crate::host::gui::mesh::Tone::named(name) {
                Some(tone) => tone,
                None => {
                    return Err(format!(
                        ":tone is one of {}, not {}",
                        crate::host::gui::mesh::Tone::ALL
                            .iter()
                            .map(|(known, _)| format!(":{known}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                        crate::syntax::printer::print(heap, given)
                    ));
                }
            }
        }
    };
    // `:show :albedo` (… `mesh::SHOWN_TERMS`): one term of the shading drawn alone, a diagnostic
    let show = match get(map, "show") {
        None | Some(Value::Nil) => 0,
        Some(given) => {
            let name = match given {
                Value::Keyword(symbol) => value::symbol_name_ref(symbol),
                _ => "",
            };
            match crate::host::gui::mesh::shown_term(name) {
                Some(number) => number,
                None => {
                    return Err(format!(
                        ":show is one of {}, not {}",
                        crate::host::gui::mesh::SHOWN_TERMS
                            .iter()
                            .map(|(known, _)| format!(":{known}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                        crate::syntax::printer::print(heap, given)
                    ));
                }
            }
        }
    };
    // `:accumulate 16`: a still drawn 16 times and averaged (ADR-869)
    let accumulate = match get(map, "accumulate") {
        None | Some(Value::Nil) => 1,
        Some(Value::Int(count)) if (1..=MAX_ACCUMULATE).contains(&count) => count as u32,
        Some(given) => {
            return Err(format!(
                ":accumulate is a whole number 1 … {MAX_ACCUMULATE}, not {}",
                crate::syntax::printer::print(heap, given)
            ));
        }
    };
    // `:cut true`: the picture's first after a cut, nothing kept from the frames before used (ADR-907)
    let cut = match get(map, "cut") {
        None | Some(Value::Nil) => false,
        Some(Value::Bool(on)) => on,
        Some(given) => {
            return Err(format!(
                ":cut is true or false, not {}",
                crate::syntax::printer::print(heap, given)
            ));
        }
    };
    // `:subsurface true`: the skin's diffuse light scattered across the screen (ADR-870)
    let subsurface = match get(map, "subsurface") {
        None | Some(Value::Nil) => false,
        Some(Value::Bool(on)) => on,
        Some(given) => {
            return Err(format!(
                ":subsurface is true or false, not {}",
                crate::syntax::printer::print(heap, given)
            ));
        }
    };
    // `:temporal true`: the picture resolved over time by each surface's motion (ADR-884); or
    // `:temporal {:scale s}`, drawn at s of its width and height and rebuilt whole over time
    // (ADR-901: 0.5 … 1, 1 for `true` and `{}`). Refused when malformed
    let temporal_scale = settings_map(
        heap,
        num,
        get(map, "temporal"),
        "temporal",
        &[("scale", 0.5, 1.0)],
        [1.0],
        "{:scale s}",
    )?
    .map(|[scale]| scale);
    let temporal = temporal_scale.is_some();
    let temporal_scale = temporal_scale.unwrap_or(1.0);
    // `:skin-shadows {:taps n :lifted bool}`: a skin's soft shadows' taps (4 … 32, a whole
    // number) and whether its terminator's shadow is lifted from the point's own (ADR-930);
    // either left out keeps its default (16, true). Refused when malformed
    let skin_shadows = skin_shadows_of(heap, get(map, "skin-shadows"))?;
    let background = numbers(get(map, "background"), 4)
        .map_or([0.0; 4], |color| [color[0], color[1], color[2], color[3]]);
    // the flat sky-and-ground ambient is gone (ADR-909): a scene's ambient is its
    // `:environment` (or `:ambient-sh`, `:probes`), and a spec still naming the old keys is
    // refused, not lit by something else without a word
    for retired in ["sky", "ground"] {
        if get(map, retired).is_some() {
            return Err(format!(
                ":{retired} is gone (ADR-909): give the scene its surroundings as :environment \
                 (an equirectangular HDR map), or its ambient as :ambient-sh"
            ));
        }
    }
    let ambient_sh = match get(map, "ambient-sh") {
        None | Some(Value::Nil) => None,
        Some(given) => {
            let triples = match given {
                Value::Vector(id) if heap.vector(id).len() == 9 => heap
                    .vector(id)
                    .iter()
                    .map(|triple| numbers(Some(*triple), 3).map(|rgb| [rgb[0], rgb[1], rgb[2]]))
                    .collect::<Option<Vec<[f32; 3]>>>(),
                _ => None,
            };
            let Some(triples) = triples else {
                return Err(format!(
                    ":ambient-sh is 9 [r g b] spherical-harmonic coefficients (L00 L1-1 L10 L11 \
                     L2-2 L2-1 L20 L21 L22), not {}",
                    crate::syntax::printer::print(heap, given)
                ));
            };
            Some(std::array::from_fn(|index| triples[index]))
        }
    };
    // `:probes {:origin :spacing :counts :sh :bias :reach}`: the bounced light that varies over a
    // room (ADR-861). Refused when malformed, as `:ambient-sh` is: a mistake would light the room
    // wrongly without a word
    let probes = probes_spec(heap, get(map, "probes"), num)?;
    // `:environment {:width :height :rgb :intensity :rotation}`: the captured surroundings, the
    // scene's whole ambient (ADR-892). Refused when malformed, and beside another ambient: which
    // of the two lit the scene would be a guess
    let environment = environment_spec(heap, get(map, "environment"), num)?;
    if environment.is_some() && !matches!(get(map, "ambient-sh"), None | Some(Value::Nil)) {
        return Err(
            ":environment is the scene's ambient; it takes no :ambient-sh beside it".into(),
        );
    }
    // `:ambient-occlusion {:radius metres :strength 0 … 1}` (or `true` for the defaults): the
    // ambient light darkened in folds and corners (the shader's `ambient_occlusion`); off without it
    let ambient_occlusion = match get(map, "ambient-occlusion") {
        Some(Value::Bool(true)) => Some(AmbientOcclusion {
            radius: DEFAULT_OCCLUSION_RADIUS,
            strength: 1.0,
        }),
        Some(Value::Map(settings)) => {
            let number = |key: &str, default: f32| match get(settings, key) {
                Some(item) if is_number(item) && num(item).is_finite() => num(item),
                _ => default,
            };
            Some(AmbientOcclusion {
                radius: number("radius", DEFAULT_OCCLUSION_RADIUS).max(0.0),
                strength: number("strength", 1.0).clamp(0.0, 1.0),
            })
        }
        _ => None,
    };
    // `:gtao {:radius metres :strength 0 … 1}` (or `true` for the defaults): the ambient and probe
    // light darkened by the horizons round each point in the camera's depth (ADR-885,
    // `mesh::Gtao`); none without it. Refused when malformed, as `:local-exposure` is
    let gtao = settings_map(
        heap,
        num,
        get(map, "gtao"),
        "gtao",
        // a centimetre … two metres round a point; the share of what it finds that is kept
        &[("radius", 0.01, 2.0), ("strength", 0.0, 1.0)],
        {
            let defaults = Gtao::default();
            [defaults.radius, defaults.strength]
        },
        "{:radius metres :strength s}",
    )?
    .map(|[radius, strength]| Gtao { radius, strength });
    // `:contact-shadows {:reach metres}` (or `true` for the defaults): every light's march through
    // the camera's depth toward it, on its own (ADR-885, `mesh::ContactShadows`); with
    // `:ambient-occlusion` alone the marches run at its 3 cm, as before
    let contact_shadows = settings_map(
        heap,
        num,
        get(map, "contact-shadows"),
        "contact-shadows",
        &[("reach", 0.005, 0.2)],
        [ContactShadows::default().reach],
        "{:reach metres}",
    )?
    .map(|[reach]| ContactShadows { reach });
    // `:ssr {:roughness-cutoff r :reach metres :steps n}` (or `true` for the defaults): what a
    // glossy surface reflects of the scene itself, marched through the camera's depth and read
    // from the last frame's light (ADR-897, `mesh::Ssr`); none without it. Refused when malformed
    let ssr = settings_map(
        heap,
        num,
        get(map, "ssr"),
        "ssr",
        // a lobe this rough or rougher reflects none of the screen; ten centimetres … twenty
        // metres along the ray; four … 128 steps along it
        &[
            ("roughness-cutoff", 0.05, 1.0),
            ("reach", 0.1, 20.0),
            ("steps", 4.0, 128.0),
        ],
        {
            let defaults = Ssr::default();
            [
                defaults.roughness_cutoff,
                defaults.reach,
                defaults.steps as f32,
            ]
        },
        "{:roughness-cutoff r :reach metres :steps n}",
    )?
    .map(|[roughness_cutoff, reach, steps]| {
        if steps.fract() != 0.0 {
            return Err(format!(
                ":ssr's :steps is a whole number 4 … 128, not {steps}"
            ));
        }
        Ok(Ssr {
            roughness_cutoff,
            reach,
            steps: steps as u32,
        })
    })
    .transpose()?;
    // `:ssgi {:radius metres :strength 0 … 1}` (or `true` for the defaults): the light the
    // scene's surfaces on screen throw onto each other, gathered round each point through the
    // camera's depth from the last frame's light (ADR-898, `mesh::Ssgi`); none without it.
    // Refused when malformed
    let ssgi = settings_map(
        heap,
        num,
        get(map, "ssgi"),
        "ssgi",
        // five centimetres … five metres round a point; the share of the replacement made
        &[("radius", 0.05, 5.0), ("strength", 0.0, 1.0)],
        {
            let defaults = Ssgi::default();
            [defaults.radius, defaults.strength]
        },
        "{:radius metres :strength s}",
    )?
    .map(|[radius, strength]| Ssgi { radius, strength });
    // `:fog {:density d :albedo [r g b] :anisotropy g :height m :falloff f :emission [r g b]}`
    // (or `true` for a light haze): the air's participating medium, lit by every light through
    // its shadows and read by every surface at its depth (ADR-900, `mesh::Fog`); none without it.
    // Refused when malformed
    let fog = fog_spec(heap, num, get(map, "fog"))?;
    // `:depth-of-field {:focus metres|[x y z]|:auto :aperture f-number :sensor mm :blades n}` (or
    // `true` for the defaults): a thin lens's blur of what lies off its focus (ADR-902,
    // `mesh::DepthOfField`); none without it. Refused when malformed
    let depth_of_field = depth_of_field_spec(heap, num, get(map, "depth-of-field"))?;
    // `:motion-blur {:shutter s}` (or `true` for a 180° shutter, 0.5): what moves smeared along
    // its motion over that share of the frame's time (ADR-903, `mesh::MotionBlur`); none without
    // it. Refused when malformed
    let motion_blur = settings_map(
        heap,
        num,
        get(map, "motion-blur"),
        "motion-blur",
        &[("shutter", 0.0, 1.0)],
        [crate::host::gui::mesh::MotionBlur::default().shutter],
        "{:shutter s}",
    )?
    .map(|[shutter]| crate::host::gui::mesh::MotionBlur { shutter });
    // `:physical-camera {:iso n :shutter seconds :aperture f-number :frame-rate f}` (or `true` for the
    // defaults): the light exposed as that camera exposes it (ADR-904, `mesh::PhysicalCamera`), its
    // aperture `:depth-of-field`'s and its shutter `:motion-blur`'s; none without it. Refused when
    // malformed or when the two keys give the lens two values
    let (physical_camera, depth_of_field, motion_blur) = physical_camera_spec(
        heap,
        num,
        get(map, "physical-camera"),
        (depth_of_field, get(map, "depth-of-field")),
        (motion_blur, get(map, "motion-blur")),
    )?;
    // `:auto-exposure {:compensation stops :min ev100 :max ev100 :low share :high share :brighter
    // rate :darker rate}` (or `true` for the defaults): the picture's exposure adapted to the light
    // it shows (ADR-905, `mesh::AutoExposure`); none without it. Refused when malformed
    let auto_exposure = auto_exposure_spec(heap, num, get(map, "auto-exposure"))?;
    // the film's and the lens's (ADR-906): `:film-grain {:intensity i :response r :size px}`,
    // `:chromatic-aberration {:intensity px}`, `:vignette {:intensity k}` and `:lens-flare
    // {:intensity i :ghosts n :halo h}`, each `true` for its defaults; none without them. Refused
    // when malformed
    let film_grain = settings_map(
        heap,
        num,
        get(map, "film-grain"),
        "film-grain",
        &[
            ("intensity", 0.0, 1.0),
            ("response", 0.0, 1.0),
            ("size", 1.0, 8.0),
        ],
        {
            let defaults = crate::host::gui::mesh::FilmGrain::default();
            [defaults.intensity, defaults.response, defaults.size]
        },
        "{:intensity i :response r :size px}",
    )?
    .map(
        |[intensity, response, size]| crate::host::gui::mesh::FilmGrain {
            intensity,
            response,
            size,
        },
    );
    let chromatic_aberration = settings_map(
        heap,
        num,
        get(map, "chromatic-aberration"),
        "chromatic-aberration",
        &[("intensity", 0.0, 32.0)],
        [crate::host::gui::mesh::ChromaticAberration::default().intensity],
        "{:intensity px}",
    )?
    .map(|[intensity]| crate::host::gui::mesh::ChromaticAberration { intensity });
    let vignette = settings_map(
        heap,
        num,
        get(map, "vignette"),
        "vignette",
        &[("intensity", 0.0, 4.0)],
        [crate::host::gui::mesh::Vignette::default().intensity],
        "{:intensity k}",
    )?
    .map(|[intensity]| crate::host::gui::mesh::Vignette { intensity });
    let lens_flare = match settings_map(
        heap,
        num,
        get(map, "lens-flare"),
        "lens-flare",
        &[
            ("intensity", 0.0, 4.0),
            ("ghosts", 0.0, 8.0),
            ("halo", 0.0, 4.0),
        ],
        {
            let defaults = crate::host::gui::mesh::LensFlare::default();
            [defaults.intensity, defaults.ghosts as f32, defaults.halo]
        },
        "{:intensity i :ghosts n :halo h}",
    )? {
        Some([_, ghosts, _]) if ghosts.fract() != 0.0 => {
            return Err(format!(
                ":lens-flare's :ghosts is a whole number 0 … 8, not {ghosts}"
            ));
        }
        Some([intensity, ghosts, halo]) => Some(crate::host::gui::mesh::LensFlare {
            intensity,
            ghosts: ghosts as u32,
            halo,
        }),
        None => None,
    };
    // `:keep-off [[fx fy fz tx ty tz radius] …]` (ADR-890): capsules, in the world, the scene's
    // strands are kept out of. Refused when malformed or too many: hair would pass through a
    // body without a word
    let keep_off = match get(map, "keep-off") {
        None | Some(Value::Nil) => Vec::new(),
        Some(Value::Vector(capsules_id)) => {
            let capsules = heap.vector(capsules_id).to_vec();
            if capsules.len() > crate::host::gui::mesh::KEEP_OFF_MOST {
                return Err(format!(
                    "a scene's :keep-off holds at most {} capsules",
                    crate::host::gui::mesh::KEEP_OFF_MOST
                ));
            }
            let mut read = Vec::with_capacity(capsules.len());
            for capsule in capsules {
                let numbers: Vec<f32> = match capsule {
                    Value::Vector(capsule_id) => heap
                        .vector(capsule_id)
                        .iter()
                        .filter(|item| is_number(**item))
                        .map(|item| num(*item))
                        .collect(),
                    _ => Vec::new(),
                };
                if numbers.len() != 7
                    || numbers.iter().any(|number| !number.is_finite())
                    || numbers[6] <= 0.0
                {
                    return Err(format!(
                        "a scene's :keep-off are each [fx fy fz tx ty tz radius], a capsule's ends and its radius, not {}",
                        crate::syntax::printer::print(heap, capsule)
                    ));
                }
                read.push([
                    numbers[0], numbers[1], numbers[2], numbers[3], numbers[4], numbers[5],
                    numbers[6],
                ]);
            }
            read
        }
        Some(other) => {
            return Err(format!(
                "a scene's :keep-off is a vector of [fx fy fz tx ty tz radius], not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    // `:local-exposure {:highlights c :shadows c :detail d :blur b}` (or `true` for the defaults):
    // each pixel's exposure moved by the light round it (ADR-857, `mesh::LocalExposure`); off
    // without it. Refused when malformed: a mistake would tone the whole picture wrongly unseen
    let local_exposure = settings_map(
        heap,
        num,
        get(map, "local-exposure"),
        "local-exposure",
        // the contrasts 0 (flat) … 1 (global toning), the detail 0 … 2, the Gaussian's share 0 … 1
        &[
            ("highlights", 0.0, 1.0),
            ("shadows", 0.0, 1.0),
            ("detail", 0.0, 2.0),
            ("blur", 0.0, 1.0),
        ],
        {
            let defaults = LocalExposure::default();
            [
                defaults.highlights,
                defaults.shadows,
                defaults.detail,
                defaults.blur,
            ]
        },
        "{:highlights c :shadows c :detail d :blur b}",
    )?
    .map(|[highlights, shadows, detail, blur]| LocalExposure {
        highlights,
        shadows,
        detail,
        blur,
    });
    // `:bloom {:threshold stops :knee k :intensity i :radius r}` (or `true` for the defaults): the
    // light above the threshold scattered round it before it is toned (ADR-860, `mesh::Bloom`);
    // none without it. Refused when malformed, as `:local-exposure` is
    let bloom = settings_map(
        heap,
        num,
        get(map, "bloom"),
        "bloom",
        // the threshold in stops over middle grey, the knee a share of it, the intensity, the
        // coarser levels' share
        &[
            ("threshold", 0.0, 16.0),
            ("knee", 0.0, 1.0),
            ("intensity", 0.0, 4.0),
            ("radius", 0.0, 1.0),
        ],
        {
            let defaults = Bloom::default();
            [
                defaults.threshold,
                defaults.knee,
                defaults.intensity,
                defaults.radius,
            ]
        },
        "{:threshold stops :knee k :intensity i :radius r}",
    )?
    .map(|[threshold, knee, intensity, radius]| Bloom {
        threshold,
        knee,
        intensity,
        radius,
    });
    // the shapes seen only in reflections (ADR-795); with the shaped lights, at most
    // `MAX_EMITTERS`
    let emitters = reflected_emitters_spec(heap, get(map, "emitters"), num)?;
    let shaped = lights.iter().filter(|light| light.shape.is_some()).count();
    if shaped + emitters.len() > MAX_EMITTERS {
        return Err(format!(
            "{shaped} lights with a :shape and {} :emitters are more than the {MAX_EMITTERS} shapes a scene's reflections show",
            emitters.len()
        ));
    }
    // `:contacts [{:plane [nx ny nz d]} {:sphere [x y z r]} {:capsule [ax ay az bx by bz r]} …]`:
    // what presses the skin of its `:deform` draws this frame (ADR-805), in world space
    let mut contacts = Vec::new();
    // and how far each drags the skin along its surface this frame (`:drag [x y z]`, metres)
    let mut contact_drags = Vec::new();
    // and the joints of each one's own limb, whose skin it never presses (`:skip [j …]`, up to four)
    let mut contact_skips = Vec::new();
    // and the one limb whose skin alone each presses (`:only [j …]`, up to four)
    let mut contact_onlys = Vec::new();
    // and the side of a plane each acts on (`:within [px py pz nx ny nz]`, ADR-816), or everywhere
    let mut contact_withins = Vec::new();
    // and whether each is a garment's (`:garment true`, ADR-839): it pushes garments out of her skin
    let mut contact_garments = Vec::new();
    // and the body each belongs to (`:palette n`, ADR-949): it presses that palette's draws' skin
    // alone; none: every draw's
    let mut contact_owners = Vec::new();
    // and how far each may lay skin whatever its softness (`:squash`, metres, ADR-973); 0: by softness alone
    let mut contact_squashes = Vec::new();
    // and its cords (ADR-955), solved against the posed skin
    let cords = match get(map, "cords") {
        None | Some(Value::Nil) => Vec::new(),
        Some(given) => cords_spec(heap, given)?,
    };
    if let Some(given) = get(map, "contacts") {
        let Value::Vector(list) = given else {
            return Err(":contacts is a vector of contact maps".into());
        };
        let list = heap.vector(list).to_vec();
        if list.len() > crate::host::gui::mesh::MAX_CONTACTS {
            return Err(format!(
                "{} :contacts are more than the {} a scene presses its skin with",
                list.len(),
                crate::host::gui::mesh::MAX_CONTACTS
            ));
        }
        let shape = "a contact is {:plane [nx ny nz d]}, {:sphere [x y z r]} or {:capsule [ax ay az bx by bz r]}";
        for item in list {
            let Value::Map(contact) = item else {
                return Err(shape.into());
            };
            contact_drags.push(
                numbers(get(contact, "drag"), 3)
                    .map_or([0.0; 3], |drag| [drag[0], drag[1], drag[2]]),
            );
            let mut skip = [u16::MAX; 4];
            if let Some(Value::Vector(joints)) = get(contact, "skip") {
                for (slot, joint) in heap.vector(joints).iter().take(4).enumerate() {
                    if let Value::Int(joint) = joint {
                        skip[slot] = u16::try_from(*joint).unwrap_or(u16::MAX);
                    }
                }
            }
            contact_skips.push(skip);
            let mut only = [u16::MAX; 4];
            if let Some(Value::Vector(joints)) = get(contact, "only") {
                for (slot, joint) in heap.vector(joints).iter().take(4).enumerate() {
                    if let Value::Int(joint) = joint {
                        only[slot] = u16::try_from(*joint).unwrap_or(u16::MAX);
                    }
                }
            }
            contact_onlys.push(only);
            contact_garments.push(matches!(get(contact, "garment"), Some(Value::Bool(true))));
            contact_owners.push(match get(contact, "palette") {
                None | Some(Value::Nil) => None,
                Some(Value::Int(palette)) if palette >= 0 => Some(palette as usize),
                Some(_) => return Err(
                    "a contact's :palette is the index of the palette whose skin alone it presses"
                        .into(),
                ),
            });
            contact_squashes.push(match get(contact, "squash") {
                None | Some(Value::Nil) => 0.0,
                Some(Value::Float(squash)) if squash >= 0.0 && squash.is_finite() => squash as f32,
                Some(Value::Int(0)) => 0.0,
                Some(_) => return Err(
                    "a contact's :squash is how far it may lay skin, in metres: a float, 0.0 or more"
                        .into(),
                ),
            });
            contact_withins.push(match numbers(get(contact, "within"), 6) {
                None => [0.0; 4],
                Some(within) => {
                    let length = (within[3] * within[3] + within[4] * within[4] + within[5] * within[5]).sqrt();
                    if length < 1e-6 {
                        return Err("a contact's :within is [px py pz nx ny nz], a point on the plane and its normal toward the side it acts on".into());
                    }
                    let normal = [within[3] / length, within[4] / length, within[5] / length];
                    [
                        normal[0],
                        normal[1],
                        normal[2],
                        normal[0] * within[0] + normal[1] * within[1] + normal[2] * within[2],
                    ]
                }
            });
            use crate::host::gui::mesh::Contact;
            let contact = if let Some(plane) = numbers(get(contact, "plane"), 4) {
                let length =
                    (plane[0] * plane[0] + plane[1] * plane[1] + plane[2] * plane[2]).sqrt();
                if length <= 1e-9 {
                    return Err("a :plane contact's normal has no length".into());
                }
                Contact::Plane {
                    normal: [plane[0] / length, plane[1] / length, plane[2] / length],
                    offset: plane[3] / length,
                }
            } else if let Some(sphere) = numbers(get(contact, "sphere"), 4) {
                Contact::Sphere {
                    centre: [sphere[0], sphere[1], sphere[2]],
                    radius: sphere[3].max(0.0),
                }
            } else if let Some(capsule) = numbers(get(contact, "capsule"), 7) {
                Contact::Capsule {
                    start: [capsule[0], capsule[1], capsule[2]],
                    end: [capsule[3], capsule[4], capsule[5]],
                    radius: capsule[6].max(0.0),
                }
            } else {
                return Err(shape.into());
            };
            contacts.push(contact);
        }
    }
    Ok(Some(Scene {
        x: rect[0],
        y: rect[1],
        w: rect[2],
        h: rect[3],
        view_proj,
        eye: three(get(map, "eye"), [0.0, 0.0, 0.0]),
        lights,
        ambient_sh,
        probes,
        environment,
        exposure,
        tone,
        physical_camera,
        auto_exposure,
        film_grain,
        chromatic_aberration,
        vignette,
        lens_flare,
        local_exposure,
        bloom,
        show,
        accumulate,
        cut,
        subsurface,
        temporal,
        temporal_scale,
        skin_shadows,
        ambient_occlusion,
        gtao,
        contact_shadows,
        ssr,
        ssgi,
        fog,
        depth_of_field,
        motion_blur,
        keep_off,
        emitters,
        background,
        palettes,
        draws,
        contacts,
        contact_drags,
        contact_skips,
        contact_onlys,
        contact_withins,
        contact_owners,
        contact_squashes,
        cords,
        contact_garments,
    }))
}

/// A scene's `:cords` (ADR-955), each `{:palette p :joints [j …] :inverse-binds f32s :rotations f32s
/// :rest f32s :skin-joints [j …] :skin-weights f32s (eight a point, unused ones weighed 0)
/// :carried-by p :ends [end end] :skin d :near [[v …] …]
/// :passes :pull :step :radius :tries}`, an end `{:draw d :vertices [a b c] :weights [x y z] :offset [x y z]}`
/// (the offset optional) or nil;
/// the numbers a vector or f32 bytes. Anything else is refused, naming what is wrong.
fn cords_spec(heap: &Heap, given: Value) -> Result<Vec<crate::host::gui::mesh::Cord>, String> {
    use crate::host::gui::mesh::{
        CORD_SKIN_SLOTS, Cord, CordEnd, MAX_CORD_NEAR, MAX_CORD_POINTS, MAX_CORDS,
    };
    let Value::Vector(list) = given else {
        return Err(":cords is a vector of cord maps".into());
    };
    let list = heap.vector(list).to_vec();
    if list.len() > MAX_CORDS {
        return Err(format!(
            "{} :cords are more than the {MAX_CORDS} a scene solves",
            list.len()
        ));
    }
    let index = |value: Option<Value>, what: &str| -> Result<usize, String> {
        match value {
            Some(Value::Int(found)) if found >= 0 => Ok(found as usize),
            _ => Err(format!("a cord's {what} is an index, 0 or more")),
        }
    };
    let indices = |value: Option<Value>, what: &str| -> Result<Vec<u32>, String> {
        match value {
            Some(Value::Vector(id)) => heap
                .vector(id)
                .iter()
                .map(|item| match item {
                    Value::Int(found) if (0..=i64::from(u32::MAX)).contains(found) => {
                        Ok(*found as u32)
                    }
                    _ => Err(format!("a cord's {what} are indices, 0 or more")),
                })
                .collect(),
            _ => Err(format!("a cord's {what} is a vector of indices")),
        }
    };
    let floats =
        |value: Option<Value>, what: &str, each: usize, count: usize| -> Result<Vec<f32>, String> {
            match value.and_then(|value| numbers_or_f32_bytes(heap, value)) {
                Some(found)
                    if found.len() == each * count && found.iter().all(|x| x.is_finite()) =>
                {
                    Ok(found)
                }
                Some(found) => Err(format!(
                    "a cord's {what} is {count} × {each} finite numbers, not {}",
                    found.len()
                )),
                None => Err(format!(
                    "a cord's {what} is a vector of numbers or f32 bytes"
                )),
            }
        };
    let number = |value: Option<Value>, what: &str| -> Result<f32, String> {
        match value {
            Some(Value::Int(found)) => Ok(found as f32),
            Some(Value::Float(found)) if found.is_finite() => Ok(found as f32),
            _ => Err(format!("a cord's {what} is a finite number")),
        }
    };
    let mut cords = Vec::with_capacity(list.len());
    for item in list {
        let Value::Map(cord) = item else {
            return Err("a cord is a map (ADR-955)".into());
        };
        let get = |key: &str| heap.map_get(cord, value::kw(key));
        let joints = indices(get("joints"), ":joints")?;
        let points = joints.len() + 1;
        if joints.is_empty() || points > MAX_CORD_POINTS {
            return Err(format!(
                "a cord has 1 to {} :joints (a segment each), not {}",
                MAX_CORD_POINTS - 1,
                joints.len()
            ));
        }
        let inverse_binds = floats(get("inverse-binds"), ":inverse-binds", 16, joints.len())?
            .chunks(16)
            .map(|chunk| chunk.try_into().expect("16"))
            .collect();
        let rotations = floats(get("rotations"), ":rotations", 4, joints.len())?
            .chunks(4)
            .map(|chunk| chunk.try_into().expect("4"))
            .collect();
        let rest = floats(get("rest"), ":rest", 3, points)?
            .chunks(3)
            .map(|chunk| chunk.try_into().expect("3"))
            .collect();
        let skin_joints = indices(get("skin-joints"), ":skin-joints")?;
        let skin_weights = floats(
            get("skin-weights"),
            ":skin-weights",
            CORD_SKIN_SLOTS,
            points,
        )?;
        if skin_joints.len() != CORD_SKIN_SLOTS * points {
            return Err(format!(
                "a cord's :skin-joints are {CORD_SKIN_SLOTS} a point, {} for its {points} points, not {}",
                CORD_SKIN_SLOTS * points,
                skin_joints.len()
            ));
        }
        let skins = (0..points)
            .map(|point| {
                std::array::from_fn(|slot| {
                    (
                        skin_joints[CORD_SKIN_SLOTS * point + slot],
                        skin_weights[CORD_SKIN_SLOTS * point + slot],
                    )
                })
            })
            .collect();
        let end_of = |value: Value| -> Result<Option<CordEnd>, String> {
            match value {
                Value::Nil => Ok(None),
                Value::Map(end) => {
                    let get = |key: &str| heap.map_get(end, value::kw(key));
                    let vertices = indices(get("vertices"), "end's :vertices")?;
                    let weights = floats(get("weights"), "end's :weights", 1, 3)?;
                    let [a, b, c] = vertices[..] else {
                        return Err("a cord's end has three :vertices".into());
                    };
                    let offset = match get("offset") {
                        None | Some(Value::Nil) => [0.0; 3],
                        given => {
                            let offset = floats(given, "end's :offset", 1, 3)?;
                            [offset[0], offset[1], offset[2]]
                        }
                    };
                    Ok(Some(CordEnd {
                        draw: index(get("draw"), "end's :draw")?,
                        vertices: [a, b, c],
                        weights: [weights[0], weights[1], weights[2]],
                        offset,
                    }))
                }
                _ => Err(
                    "a cord's end is {:draw d :vertices [a b c] :weights [x y z]} or nil".into(),
                ),
            }
        };
        let ends = match get("ends") {
            None | Some(Value::Nil) => [None, None],
            Some(Value::Vector(id)) if heap.vector(id).len() == 2 => {
                let pair = heap.vector(id).to_vec();
                [end_of(pair[0])?, end_of(pair[1])?]
            }
            Some(_) => return Err("a cord's :ends is a vector of its two ends".into()),
        };
        let near: Vec<Vec<u32>> = match get("near") {
            Some(Value::Vector(id)) if heap.vector(id).len() == points => heap
                .vector(id)
                .to_vec()
                .into_iter()
                .map(|list| indices(Some(list), ":near"))
                .collect::<Result<_, _>>()?,
            _ => {
                return Err(format!(
                    "a cord's :near is a vector of vertex lists, one for each of its {points} points"
                ));
            }
        };
        if let Some(long) = near.iter().find(|list| list.len() > MAX_CORD_NEAR) {
            return Err(format!(
                "a cord's point is kept out of at most {MAX_CORD_NEAR} :near vertices, not {}",
                long.len()
            ));
        }
        let count = |key: &str| -> Result<u32, String> {
            match get(key) {
                Some(Value::Int(found)) if (0..=1024).contains(&found) => Ok(found as u32),
                _ => Err(format!("a cord's :{key} is a count, 0 to 1024")),
            }
        };
        cords.push(Cord {
            palette: index(get("palette"), ":palette")?,
            joints,
            inverse_binds,
            rotations,
            rest,
            skins,
            carried_by: index(get("carried-by"), ":carried-by")?,
            ends,
            skin: index(get("skin"), ":skin")?,
            near,
            passes: count("passes")?,
            pull: number(get("pull"), ":pull")?,
            step: number(get("step"), ":step")?,
            radius: number(get("radius"), ":radius")?,
            tries: count("tries")?,
        });
    }
    Ok(cords)
}

/// A `:shape` read: `:disc`, `:rect` or `:sphere` (ADR-795), or why it is none of them.
fn emitter_shape(
    heap: &Heap,
    given: Value,
) -> Result<crate::host::gui::mesh::EmitterShape, String> {
    use crate::host::gui::mesh::EmitterShape;
    let name = match given {
        Value::Keyword(symbol) => value::symbol_name_ref(symbol),
        _ => "",
    };
    match name {
        "disc" => Ok(EmitterShape::Disc),
        "rect" => Ok(EmitterShape::Rect),
        "sphere" => Ok(EmitterShape::Sphere),
        _ => Err(format!(
            ":shape is :disc, :rect or :sphere, not {}",
            crate::syntax::printer::print(heap, given)
        )),
    }
}

/// A scene spec's `:emitters` (absent or nil: none) read into `mesh::Emitter`s (ADR-795): shapes
/// seen only in reflections, each `{:shape :rect :position [x y z] :direction [x y z] :up
/// [x y z] :extent [w h] :radiance [r g b]}`, or with `:shape :disc` and `:size d` in place of
/// `:up` and `:extent`, or `{:shape :sphere :position … :size d :radiance …}`. Metres;
/// `:direction` is the way its light travels (the way it faces), `:up` (world up by default)
/// where a rectangle's height runs, `:radiance` linear, 0 or more, on the ambient's scale. A
/// malformed one, a key its shape does not take, or more than `MAX_EMITTERS` is refused with
/// why.
fn reflected_emitters_spec(
    heap: &Heap,
    given: Option<Value>,
    num: &dyn Fn(Value) -> f32,
) -> Result<Vec<crate::host::gui::mesh::Emitter>, String> {
    use crate::host::gui::mesh::{Emitter, EmitterShape, MAX_EMITTERS};
    let shown = |value: Value| crate::syntax::printer::print(heap, value);
    let id = match given {
        None | Some(Value::Nil) => return Ok(Vec::new()),
        Some(Value::Vector(id)) => id,
        Some(other) => {
            return Err(format!(
                ":emitters is a vector of emitter maps, not {}",
                shown(other)
            ));
        }
    };
    let entries = heap.vector(id);
    if entries.len() > MAX_EMITTERS {
        return Err(format!(
            "{} :emitters is more than the {MAX_EMITTERS} shapes a scene's reflections show",
            entries.len()
        ));
    }
    let numbers = |key: &str, value: Value, count: usize| -> Result<Vec<f32>, String> {
        let parsed = match value {
            Value::Vector(id) if heap.vector(id).len() == count => heap
                .vector(id)
                .iter()
                .map(|item| match item {
                    Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_) => {
                        Some(num(*item)).filter(|number| number.is_finite())
                    }
                    _ => None,
                })
                .collect::<Option<Vec<f32>>>(),
            _ => None,
        };
        parsed.ok_or_else(|| format!(":{key} is {count} numbers, not {}", shown(value)))
    };
    let one = |entry: Value| -> Result<Emitter, String> {
        let Value::Map(map) = entry else {
            return Err(format!("an emitter is a map, not {}", shown(entry)));
        };
        let get = |key: &str| heap.map_get(map, value::kw(key));
        let shape = match get("shape") {
            Some(given) => emitter_shape(heap, given)?,
            None => return Err("an emitter needs a :shape, :disc, :rect or :sphere".to_string()),
        };
        let (name, takes): (&str, &[&str]) = match shape {
            EmitterShape::Rect => (
                "a :rect emitter",
                &["shape", "position", "direction", "up", "extent", "radiance"],
            ),
            EmitterShape::Disc => (
                "a :disc emitter",
                &["shape", "position", "direction", "size", "radiance"],
            ),
            EmitterShape::Sphere => (
                "a :sphere emitter",
                &["shape", "position", "size", "radiance"],
            ),
        };
        for (key, _) in heap.map_entries(map) {
            let key_name = match key {
                Value::Keyword(symbol) => value::symbol_name_ref(symbol),
                _ => "",
            };
            if !takes.contains(&key_name) {
                return Err(format!(
                    "{name} has no {}; it takes {}",
                    shown(key),
                    takes
                        .iter()
                        .map(|key| format!(":{key}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                ));
            }
        }
        let needed = |key: &str| get(key).ok_or_else(|| format!("{name} needs a :{key}"));
        let triple = |key: &str, value: Value| {
            numbers(key, value, 3).map(|values| [values[0], values[1], values[2]])
        };
        let heading = |key: &str, value: Value| {
            let direction = triple(key, value)?;
            if direction.iter().all(|axis| *axis == 0.0) {
                return Err(format!(":{key} must not be [0 0 0]"));
            }
            Ok(direction)
        };
        let position = triple("position", needed("position")?)?;
        let radiance = triple("radiance", needed("radiance")?)?;
        if radiance.iter().any(|channel| *channel < 0.0) {
            return Err(format!(
                ":radiance is 0 or more, not {}",
                shown(needed("radiance")?)
            ));
        }
        let direction = match shape {
            EmitterShape::Sphere => [0.0, -1.0, 0.0],
            EmitterShape::Disc | EmitterShape::Rect => heading("direction", needed("direction")?)?,
        };
        let up = match get("up") {
            Some(given) => heading("up", given)?,
            None => [0.0, 1.0, 0.0],
        };
        let extent = if shape == EmitterShape::Rect {
            let given = needed("extent")?;
            let extent = numbers("extent", given, 2)?;
            if extent.iter().any(|side| *side <= 0.0) {
                return Err(format!(
                    ":extent is [width height], metres above 0, not {}",
                    shown(given)
                ));
            }
            [extent[0], extent[1]]
        } else {
            let given = needed("size")?;
            match given {
                Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
                    if num(given).is_finite() && num(given) > 0.0 =>
                {
                    [num(given), num(given)]
                }
                _ => {
                    return Err(format!(
                        ":size is its diameter, metres above 0, not {}",
                        shown(given)
                    ));
                }
            }
        };
        Ok(Emitter {
            shape,
            position,
            direction,
            up,
            extent,
            radiance,
        })
    };
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| one(*entry).map_err(|why| format!("emitter {index}: {why}")))
        .collect()
}

/// A material's `:eye` (absent or nil: none) read into a `mesh::Eye` (ADR-796), or why it is
/// not one: `{:eyes [{:centre [x y z] :axis [x y z] :iris-uv [u v]} …] :iris-uv-radius r}` —
/// one or two eyes in the mesh's space at rest — with `:up [x y z]`, `:radius`,
/// `:iris-radius`, `:cornea-radius`, `:iris-depth`, `:ior`, `:pupil` and `:concavity` as it likes. A
/// mistake here is an eye drawn flat or looking the wrong way without a word, so each is
/// refused with what it should be.
fn eye_spec(
    heap: &Heap,
    given: Option<Value>,
    num: &dyn Fn(Value) -> f32,
) -> Result<Option<crate::host::gui::mesh::Eye>, String> {
    use crate::host::gui::mesh::{
        DEFAULT_CORNEA_RADIUS, DEFAULT_EYE_IOR, DEFAULT_EYE_RADIUS, DEFAULT_IRIS_CONCAVITY,
        DEFAULT_IRIS_DEPTH, DEFAULT_IRIS_RADIUS, DEFAULT_PUPIL, Eye, EyeAt, MAX_EYES,
        MAX_IRIS_CONCAVITY, MAX_PUPIL_WAVES,
    };
    let map = match given {
        None | Some(Value::Nil) => return Ok(None),
        Some(Value::Map(map)) => map,
        Some(other) => {
            return Err(format!(
                "a material's :eye is a map of its eyes' optics ({{:eyes [{{:centre :axis :iris-uv}} …] :iris-uv-radius r …}}), not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    let print = |value: Value| crate::syntax::printer::print(heap, value);
    let is_number = |candidate: Value| {
        matches!(
            candidate,
            Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_)
        )
    };
    // `count` finite numbers, or none
    let numbers = |given: Value, count: usize| -> Option<Vec<f32>> {
        match given {
            Value::Vector(id) if heap.vector(id).len() == count => heap
                .vector(id)
                .iter()
                .map(|item| Some(num(*item)).filter(|value| is_number(*item) && value.is_finite()))
                .collect(),
            _ => None,
        }
    };
    let direction = |within, key: &str, whose: &str| -> Result<Option<[f32; 3]>, String> {
        match heap.map_get(within, value::kw(key)) {
            None | Some(Value::Nil) => Ok(None),
            Some(given) => match numbers(given, 3) {
                Some(values) => {
                    let length = values.iter().map(|value| value * value).sum::<f32>().sqrt();
                    if length > 1e-6 {
                        Ok(Some([
                            values[0] / length,
                            values[1] / length,
                            values[2] / length,
                        ]))
                    } else {
                        Err(format!(
                            "{whose} :{key} is a direction [x y z], not {}: it has no length",
                            print(given)
                        ))
                    }
                }
                None => Err(format!(
                    "{whose} :{key} is a direction [x y z], not {}",
                    print(given)
                )),
            },
        }
    };
    // a number above `least` and at most `most`, or the default when the key is absent
    let sized =
        |key: &str, least: f32, most: f32, default: f32, what: &str| -> Result<f32, String> {
            match heap.map_get(map, value::kw(key)) {
                None | Some(Value::Nil) => Ok(default),
                Some(given) if is_number(given) && num(given) > least && num(given) <= most => {
                    Ok(num(given))
                }
                Some(given) => Err(format!(
                    "an :eye's :{key} is {what}, a number above {least} and at most {most}, not {}",
                    print(given)
                )),
            }
        };
    let entries = match heap.map_get(map, value::kw("eyes")) {
        Some(Value::Vector(id)) if (1..=MAX_EYES).contains(&heap.vector(id).len()) => {
            heap.vector(id)
        }
        other => {
            return Err(format!(
                "an :eye's :eyes is a vector of one or two eyes, each {{:centre [x y z] :axis [x y z] :iris-uv [u v]}}, not {}",
                other.map_or_else(|| "nothing".to_string(), print)
            ));
        }
    };
    let eyes = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let whose = format!("eye {index}'s");
            let Value::Map(entry_map) = *entry else {
                return Err(format!(
                    "eye {index} is a map {{:centre [x y z] :axis [x y z] :iris-uv [u v]}}, not {}",
                    print(*entry)
                ));
            };
            let place = |key: &str, count: usize, what: &str| -> Result<Vec<f32>, String> {
                match heap.map_get(entry_map, value::kw(key)) {
                    Some(given) => numbers(given, count)
                        .ok_or_else(|| format!("{whose} :{key} is {what}, not {}", print(given))),
                    None => Err(format!("{whose} :{key} is missing: {what}")),
                }
            };
            let centre = place(
                "centre",
                3,
                "the eyeball's centre in the mesh at rest, [x y z]",
            )?;
            let iris_uv = place(
                "iris-uv",
                2,
                "where the middle of its iris is in the base texture, [u v]",
            )?;
            let Some(axis) = direction(entry_map, "axis", &whose)? else {
                return Err(format!(
                    "{whose} :axis is missing: the direction it looks along in the mesh at rest, [x y z]"
                ));
            };
            // its own pupil (ADR-835): its size against the material's, its middle's offset in
            // iris radii, its outline's waves
            let pupil_scale = match heap.map_get(entry_map, value::kw("pupil-scale")) {
                None | Some(Value::Nil) => 1.0,
                Some(given) if is_number(given) && (0.5..=1.5).contains(&num(given)) => num(given),
                Some(given) => {
                    return Err(format!(
                        "{whose} :pupil-scale is its pupil's size against the material's :pupil, a number from 0.5 to 1.5, not {}",
                        print(given)
                    ));
                }
            };
            let pupil_offset = match heap.map_get(entry_map, value::kw("pupil-offset")) {
                None | Some(Value::Nil) => [0.0, 0.0],
                Some(given) => match numbers(given, 2) {
                    Some(pair) if pair.iter().all(|share| share.abs() <= 0.3) => [pair[0], pair[1]],
                    _ => {
                        return Err(format!(
                            "{whose} :pupil-offset is [across up], where its pupil's middle is from the iris's in iris radii, each at most 0.3 either way, not {}",
                            print(given)
                        ));
                    }
                },
            };
            let mut pupil_waves = [[0.0f32; 3]; MAX_PUPIL_WAVES];
            match heap.map_get(entry_map, value::kw("pupil-waves")) {
                None | Some(Value::Nil) => {}
                Some(Value::Vector(waves_id)) if heap.vector(waves_id).len() <= MAX_PUPIL_WAVES => {
                    for (slot, wave) in heap.vector(waves_id).iter().enumerate() {
                        match numbers(*wave, 3) {
                            Some(found)
                                if found[0].fract() == 0.0
                                    && (1.0..=12.0).contains(&found[0])
                                    && found[1].abs() <= 0.2 =>
                            {
                                pupil_waves[slot] = [found[0], found[1], found[2]];
                            }
                            _ => {
                                return Err(format!(
                                    "{whose} :pupil-waves' wave {slot} is [turns depth phase]: turns a whole number from 1 to 12, depth a share of the pupil's radius at most 0.2 either way, phase in radians, not {}",
                                    print(*wave)
                                ));
                            }
                        }
                    }
                }
                Some(given) => {
                    return Err(format!(
                        "{whose} :pupil-waves is a vector of at most {MAX_PUPIL_WAVES} waves [turns depth phase], its pupil's outline out of round, not {}",
                        print(given)
                    ));
                }
            }
            Ok(EyeAt {
                centre: [centre[0], centre[1], centre[2]],
                axis,
                iris_uv: [iris_uv[0], iris_uv[1]],
                pupil_scale,
                pupil_offset,
                pupil_waves,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let up = direction(map, "up", "an :eye's")?.unwrap_or([0.0, 1.0, 0.0]);
    if let Some(index) = eyes.iter().position(|eye| {
        (eye.axis[0] * up[0] + eye.axis[1] * up[1] + eye.axis[2] * up[2]).abs() > 0.999
    }) {
        return Err(format!(
            "an :eye's :up runs along eye {index}'s :axis: it is the direction that is up in the iris's texture, across the axis"
        ));
    }
    let radius = sized(
        "radius",
        0.0,
        1.0e6,
        DEFAULT_EYE_RADIUS,
        "the eyeball's radius",
    )?;
    let iris_radius = sized(
        "iris-radius",
        0.0,
        1.0e6,
        DEFAULT_IRIS_RADIUS,
        "the iris's radius",
    )?;
    let cornea_radius = sized(
        "cornea-radius",
        0.0,
        1.0e6,
        DEFAULT_CORNEA_RADIUS,
        "the radius of the cornea's curve",
    )?;
    if iris_radius >= radius || iris_radius >= cornea_radius {
        return Err(format!(
            "an :eye's :iris-radius ({iris_radius}) is under its :radius ({radius}) and its :cornea-radius ({cornea_radius}): the cornea is a cap through the iris's edge on the eyeball"
        ));
    }
    let iris_depth = sized(
        "iris-depth",
        0.0,
        1.0e6,
        DEFAULT_IRIS_DEPTH,
        "how far the iris lies under the cornea's top",
    )?;
    let ior = match heap.map_get(map, value::kw("ior")) {
        None | Some(Value::Nil) => DEFAULT_EYE_IOR,
        Some(given) if is_number(given) && (1.0..=3.0).contains(&num(given)) => num(given),
        Some(given) => {
            return Err(format!(
                "an :eye's :ior is the refractive index its cornea bends light by, a number from 1 (not at all) to 3, not {}",
                print(given)
            ));
        }
    };
    let pupil = match heap.map_get(map, value::kw("pupil")) {
        None | Some(Value::Nil) => DEFAULT_PUPIL,
        Some(given) if is_number(given) && (0.0..=1.0).contains(&num(given)) => num(given),
        Some(given) => {
            return Err(format!(
                "an :eye's :pupil is the pupil's radius as a share of the iris's, a number from 0 (none drawn) to 1, not {}",
                print(given)
            ));
        }
    };
    let concavity = match heap.map_get(map, value::kw("concavity")) {
        None | Some(Value::Nil) => DEFAULT_IRIS_CONCAVITY,
        Some(given) if is_number(given) && (0.0..=MAX_IRIS_CONCAVITY).contains(&num(given)) => {
            num(given)
        }
        Some(given) => {
            return Err(format!(
                "an :eye's :concavity is how steeply the iris, lit as a shallow bowl, slopes up at its edge, a number from 0 (lit flat) to {MAX_IRIS_CONCAVITY}, not {}",
                print(given)
            ));
        }
    };
    let iris_uv_radius = match heap.map_get(map, value::kw("iris-uv-radius")) {
        Some(given) if is_number(given) && num(given) > 0.0 && num(given) <= 1.0 => num(given),
        other => {
            return Err(format!(
                "an :eye's :iris-uv-radius is how far the iris's edge is from its middle in the base texture, a number above 0 and at most 1, not {}",
                other.map_or_else(|| "nothing".to_string(), print)
            ));
        }
    };
    // `:limbus [strength width]`: the dark ring where iris meets white (strength 0 … 1, width in
    // iris radii, above 0 and at most 1), or the defaults
    let (limbus, limbus_width) = match heap.map_get(map, value::kw("limbus")) {
        None | Some(Value::Nil) => (
            crate::host::gui::mesh::DEFAULT_LIMBUS,
            crate::host::gui::mesh::DEFAULT_LIMBUS_WIDTH,
        ),
        Some(Value::Vector(pair_id))
            if heap.vector(pair_id).len() == 2
                && heap.vector(pair_id).iter().all(|item| is_number(*item))
                && (0.0..=1.0).contains(&num(heap.vector(pair_id)[0]))
                && num(heap.vector(pair_id)[1]) > 0.0
                && num(heap.vector(pair_id)[1]) <= 1.0 =>
        {
            (num(heap.vector(pair_id)[0]), num(heap.vector(pair_id)[1]))
        }
        Some(given) => {
            return Err(format!(
                "an :eye's :limbus is [strength width], how dark the ring where iris meets white is (0 … 1) and how wide (iris radii, above 0 and at most 1), not {}",
                print(given)
            ));
        }
    };
    // `:pupil-ruff`: the pupillary ruff's width in iris radii (ADR-835), 0 … 0.2
    let pupil_ruff = match heap.map_get(map, value::kw("pupil-ruff")) {
        None | Some(Value::Nil) => crate::host::gui::mesh::DEFAULT_PUPIL_RUFF,
        Some(given) if is_number(given) && (0.0..=0.2).contains(&num(given)) => num(given),
        Some(given) => {
            return Err(format!(
                "an :eye's :pupil-ruff is how wide the dark frill round its pupil's edge is, in iris radii, a number from 0 (none) to 0.2, not {}",
                print(given)
            ));
        }
    };
    Ok(Some(Eye {
        pupil_ruff,
        eyes,
        up,
        radius,
        iris_radius,
        cornea_radius,
        iris_depth,
        ior,
        iris_uv_radius,
        pupil,
        concavity,
        limbus,
        limbus_width,
    }))
}

/// A scene spec's `:lights` (absent or nil: none) read into `mesh::Light`s, or why they are
/// not lights: not a vector, more than `MAX_LIGHTS`, a light that is not one ([`light_spec`]),
/// more than `MAX_SHADOWS` shadowed, or shadow maps past `MAX_SHADOW_TEXELS` together as the
/// two map arrays hold them (`ShadowArrays::texels`, ADR-800).
fn lights_spec(
    heap: &Heap,
    given: Option<Value>,
    num: &dyn Fn(Value) -> f32,
) -> Result<Vec<crate::host::gui::mesh::Light>, String> {
    use crate::host::gui::mesh::{MAX_LIGHTS, MAX_SHADOW_TEXELS, MAX_SHADOWS, ShadowArrays};
    let id = match given {
        None | Some(Value::Nil) => return Ok(Vec::new()),
        Some(Value::Vector(id)) => id,
        Some(other) => {
            return Err(format!(
                ":lights is a vector of light maps, not {}",
                crate::syntax::printer::print(heap, other)
            ));
        }
    };
    let entries = heap.vector(id);
    if entries.len() > MAX_LIGHTS {
        return Err(format!(
            "{} :lights is more than the {MAX_LIGHTS} a scene lights with",
            entries.len()
        ));
    }
    let lights = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            light_spec(heap, *entry, num).map_err(|why| format!("light {index}: {why}"))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let shadowed: Vec<_> = lights
        .iter()
        .filter(|light| light.shadow.is_some())
        .collect();
    if shadowed.len() > MAX_SHADOWS {
        return Err(format!(
            "{} lights cast shadows, more than the {MAX_SHADOWS} a scene may have",
            shadowed.len()
        ));
    }
    // the GPU target keeps the maps in two arrays (ADR-800): the largest maps' at their size,
    // every smaller map as a layer as big as the largest of those
    let resolutions: Vec<u32> = shadowed
        .iter()
        .filter_map(|light| {
            let shadow = light.shadow.as_ref()?;
            Some(std::iter::repeat_n(shadow.resolution, light.shadow_views()))
        })
        .flatten()
        .collect();
    let arrays = ShadowArrays::of(&resolutions);
    let texels = arrays.texels();
    if texels > MAX_SHADOW_TEXELS {
        let [large, small] = arrays.sides;
        let [in_large, in_small] = arrays.layers;
        let maps_of = |count: u32, side: u32| {
            let plural = if count == 1 { "" } else { "s" };
            format!("{count} map{plural} of {side}²")
        };
        let maps = if in_small == 0 {
            maps_of(in_large, large)
        } else {
            format!(
                "{} and {}",
                maps_of(in_large, large),
                maps_of(in_small, small)
            )
        };
        return Err(format!(
            "the shadow maps need {texels} texels together ({maps}), more than \
             {MAX_SHADOW_TEXELS} (a point light's shadow is 6 maps): lower a :resolution"
        ));
    }
    Ok(lights)
}

/// One `:lights` entry read into a `mesh::Light` (ADR-788), or why it is not one. Its keys
/// say its kind: `:position` and `:cone` a spot, `:position` alone a point light, neither a
/// directional light; a key that kind does not take is refused, as is a value of the wrong
/// shape.
///
/// - directional: `{:direction [x y z] :color [r g b] :shadow …}`, `:direction` required, the
///   way the light travels.
/// - point: `{:position [x y z] :color [r g b] :range r :shadow …}`.
/// - spot: `{:position [x y z] :direction [x y z] :color [r g b] :range r :cone [inner outer]
///   :shadow …}`, the half-angles in radians, `0 ≤ inner ≤ outer < π/2`.
///
/// `:color` (linear, 0 or more; white by default) is a point or spot light's light 1 m away.
/// `:size` (a point or spot light's diameter, metres) or `:angle` (a directional light's apparent
/// diameter, radians), 0 or more, softens its shadow by distance (ADR-793). A `:shape :rect`
/// takes no `:size`: its `:extent` is its face, which softens its shadow as the disc of its area
/// (ADR-959).
/// `:range` (above 0) windows its falloff to nothing there. `:shadow` is `true`, `false` or a
/// map of `:resolution` (texels, 16 … 4096), `:bias` and `:normal-bias` (texels, 0 or more),
/// `:softness` (metres, 0 or more: the radius its edge is filtered over at the receiver; with
/// a `:size` or `:angle`, the most its penumbra grows to),
/// for a directional light `:extent` (metres, above 0) and `:center [x y z]`, or (ADR-899)
/// `:cascades` (1 … `MAX_CASCADES` maps along the camera's view, not with `:extent` or
/// `:center`), `:split` (0 … 1, where they are cut, with cascades) and `:distance` (metres, above
/// 0: how far from the camera they reach), for a spot or point light `:near` (metres, above 0).
/// ADR-959: the size a `:shape :rect` light's shadow is softened by, from its sides: the
/// diameter of the disc of the same area, which lets through as much of the light past an edge
/// on the mean (the shadow filter takes a light as round).
pub(crate) fn rect_size(width: f32, height: f32) -> f32 {
    2.0 * (width * height / std::f32::consts::PI).sqrt()
}

fn light_spec(
    heap: &Heap,
    given: Value,
    num: &dyn Fn(Value) -> f32,
) -> Result<crate::host::gui::mesh::Light, String> {
    use crate::host::gui::mesh::{
        EmitterShape, Light, LightKind, LightShape, MAX_CASCADES, MAX_SHADOW_SIDE, MIN_SHADOW_SIDE,
        Shadow,
    };
    let shown = |value: Value| crate::syntax::printer::print(heap, value);
    let Value::Map(map) = given else {
        return Err(format!("a light is a map, not {}", shown(given)));
    };
    let get = |within, key: &str| heap.map_get(within, value::kw(key));
    let number = |value: Value| match value {
        Value::Int(_) | Value::Float(_) | Value::Ratio(_) | Value::Decimal(_) => {
            Some(num(value)).filter(|number| number.is_finite())
        }
        _ => None,
    };
    let numbers = |key: &str, value: Value, count: usize| -> Result<Vec<f32>, String> {
        let parsed = match value {
            Value::Vector(id) if heap.vector(id).len() == count => heap
                .vector(id)
                .iter()
                .map(|item| number(*item))
                .collect::<Option<Vec<f32>>>(),
            _ => None,
        };
        parsed.ok_or_else(|| format!(":{key} is {count} numbers, not {}", shown(value)))
    };
    let triple = |key: &str, value: Value| {
        numbers(key, value, 3).map(|values| [values[0], values[1], values[2]])
    };
    let positive = |key: &str, value: Value| match number(value) {
        Some(amount) if amount > 0.0 => Ok(amount),
        _ => Err(format!(":{key} is a number above 0, not {}", shown(value))),
    };
    let kind = match (get(map, "position").is_some(), get(map, "cone").is_some()) {
        (false, _) => LightKind::Directional,
        (true, true) => LightKind::Spot,
        (true, false) => LightKind::Point,
    };
    let (name, takes): (&str, &[&str]) = match kind {
        LightKind::Directional => (
            "a directional light",
            &["direction", "color", "angle", "shadow", "shape"],
        ),
        LightKind::Point => (
            "a point light",
            &["position", "color", "range", "size", "shadow", "shape"],
        ),
        LightKind::Spot => (
            "a spot light",
            &[
                "position",
                "direction",
                "color",
                "range",
                "cone",
                "size",
                "shadow",
                "shape",
                "extent",
                "up",
            ],
        ),
    };
    let mut light = Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0]);
    light.kind = kind;
    let mut has_direction = false;
    // the shape glossy surfaces show it as (ADR-795), put together after every key is read
    let mut shape = None;
    let mut extent = None;
    let mut up = None;
    let mut size_given = false;
    for (key, value) in heap.map_entries(map) {
        let key_name = match key {
            Value::Keyword(symbol) => value::symbol_name_ref(symbol),
            _ => "",
        };
        if !takes.contains(&key_name) {
            let hint = match (kind, key_name) {
                (LightKind::Point, "direction") => " (give it a :cone to make it a spot)",
                (LightKind::Directional, "range" | "cone") => {
                    " (give it a :position to make it a point or spot light)"
                }
                (LightKind::Directional, "size") => {
                    " (a directional light's size is its :angle, in radians)"
                }
                (_, "angle") => " (a point or spot light's size is its :size, in metres)",
                (_, "extent" | "up") => " (a :shape :rect's, which only a spot light takes)",
                _ => "",
            };
            return Err(format!(
                "{name} has no {}{hint}; it takes {}",
                shown(key),
                takes
                    .iter()
                    .map(|key| format!(":{key}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
        match key_name {
            "direction" => {
                let direction = triple("direction", value)?;
                if direction.iter().all(|axis| *axis == 0.0) {
                    return Err(":direction must not be [0 0 0]".to_string());
                }
                light.direction = direction;
                has_direction = true;
            }
            "position" => light.position = triple("position", value)?,
            "color" => {
                let color = triple("color", value)?;
                if color.iter().any(|channel| *channel < 0.0) {
                    return Err(format!(":color is 0 or more, not {}", shown(value)));
                }
                light.color = color;
            }
            "range" => light.range = positive("range", value)?,
            "shape" => shape = Some(emitter_shape(heap, value)?),
            "extent" => {
                let sides = numbers("extent", value, 2)?;
                if sides.iter().any(|side| *side <= 0.0) {
                    return Err(format!(
                        ":extent is [width height], metres above 0, not {}",
                        shown(value)
                    ));
                }
                extent = Some([sides[0], sides[1]]);
            }
            "up" => {
                let heading = triple("up", value)?;
                if heading.iter().all(|axis| *axis == 0.0) {
                    return Err(":up must not be [0 0 0]".to_string());
                }
                up = Some(heading);
            }
            "size" | "angle" => {
                size_given = true;
                light.size = number(value)
                    .filter(|amount| *amount >= 0.0)
                    .ok_or_else(|| {
                        format!(
                            ":{key_name} is 0 or more {}, not {}",
                            if key_name == "size" {
                                "metres"
                            } else {
                                "radians"
                            },
                            shown(value)
                        )
                    })?;
            }
            "cone" => {
                let cone = numbers("cone", value, 2)?;
                if !(0.0 <= cone[0] && cone[0] <= cone[1] && cone[1] < std::f32::consts::FRAC_PI_2)
                {
                    return Err(format!(
                        ":cone is [inner outer] half-angles in radians, 0 ≤ inner ≤ outer < π/2, not {}",
                        shown(value)
                    ));
                }
                light.cone = [cone[0], cone[1]];
            }
            _ => {
                // "shadow"
                light.shadow = match value {
                    Value::Bool(false) | Value::Nil => None,
                    Value::Bool(true) => Some(Shadow::default()),
                    Value::Map(options) => {
                        let mut shadow = Shadow::default();
                        let directional = kind == LightKind::Directional;
                        for (option, setting) in heap.map_entries(options) {
                            let option_name = match option {
                                Value::Keyword(symbol) => value::symbol_name_ref(symbol),
                                _ => "",
                            };
                            match (option_name, directional) {
                                ("resolution", _) => {
                                    shadow.resolution = match setting {
                                        Value::Int(side)
                                            if (i64::from(MIN_SHADOW_SIDE)
                                                ..=i64::from(MAX_SHADOW_SIDE))
                                                .contains(&side) =>
                                        {
                                            side as u32
                                        }
                                        _ => {
                                            return Err(format!(
                                                ":shadow :resolution is a whole number of texels, {MIN_SHADOW_SIDE} … {MAX_SHADOW_SIDE}, not {}",
                                                shown(setting)
                                            ));
                                        }
                                    }
                                }
                                ("bias" | "normal-bias", _) => {
                                    let amount = number(setting)
                                        .filter(|amount| *amount >= 0.0)
                                        .ok_or_else(|| {
                                            format!(
                                                ":shadow :{option_name} is 0 or more texels, not {}",
                                                shown(setting)
                                            )
                                        })?;
                                    if option_name == "bias" {
                                        shadow.bias = amount;
                                    } else {
                                        shadow.normal_bias = amount;
                                    }
                                }
                                ("extent", true) => {
                                    shadow.extent = Some(positive("extent", setting)?)
                                }
                                ("center", true) => {
                                    shadow.center = Some(triple("center", setting)?)
                                }
                                ("near", false) => shadow.near = positive("near", setting)?,
                                ("cascades", true) => {
                                    shadow.cascades = match setting {
                                        Value::Int(count)
                                            if (1..=i64::from(MAX_CASCADES)).contains(&count) =>
                                        {
                                            count as u32
                                        }
                                        _ => {
                                            return Err(format!(
                                                ":shadow :cascades is a whole number, 1 … {MAX_CASCADES}, not {}",
                                                shown(setting)
                                            ));
                                        }
                                    }
                                }
                                ("split", true) => {
                                    shadow.split = number(setting)
                                        .filter(|split| (0.0..=1.0).contains(split))
                                        .ok_or_else(|| {
                                            format!(
                                                ":shadow :split is 0 (even slices) … 1 (logarithmic), not {}",
                                                shown(setting)
                                            )
                                        })?
                                }
                                ("distance", true) => {
                                    shadow.distance = Some(positive("distance", setting)?)
                                }
                                ("softness", _) => {
                                    shadow.softness = number(setting)
                                        .filter(|amount| *amount >= 0.0 && amount.is_finite())
                                        .ok_or_else(|| {
                                            format!(
                                                ":shadow :softness is 0 or more metres, not {}",
                                                shown(setting)
                                            )
                                        })?
                                }
                                _ => {
                                    return Err(format!(
                                        "{name}'s :shadow has no {}; it takes :resolution :bias :normal-bias :softness {}",
                                        shown(option),
                                        if directional {
                                            ":extent :center :cascades :split :distance"
                                        } else {
                                            ":near"
                                        }
                                    ));
                                }
                            }
                        }
                        // (ADR-899: cascades follow the camera, a fixed box does not; one map
                        // takes no slices)
                        if shadow.cascades > 1
                            && (shadow.extent.is_some() || shadow.center.is_some())
                        {
                            return Err(
                                ":shadow :cascades follow the camera and take no :extent or :center (a fixed box): drop one"
                                    .to_string(),
                            );
                        }
                        let sliced = heap.map_get(options, value::kw("split")).is_some()
                            || heap.map_get(options, value::kw("distance")).is_some();
                        if shadow.cascades == 1 && sliced {
                            return Err(
                                ":shadow :split and :distance cut :cascades; give :cascades 2 … 4"
                                    .to_string(),
                            );
                        }
                        Some(shadow)
                    }
                    other => {
                        return Err(format!(
                            ":shadow is true, false or a map of options, not {}",
                            shown(other)
                        ));
                    }
                };
            }
        }
    }
    if kind != LightKind::Point && !has_direction {
        return Err(format!("{name} needs a :direction"));
    }
    // a shape needs the size it is drawn at, and only the kind of light that can have it
    let is_rect = shape == Some(EmitterShape::Rect);
    if !is_rect && (extent.is_some() || up.is_some()) {
        return Err(":extent and :up are a :shape :rect's".to_string());
    }
    // (ADR-959: a light is one face, which both painters light from: a rectangle's shadow is
    // its own, so it takes no :size beside it, which once softened the GPU's shadows as a 2 m
    // light while the path tracer lit from a 55 × 40 cm one)
    // (a rectangle with no :extent is told so first, below)
    if is_rect && size_given && extent.is_some() {
        return Err(
            "a :shape :rect is as big as its :extent, which softens its shadow too: drop its :size"
                .to_string(),
        );
    }
    if let (true, Some([width, height])) = (is_rect, extent) {
        light.size = rect_size(width, height);
    }
    if let Some(shape) = shape {
        match (kind, shape) {
            (LightKind::Directional, EmitterShape::Rect) => {
                return Err(
                    "a directional light's :shape is a :disc (or :sphere) of its :angle, not :rect"
                        .to_string(),
                );
            }
            (LightKind::Point, EmitterShape::Disc | EmitterShape::Rect) => {
                return Err(
                    "a point light's :shape is :sphere; a :disc or :rect faces a :direction (give it a :cone to make it a spot)"
                        .to_string(),
                );
            }
            (_, EmitterShape::Rect) if extent.is_none() => {
                return Err(
                    ":shape :rect needs an :extent [width height], metres above 0".to_string(),
                );
            }
            (LightKind::Directional, _) if light.size <= 0.0 => {
                return Err(
                    "a directional light's :shape is as big as its :angle, radians above 0: give it one"
                        .to_string(),
                );
            }
            (_, EmitterShape::Disc | EmitterShape::Sphere) if light.size <= 0.0 => {
                return Err(format!(
                    ":shape {} is as big as the light's :size, its diameter in metres above 0: give it one",
                    if shape == EmitterShape::Disc {
                        ":disc"
                    } else {
                        ":sphere"
                    }
                ));
            }
            _ => {}
        }
        light.shape = Some(LightShape {
            shape,
            extent: extent.unwrap_or([0.0, 0.0]),
            up: up.unwrap_or([0.0, 1.0, 0.0]),
        });
    }
    Ok(light)
}

/// A byte-valued key of a `%gui-mesh` spec: its bytes, or none when the key is absent or nil.
fn mesh_bytes(
    heap: &mut Heap,
    map: crate::core::value::MapId,
    key: &str,
) -> Result<Vec<u8>, LispError> {
    match heap.map_get(map, value::kw(key)) {
        None | Some(Value::Nil) => Ok(Vec::new()),
        Some(given) => collect_bytes("%gui-mesh", given, heap),
    }
}

/// A mesh's `:mush-joints` (ADR-951) as f32 bytes, one a joint: given as a vector of numbers, the
/// game's way, or as f32 bytes; empty without it.
fn mush_joint_bytes(heap: &mut Heap, map: crate::core::value::MapId) -> Result<Vec<u8>, LispError> {
    match heap.map_get(map, value::kw("mush-joints")) {
        Some(Value::Vector(id)) => heap
            .vector(id)
            .to_vec()
            .into_iter()
            .map(|strength| {
                num_to_f64(heap, "%gui-mesh :mush-joints", strength)
                    .map(|value| (value as f32).to_le_bytes())
            })
            .collect::<Result<Vec<[u8; 4]>, LispError>>()
            .map(|words| words.concat()),
        _ => mesh_bytes(heap, map, "mush-joints"),
    }
}

/// A sparse morph target's vertex list under `key` as u32 bytes, whatever width the spec says
/// it holds them at (`type_key`: `:u8`, `:u16` or `:u32`, the default), as a glTF sparse
/// accessor's indices come: a loader hands them on as the file has them and they are widened
/// here, not a value at a time in the language. Empty without the key.
fn mesh_vertex_list(
    heap: &mut Heap,
    map: crate::core::value::MapId,
    key: &str,
    type_key: &str,
) -> Result<Vec<u8>, LispError> {
    let given = mesh_bytes(heap, map, key)?;
    let width = match heap.map_get(map, value::kw(type_key)) {
        None | Some(Value::Nil) => 4,
        Some(Value::Keyword(name)) => match value::symbol_name_ref(name) {
            "u8" => 1,
            "u16" => 2,
            "u32" => 4,
            other => {
                return Err(LispError::runtime(format!(
                    "%gui-mesh: :{type_key} must be :u8, :u16 or :u32, got :{other}"
                )));
            }
        },
        Some(other) => {
            return Err(LispError::wrong_type(
                heap,
                "%gui-mesh",
                "a vertex type keyword (:u8, :u16 or :u32)",
                other,
            ));
        }
    };
    if width == 4 {
        return Ok(given);
    }
    if !given.len().is_multiple_of(width) {
        return Err(LispError::runtime(format!(
            "%gui-mesh: :{key} of {} bytes is not whole :{type_key} vertices",
            given.len()
        )));
    }
    Ok(given
        .chunks_exact(width)
        .flat_map(|narrow| {
            let mut word = [0u8; 4];
            word[..width].copy_from_slice(narrow);
            word
        })
        .collect())
}

/// `(%gui-mesh id handle spec)` — keep the mesh `spec` describes under `handle` for window
/// `id`'s `[:scene …]` ops (ADR-786). Its attributes are little-endian bytes as a glTF buffer
/// holds them: `:positions` (3 f32 a vertex, required), `:normals` (3 f32), `:uvs` (2 f32),
/// `:tangents` (4 f32), `:joints` (4 a vertex, `:joint-type :u8` or `:u16`), `:weights`
/// (4 f32), `:indices` (`:index-type :u16` or `:u32`) and `:morphs`, a vector of
/// `{:positions bytes :normals bytes}`, each every vertex or sparse (`:vertices`, and
/// `:normal-vertices` when its normals list their own; `:vertex-type` and `:normal-vertex-type`
/// `:u8`, `:u16` or `:u32`, the default). Validated here, so a mesh that lies about its counts
/// is a clean error, never a draw that reads past its data. The handle is the caller's
/// (`gui/mesh` allocates it). Returns nil.
pub(in crate::builtins) fn gui_mesh(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-mesh", arg(args, 0))?;
    let requested = expect_int(heap, "%gui-mesh", arg(args, 1))?;
    let Ok(handle) = u32::try_from(requested) else {
        return Err(LispError::runtime(format!(
            "%gui-mesh: mesh handle must be a non-negative int, got {requested}"
        )));
    };
    let Value::Map(map) = arg(args, 2) else {
        return Err(LispError::wrong_type(
            heap,
            "%gui-mesh",
            "a mesh spec map",
            arg(args, 2),
        ));
    };
    let mesh = mesh_of_spec(heap, map)?;
    crate::host::gui::mesh(id, handle, std::sync::Arc::new(mesh)).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// The mesh a `%gui-mesh` spec map describes, checked and unpacked (ADR-786).
fn mesh_of_spec(
    heap: &mut Heap,
    map: crate::core::value::MapId,
) -> Result<crate::host::gui::mesh::Mesh, LispError> {
    let keyword_is = |heap: &Heap, key: &str, wanted: &str| matches!(heap.map_get(map, value::kw(key)), Some(Value::Keyword(found)) if value::symbol_name_ref(found) == wanted);
    let joints_wide = keyword_is(heap, "joint-type", "u16");
    let indices_wide = keyword_is(heap, "index-type", "u32");
    let mut parts = crate::host::gui::mesh::MeshParts {
        positions: mesh_bytes(heap, map, "positions")?,
        normals: mesh_bytes(heap, map, "normals")?,
        uvs: mesh_bytes(heap, map, "uvs")?,
        uvs2: mesh_bytes(heap, map, "uvs2")?,
        loose_weight: mesh_bytes(heap, map, "loose-weight")?,
        standoff: mesh_bytes(heap, map, "standoff")?,
        cover: mesh_bytes(heap, map, "cover")?,
        push_colliders: mesh_bytes(heap, map, "push-colliders")?,
        tangents: mesh_bytes(heap, map, "tangents")?,
        joints: mesh_bytes(heap, map, "joints")?,
        joints_wide,
        weights: mesh_bytes(heap, map, "weights")?,
        joints1: mesh_bytes(heap, map, "joints1")?,
        weights1: mesh_bytes(heap, map, "weights1")?,
        indices: mesh_bytes(heap, map, "indices")?,
        indices_wide,
        morphs: Vec::new(),
        morph_vertices: Vec::new(),
        morph_normal_vertices: Vec::new(),
        softness: mesh_bytes(heap, map, "softness")?,
        strand: mesh_bytes(heap, map, "strand")?,
        visibility: mesh_bytes(heap, map, "visibility")?,
        centres: mesh_bytes(heap, map, "centres")?,
        // (each vertex's skin under it, for a garment carried by it, ADR-846)
        skin_vertices: mesh_bytes(heap, map, "skin-vertices")?,
        skin_bary: mesh_bytes(heap, map, "skin-bary")?,
        skin_vertex_count: match heap.map_get(map, value::kw("skin-vertex-count")) {
            Some(Value::Int(count)) if count >= 0 => Some(count as u32),
            _ => None,
        },
        // (its base mesh's cage and each joint's Delta Mush strength, ADR-951)
        cage_parents: mesh_bytes(heap, map, "cage-parents")?,
        cage_shares: mesh_bytes(heap, map, "cage-shares")?,
        mush_joints: mush_joint_bytes(heap, map)?,
    };
    if let Some(Value::Vector(morphs)) = heap.map_get(map, value::kw("morphs")) {
        let targets = heap.vector(morphs).to_vec();
        for target in targets {
            let Value::Map(target) = target else {
                return Err(LispError::wrong_type(
                    heap,
                    "%gui-mesh",
                    "a morph target map",
                    target,
                ));
            };
            let positions = mesh_bytes(heap, target, "positions")?;
            let normals = mesh_bytes(heap, target, "normals")?;
            // (sparse: its vertices, the offsets one a listed vertex; its normals' own
            // vertices when the file lists them apart: each list at the width it is held)
            let vertices = mesh_vertex_list(heap, target, "vertices", "vertex-type")?;
            let normal_vertices =
                mesh_vertex_list(heap, target, "normal-vertices", "normal-vertex-type")?;
            if vertices.is_empty() && !normal_vertices.is_empty() {
                return Err(LispError::runtime(
                    "%gui-mesh: a morph target with :normal-vertices needs :vertices too"
                        .to_string(),
                ));
            }
            parts.morph_vertices.push(vertices);
            parts.morph_normal_vertices.push(normal_vertices);
            parts.morphs.push((positions, normals));
        }
    }
    crate::host::gui::mesh::Mesh::from_parts(parts)
        .map_err(|why| LispError::runtime(format!("%gui-mesh: {why}")))
}

/// `(%gui-posed-positions spec palette)` — the vertices of the mesh `spec` describes (as
/// `%gui-mesh` takes it; its `:centres` if given) posed by `palette` (16 numbers a joint, a vector
/// or f32 bytes) exactly as the CPU painter skins them (`mesh::skin_matrix`, ADR-814), no morphs:
/// little-endian f32 bytes, three a vertex. For probes that measure skinning; nothing is drawn.
pub(in crate::builtins) fn gui_posed_positions(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let Value::Map(map) = arg(args, 0) else {
        return Err(LispError::wrong_type(
            heap,
            "%gui-posed-positions",
            "a mesh spec map",
            arg(args, 0),
        ));
    };
    let palette: Vec<f32> = match arg(args, 1) {
        Value::Vector(numbers_id) => heap
            .vector(numbers_id)
            .iter()
            .map(|item| match item {
                Value::Int(n) => *n as f32,
                Value::Float(f) => *f as f32,
                _ => 0.0,
            })
            .collect(),
        Value::Bytes(bytes_id) => heap
            .bytes(bytes_id)
            .as_bytes()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word))
            .collect(),
        other => {
            return Err(LispError::wrong_type(
                heap,
                "%gui-posed-positions",
                "a palette (a vector of numbers or f32 bytes)",
                other,
            ));
        }
    };
    let palette = &palette[..palette.len() / 16 * 16];
    let keyword_is = |heap: &Heap, key: &str, wanted: &str| matches!(heap.map_get(map, value::kw(key)), Some(Value::Keyword(found)) if value::symbol_name_ref(found) == wanted);
    let parts = crate::host::gui::mesh::MeshParts {
        positions: mesh_bytes(heap, map, "positions")?,
        joints: mesh_bytes(heap, map, "joints")?,
        joints_wide: keyword_is(heap, "joint-type", "u16"),
        weights: mesh_bytes(heap, map, "weights")?,
        joints1: mesh_bytes(heap, map, "joints1")?,
        weights1: mesh_bytes(heap, map, "weights1")?,
        indices: mesh_bytes(heap, map, "indices")?,
        indices_wide: keyword_is(heap, "index-type", "u32"),
        centres: mesh_bytes(heap, map, "centres")?,
        ..crate::host::gui::mesh::MeshParts::default()
    };
    let mesh = crate::host::gui::mesh::Mesh::from_parts(parts)
        .map_err(|why| LispError::runtime(format!("%gui-posed-positions: {why}")))?;
    let rotations =
        (!mesh.centres.is_empty()).then(|| crate::host::gui::mesh::joint_rotations(palette));
    let mut bytes = Vec::with_capacity(mesh.positions.len() * 12);
    for (index, position) in mesh.positions.iter().enumerate() {
        let posed = match crate::host::gui::mesh::skin_matrix(
            &mesh,
            Some(palette),
            rotations.as_ref(),
            index,
        ) {
            Some(skin) => {
                let moved = crate::host::gui::mesh::transform(&skin, *position, 1.0);
                [moved[0], moved[1], moved[2]]
            }
            None => *position,
        };
        for value in posed {
            bytes.extend(value.to_le_bytes());
        }
    }
    Ok(heap.alloc_bytes(crate::core::blob::SharedBlob::new(&bytes)))
}

/// `(%gui-mesh-free id handle)` — forget mesh `handle` of window `id`.
pub(in crate::builtins) fn gui_mesh_free(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = gui_window_id(heap, "%gui-mesh-free", arg(args, 0))?;
    let requested = expect_int(heap, "%gui-mesh-free", arg(args, 1))?;
    let Ok(handle) = u32::try_from(requested) else {
        return Ok(Value::nil());
    };
    crate::host::gui::mesh_free(id, handle).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

pub(in crate::builtins) fn gui_draw(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let win = gui_window_id(heap, "%gui-draw", arg(args, 0))?;
    let parsed = frame_ops(heap, arg(args, 1), "%gui-draw", "vector (a frame)")?;
    let tags = GuiOpTags::new();
    let mut pass = fragments::FragmentPass::for_window(win);
    let ops = parse_gui_ops(heap, parsed, &tags, &mut pass);
    tags.refused("%gui-draw")?;
    crate::host::gui::draw(win, ops).map_err(LispError::runtime)?;
    pass.store(win);
    Ok(Value::nil())
}

/// `(%gui-render-frame frame spec)` — paint `frame` into memory as a window `spec`
/// describes would paint it, and answer the picture (ADR-609). The frame is parsed as
/// `%gui-draw` parses one; a fragment marker paints its ops (nothing is kept for a
/// later frame — there is no window to keep them for).
pub(in crate::builtins) fn gui_render_frame(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let parsed = frame_ops(heap, arg(args, 0), "%gui-render-frame", "vector (a frame)")?;
    let spec = render_spec(heap, arg(args, 1))?;
    let tags = GuiOpTags::new();
    let mut pass = fragments::FragmentPass::empty();
    let ops = parse_gui_ops(heap, parsed, &tags, &mut pass);
    tags.refused("%gui-render-frame")?;
    let image = crate::host::gui::render_frame(ops, spec).map_err(LispError::runtime)?;
    Ok(frame_image_value(heap, image))
}

/// `(%gui-capture id)` — window `id`'s current frame painted into memory (ADR-609).
pub(in crate::builtins) fn gui_capture(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let win = gui_window_id(heap, "%gui-capture", arg(args, 0))?;
    let image = crate::host::gui::capture(win).map_err(LispError::runtime)?;
    Ok(frame_image_value(heap, image))
}

/// `(%gui-path-trace scene assets opts)` — `scene` (a `[:scene x y w h spec]` op) path traced
/// offline to ground truth (ADR-887, `host::gui::pathtrace`), its meshes and textures given in
/// `assets` (`{:meshes {handle spec} :textures {handle {:width :height :rgba}}}`, the specs
/// `%gui-mesh` and `gui/texture` take), `opts` `{:samples :seed :bounces :threads :hdr :png :normals}`:
/// the light written to `:hdr` (OpenEXR by a `.exr` name, PFM otherwise) and the toned
/// picture to `:png` when given. Answers the toned picture `{:width :height :rgba :samples}`.
/// Needs no window; draws on every core until it is done.
/// `value`'s numbers, a vector of numbers or f32 bytes (ADR-950's probe primitives), or nil.
fn numbers_or_f32_bytes(heap: &Heap, value: Value) -> Option<Vec<f32>> {
    match value {
        Value::Bytes(id) => {
            let bytes = heap.bytes(id).as_bytes();
            bytes.len().is_multiple_of(4).then(|| {
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|word| f32::from_le_bytes(*word))
                    .collect()
            })
        }
        Value::Vector(id) => heap
            .vector(id)
            .iter()
            .map(|item| match item {
                Value::Int(number) => Some(*number as f32),
                Value::Float(number) => Some(*number as f32),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// `value` as `[x y z]`, or nil.
fn three_numbers(heap: &Heap, value: Value) -> Option<[f32; 3]> {
    let numbers = numbers_or_f32_bytes(heap, value)?;
    (numbers.len() == 3 && numbers.iter().all(|number| number.is_finite()))
        .then(|| [numbers[0], numbers[1], numbers[2]])
}

pub(in crate::builtins) fn gui_probe_moments(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let who = "%gui-probe-moments";
    let ways: Option<Vec<[f32; 3]>> = match arg(args, 0) {
        Value::Vector(id) => heap
            .vector(id)
            .to_vec()
            .into_iter()
            .map(|way| three_numbers(heap, way))
            .collect(),
        _ => None,
    };
    let Some(ways) = ways.filter(|ways| !ways.is_empty()) else {
        return Err(LispError::wrong_type(
            heap,
            who,
            "a vector of the ways each probe cast along, each [x y z]",
            arg(args, 0),
        ));
    };
    let ways: Vec<[f32; 3]> = ways
        .iter()
        .map(|way| {
            let length = (way[0] * way[0] + way[1] * way[1] + way[2] * way[2]).sqrt();
            way.map(|value| value / length.max(1e-12))
        })
        .collect();
    let Some(distances) = numbers_or_f32_bytes(heap, arg(args, 1))
        .filter(|distances| !distances.is_empty() && distances.len() % ways.len() == 0)
    else {
        return Err(LispError::wrong_type(
            heap,
            who,
            "each probe's distances along the ways in turn (a vector of numbers or f32 bytes, a multiple of the ways in number)",
            arg(args, 1),
        ));
    };
    let farthest = match arg(args, 2) {
        Value::Int(number) if number > 0 => number as f32,
        Value::Float(number) if number > 0.0 && number.is_finite() => number as f32,
        other => {
            return Err(LispError::wrong_type(
                heap,
                who,
                "the farthest a ray counts, metres above 0",
                other,
            ));
        }
    };
    let moments = crate::host::gui::mesh::probe_moments(&ways, &distances, farthest);
    let bytes: Vec<u8> = moments
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    Ok(heap.alloc_bytes(crate::core::blob::SharedBlob::new(&bytes)))
}

pub(in crate::builtins) fn gui_probe_visibility(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    use crate::host::gui::mesh::PROBE_MOMENT_FLOATS;
    let who = "%gui-probe-visibility";
    let Some(moments) = numbers_or_f32_bytes(heap, arg(args, 0))
        .filter(|moments| !moments.is_empty() && moments.len() % PROBE_MOMENT_FLOATS == 0)
    else {
        return Err(LispError::wrong_type(
            heap,
            who,
            "probes' moments, gui/probe-moments' bytes",
            arg(args, 0),
        ));
    };
    let probe = match arg(args, 1) {
        Value::Int(index)
            if index >= 0 && ((index as usize) + 1) * PROBE_MOMENT_FLOATS <= moments.len() =>
        {
            index as usize
        }
        other => {
            return Err(LispError::wrong_type(
                heap,
                who,
                "the index of a probe the moments hold",
                other,
            ));
        }
    };
    let Some(toward) = three_numbers(heap, arg(args, 2)) else {
        return Err(LispError::wrong_type(
            heap,
            who,
            "[x y z], the point less the probe's place",
            arg(args, 2),
        ));
    };
    let at = probe * PROBE_MOMENT_FLOATS;
    Ok(Value::float(f64::from(
        crate::host::gui::mesh::probe_visibility(&moments[at..at + PROBE_MOMENT_FLOATS], toward),
    )))
}

pub(in crate::builtins) fn gui_path_trace(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use crate::host::gui::mesh::{Mesh, TextureRef};
    use crate::host::gui::pathtrace;
    use std::collections::HashMap;
    use std::sync::Arc;
    let who = "%gui-path-trace";
    let tags = GuiOpTags::new();
    let ops = parse_gui_ops(
        heap,
        tagged_ops(heap, vec![arg(args, 0)]),
        &tags,
        &mut fragments::FragmentPass::empty(),
    );
    tags.refused(who)?;
    let Some(crate::host::gui::Op::Scene(scene)) = ops.into_iter().next() else {
        return Err(LispError::wrong_type(
            heap,
            who,
            "a [:scene x y w h spec] op with a :camera",
            arg(args, 0),
        ));
    };
    let handle_of = |heap: &Heap, key: Value| -> Result<u32, LispError> {
        match key {
            Value::Int(handle) if (0..=i64::from(u32::MAX)).contains(&handle) => Ok(handle as u32),
            other => Err(LispError::wrong_type(
                heap,
                who,
                "a non-negative int handle",
                other,
            )),
        }
    };
    let mut meshes: HashMap<u32, Arc<Mesh>> = HashMap::new();
    let mut textures: HashMap<u32, (u32, u32, Vec<u8>)> = HashMap::new();
    match arg(args, 1) {
        Value::Nil => {}
        Value::Map(assets) => {
            if let Some(Value::Map(specs)) = heap.map_get(assets, value::kw("meshes")) {
                for (key, spec) in heap.map_entries(specs) {
                    let handle = handle_of(heap, key)?;
                    let Value::Map(spec) = spec else {
                        return Err(LispError::wrong_type(heap, who, "a mesh spec map", spec));
                    };
                    meshes.insert(handle, Arc::new(mesh_of_spec(heap, spec)?));
                }
            }
            if let Some(Value::Map(images)) = heap.map_get(assets, value::kw("textures")) {
                for (key, image) in heap.map_entries(images) {
                    let handle = handle_of(heap, key)?;
                    let Value::Map(image) = image else {
                        return Err(LispError::wrong_type(
                            heap,
                            who,
                            "a {:width :height :rgba} image",
                            image,
                        ));
                    };
                    let side = |heap: &Heap, key: &str| match heap.map_get(image, value::kw(key)) {
                        Some(Value::Int(side)) if side > 0 && side <= i64::from(u32::MAX) => {
                            Some(side as u32)
                        }
                        _ => None,
                    };
                    let (Some(width), Some(height)) = (side(heap, "width"), side(heap, "height"))
                    else {
                        return Err(LispError::runtime(format!(
                            "{who}: texture {handle} needs a positive :width and :height"
                        )));
                    };
                    let rgba = match heap.map_get(image, value::kw("rgba")) {
                        Some(given) => collect_bytes(who, given, heap)?,
                        None => Vec::new(),
                    };
                    if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
                        return Err(LispError::runtime(format!(
                            "{who}: texture {handle} is {width}x{height}, which needs {} bytes \
                             of :rgba, got {}",
                            u64::from(width) * u64::from(height) * 4,
                            rgba.len()
                        )));
                    }
                    textures.insert(handle, (width, height, rgba));
                }
            }
        }
        other => {
            return Err(LispError::wrong_type(
                heap,
                who,
                "an assets map or nil",
                other,
            ));
        }
    }
    let options = match arg(args, 2) {
        Value::Nil => None,
        Value::Map(options) => Some(options),
        other => {
            return Err(LispError::wrong_type(
                heap,
                who,
                "an options map or nil",
                other,
            ));
        }
    };
    let integer =
        |heap: &Heap, key: &str, default: i64, low: i64, high: i64| -> Result<i64, LispError> {
            match options.and_then(|options| heap.map_get(options, value::kw(key))) {
                None | Some(Value::Nil) => Ok(default),
                Some(Value::Int(given)) if (low..=high).contains(&given) => Ok(given),
                Some(other) => Err(LispError::wrong_type(
                    heap,
                    who,
                    &format!(":{key} an int {low}..{high}"),
                    other,
                )),
            }
        };
    let path = |heap: &Heap, key: &str| -> Result<Option<String>, LispError> {
        match options.and_then(|options| heap.map_get(options, value::kw(key))) {
            None | Some(Value::Nil) => Ok(None),
            Some(given) => expect_string(heap, who, given).map(Some),
        }
    };
    let samples = integer(heap, "samples", 16, 1, 1 << 20)? as u32;
    let settings = pathtrace::Settings {
        seed: integer(heap, "seed", 0, 0, i64::MAX)? as u64,
        max_bounces: integer(heap, "bounces", 16, 0, 1024)? as u32,
        threads: integer(heap, "threads", 0, 0, 1024)? as usize,
    };
    let hdr = path(heap, "hdr")?;
    let png = path(heap, "png")?;
    let normals = path(heap, "normals")?;
    let texture = |handle: u32| {
        textures
            .get(&handle)
            .map(|(width, height, rgba)| TextureRef {
                w: *width,
                h: *height,
                rgba,
                levels: &[],
            })
    };
    let (picture, rgba) = pathtrace::render(
        &scene,
        &|handle| meshes.get(&handle).cloned(),
        &texture,
        samples,
        settings,
    )
    .ok_or_else(|| LispError::runtime(format!("{who}: the scene's :camera has no inverse")))?;
    if let Some(hdr) = &hdr {
        pathtrace::write_light(&picture, hdr)
            .map_err(|why| LispError::runtime(format!("{who}: {why}")))?;
    }
    if let Some(png) = &png {
        pathtrace::write_png(&rgba, picture.width, picture.height, png)
            .map_err(|why| LispError::runtime(format!("{who}: {why}")))?;
    }
    if let Some(normals) = &normals {
        let shaded =
            pathtrace::shading_normals(&scene, &|handle| meshes.get(&handle).cloned(), &texture)
                .ok_or_else(|| {
                    LispError::runtime(format!("{who}: the scene's :camera has no inverse"))
                })?;
        pathtrace::write_light(&shaded, normals)
            .map_err(|why| LispError::runtime(format!("{who}: {why}")))?;
    }
    let rgba = crate::builtins::bytes::bytes_to_value(&rgba, heap);
    let pairs = vec![
        (value::kw("width"), Value::int(i64::from(picture.width))),
        (value::kw("height"), Value::int(i64::from(picture.height))),
        (value::kw("rgba"), rgba),
        (value::kw("samples"), Value::int(i64::from(picture.samples))),
    ];
    Ok(heap.map_from_pairs(pairs))
}

/// `(%gui-windows)` — the ids of the open windows, oldest first.
/// `(%gui-scene-gpu-times)` — the GPU's own time on recent frames' scenes (ADR-801), oldest
/// first, as maps of milliseconds: `:shadow`, `:scene`, `:contacts`, `:fibres` (ADR-887),
/// `:environment` (ADR-895), `:depth-of-field` (ADR-902), `:motion-blur` (ADR-903),
/// `:auto-exposure` (ADR-905), `:probes` (ADR-948's relight), and `:scenes` timed.
pub(in crate::builtins) fn gui_scene_gpu_times(
    _: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let samples = crate::host::gui::scene_gpu_times::scene_gpu_times();
    let mut maps = Vec::with_capacity(samples.len());
    for sample in samples {
        maps.push(heap.map_from_pairs(vec![
            (value::kw("shadow"), Value::float(sample.shadow_us / 1000.0)),
            (value::kw("scene"), Value::float(sample.scene_us / 1000.0)),
            (
                value::kw("contacts"),
                Value::float(sample.contacts_us / 1000.0),
            ),
            (value::kw("fibres"), Value::float(sample.fibres_us / 1000.0)),
            (
                value::kw("environment"),
                Value::float(sample.environment_us / 1000.0),
            ),
            (
                value::kw("depth-of-field"),
                Value::float(sample.depth_of_field_us / 1000.0),
            ),
            (
                value::kw("motion-blur"),
                Value::float(sample.motion_blur_us / 1000.0),
            ),
            (
                value::kw("auto-exposure"),
                Value::float(sample.auto_exposure_us / 1000.0),
            ),
            (value::kw("probes"), Value::float(sample.probes_us / 1000.0)),
            (value::kw("scenes"), Value::int(i64::from(sample.scenes))),
        ]));
    }
    Ok(heap.alloc_vector(maps))
}

/// `(%gui-scene-gpu-misses)` — the frames of scenes the GPU's timer has seen, and why those
/// not timed were not: `{:frames :timed :no-slot :failed :unstamped}`.
pub(in crate::builtins) fn gui_scene_gpu_misses(
    _: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let misses = crate::host::gui::scene_gpu_times::scene_gpu_misses();
    let int = |count: u64| Value::int(i64::try_from(count).unwrap_or(i64::MAX));
    Ok(heap.map_from_pairs(vec![
        (value::kw("frames"), int(misses.frames)),
        (value::kw("timed"), int(misses.timed)),
        (value::kw("no-slot"), int(misses.no_slot)),
        (value::kw("failed"), int(misses.failed)),
        (value::kw("unstamped"), int(misses.unstamped)),
    ]))
}

/// `(%gui-scene-request-posed draw)` — ask for draw `draw`'s posed vertices at the next frame (ADR-841).
pub(in crate::builtins) fn gui_scene_request_posed(
    args: &[Value],
    _: EnvId,
    _: &mut Heap,
) -> LispResult {
    let draw = match args.first() {
        Some(Value::Int(draw)) if *draw >= 0 => *draw as usize,
        _ => {
            return Err(LispError::runtime(
                "%gui-scene-request-posed: a draw's index in the scene's :draws, 0 or more",
            ));
        }
    };
    crate::host::gui::scene_posed::request(draw);
    Ok(Value::Nil)
}

/// `(%gui-scene-posed)` — the newest posed vertices read back (ADR-841), or nil.
pub(in crate::builtins) fn gui_scene_posed(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let Some(sample) = crate::host::gui::scene_posed::latest() else {
        return Ok(Value::Nil);
    };
    let bytes_of = |floats: &[f32]| -> Vec<u8> {
        floats
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    let positions = crate::builtins::bytes::bytes_to_value(bytes_of(&sample.positions), heap);
    let normals = crate::builtins::bytes::bytes_to_value(bytes_of(&sample.normals), heap);
    Ok(heap.map_from_pairs(vec![
        (value::kw("draw"), Value::int(sample.draw as i64)),
        (value::kw("positions"), positions),
        (value::kw("normals"), normals),
    ]))
}

/// A kernel as a `[:kernel …]` op and `gui/kernel` state it (ADR-987): `{:library lib :entry name
/// :data value :pictures [tex …]}`, the last two optional; bytes cross as they are, any other
/// value as `kernel_data` writes it.
fn kernel_run(heap: &Heap, given: Value) -> Result<crate::host::gui::KernelRun, String> {
    let said = |value| crate::syntax::printer::print(heap, value);
    let Value::Map(map) = given else {
        return Err(format!(
            "a kernel is {{:library lib :entry name :data value :pictures [tex …]}}, not {}",
            said(given)
        ));
    };
    let get = |key| heap.map_get(map, value::kw(key)).unwrap_or(Value::nil());
    let library = match get("library") {
        Value::Int(library) => library as u64,
        other => {
            return Err(format!(
                ":library is native/open's handle, not {}",
                said(other)
            ));
        }
    };
    let entry = match get("entry") {
        Value::Str(entry) => heap.string(entry).to_string(),
        other => {
            return Err(format!(
                ":entry is the name of an entry point, not {}",
                said(other)
            ));
        }
    };
    #[cfg(feature = "gui-gpu")]
    let mut lent = crate::host::kernel_data::LentBytes::default();
    let data = match get("data") {
        Value::Nil => crate::core::blob::SharedBlob::new(&[]),
        Value::Bytes(data) => heap.bytes(data).clone(),
        #[cfg(feature = "gui-gpu")]
        other => {
            let (message, bytes) =
                crate::host::kernel_data::written(heap, "gui/kernel :data", other)
                    .map_err(|error| error.to_string())?;
            lent = bytes;
            crate::core::blob::SharedBlob::from_owned_bytes(message)
        }
        #[cfg(not(feature = "gui-gpu"))]
        other => return Err(format!(":data is bytes in this build, not {}", said(other))),
    };
    let pictures = match get("pictures") {
        Value::Nil => Some(Vec::new()),
        Value::Vector(pictures) => heap
            .vector(pictures)
            .iter()
            .map(|picture| match picture {
                Value::Int(picture) => u32::try_from(*picture).ok(),
                _ => None,
            })
            .collect(),
        _ => None,
    }
    .ok_or_else(|| {
        format!(
            ":pictures is a vector of textures, not {}",
            said(get("pictures"))
        )
    })?;
    Ok(crate::host::gui::KernelRun {
        library,
        entry,
        data,
        #[cfg(feature = "gui-gpu")]
        lent: std::sync::Arc::new(lent),
        pictures,
    })
}

/// `(%gui-kernel id kernel)` — a native kernel run on window `id`'s GPU outside a frame, and what
/// it answers (ADR-987).
pub(in crate::builtins) fn gui_kernel(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let who = "%gui-kernel";
    let window = gui_window_id(heap, who, arg(args, 0))?;
    let run = kernel_run(heap, arg(args, 1))
        .map_err(|why| LispError::runtime(format!("{who}: {why}")))?;
    let answer = crate::host::gui::kernel(window, run).map_err(LispError::runtime)?;
    #[cfg(feature = "gui-gpu")]
    return crate::host::kernel_data::answered(heap, &answer);
    // (no kernel runs in this build: the line above raised)
    #[cfg(not(feature = "gui-gpu"))]
    Ok(heap.alloc_bytes(crate::core::blob::SharedBlob::new(&answer)))
}

/// `(%gui-posed id scene draws)` — the stated `scene` (a `[:scene …]` op) posed by window `id`'s GPU,
/// its `draws` read back (ADR-954).
pub(in crate::builtins) fn gui_posed(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let who = "%gui-posed";
    let window = gui_window_id(heap, who, arg(args, 0))?;
    let tags = GuiOpTags::new();
    let ops = parse_gui_ops(
        heap,
        tagged_ops(heap, vec![arg(args, 1)]),
        &tags,
        &mut fragments::FragmentPass::empty(),
    );
    tags.refused(who)?;
    let Some(crate::host::gui::Op::Scene(scene)) = ops.into_iter().next() else {
        return Err(LispError::wrong_type(
            heap,
            who,
            "a [:scene x y w h spec] op with a :camera",
            arg(args, 1),
        ));
    };
    let draws: Vec<usize> = match arg(args, 2) {
        Value::Vector(id) => heap
            .vector(id)
            .iter()
            .map(|item| match item {
                Value::Int(draw) if *draw >= 0 => Some(*draw as usize),
                _ => None,
            })
            .collect::<Option<_>>(),
        _ => None,
    }
    .ok_or_else(|| {
        LispError::runtime(format!(
            "{who}: draws is a vector of draw indices in the scene's :draws, 0 or more"
        ))
    })?;
    let posed = crate::host::gui::posed(window, std::sync::Arc::unwrap_or_clone(scene), draws)
        .map_err(LispError::runtime)?;
    let bytes_of = |floats: &[f32]| -> Vec<u8> {
        floats
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    let answers = posed
        .draws
        .into_iter()
        .map(|sample| {
            let positions =
                crate::builtins::bytes::bytes_to_value(bytes_of(&sample.positions), heap);
            let normals = crate::builtins::bytes::bytes_to_value(bytes_of(&sample.normals), heap);
            heap.map_from_pairs(vec![
                (value::kw("draw"), Value::int(sample.draw as i64)),
                (value::kw("positions"), positions),
                (value::kw("normals"), normals),
            ])
        })
        .collect();
    let draws_value = heap.alloc_vector(answers);
    let palettes: Vec<Value> = posed
        .palettes
        .iter()
        .map(|palette| crate::builtins::bytes::bytes_to_value(bytes_of(palette), heap))
        .collect();
    let palettes_value = heap.alloc_vector(palettes);
    Ok(heap.map_from_pairs(vec![
        (value::kw("draws"), draws_value),
        (value::kw("palettes"), palettes_value),
    ]))
}

/// `(%gui-mesh-influences)` — how many skin influences a vertex gui/mesh takes (ADR-845).
pub(in crate::builtins) fn gui_mesh_influences(_: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    Ok(Value::int(8))
}

/// `(%gui-scene-watch-displacements draw vertices)` — watch draw `draw`'s displacement at `vertices`
/// (u32 bytes), or stop with nil (ADR-847).
pub(in crate::builtins) fn gui_scene_watch_displacements(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let draw = match args.first() {
        Some(Value::Int(draw)) if *draw >= 0 => *draw as usize,
        _ => {
            return Err(LispError::runtime(
                "%gui-scene-watch-displacements: a draw's index in the scene's :draws, 0 or more",
            ));
        }
    };
    match arg(args, 1) {
        Value::Nil => crate::host::gui::scene_displacements::watch(None),
        given => {
            let bytes = crate::builtins::bytes::collect_bytes(
                "%gui-scene-watch-displacements",
                given,
                heap,
            )?;
            if bytes.len() % 4 != 0 {
                return Err(LispError::runtime(
                    "%gui-scene-watch-displacements: vertices are u32 bytes, four a vertex",
                ));
            }
            let vertices = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_le_bytes(*word))
                .collect();
            crate::host::gui::scene_displacements::watch(Some((draw, vertices)));
        }
    }
    Ok(Value::Nil)
}

/// `(%gui-scene-displacements)` — the newest watched displacements (ADR-847), or nil.
pub(in crate::builtins) fn gui_scene_displacements(
    _: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let Some(sample) = crate::host::gui::scene_displacements::latest() else {
        return Ok(Value::Nil);
    };
    let bytes: Vec<u8> = sample
        .displacements
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let displacements = crate::builtins::bytes::bytes_to_value(bytes, heap);
    Ok(heap.map_from_pairs(vec![
        (value::kw("draw"), Value::int(sample.draw as i64)),
        (value::kw("displacements"), displacements),
    ]))
}

/// `(%gui-scene-watch-positions watch)` — watch each `[draw vertices]` of `watch` at its drawn
/// places (ADR-848), or stop with nil.
pub(in crate::builtins) fn gui_scene_watch_positions(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let who = "%gui-scene-watch-positions";
    let wrong = || {
        LispError::runtime(format!(
            "{who}: a vector of [draw vertices], draw an index into the scene's :draws and vertices u32 little-endian bytes, or nil"
        ))
    };
    let entries = match arg(args, 0) {
        Value::Nil => {
            crate::host::gui::scene_positions::watch(None);
            return Ok(Value::Nil);
        }
        Value::Vector(id) => heap.vector(id).to_vec(),
        _ => return Err(wrong()),
    };
    let mut request = Vec::with_capacity(entries.len());
    for entry in entries {
        let Value::Vector(id) = entry else {
            return Err(wrong());
        };
        let pair = heap.vector(id).to_vec();
        let [Value::Int(draw), vertices] = pair.as_slice() else {
            return Err(wrong());
        };
        if *draw < 0 {
            return Err(wrong());
        }
        let bytes = crate::builtins::bytes::collect_bytes(who, *vertices, heap)?;
        if bytes.len() % 4 != 0 {
            return Err(wrong());
        }
        let vertices = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect();
        request.push((*draw as usize, vertices));
    }
    crate::host::gui::scene_positions::watch(Some(request));
    Ok(Value::Nil)
}

/// `(%gui-scene-positions)` — the newest watched drawn places (ADR-848), or nil.
pub(in crate::builtins) fn gui_scene_positions(
    _: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let Some(sample) = crate::host::gui::scene_positions::latest() else {
        return Ok(Value::Nil);
    };
    let bytes: Vec<u8> = sample
        .positions
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let positions = crate::builtins::bytes::bytes_to_value(bytes, heap);
    let posed = sample
        .posed
        .iter()
        .map(|&posed| Value::Bool(posed))
        .collect();
    let posed = heap.alloc_vector(posed);
    Ok(heap.map_from_pairs(vec![
        (value::kw("positions"), positions),
        (value::kw("posed"), posed),
    ]))
}

/// `(%gui-scene-push-outs)` — how many garment vertices the push-out net moved on recent frames
/// (ADR-839), oldest first.
pub(in crate::builtins) fn gui_scene_push_outs(
    _: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let counts = crate::host::gui::scene_push_outs::scene_push_outs()
        .into_iter()
        .map(|count| Value::int(i64::try_from(count).unwrap_or(i64::MAX)))
        .collect();
    Ok(heap.alloc_vector(counts))
}

pub(in crate::builtins) fn gui_windows(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let ids = crate::host::gui::window_ids()
        .into_iter()
        .map(|id| Value::int(id as i64))
        .collect();
    Ok(heap.alloc_vector(ids))
}

/// A picture as Brood sees it: `{:width :height :rgba :cell [w h] :grid [cols rows]
/// :origin [x y] :inset px :seam row-or-nil :row-tops [y …]}` — `gui/image-thumb`'s `{:width :height :rgba}` plus the
/// geometry it was painted with, so `gui/write-png` and `gui/texture` take it as is.
fn frame_image_value(heap: &mut Heap, image: crate::host::gui::FrameImage) -> Value {
    let pair = |heap: &mut Heap, a: u32, b: u32| {
        heap.alloc_vector(vec![Value::int(a as i64), Value::int(b as i64)])
    };
    // GC-safe: a builtin never collects mid-execution, so the handles below stay live
    // until the map holds them (as `image_thumb` does).
    let rgba = crate::builtins::bytes::bytes_to_value(&image.rgba, heap);
    let cell = pair(heap, image.cell.0, image.cell.1);
    let grid = pair(heap, image.grid.0 as u32, image.grid.1 as u32);
    let origin = pair(heap, image.origin.0, image.origin.1);
    let row_tops = heap.alloc_vector(
        image
            .row_tops
            .iter()
            .map(|&y| Value::int(y as i64))
            .collect(),
    );
    let seam = image
        .seam
        .map_or(Value::nil(), |row| Value::int(row as i64));
    let pairs = vec![
        (value::kw("width"), Value::int(image.width as i64)),
        (value::kw("height"), Value::int(image.height as i64)),
        (value::kw("rgba"), rgba),
        (value::kw("cell"), cell),
        (value::kw("grid"), grid),
        (value::kw("origin"), origin),
        (value::kw("inset"), Value::int(image.inset as i64)),
        (value::kw("seam"), seam),
        (value::kw("row-tops"), row_tops),
    ];
    heap.map_from_pairs(pairs)
}

/// The window a `%gui-render-frame` spec map describes: `:width`/`:height` (physical
/// px), `:font` (an installed family's name, or a family keyword), `:size` (the font px),
/// `:line-height`, `:inset`, `:bg` and `:fg` (colours), `:scale`, `:text-aa` and `:ligatures`.
/// nil is every default.
fn render_spec(heap: &Heap, spec: Value) -> Result<crate::host::gui::RenderSpec, LispError> {
    use crate::host::gui::{FontChoice, RenderSpec, TextAa};
    let who = "%gui-render-frame";
    let map = match spec {
        Value::Nil => return Ok(RenderSpec::default()),
        Value::Map(id) => id,
        other => {
            return Err(LispError::wrong_type(
                heap,
                who,
                "map (a render spec)",
                other,
            ));
        }
    };
    let get = |name: &str| {
        heap.map_get(map, value::kw(name))
            .filter(|v| !matches!(v, Value::Nil))
    };
    let number = |name: &str| -> Result<Option<f64>, LispError> {
        match get(name) {
            None => Ok(None),
            Some(Value::Int(n)) => Ok(Some(n as f64)),
            Some(Value::Float(f)) => Ok(Some(f)),
            Some(other) => Err(LispError::wrong_type(heap, who, "a number", other)),
        }
    };
    let pixels = |name: &str| -> Result<Option<u32>, LispError> {
        Ok(number(name)?.map(|n| n.round().clamp(1.0, u32::MAX as f64) as u32))
    };
    let size = match (pixels("width")?, pixels("height")?) {
        (None, None) => None,
        (w, h) => Some((w.unwrap_or(840), h.unwrap_or(560))),
    };
    let font = match get("font") {
        None => None,
        Some(Value::Keyword(k)) => Some(FontChoice::Registered(k)),
        Some(other) => Some(FontChoice::Installed(expect_string(heap, who, other)?)),
    };
    let bg = match get("bg") {
        None => None,
        Some(colour) => Some(
            face_rgb(heap, colour)
                .ok_or_else(|| LispError::wrong_type(heap, who, "a colour for :bg", colour))?,
        ),
    };
    let fg = match get("fg") {
        None => None,
        Some(colour) => Some(
            face_rgb(heap, colour)
                .ok_or_else(|| LispError::wrong_type(heap, who, "a colour for :fg", colour))?,
        ),
    };
    let text_aa = match get("text-aa") {
        None => None,
        Some(Value::Keyword(k)) => Some(match value::symbol_name_ref(k) {
            "gray" | "grey" | "grayscale" => TextAa::Gray,
            "subpixel" | "rgb" | "lcd" => TextAa::Subpixel,
            "bgr" => TextAa::Bgr,
            _ => TextAa::Auto,
        }),
        Some(other) => {
            return Err(LispError::wrong_type(
                heap,
                who,
                "a :text-aa keyword",
                other,
            ));
        }
    };
    let text_hinting = get("text-hinting")
        .map(|mode| text_hinting_of(heap, who, mode))
        .transpose()?;
    Ok(RenderSpec {
        size,
        font,
        px: number("size")?.map(|n| n as f32),
        line_height: number("line-height")?.map(|n| n as f32),
        inset: number("inset")?.map(|n| n.max(0.0) as f32),
        bg,
        fg,
        scale: number("scale")?,
        text_aa,
        text_hinting,
        ligatures: get("ligatures").map(crate::eval::truthy),
    })
}

/// `ops` (a fragment's, as a marker carries them) as the `(tag, parts)` pairs
/// `parse_gui_ops` reads — `frame_ops` for a sequence already in hand.
fn tagged_ops(heap: &Heap, ops: Vec<Value>) -> Vec<(value::Symbol, Vec<Value>)> {
    ops.into_iter()
        .filter_map(|op| match op {
            Value::Vector(id) => {
                let parts = heap.vector(id).to_vec();
                match parts.first() {
                    Some(Value::Keyword(tag)) => Some((*tag, parts)),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

/// The blink of a `[:cursor … blink]` op: a map `{:interval ms :blinks n}` (`:interval`
/// defaults to 530 ms, Emacs's `blink-cursor-interval` near enough, floored at 50;
/// `:blinks` to 0, blink for as long as no input comes), or `None` for anything else.
fn cursor_blink_from(heap: &Heap, v: Value) -> Option<crate::host::gui::CursorBlink> {
    let Value::Map(id) = v else {
        return None;
    };
    let count = |name: &str, default: i64| match heap.map_get(id, value::kw(name)) {
        Some(Value::Int(n)) => n,
        _ => default,
    };
    Some(crate::host::gui::CursorBlink {
        interval_ms: count("interval", 530).clamp(50, 60_000) as u32,
        blinks: count("blinks", 0).clamp(0, 1_000_000) as u32,
    })
}
/// A `:vspans` segment colour: a face colour keyword (`:red` → the GUI palette),
/// an explicit `[r g b]` triple, or a `"#rrggbb"` hex string (all via the shared
/// `face_rgb`); anything else is `None` — "transparent", leaving the background
/// showing.
pub(in crate::builtins) fn span_color(heap: &Heap, v: Value) -> Option<[u8; 3]> {
    face_rgb(heap, v)
}

/// Read a `:height` value from a font spec as a pixel size (int or float), or None.
pub(in crate::builtins) fn font_px(heap: &Heap, id: crate::core::value::MapId) -> Option<f32> {
    match heap.map_get(id, value::kw("height")) {
        Some(Value::Int(n)) => Some(n as f32),
        Some(Value::Float(f)) => Some(f as f32),
        _ => None,
    }
}

/// `(gui-font! spec)` / `(gui-font! id spec)` — set a cell font from `spec`, a map
/// `{:family <keyword> :height <px>}` (either key optional): `:family` picks a
/// registered font family (the bundled `:mono`, or one added by
/// `gui-font-register`), `:height` the cell pixel size. With one argument it sets
/// the **global default** (every open window + any opened later); with a leading
/// window `id` it retunes **just that window**, leaving the global default and
/// other windows alone — so two windows can run different fonts. (Per-section
/// fonts within a window come from a face's `:family`/`:scale`.) Returns nil.
pub(in crate::builtins) fn gui_font(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    // (gui-font! spec) → global default; (gui-font! id spec) → just window `id`.
    let (win, spec) = if args.len() >= 2 {
        (
            Some(gui_window_id(heap, "%gui-font!", arg(args, 0))?),
            arg(args, 1),
        )
    } else {
        (None, arg(args, 0))
    };
    let Value::Map(m) = spec else {
        return Err(LispError::wrong_type(
            heap,
            "%gui-font!",
            "map (a font spec)",
            spec,
        ));
    };
    let family = match heap.map_get(m, value::kw("family")) {
        Some(Value::Keyword(s)) => Some(s),
        _ => None,
    };
    crate::host::gui::font(win, family, font_px(heap, m)).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-inset! px)` — set the window content inset (logical pixels): a blank margin
/// before the cell grid on every edge, so text doesn't sit flush against the window
/// frame. Applies to every open window + the default for ones opened later. The grid
/// loses `2*px` per axis (fewer cells) and re-renders. GUI only.
pub(in crate::builtins) fn gui_inset(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let px = match arg(args, 0) {
        Value::Int(n) => n.max(0) as f32,
        Value::Float(f) => f.max(0.0) as f32,
        other => {
            return Err(LispError::wrong_type(
                heap,
                "%gui-inset!",
                "a number (pixels)",
                other,
            ));
        }
    };
    crate::host::gui::inset(px).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-bg! color)` — set the window background: the fill for `:clear`, the pre-clear,
/// and (being outside every cell) the inset margin + the cell-grid snap remainder. So a
/// GUI app's padding matches its own theme instead of the hardcoded default. `color` is
/// a keyword (`:base`-style named colour), an `[r g b]` vector, or a `"#rrggbb"` hex
/// string; `nil` restores the default. Applies to every open window + ones opened later.
/// GUI only; returns nil.
pub(in crate::builtins) fn gui_bg(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let rgb = match arg(args, 0) {
        Value::Nil => None,
        other => Some(face_rgb(heap, other).ok_or_else(|| {
            LispError::wrong_type(
                heap,
                "%gui-bg!",
                "a colour (keyword, [r g b] vector, or \"#rrggbb\" string) or nil",
                other,
            )
        })?),
    };
    crate::host::gui::bg(rgb).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-fg! color)` — set the window's default text colour: what a text op whose face
/// names no `:fg` is drawn in, as `gui-bg!` is the colour no op paints. So a light theme's
/// plain text is its own dark text instead of the hardcoded light default (ADR-613). Same
/// colour forms as `gui-bg!`; `nil` restores the default. Every open window + ones opened
/// later. GUI only; returns nil.
pub(in crate::builtins) fn gui_fg(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let rgb = match arg(args, 0) {
        Value::Nil => None,
        other => Some(face_rgb(heap, other).ok_or_else(|| {
            LispError::wrong_type(
                heap,
                "%gui-fg!",
                "a colour (keyword, [r g b] vector, or \"#rrggbb\" string) or nil",
                other,
            )
        })?),
    };
    crate::host::gui::fg(rgb).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-line-height! mult)` — set the cell height as a multiple of the font px on
/// every open window + the default for ones opened later. GUI only; returns nil.
pub(in crate::builtins) fn gui_line_height(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let mult = match arg(args, 0) {
        Value::Int(n) => n as f32,
        Value::Float(f) => f as f32,
        other => {
            return Err(LispError::wrong_type(
                heap,
                "%gui-line-height!",
                "a number (a multiple of the font size)",
                other,
            ));
        }
    };
    crate::host::gui::line_height(mult).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-text-aa! mode)` — set how monochrome text is anti-aliased (`:auto` / `:gray` /
/// `:subpixel` / `:bgr`) on every open window + the default for ones opened later.
/// GUI only; returns nil.
pub(in crate::builtins) fn gui_text_aa(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use crate::host::gui::TextAa;
    let mode = match arg(args, 0) {
        Value::Keyword(k) => match value::symbol_name_ref(k) {
            "auto" => TextAa::Auto,
            "gray" | "grey" | "grayscale" => TextAa::Gray,
            "subpixel" | "rgb" | "lcd" => TextAa::Subpixel,
            "bgr" => TextAa::Bgr,
            _ => {
                return Err(LispError::wrong_type(
                    heap,
                    "%gui-text-aa!",
                    "one of :auto, :gray, :subpixel, :bgr",
                    arg(args, 0),
                ));
            }
        },
        other => {
            return Err(LispError::wrong_type(
                heap,
                "%gui-text-aa!",
                "a keyword: :auto, :gray, :subpixel, or :bgr",
                other,
            ));
        }
    };
    crate::host::gui::text_aa(mode).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

/// `(gui-font-register name styles)` — register font family `name` (a keyword) from
/// `styles`, either an installed family by name — `{:family-name "JetBrains Mono"}`,
/// resolved on the GUI thread against the system fonts, bold/italic picked by weight and
/// slant, the bundled DejaVu standing in when nothing by that name is installed
/// (`gui-font-info` says which) — or a map of style → TTF file path: `{:regular "…"
/// :bold "…" :italic "…" :bold-italic "…"}`. With paths only `:regular` is required; a
/// missing style reuses the regular file (so a single-file family works). The fonts are
/// read here and parsed on the GUI thread; afterwards a face's `:family <name>` selects
/// them. `:family-name` wins when both are given. Returns `name`.
pub(in crate::builtins) fn gui_font_register(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let name = match arg(args, 0) {
        Value::Keyword(s) => s,
        other => {
            return Err(LispError::wrong_type(
                heap,
                "%gui-font-register",
                "keyword",
                other,
            ));
        }
    };
    let Value::Map(id) = arg(args, 1) else {
        return Err(LispError::wrong_type(
            heap,
            "%gui-font-register",
            "map (style → path, or {:family-name \"…\"})",
            arg(args, 1),
        ));
    };
    // a style's path, or None when the key is absent/nil
    let path = |key: &str| -> Result<Option<String>, LispError> {
        match heap.map_get(id, value::kw(key)) {
            None | Some(Value::Nil) => Ok(None),
            Some(v) => Ok(Some(expect_string(heap, "%gui-font-register", v)?)),
        }
    };
    if let Some(family_name) = path("family-name")? {
        crate::host::gui::register_installed_family(name, family_name)
            .map_err(LispError::runtime)?;
        return Ok(Value::keyword(name));
    }
    let read = |p: &str| -> Result<Vec<u8>, LispError> {
        std::fs::read(p).map_err(|e| LispError::runtime(format!("%gui-font-register: {p}: {e}")))
    };
    let regular_path = path("regular")?.ok_or_else(|| {
        LispError::runtime("%gui-font-register: a :regular path (or a :family-name) is required")
    })?;
    let regular = read(&regular_path)?;
    // each missing style falls back to the regular file's bytes (and its path)
    let style = |key: &str| -> Result<(Vec<u8>, String), LispError> {
        match path(key)? {
            Some(p) => Ok((read(&p)?, p)),
            None => Ok((regular.clone(), regular_path.clone())),
        }
    };
    let (bold, bold_path) = style("bold")?;
    let (italic, italic_path) = style("italic")?;
    let (bold_italic, bold_italic_path) = style("bold-italic")?;
    crate::host::gui::register_family(
        name,
        [regular, bold, italic, bold_italic],
        [regular_path, bold_path, italic_path, bold_italic_path],
    )
    .map_err(LispError::runtime)?;
    Ok(Value::keyword(name))
}

#[cfg(test)]
mod gui_face_tests {
    use super::gui_face;
    use crate::core::heap::Heap;
    use crate::core::value::{self, Value};

    // `gui_face` is the seam between a Brood face map and the GUI backend; verify it
    // reads the per-section font keys (`:family`/`:italic`) + flags. No window needed.
    #[test]
    fn reads_family_italic_and_flags() {
        let mut heap = Heap::new();
        let mono = value::intern("mono");
        let face = heap.map_from_pairs(vec![
            (value::kw("fg"), value::kw("red")),
            (value::kw("bold"), Value::boolean(true)),
            (value::kw("italic"), Value::boolean(true)),
            (value::kw("underline"), Value::boolean(true)),
            (value::kw("family"), Value::keyword(mono)),
        ]);
        let f = gui_face(&heap, face);
        assert_eq!(f.fg, Some([0xcd, 0x31, 0x31]));
        assert!(f.bold);
        assert!(f.italic);
        assert!(f.underline);
        assert_eq!(f.family, Some(mono));
    }

    // A `#rrggbb`/`#rgb` hex colour parses; a 6-*byte* string holding a multi-byte
    // char must NOT panic on a non-char-boundary slice (it just isn't valid hex).
    #[test]
    fn parse_hex_color_handles_multibyte_without_panic() {
        use crate::builtins::display::parse_hex_color;
        assert_eq!(parse_hex_color("#ff00aa"), Some([0xff, 0x00, 0xaa]));
        assert_eq!(parse_hex_color("#f0a"), Some([0xff, 0x00, 0xaa]));
        // `#a€bc` after the `#` is 6 bytes (a, €=3, b, c) — the old `&h[0..2]` sliced
        // mid-codepoint and panicked; now it's cleanly None.
        assert_eq!(parse_hex_color("#a\u{20ac}bc"), None);
        assert_eq!(parse_hex_color("#\u{e9}\u{e9}\u{e9}"), None); // "ééé" = 6 bytes
        assert_eq!(parse_hex_color("#gggggg"), None);
    }

    // A non-map (or nil) face is the default face: no colours, no flags, no family.
    #[test]
    fn non_map_face_is_default() {
        let heap = Heap::new();
        let f = gui_face(&heap, Value::Nil);
        assert!(f.fg.is_none());
        assert!(!f.bold && !f.italic && !f.underline && !f.reverse);
        assert!(f.family.is_none());
    }

    // A curated palette needs explicit colours, not just the 16 named slots: an
    // `[r g b]` vector and a `"#rrggbb"` hex string both resolve to that true colour.
    #[test]
    fn fg_accepts_rgb_vector_and_hex_string() {
        let mut heap = Heap::new();
        let triple = heap.alloc_vector(vec![Value::int(0x28), Value::int(0x2c), Value::int(0x34)]);
        let by_vec = heap.map_from_pairs(vec![(value::kw("fg"), triple)]);
        assert_eq!(gui_face(&heap, by_vec).fg, Some([0x28, 0x2c, 0x34]));

        let hex = heap.alloc_string("#61afef");
        let by_hex = heap.map_from_pairs(vec![(value::kw("bg"), hex)]);
        assert_eq!(gui_face(&heap, by_hex).bg, Some([0x61, 0xaf, 0xef]));
    }
}

#[cfg(test)]
mod underline_face_tests {
    use super::gui_face;
    use crate::core::heap::Heap;
    use crate::core::value::{self, Value};

    fn face_with_underline(heap: &mut Heap, underline: Value) -> crate::host::gui::Face {
        let map = heap.map_from_pairs(vec![(value::kw("underline"), underline)]);
        gui_face(heap, map)
    }

    #[test]
    fn underline_takes_a_flag_a_colour_or_a_wave_spec() {
        let mut heap = Heap::new();
        let plain = face_with_underline(&mut heap, Value::boolean(true));
        assert!(plain.underline && plain.underline_rgb.is_none() && !plain.underline_wave);

        let red = heap.alloc_string("#ff0000");
        let coloured = face_with_underline(&mut heap, red);
        assert!(coloured.underline && !coloured.underline_wave);
        assert_eq!(coloured.underline_rgb, Some([0xff, 0, 0]));

        let green = heap.alloc_string("#00ff00");
        let spec = heap.map_from_pairs(vec![
            (value::kw("color"), green),
            (value::kw("style"), value::kw("wave")),
        ]);
        let wave = face_with_underline(&mut heap, spec);
        assert!(wave.underline && wave.underline_wave);
        assert_eq!(wave.underline_rgb, Some([0, 0xff, 0]));

        let off = face_with_underline(&mut heap, Value::boolean(false));
        assert!(!off.underline);
    }
}

#[cfg(test)]
mod cursor_style_tests {
    use super::cursor_style_from;
    use crate::core::value::{self, Value};
    use crate::host::gui::CursorStyle;

    #[test]
    fn maps_keywords_with_block_default() {
        assert_eq!(cursor_style_from(value::kw("bar")), CursorStyle::Bar);
        assert_eq!(
            cursor_style_from(value::kw("underline")),
            CursorStyle::Underline
        );
        assert_eq!(cursor_style_from(value::kw("block")), CursorStyle::Block);
        assert_eq!(cursor_style_from(value::kw("hollow")), CursorStyle::Hollow);
        // a bare `[:cursor row col]` (no style) and any unknown keyword → Block
        assert_eq!(cursor_style_from(Value::Nil), CursorStyle::Block);
        assert_eq!(cursor_style_from(value::kw("wat")), CursorStyle::Block);
    }
}

#[cfg(test)]
mod gui_music_op_tests {
    use super::{GuiOpTags, parse_gui_ops};
    use crate::core::heap::Heap;
    use crate::core::value::{self, Value};
    use crate::host::gui::Op;

    // `[:music snd]` / `[:music snd vol]` read as `[:sound …]` does: a non-negative int
    // handle, an optional number volume (absent or garbage: 0, the backend's default).
    #[test]
    fn a_music_op_reads_its_handle_and_volume_and_skips_a_bad_handle() {
        let heap = Heap::new();
        let music = value::intern("music");
        let parsed = vec![
            (
                music,
                vec![Value::Keyword(music), Value::int(3), Value::Float(0.4)],
            ),
            (music, vec![Value::Keyword(music), Value::int(5)]),
            (music, vec![Value::Keyword(music), Value::int(-1)]),
            (
                music,
                vec![Value::Keyword(music), Value::int(4_294_967_296)],
            ),
        ];
        let ops = parse_gui_ops(
            &heap,
            parsed,
            &GuiOpTags::new(),
            &mut super::fragments::FragmentPass::empty(),
        );
        assert!(
            ops == vec![Op::Music { id: 3, vol: 0.4 }, Op::Music { id: 5, vol: 0.0 }],
            "{} ops",
            ops.len()
        );
    }

    // `[:tag n]` names the frame for `BROOD_GUI_DUMP` (ADR-851); a tag that is not an
    // integer names nothing.
    #[test]
    fn a_tag_op_reads_its_number() {
        let heap = Heap::new();
        let tag = value::intern("tag");
        let parsed = vec![
            (tag, vec![Value::Keyword(tag), Value::int(42)]),
            (tag, vec![Value::Keyword(tag), Value::Float(1.5)]),
            (tag, vec![Value::Keyword(tag)]),
        ];
        let ops = parse_gui_ops(
            &heap,
            parsed,
            &GuiOpTags::new(),
            &mut super::fragments::FragmentPass::empty(),
        );
        assert!(ops == vec![Op::Tag(42)], "{} ops", ops.len());
    }

    // `[:ambience snd vol]` reads as `[:music …]` does, into its own op.
    #[test]
    fn an_ambience_op_reads_its_handle_and_volume() {
        let heap = Heap::new();
        let ambience = value::intern("ambience");
        let parsed = vec![
            (
                ambience,
                vec![Value::Keyword(ambience), Value::int(2), Value::Float(0.25)],
            ),
            (ambience, vec![Value::Keyword(ambience), Value::int(-2)]),
        ];
        let ops = parse_gui_ops(
            &heap,
            parsed,
            &GuiOpTags::new(),
            &mut super::fragments::FragmentPass::empty(),
        );
        assert!(
            ops == vec![Op::Ambience { id: 2, vol: 0.25 }],
            "{} ops",
            ops.len()
        );
    }

    // `[:sound snd vol pan key]`: the pan and the key are optional — the centre and no key
    // when absent, and a key that is not an int is no key.
    #[test]
    fn a_sound_op_reads_its_pan_and_key() {
        let heap = Heap::new();
        let sound = value::intern("sound");
        let parsed = vec![
            (
                sound,
                vec![
                    Value::Keyword(sound),
                    Value::int(1),
                    Value::Float(0.5),
                    Value::Float(-0.75),
                    Value::int(42),
                ],
            ),
            (
                sound,
                vec![Value::Keyword(sound), Value::int(1), Value::Float(0.5)],
            ),
            (
                sound,
                vec![
                    Value::Keyword(sound),
                    Value::int(1),
                    Value::int(1),
                    Value::int(1),
                    Value::Float(4.2),
                ],
            ),
        ];
        let ops = parse_gui_ops(
            &heap,
            parsed,
            &GuiOpTags::new(),
            &mut super::fragments::FragmentPass::empty(),
        );
        let expected = vec![
            Op::Sound {
                id: 1,
                vol: 0.5,
                pan: -0.75,
                key: Some(42),
            },
            Op::Sound {
                id: 1,
                vol: 0.5,
                pan: 0.0,
                key: None,
            },
            Op::Sound {
                id: 1,
                vol: 1.0,
                pan: 1.0,
                key: None,
            },
        ];
        assert!(ops == expected, "{} ops", ops.len());
    }

    // An op off the window's top or left edge lands where the terminal puts it (ADR-046's
    // one protocol): a negative row paints nothing and a negative column clips the text at
    // the edge — never clamped to 0, which painted `[:text -1 0 …]` over row 0. A rect is
    // cut at the edge, and a malformed op is skipped, as the terminal now skips it too.
    #[test]
    fn an_op_off_the_top_or_left_edge_is_clipped_as_the_terminal_clips_it() {
        let mut heap = Heap::new();
        let text = value::intern("text");
        let rect = value::intern("rect");
        let cursor = value::intern("cursor");
        let text_op = |heap: &mut Heap, row: i64, col: i64, s: &str| {
            let s = heap.alloc_string(s);
            (
                text,
                vec![Value::Keyword(text), Value::int(row), Value::int(col), s],
            )
        };
        let parsed = vec![
            text_op(&mut heap, -1, 0, "above"),
            text_op(&mut heap, 2, -2, "abcd"),
            text_op(&mut heap, 3, -1, "\u{4e2d}x"),
            text_op(&mut heap, 4, -9, "gone"),
            (
                rect,
                vec![
                    Value::Keyword(rect),
                    Value::int(-1),
                    Value::int(-2),
                    Value::int(5),
                    Value::int(3),
                ],
            ),
            (
                cursor,
                vec![Value::Keyword(cursor), Value::int(-1), Value::int(4)],
            ),
            (
                text,
                vec![Value::Keyword(text), Value::Keyword(text), Value::int(0)],
            ),
        ];
        let ops = parse_gui_ops(
            &heap,
            parsed,
            &GuiOpTags::new(),
            &mut super::fragments::FragmentPass::empty(),
        );
        let face = crate::host::gui::Face::default();
        assert!(
            ops == vec![
                Op::Text {
                    row: 2,
                    col: 0,
                    s: "cd".to_string(),
                    face,
                },
                Op::Text {
                    row: 3,
                    col: 0,
                    s: " x".to_string(),
                    face,
                },
                Op::Rect {
                    row: 0,
                    col: 0,
                    w: 3,
                    h: 2,
                    face,
                    radius: 0.0,
                },
            ],
            "{} ops",
            ops.len()
        );
    }
}

/// `(%gui-lose-display why)` — act as if the display went away (ADR-631): every open
/// window's app is sent `[:hangup :display-lost]`, and draws become no-ops. What the GUI
/// thread does itself when its event loop ends; exposed so the path is testable headless.
pub(in crate::builtins) fn gui_lose_display(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let why = expect_string(heap, "%gui-lose-display", arg(args, 0))?;
    crate::host::gui::lose_display(&why);
    Ok(Value::nil())
}

/// The hinting style keyword `mode` names (`:auto`, `:none`, `:slight`, `:medium`, `:full` —
/// fontconfig's names; medium draws as full, as FreeType does), or a type error naming `who`.
fn text_hinting_of(
    heap: &Heap,
    who: &str,
    mode: Value,
) -> Result<crate::host::gui::TextHinting, LispError> {
    use crate::host::gui::TextHinting;
    let named = match mode {
        Value::Keyword(k) => match value::symbol_name_ref(k) {
            "auto" => Some(TextHinting::Auto),
            "none" => Some(TextHinting::None),
            "slight" => Some(TextHinting::Slight),
            "medium" | "full" => Some(TextHinting::Full),
            _ => None,
        },
        _ => None,
    };
    named.ok_or_else(|| {
        LispError::wrong_type(
            heap,
            who,
            "one of :auto, :none, :slight, :medium, :full",
            mode,
        )
    })
}

/// `(gui/text-hinting mode)` — set how outline glyphs are hinted (ADR-730) on every open
/// window + the default for ones opened later. GUI only; returns nil.
pub(in crate::builtins) fn gui_text_hinting(
    args: &[Value],
    _: EnvId,
    heap: &mut Heap,
) -> LispResult {
    let mode = text_hinting_of(heap, "gui/text-hinting", arg(args, 0))?;
    crate::host::gui::text_hinting(mode).map_err(LispError::runtime)?;
    Ok(Value::nil())
}

#[cfg(test)]
mod window_spec_tests {
    use super::window_spec;
    use crate::core::heap::Heap;
    use crate::core::value::{self, Value};

    /// `gui-open`'s args with `opts` as the opts map (nil title and size).
    fn spec_with(heap: &mut Heap, opts: Vec<(Value, Value)>) -> crate::host::gui::WindowSpec {
        let map = heap.map_from_pairs(opts);
        window_spec(&[Value::Nil, Value::Nil, Value::Nil, map], heap).expect("a valid spec")
    }

    // Present events are opt-in (ADR-775): a window opened with no opts, or opts that do not
    // name `:present-events`, or name it false or nil, sends no `[:presented t-ns]`; only
    // `{:present-events true}` turns them on.
    #[test]
    fn present_events_are_off_unless_asked() {
        let mut heap = Heap::new();
        assert!(!window_spec(&[], &heap).unwrap().present_events);
        let unrelated = spec_with(&mut heap, vec![(value::kw("input"), value::kw("pixels"))]);
        assert!(!unrelated.present_events);
        let off = spec_with(
            &mut heap,
            vec![(value::kw("present-events"), Value::boolean(false))],
        );
        assert!(!off.present_events);
        let nil = spec_with(&mut heap, vec![(value::kw("present-events"), Value::Nil)]);
        assert!(!nil.present_events);
        let on = spec_with(
            &mut heap,
            vec![(value::kw("present-events"), Value::boolean(true))],
        );
        assert!(on.present_events);
    }
}

#[cfg(test)]
mod gui_scene_light_tests {
    use super::{GuiOpTags, parse_gui_ops, tagged_ops};
    use crate::core::heap::Heap;
    use crate::host::gui::Op;
    use crate::host::gui::mesh::{LightKind, Scene};

    const CAMERA: &str = "[1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1]";

    /// `[:scene 0 0 8 8 {:camera … :lights <lights>}]` through `%gui-draw`'s parse: the scene,
    /// or the error `%gui-draw` raises.
    fn scene_with(lights: &str, material: &str) -> Result<Scene, String> {
        scene_keyed(lights, material, "")
    }

    /// The same, `more` keys added to the spec.
    fn scene_keyed(lights: &str, material: &str, more: &str) -> Result<Scene, String> {
        let mut heap = Heap::new();
        let source = format!(
            "[:scene 0 0 8 8 {{:camera {CAMERA} :lights {lights} {more} :draws [{{:mesh 1 :material {material}}}]}}]"
        );
        let op = crate::syntax::reader::read_one(&mut heap, &source).expect("reads");
        let tags = GuiOpTags::new();
        let ops = parse_gui_ops(
            &heap,
            tagged_ops(&heap, vec![op]),
            &tags,
            &mut super::fragments::FragmentPass::empty(),
        );
        tags.refused("%gui-draw")
            .map_err(|error| error.to_string())?;
        match ops.as_slice() {
            [Op::Scene(scene)] => Ok((**scene).clone()),
            _ => panic!("{} ops and no refusal", ops.len()),
        }
    }

    fn lights(lights: &str) -> Result<Scene, String> {
        scene_with(lights, "{}")
    }

    // (with the gui backend: without it `render_frame` refuses every frame, as not compiled in,
    // before it reads one op)
    #[cfg(feature = "gui")]
    #[test]
    fn render_frame_refuses_a_scene_naming_the_gpu_painter() {
        // ADR-909: the CPU painter draws no 3D; a frame holding a scene, at its top or inside a
        // block, is refused before anything is painted
        let scene = Op::Scene(std::sync::Arc::new(lights("[]").expect("a scene")));
        let inside = Op::AboveSeam {
            ops: vec![scene.clone()],
        };
        for ops in [vec![scene], vec![inside]] {
            let error = crate::host::gui::render_frame(ops, Default::default())
                .expect_err("a scene on the CPU painter");
            assert!(
                error.contains("needs the GPU painter") && error.contains("ADR-909"),
                "{error}"
            );
        }
        assert!(!crate::host::gui::holds_scene(&[Op::Clear]));
    }

    #[test]
    fn the_flat_sky_and_ground_are_refused_naming_the_environment() {
        // ADR-909: the hemisphere ambient is gone; a spec still naming it is refused, pointing to
        // `:environment`, not drawn with no ambient without a word
        for retired in ["sky", "ground"] {
            for value in ["[0.3 0.3 0.3]", "nil"] {
                let error =
                    scene_keyed("[]", "{}", &format!(":{retired} {value}")).expect_err(retired);
                assert!(
                    error.contains(&format!(":{retired} is gone (ADR-909)"))
                        && error.contains(":environment"),
                    "{retired} {value}: {error}"
                );
            }
        }
        let bare = scene_keyed("[]", "{}", "").expect("a scene with no ambient");
        assert_eq!(
            (
                bare.ambient_sh,
                bare.probes.is_none(),
                bare.environment.is_none()
            ),
            (None, true, true),
            "no ambient given: none"
        );
    }

    #[test]
    fn every_light_kind_reads_and_the_old_form_still_does() {
        let scene = lights(
            "[{:direction [0 -1 0] :color [1 1 1]}
              {:position [0 2 0] :color [3 3 3] :range 6}
              {:position [0 2 0] :direction [0 -1 0] :color [5 4 3] :range 8 :cone [0.3 0.6]
               :shadow {:resolution 512 :bias 2 :normal-bias 1 :near 0.1}}
              {:direction [1 -1 0] :shadow {:extent 3 :center [0 1 0]}}
              {:position [1 1 1] :shadow true}]",
        )
        .expect("lights");
        let kinds: Vec<LightKind> = scene.lights.iter().map(|light| light.kind).collect();
        assert_eq!(
            kinds,
            [
                LightKind::Directional,
                LightKind::Point,
                LightKind::Spot,
                LightKind::Directional,
                LightKind::Point
            ]
        );
        assert_eq!(scene.lights[1].range, 6.0);
        assert_eq!(scene.lights[2].cone, [0.3, 0.6]);
        let spot_shadow = scene.lights[2].shadow.as_ref().expect("a shadow");
        assert_eq!(
            (
                spot_shadow.resolution,
                spot_shadow.bias,
                spot_shadow.normal_bias,
                spot_shadow.near
            ),
            (512, 2.0, 1.0, 0.1)
        );
        let sun_shadow = scene.lights[3].shadow.as_ref().expect("a shadow");
        assert_eq!(
            (sun_shadow.extent, sun_shadow.center),
            (Some(3.0), Some([0.0, 1.0, 0.0]))
        );
        assert!(scene.lights[4].shadow.is_some());
        assert!(scene.lights[0].shadow.is_none());
        assert!(
            scene.draws[0].material.cast_shadow,
            "a draw casts by default"
        );
        let quiet = scene_with("[]", "{:cast-shadow false}").expect("a scene");
        assert!(!quiet.draws[0].material.cast_shadow);
    }

    #[test]
    fn a_malformed_light_is_refused_with_why() {
        let refused = |spec: &str, why: &str| {
            let error = lights(spec).expect_err(spec);
            assert!(
                error.contains("%gui-draw") && error.contains(why),
                "{spec}: {error:?} does not say {why:?}"
            );
        };
        refused("{:direction [0 -1 0]}", ":lights is a vector");
        refused("[[0 -1 0]]", "a light is a map");
        refused("[{:direction [0 -1 0] :intensity 2}]", "has no :intensity");
        refused(
            "[{:position [0 1 0] :direction [0 -1 0]}]",
            "give it a :cone",
        );
        refused("[{:direction [0 -1 0] :range 4}]", "give it a :position");
        refused("[{:color [1 1 1]}]", "needs a :direction");
        refused(
            "[{:position [0 1 0] :cone [0.2 0.4]}]",
            "needs a :direction",
        );
        refused("[{:direction [0 0 0]}]", "must not be [0 0 0]");
        refused("[{:direction [0 -1]}]", ":direction is 3 numbers");
        refused(
            "[{:direction [0 -1 0] :color [1 -1 1]}]",
            ":color is 0 or more",
        );
        refused(
            "[{:position [0 1 0] :range 0}]",
            ":range is a number above 0",
        );
        refused(
            "[{:position [0 1 0] :direction [0 -1 0] :cone [0.5 0.3]}]",
            "0 ≤ inner ≤ outer < π/2",
        );
        refused(
            "[{:position [0 1 0] :direction [0 -1 0] :cone [0.1 1.6]}]",
            "0 ≤ inner ≤ outer < π/2",
        );
        refused(
            "[{:direction [0 -1 0] :shadow :yes}]",
            ":shadow is true, false or a map",
        );
        refused(
            "[{:direction [0 -1 0] :shadow {:resolution 8}}]",
            ":resolution is a whole number",
        );
        refused(
            "[{:direction [0 -1 0] :shadow {:near 0.1}}]",
            "has no :near",
        );
        refused(
            "[{:position [0 1 0] :shadow {:extent 2}}]",
            "has no :extent",
        );
        refused(
            "[{:direction [0 -1 0] :shadow {:bias -1}}]",
            ":bias is 0 or more",
        );
        let nine = "{:direction [0 -1 0]} ".repeat(9);
        refused(&format!("[{nine}]"), "more than the 8");
        let five = "{:direction [0 -1 0] :shadow true} ".repeat(5);
        refused(&format!("[{five}]"), "more than the 4");
        let big = "{:position [0 1 0] :shadow {:resolution 4096}} ".repeat(2);
        refused(&format!("[{big}]"), "lower a :resolution");
        refused(
            &format!("[{big}]"),
            "need 201326592 texels together (12 maps of 4096²), more than 33554432",
        );
        // ADR-800: counted as the two arrays hold them, a 4096 spot with a 2048 point light's
        // cube is over the limit and with a 1024 one within it
        refused(
            "[{:position [0 2 0] :direction [0 -1 0] :cone [0.3 0.6] :shadow {:resolution 4096}}
              {:position [1 2 0] :shadow {:resolution 2048}}]",
            "need 41943040 texels together (1 map of 4096² and 6 maps of 2048²)",
        );
        let within = lights(
            "[{:position [0 2 0] :direction [0 -1 0] :cone [0.3 0.6] :shadow {:resolution 4096}}
              {:position [1 2 0] :shadow {:resolution 1024}}]",
        )
        .expect("a 4096 key and a 1024 point light's cube are within the limit");
        assert_eq!(within.lights.len(), 2);
        let error = scene_with("[]", "{:cast-shadow :no}").expect_err("cast-shadow");
        assert!(error.contains(":cast-shadow is true or false"), "{error}");
    }

    // ADR-870: `:subsurface true` scatters its skin's light across the picture; off without it
    #[test]
    fn a_scenes_subsurface_is_true_or_false_and_anything_else_is_refused() {
        assert!(!scene_keyed("[]", "{}", "").expect("a scene").subsurface);
        assert!(
            scene_keyed("[]", "{}", ":subsurface true")
                .expect("a scene")
                .subsurface
        );
        assert!(
            !scene_keyed("[]", "{}", ":subsurface false")
                .expect("a scene")
                .subsurface
        );
        let error = scene_keyed("[]", "{}", ":subsurface :on").expect_err("refused");
        assert!(error.contains(":subsurface is true or false"), "{error}");
    }

    // ADR-930: `:skin-shadows {:taps n :lifted bool}`, 16 taps and lifted by default, either key
    // alone keeps the other's default, and anything else is refused
    #[test]
    fn a_scenes_skin_shadows_are_taps_and_lifted_and_anything_else_is_refused() {
        use crate::host::gui::mesh::SkinShadows;
        let plain = scene_keyed("[]", "{}", "").expect("a scene");
        assert_eq!(
            plain.skin_shadows,
            SkinShadows {
                taps: 16,
                lifted: true
            }
        );
        let given =
            scene_keyed("[]", "{}", ":skin-shadows {:taps 32 :lifted false}").expect("a scene");
        assert_eq!(
            given.skin_shadows,
            SkinShadows {
                taps: 32,
                lifted: false
            }
        );
        let taps_alone = scene_keyed("[]", "{}", ":skin-shadows {:taps 8}").expect("a scene");
        assert_eq!(
            taps_alone.skin_shadows,
            SkinShadows {
                taps: 8,
                lifted: true
            }
        );
        for wrong in [
            ":skin-shadows {:taps 3}",
            ":skin-shadows {:taps 33}",
            ":skin-shadows {:taps 16.0}",
            ":skin-shadows {:lifted :yes}",
            ":skin-shadows {:tap 16}",
            ":skin-shadows 16",
        ] {
            let error = scene_keyed("[]", "{}", wrong).expect_err("refused");
            assert!(
                error.contains(":skin-shadows is {:taps n :lifted bool}"),
                "{wrong}: {error}"
            );
        }
    }

    // ADR-884: `:temporal true` resolves the picture over time; off without it. ADR-901:
    // `:temporal {:scale s}` draws it at s of its size (0.5 … 1), 1 by default
    #[test]
    fn a_scenes_temporal_is_true_false_or_its_scale_and_anything_else_is_refused() {
        let plain = scene_keyed("[]", "{}", "").expect("a scene");
        assert!(!plain.temporal);
        assert_eq!(plain.temporal_scale, 1.0);
        let on = scene_keyed("[]", "{}", ":temporal true").expect("a scene");
        assert!(on.temporal);
        assert_eq!(on.temporal_scale, 1.0);
        assert!(
            !scene_keyed("[]", "{}", ":temporal false")
                .expect("a scene")
                .temporal
        );
        let scaled = scene_keyed("[]", "{}", ":temporal {:scale 0.5}").expect("a scene");
        assert!(scaled.temporal);
        assert_eq!(scaled.temporal_scale, 0.5);
        let defaults = scene_keyed("[]", "{}", ":temporal {}").expect("a scene");
        assert!(defaults.temporal);
        assert_eq!(defaults.temporal_scale, 1.0);
        let error = scene_keyed("[]", "{}", ":temporal 0.9").expect_err("refused");
        assert!(error.contains(":temporal is {:scale s} or true"), "{error}");
        for wrong in [
            ":temporal {:scale 0.4}",
            ":temporal {:scale 1.5}",
            ":temporal {:scale :half}",
        ] {
            let error = scene_keyed("[]", "{}", wrong).expect_err("refused");
            assert!(
                error.contains(":temporal's :scale is a number 0.5 … 1"),
                "{wrong}: {error}"
            );
        }
        let error = scene_keyed("[]", "{}", ":temporal {:size 0.5}").expect_err("refused");
        assert!(error.contains(":temporal has no :size"), "{error}");
    }

    // ADR-907: `:cut true` marks the picture's first after a cut; false without it; refused unless
    // true or false
    #[test]
    fn a_scenes_cut_is_read_and_a_wrong_one_is_refused() {
        assert!(!scene_keyed("[]", "{}", "").expect("a scene").cut);
        assert!(scene_keyed("[]", "{}", ":cut true").expect("a scene").cut);
        assert!(!scene_keyed("[]", "{}", ":cut false").expect("a scene").cut);
        let error = scene_keyed("[]", "{}", ":cut 1").expect_err(":cut 1");
        assert!(error.contains(":cut is true or false"), "{error}");
    }

    // ADR-869: `:accumulate n` draws a still n times; 1 without it; refused unless 1 … 256
    #[test]
    fn a_scenes_accumulate_is_its_rounds_and_a_wrong_one_is_refused() {
        assert_eq!(scene_keyed("[]", "{}", "").expect("a scene").accumulate, 1);
        assert_eq!(
            scene_keyed("[]", "{}", ":accumulate 16")
                .expect("a scene")
                .accumulate,
            16
        );
        for wrong in [
            ":accumulate 0",
            ":accumulate 257",
            ":accumulate 2.5",
            ":accumulate :many",
        ] {
            let error = scene_keyed("[]", "{}", wrong).expect_err(wrong);
            assert!(
                error.contains(":accumulate is a whole number 1"),
                "{wrong}: {error}"
            );
        }
    }

    /// ADR-856: `:unlit` and `:distant` are read, an unlit one casts no shadow unless it says so,
    /// and `:distant` on a lit surface or a flag that is not true or false is refused.
    #[test]
    fn an_unlit_and_distant_material_is_read_and_a_wrong_one_refused() {
        let sky = scene_with("[]", "{:unlit true :distant true}").expect("a scene");
        let material = &sky.draws[0].material;
        assert!(material.unlit && material.distant && !material.cast_shadow);
        let sign = scene_with("[]", "{:unlit true :cast-shadow true}").expect("a scene");
        assert!(sign.draws[0].material.cast_shadow);
        assert!(
            !scene_with("[]", "{}").expect("a scene").draws[0]
                .material
                .unlit
        );
        let lit = scene_with("[]", "{:distant true}").expect_err("distant without unlit");
        assert!(lit.contains(":distant is for an :unlit one"), "{lit}");
        let wrong = scene_with("[]", "{:unlit :yes}").expect_err("unlit :yes");
        assert!(wrong.contains(":unlit is true or false"), "{wrong}");
    }

    /// ADR-813: a hair material's `:density` and `:clamp-planes` are read (each plane as its unit
    /// normal and `normal · point`), and a wrong one is refused, never drawn wrongly in silence.
    #[test]
    fn a_hair_materials_density_and_clamp_planes_are_read_or_refused() {
        let scene = scene_with(
            "[]",
            "{:surface :fibres :density 0.7 :clamp-planes [[3.2 1.0 1.894 0 0 -2]]}",
        )
        .expect("reads");
        let material = &scene.draws[0].material;
        assert!(material.fibres);
        assert!((material.fibre_density - 0.7).abs() < 1e-6);
        assert_eq!(material.clamp_planes.len(), 1);
        let plane = material.clamp_planes[0];
        assert!(
            (plane[2] + 1.0).abs() < 1e-6 && (plane[3] + 1.894).abs() < 1e-5,
            "{plane:?}"
        );
        assert!(
            (scene_with("[]", "{:surface :fibres}").expect("reads").draws[0]
                .material
                .fibre_density
                - 0.4)
                .abs()
                < 1e-6
        );
        let error = scene_with("[]", "{:surface :fibres :density -1}").expect_err("density");
        assert!(error.contains(":density is a number from 0"), "{error}");
        // (ADR-813 d) its strands' share of the light their shadow blocks: read, the default without
        // one, refused outside 0 … 1
        let keep = |text: &str| {
            scene_with("[]", text).map(|scene| scene.draws[0].material.fibre_shadow_keep)
        };
        assert!((keep("{:surface :fibres :shadow-keep 0.3}").expect("reads") - 0.3).abs() < 1e-6);
        assert_eq!(
            keep("{:surface :fibres}").expect("reads"),
            crate::host::gui::mesh::DEFAULT_FIBRE_SHADOW_KEEP
        );
        let error = keep("{:surface :fibres :shadow-keep 1.5}").expect_err("past whole");
        assert!(error.contains(":shadow-keep is a share"), "{error}");
        // (ADR-826) a skin's regions map: a texture handle, refused when not one
        assert_eq!(
            scene_with("[]", "{:surface :skin :regions 7}")
                .expect("reads")
                .draws[0]
                .material
                .regions,
            Some(7)
        );
        let error = scene_with("[]", "{:surface :skin :regions :map}").expect_err("not a handle");
        assert!(error.contains(":regions is a texture handle"), "{error}");
        // (ADR-825) its look keys: read, their defaults without, refused out of range
        let look = |text: &str| {
            scene_with("[]", text).map(|scene| {
                (
                    scene.draws[0].material.fibre_look,
                    scene.draws[0].material.fibre_cut,
                )
            })
        };
        let (given, cut) =
            look("{:surface :fibres :scatter-depth 1.2 :tip-lighten 0.15 :absorption 60}")
                .expect("reads");
        assert!(
            (given[1] - 1.2).abs() < 1e-6
                && (given[3] - 0.15).abs() < 1e-6
                && (cut[2] - 60.0).abs() < 1e-4
        );
        assert_eq!(
            look("{:surface :fibres}").expect("reads").0,
            [1.0, 0.5, 0.2, 0.0]
        );
        let error = look("{:surface :fibres :colour-spread 0.9}").expect_err("too wide");
        assert!(error.contains(":colour-spread is a number"), "{error}");
        let error = scene_with("[]", "{:surface :fibres :clamp-planes [[0 0 0 0 0 0]]}")
            .expect_err("no normal");
        assert!(error.contains(":clamp-planes are each"), "{error}");
    }

    #[test]
    fn a_map_level_reads_0_by_default_and_is_refused_past_3() {
        let far = scene_with("[]", "{:map-level 2}").expect("a scene");
        assert_eq!(far.draws[0].material.map_level, 2);
        let plain = scene_with("[]", "{}").expect("a scene");
        assert_eq!(plain.draws[0].material.map_level, 0);
        for wrong in ["{:map-level 4}", "{:map-level -1}", "{:map-level 1.5}"] {
            let error = scene_with("[]", wrong).expect_err("not a level");
            assert!(error.contains(":map-level is 0, 1, 2 or 3"), "{error}");
        }
    }

    #[test]
    fn strand_lod_and_scatter_through_read_off_by_default_and_refused_when_wrong() {
        // ADR-881
        let given = scene_with(
            "[]",
            "{:surface :fibres :strand-lod true :scatter-through 0.6}",
        )
        .expect("a scene");
        assert_eq!(
            given.draws[0].material.strand_lod,
            crate::host::gui::mesh::STRAND_LOD_PIXELS
        );
        assert!((given.draws[0].material.fibre_cut[3] - 0.6).abs() < 1e-6);
        let plain = scene_with("[]", "{:surface :fibres}").expect("a scene");
        assert_eq!(plain.draws[0].material.strand_lod, 0.0);
        // `:keep-off` (ADR-890 as amended): a draw's own word, off unless given
        assert!(!plain.draws[0].material.keep_off);
        assert!(
            scene_with("[]", "{:surface :fibres :keep-off true}")
                .expect("a scene")
                .draws[0]
                .material
                .keep_off
        );
        assert!(scene_with("[]", "{:surface :fibres :keep-off 3}").is_err());
        let pixels =
            scene_with("[]", "{:surface :fibres :strand-lod 2.5}").expect("a width in pixels");
        assert_eq!(pixels.draws[0].material.strand_lod, 2.5);
        // `:back-scatter` (ADR-882): all the fibres send unless asked (ADR-914), 0 … 2
        assert_eq!(plain.draws[0].material.back_scatter, 1.0);
        let scattered =
            scene_with("[]", "{:surface :fibres :back-scatter 1.2}").expect("a back-scatter");
        assert!((scattered.draws[0].material.back_scatter - 1.2).abs() < 1e-6);
        assert!(scene_with("[]", "{:surface :fibres :back-scatter 3}").is_err());
        assert_eq!(plain.draws[0].material.fibre_cut[3], 0.0);
        let error = scene_with("[]", "{:surface :fibres :strand-lod -1}").expect_err("not a width");
        assert!(
            error.contains(":strand-lod is true, false or the pixels"),
            "{error}"
        );
        let error =
            scene_with("[]", "{:surface :fibres :scatter-through 1.5}").expect_err("past all");
        assert!(error.contains(":scatter-through is a number"), "{error}");
    }

    #[test]
    fn melanin_map_and_dye_read_absent_by_default_and_refused_when_wrong() {
        // ADR-880
        let given = scene_with(
            "[]",
            "{:surface :fibres :melanin-map 9 :dye-color [0.8 0.2 0.1]}",
        )
        .expect("a scene");
        assert_eq!(given.draws[0].material.melanin_map, Some(9));
        assert_eq!(given.draws[0].material.dye_color, Some([0.8, 0.2, 0.1]));
        let plain = scene_with("[]", "{:surface :fibres}").expect("a scene");
        assert_eq!(plain.draws[0].material.melanin_map, None);
        assert_eq!(plain.draws[0].material.dye_color, None);
        let error =
            scene_with("[]", "{:surface :fibres :melanin-map :map}").expect_err("not a handle");
        assert!(
            error.contains(":melanin-map is a texture handle"),
            "{error}"
        );
        let error =
            scene_with("[]", "{:surface :fibres :dye-color [1.5 0 0]}").expect_err("past 1");
        assert!(error.contains(":dye-color is three numbers"), "{error}");
        let error = scene_with("[]", "{:surface :fibres :dye-color [1 0]}").expect_err("two");
        assert!(error.contains(":dye-color is three numbers"), "{error}");
    }

    #[test]
    fn contact_caster_read_and_false_by_default() {
        // ADR-837
        let given = scene_with("[]", "{:contact-caster true}").expect("a scene");
        assert!(given.draws[0].material.contact_caster);
        let plain = scene_with("[]", "{}").expect("a scene");
        assert!(!plain.draws[0].material.contact_caster);
    }

    #[test]
    fn sheen_cloth_read_clamped_and_absent_by_default() {
        // ADR-836: [r g b roughness], the colour to 0 … 1, the roughness to 0.07 … 1
        let given = scene_with("[]", "{:sheen-cloth [0.9 1.4 0.5 0.01]}").expect("a scene");
        assert_eq!(
            given.draws[0].material.sheen_cloth,
            Some([0.9, 1.0, 0.5, 0.07])
        );
        let plain = scene_with("[]", "{}").expect("a scene");
        assert_eq!(plain.draws[0].material.sheen_cloth, None);
    }

    #[test]
    fn a_garments_contacts_and_draws_are_read_and_packed() {
        // ADR-839: `:garment` on a contact and on a material; the contact's flag in its drag's
        // fourth float, the material's as texture bit 8192 (the GPU push-out net reads both)
        let scene = scene_keyed(
            "[]",
            "{:deform true :garment true}",
            ":contacts [{:sphere [0 1 0 0.1] :garment true} {:sphere [0 2 0 0.1]}]",
        )
        .expect("a scene");
        assert_eq!(scene.contact_garments, vec![true, false]);
        assert!(scene.draws[0].material.garment && scene.draws[0].material.deform);
        let plain = scene_keyed("[]", "{}", ":contacts [{:sphere [0 1 0 0.1]}]").expect("a scene");
        assert_eq!(plain.contact_garments, vec![false]);
        assert!(!plain.draws[0].material.garment);
    }

    #[test]
    fn a_stretched_knits_keys_are_read_clamped() {
        // ADR-840: the stretch from uv2, the knit's cover at rest (0 … 1) and its layers (1 … 8)
        let scene = scene_with(
            "[]",
            "{:surface :blend :stretch-from-uv2 true :knit-cover 0.96 :knit-layers 2}",
        )
        .expect("a scene");
        let material = &scene.draws[0].material;
        assert!(material.stretch_from_uv2);
        assert_eq!((material.knit_cover, material.knit_layers), (0.96, 2.0));
        let clamped = scene_with("[]", "{:knit-cover 1.4 :knit-layers 0}").expect("a scene");
        let material = &clamped.draws[0].material;
        assert_eq!((material.knit_cover, material.knit_layers), (1.0, 1.0));
        let plain = scene_with("[]", "{}").expect("a scene");
        let material = &plain.draws[0].material;
        assert!(!material.stretch_from_uv2);
        assert_eq!((material.knit_cover, material.knit_layers), (0.0, 1.0));
    }

    #[test]
    fn see_through_and_show_stretch_are_read_clamped_and_off_by_default() {
        // ADR-842: the share of what is behind that shows through (0 … 1), and the stretch shown
        let scene = scene_with("[]", "{:see-through 0.2 :show-stretch true}").expect("a scene");
        let material = &scene.draws[0].material;
        assert_eq!(material.see_through, 0.2);
        assert!(material.show_stretch);
        let clamped = scene_with("[]", "{:see-through 1.5}").expect("a scene");
        assert_eq!(clamped.draws[0].material.see_through, 1.0);
        // and how far off her a knit still lets her skin through (metres, 0.5 mm … 5 cm)
        let reach = scene_with("[]", "{:knit-contact 0.004}").expect("a scene");
        assert_eq!(reach.draws[0].material.knit_contact, 0.004);
        let far = scene_with("[]", "{:knit-contact 1}").expect("a scene");
        assert_eq!(far.draws[0].material.knit_contact, 0.05);
        let plain = scene_with("[]", "{}").expect("a scene");
        let material = &plain.draws[0].material;
        assert_eq!(material.see_through, 0.0);
        assert!(!material.show_stretch);
        assert_eq!(material.knit_contact, 0.003);
    }

    #[test]
    fn contact_shadows_is_read_on_by_default_and_a_wrong_one_refused() {
        // ADR-878
        let cap = scene_with("[]", "{:contact-shadows false}").expect("a scene");
        assert!(!cap.draws[0].material.contact_shadows);
        let plain = scene_with("[]", "{}").expect("a scene");
        assert!(plain.draws[0].material.contact_shadows);
        assert!(scene_with("[]", "{:contact-shadows 0.5}").is_err());
    }

    #[test]
    fn occlusion_shadows_is_read_off_by_default_and_a_wrong_one_refused() {
        // ADR-871
        let teeth = scene_with("[]", "{:occlusion-shadows true}").expect("a scene");
        assert!(teeth.draws[0].material.occlusion_shadows);
        let plain = scene_with("[]", "{}").expect("a scene");
        assert!(!plain.draws[0].material.occlusion_shadows);
        assert!(scene_with("[]", "{:occlusion-shadows 0.5}").is_err());
    }

    #[test]
    fn surroundings_read_clamped_and_absent_by_default() {
        // ADR-831: the surroundings' albedo, each channel kept to 0 … 1; nil when not given
        let given = scene_with("[]", "{:surroundings [0.39 0.14 1.5]}").expect("a scene");
        assert_eq!(
            given.draws[0].material.surroundings,
            Some([0.39, 0.14, 1.0])
        );
        let plain = scene_with("[]", "{}").expect("a scene");
        assert_eq!(plain.draws[0].material.surroundings, None);
    }

    #[test]
    fn soft_shadows_sh_ambient_lobes_and_occlusion_read_and_default() {
        // ADR-793: every new key read, and what each is without it
        let scene = scene_keyed(
            "[{:position [0 2 0] :direction [0 -1 0] :cone [0.3 0.6] :size 0.4
               :shadow {:softness 24}}
              {:direction [1 -1 0] :angle 0.0093 :shadow true}
              {:position [0 1 0] :shadow true}]",
            "{:surface :skin :specular 0.35 :lobes [0.8 1.4 0.9] :occlusion 5}",
            ":ambient-sh [[1 1 1] [0 0.5 0] [0 0 0] [0 0 0] [0 0 0] [0 0 0] [0 0 0] [0 0 0] [0.1 0.2 0.3]]",
        )
        .expect("a scene");
        let spot = &scene.lights[0];
        assert_eq!(spot.size, 0.4);
        assert_eq!(spot.shadow.as_ref().unwrap().softness, 24.0);
        assert_eq!(scene.lights[1].size, 0.0093);
        assert_eq!(scene.lights[1].shadow.as_ref().unwrap().softness, 0.0);
        assert_eq!(scene.lights[2].size, 0.0, "a light is a point by default");
        let sh = scene.ambient_sh.expect("the SH ambient");
        assert_eq!(
            (sh[0], sh[1], sh[8]),
            ([1.0; 3], [0.0, 0.5, 0.0], [0.1, 0.2, 0.3])
        );
        let material = &scene.draws[0].material;
        assert_eq!(material.lobes, Some([0.8, 1.4, 0.9]));
        assert_eq!(material.occlusion, Some(5));
        assert!(
            (material.f0() - 0.028).abs() < 1e-6,
            "skin's F0: {}",
            material.f0()
        );
        let plain = lights("[]").expect("a scene");
        assert_eq!(
            plain.ambient_sh, None,
            "no :ambient-sh: no ambient light (ADR-909)"
        );
        let default = &plain.draws[0].material;
        assert_eq!(
            (default.lobes(), default.occlusion),
            ([1.0, 1.0, 1.0], None)
        );
        assert!((default.f0() - 0.04).abs() < 1e-6, "the default F0 is 4 %");
        let skin = scene_with("[]", "{:surface :skin}").expect("a scene");
        assert_eq!(
            skin.draws[0].material.lobes(),
            crate::host::gui::mesh::SKIN_LOBES
        );
    }

    #[test]
    fn a_suns_cascades_are_read_and_malformed_ones_refused_with_why() {
        // ADR-899
        let scene = lights(
            "[{:direction [-1 -1 0] :shadow {:cascades 4 :split 0.5 :distance 60 :resolution 2048}}
              {:direction [0 -1 0] :shadow true}]",
        )
        .expect("a scene");
        let cut = scene.lights[0].shadow.as_ref().unwrap();
        assert_eq!(
            (cut.cascades, cut.split, cut.distance),
            (4, 0.5, Some(60.0))
        );
        assert_eq!(scene.lights[0].shadow_views(), 4);
        let plain = scene.lights[1].shadow.as_ref().unwrap();
        assert_eq!(
            (plain.cascades, plain.split, plain.distance),
            (1, crate::host::gui::mesh::DEFAULT_CASCADE_SPLIT, None)
        );
        let refused = |result: Result<Scene, String>, why: &str| {
            let error = result.expect_err(why);
            assert!(
                error.contains("%gui-draw") && error.contains(why),
                "{error:?} does not say {why:?}"
            );
        };
        refused(
            lights("[{:direction [0 -1 0] :shadow {:cascades 5}}]"),
            ":shadow :cascades is a whole number, 1 … 4, not 5",
        );
        refused(
            lights("[{:direction [0 -1 0] :shadow {:cascades 2.0}}]"),
            ":shadow :cascades is a whole number",
        );
        refused(
            lights("[{:direction [0 -1 0] :shadow {:cascades 3 :split 1.5}}]"),
            ":shadow :split is 0 (even slices) … 1 (logarithmic), not 1.5",
        );
        refused(
            lights("[{:direction [0 -1 0] :shadow {:cascades 3 :distance 0}}]"),
            ":distance",
        );
        refused(
            lights("[{:direction [0 -1 0] :shadow {:cascades 3 :extent 4}}]"),
            ":shadow :cascades follow the camera and take no :extent or :center",
        );
        refused(
            lights("[{:direction [0 -1 0] :shadow {:split 0.5}}]"),
            ":shadow :split and :distance cut :cascades",
        );
        refused(
            lights("[{:position [0 1 0] :shadow {:cascades 2}}]"),
            "has no :cascades",
        );
        // a sun's four cascades of 4096 are counted as four maps against the limit
        refused(
            lights("[{:direction [0 -1 0] :shadow {:cascades 4 :resolution 4096}}]"),
            "the shadow maps need 67108864 texels together (4 maps of 4096²)",
        );
    }

    #[test]
    fn a_malformed_soft_shadow_sh_ambient_or_lobes_is_refused_with_why() {
        let refused = |result: Result<Scene, String>, why: &str| {
            let error = result.expect_err(why);
            assert!(
                error.contains("%gui-draw") && error.contains(why),
                "{error:?} does not say {why:?}"
            );
        };
        refused(
            lights("[{:direction [0 -1 0] :shadow {:softness -0.1}}]"),
            ":shadow :softness is 0 or more metres",
        );
        refused(
            lights("[{:position [0 1 0] :size -1}]"),
            ":size is 0 or more metres",
        );
        refused(
            lights("[{:direction [0 -1 0] :angle :wide}]"),
            ":angle is 0 or more radians",
        );
        refused(
            lights("[{:direction [0 -1 0] :size 0.4}]"),
            "its :angle, in radians",
        );
        refused(
            lights("[{:position [0 1 0] :angle 0.1}]"),
            "its :size, in metres",
        );
        refused(
            scene_keyed("[]", "{}", ":ambient-sh [[1 1 1]]"),
            ":ambient-sh is 9 [r g b]",
        );
        let short = "[1 1] ".repeat(9);
        refused(
            scene_keyed("[]", "{}", &format!(":ambient-sh [{short}]")),
            ":ambient-sh is 9 [r g b]",
        );
        refused(
            scene_with("[]", "{:lobes [0.75 1.3]}"),
            ":lobes is [rough-a rough-b mix]",
        );
        refused(
            scene_with("[]", "{:lobes [0 1.3 0.85]}"),
            ":lobes is [rough-a rough-b mix]",
        );
        refused(
            scene_with("[]", "{:lobes [0.75 1.3 1.5]}"),
            ":lobes is [rough-a rough-b mix]",
        );
    }

    #[test]
    fn a_skins_scatter_reads_and_defaults_and_its_old_meaning_is_refused_with_why() {
        // ADR-794: `:scatter` is how far light travels under skin; without it, human skin on
        // a mesh in metres (a curvature a metre is a thousandth of one a millimetre)
        use crate::host::gui::mesh::DEFAULT_SCATTER;
        let default = scene_with("[]", "{:surface :skin}").expect("a scene");
        let material = &default.draws[0].material;
        assert_eq!(material.scatter, None);
        assert_eq!(DEFAULT_SCATTER, 1.0);
        assert_eq!(material.scatter_scale(), 0.001);
        let given = scene_with("[]", "{:surface :skin :scatter 2.5}").expect("a scene");
        assert_eq!(given.draws[0].material.scatter, Some(2.5));
        assert_eq!(given.draws[0].material.scatter_scale(), 0.0025);
        let none = scene_with("[]", "{:surface :skin :scatter 0}").expect("a scene");
        assert_eq!(none.draws[0].material.scatter, Some(0.0));
        assert_eq!(none.draws[0].material.scatter_scale(), 0.0);
        let refused = |material: &str, why: &str| {
            let error = scene_with("[]", material).expect_err(material);
            assert!(
                error.contains("%gui-draw") && error.contains(why),
                "{material}: {error:?} does not say {why:?}"
            );
        };
        let scatter = ":scatter is how far light travels under a :skin surface";
        // the wrapped diffuse's colour and reach, as a game wrote them before
        refused("{:surface :skin :scatter [0.8 0.62 0.55]}", scatter);
        refused("{:surface :skin :scatter -1}", scatter);
        refused("{:surface :skin :scatter :deep}", scatter);
        refused("{:surface :skin :scatter 1e9}", scatter);
    }

    #[test]
    fn a_detail_tile_reads_and_defaults_and_a_malformed_one_is_refused_with_why() {
        // ADR-797: without the keys a material has no tile; with only `:detail`, the tile once
        // across the UV square, as baked
        use crate::host::gui::mesh::{DEFAULT_DETAIL_CAVITY, DEFAULT_DETAIL_STRENGTH, Material};
        let none = scene_with("[]", "{:surface :skin}").expect("a scene");
        let material = &none.draws[0].material;
        assert_eq!(material.detail, None);
        assert_eq!(material.detail_scale, [1.0, 1.0]);
        assert_eq!(
            (material.detail_strength, material.detail_cavity),
            (DEFAULT_DETAIL_STRENGTH, DEFAULT_DETAIL_CAVITY)
        );
        assert_eq!((DEFAULT_DETAIL_STRENGTH, DEFAULT_DETAIL_CAVITY), (1.0, 1.0));
        let bare = scene_with("[]", "{:detail 7}").expect("a scene");
        let material = &bare.draws[0].material;
        assert_eq!(material.detail, Some(7));
        assert_eq!(material.detail_texture(), Some(7));
        assert_eq!(material.detail_scale, [1.0, 1.0]);
        // every key, the scale as one number and as [u v]
        let given = scene_with(
            "[]",
            "{:surface :skin :detail 7 :detail-scale 60 :detail-strength 0.5 :detail-cavity 0.25}",
        )
        .expect("a scene");
        let material = &given.draws[0].material;
        assert_eq!(material.detail_scale, [60.0, 60.0]);
        assert_eq!(
            (material.detail_strength, material.detail_cavity),
            (0.5, 0.25)
        );
        let pair = scene_with("[]", "{:detail 7 :detail-scale [40 80.5]}").expect("a scene");
        assert_eq!(pair.draws[0].material.detail_scale, [40.0, 80.5]);
        let ends = scene_with(
            "[]",
            "{:detail 0 :detail-scale 4096 :detail-strength 16 :detail-cavity 0}",
        )
        .expect("a scene");
        let material = &ends.draws[0].material;
        assert_eq!(material.detail, Some(0));
        assert_eq!(material.detail_scale, [4096.0, 4096.0]);
        assert_eq!(
            (material.detail_strength, material.detail_cavity),
            (16.0, 0.0)
        );
        // nil is the key left out; a hair surface keeps the handle and reads no tile
        let nil = scene_with(
            "[]",
            "{:detail nil :detail-scale nil :detail-strength nil :detail-cavity nil}",
        )
        .expect("a scene");
        assert_eq!(nil.draws[0].material, Material::default());
        let hair = scene_with("[]", "{:surface :hair :detail 7}").expect("a scene");
        assert_eq!(hair.draws[0].material.detail, Some(7));
        assert_eq!(hair.draws[0].material.detail_texture(), None);
        let refused = |material: &str, why: &str| {
            let error = scene_with("[]", material).expect_err(material);
            assert!(
                error.contains("%gui-draw") && error.contains(why),
                "{material}: {error:?} does not say {why:?}"
            );
        };
        let handle = ":detail is a texture handle";
        refused("{:detail :pores}", handle);
        refused("{:detail -1}", handle);
        refused("{:detail 1.5}", handle);
        refused("{:detail [7]}", handle);
        let scale = ":detail-scale is how many times its :detail tile repeats";
        refused("{:detail 7 :detail-scale 0}", scale);
        refused("{:detail 7 :detail-scale -60}", scale);
        refused("{:detail 7 :detail-scale 5000}", scale);
        refused("{:detail 7 :detail-scale [60]}", scale);
        refused("{:detail 7 :detail-scale [60 0]}", scale);
        refused("{:detail 7 :detail-scale [60 60 60]}", scale);
        refused("{:detail 7 :detail-scale :fine}", scale);
        // ADR-865: a tile's true size, in the mesh's units, in place of its repeats
        let sized =
            scene_with("[]", "{:surface :skin :detail 7 :detail-size 0.0085}").expect("a scene");
        assert_eq!(sized.draws[0].material.detail_size, Some(0.0085));
        assert_eq!(bare.draws[0].material.detail_size, None);
        let size = ":detail-size is how large its :detail tile is on the surface";
        refused("{:detail 7 :detail-size 0}", size);
        refused("{:detail 7 :detail-size -0.01}", size);
        refused("{:detail 7 :detail-size [0.01 0.01]}", size);
        let strength = ":detail-strength is what its :detail normal's slope is multiplied by";
        refused("{:detail 7 :detail-strength -0.5}", strength);
        refused("{:detail 7 :detail-strength 17}", strength);
        refused("{:detail 7 :detail-strength [1 1]}", strength);
        let cavity = ":detail-cavity is how much its :detail tile's cavity damps the specular";
        refused("{:detail 7 :detail-cavity 1.5}", cavity);
        refused("{:detail 7 :detail-cavity -0.1}", cavity);
        refused("{:detail 7 :detail-cavity true}", cavity);
    }

    #[test]
    fn a_lights_shape_the_emitters_and_a_coat_read_and_default() {
        // ADR-795: without the keys a light is a point, a scene has no emitters, a material no
        // coat; `:rim` is a key a material no longer has, ignored as any unknown one
        use crate::host::gui::mesh::{EmitterShape, LightShape, Material};
        let plain = scene_with(
            "[{:position [0 2 0] :direction [0 -1 0] :cone [0.3 0.6] :size 0.4}]",
            "{:rim 0.5}",
        )
        .expect("a scene");
        assert_eq!(plain.lights[0].shape, None);
        assert!(plain.emitters.is_empty());
        assert_eq!(plain.draws[0].material, Material::default());
        let scene = scene_keyed(
            "[{:position [0 2 1] :direction [0 -1 -1] :cone [0.5 0.8]
               :shape :rect :extent [1.2 0.8] :up [0 0 1]}
              {:position [0 2 1] :direction [0 -1 -1] :cone [0.5 0.8] :shape :rect :extent [1 2]}
              {:position [0 2 0] :size 0.1 :shape :sphere}
              {:direction [0 -1 0] :angle 0.02 :shape :disc}]",
            "{:coat [0.5 0.15]}",
            ":emitters [{:shape :rect :position [1.7 1.6 -4.5] :direction [0 0 1] :extent [1.5 1.3]
                         :radiance [6 7 8]}
                        {:shape :rect :position [0 1 0] :direction [1 0 0] :up [0 0 1]
                         :extent [1 2] :radiance [0 0 0]}
                        {:shape :disc :position [0 1 0] :direction [0 -1 0] :size 0.5
                         :radiance [1 1 1]}
                        {:shape :sphere :position [0 1 0] :size 0.25 :radiance [2 2 2]}]",
        )
        .expect("a scene");
        assert_eq!(
            scene.lights[0].shape,
            Some(LightShape {
                shape: EmitterShape::Rect,
                extent: [1.2, 0.8],
                up: [0.0, 0.0, 1.0]
            })
        );
        // (ADR-959: its shadow is softened by its own face, the disc of its area)
        let round = 2.0 * (1.2_f32 * 0.8 / std::f32::consts::PI).sqrt();
        assert!(
            (scene.lights[0].size - round).abs() < 1e-6,
            "{}",
            scene.lights[0].size
        );
        assert!((scene.lights[1].size - super::rect_size(1.0, 2.0)).abs() < 1e-6);
        assert_eq!(
            scene.lights[1].shape,
            Some(LightShape {
                shape: EmitterShape::Rect,
                extent: [1.0, 2.0],
                up: [0.0, 1.0, 0.0]
            })
        );
        let shapes: Vec<_> = scene.lights[2..]
            .iter()
            .map(|light| light.shape.map(|shape| shape.shape))
            .collect();
        assert_eq!(
            shapes,
            [Some(EmitterShape::Sphere), Some(EmitterShape::Disc)]
        );
        let disc = lights(
            "[{:position [0 2 1] :direction [0 -1 0] :cone [0.5 0.8] :size 0.3 :shape :disc}]",
        )
        .expect("a disc");
        assert_eq!(
            disc.lights[0].shape.map(|shape| shape.shape),
            Some(EmitterShape::Disc)
        );
        assert_eq!(scene.draws[0].material.coat, Some([0.5, 0.15]));
        let window = &scene.emitters[0];
        assert_eq!(
            (window.shape, window.position, window.direction, window.up),
            (
                EmitterShape::Rect,
                [1.7, 1.6, -4.5],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0]
            )
        );
        assert_eq!(
            (window.extent, window.radiance),
            ([1.5, 1.3], [6.0, 7.0, 8.0])
        );
        assert_eq!(scene.emitters[1].up, [0.0, 0.0, 1.0]);
        assert_eq!(
            (scene.emitters[2].shape, scene.emitters[2].extent),
            (EmitterShape::Disc, [0.5, 0.5])
        );
        assert_eq!(
            (scene.emitters[3].shape, scene.emitters[3].extent),
            (EmitterShape::Sphere, [0.25, 0.25])
        );
        // nil is the key left out; the ends of a coat's range
        let nil = scene_keyed("[]", "{:coat nil}", ":emitters nil").expect("a scene");
        assert_eq!(nil.draws[0].material.coat, None);
        assert!(nil.emitters.is_empty());
        let ends = scene_with("[]", "{:coat [1 0]}").expect("a scene");
        assert_eq!(ends.draws[0].material.coat, Some([1.0, 0.0]));
        // eight shapes together: five lights' and three emitters'
        let five = "{:position [0 2 0] :size 0.1 :shape :sphere} ".repeat(5);
        let emitter = "{:shape :sphere :position [0 1 0] :size 0.25 :radiance [2 2 2]} ";
        let full = scene_keyed(
            &format!("[{five}]"),
            "{}",
            &format!(":emitters [{}]", emitter.repeat(3)),
        )
        .expect("eight shapes");
        assert_eq!(full.emitters.len(), 3);
    }

    #[test]
    fn a_malformed_shape_emitter_or_coat_is_refused_with_why() {
        let refused = |result: Result<Scene, String>, why: &str| {
            let error = result.expect_err(why);
            assert!(
                error.contains("%gui-draw") && error.contains(why),
                "{error:?} does not say {why:?}"
            );
        };
        let spot = "{:position [0 2 0] :direction [0 -1 0] :cone [0.3 0.6]";
        refused(
            lights(&format!("[{spot} :shape :square}}]")),
            ":shape is :disc, :rect or :sphere",
        );
        refused(
            lights(&format!("[{spot} :shape \"rect\"}}]")),
            ":shape is :disc, :rect or :sphere",
        );
        // a shape without the size it is drawn at
        refused(
            lights(&format!("[{spot} :shape :disc}}]")),
            ":shape :disc is as big as the light's :size",
        );
        refused(
            lights(&format!("[{spot} :shape :sphere :size 0}}]")),
            ":shape :sphere is as big as the light's :size",
        );
        refused(
            lights(&format!("[{spot} :shape :rect :size 0.5}}]")),
            ":shape :rect needs an :extent",
        );
        refused(
            lights("[{:direction [0 -1 0] :shape :disc}]"),
            "as big as its :angle",
        );
        // an extent that is not two lengths, an up that points nowhere
        for extent in ["[1]", "[1 0]", "[1 -2]", "[1 2 3]", "1.5", ":wide"] {
            refused(
                lights(&format!("[{spot} :shape :rect :extent {extent}}}]")),
                ":extent is",
            );
        }
        refused(
            lights(&format!(
                "[{spot} :shape :rect :extent [1 2] :up [0 0 0]}}]"
            )),
            ":up must not be [0 0 0]",
        );
        refused(
            lights(&format!("[{spot} :shape :rect :extent [1 2] :up [0 1]}}]")),
            ":up is 3 numbers",
        );
        // a rectangle's keys on what is not one, and shapes a kind of light cannot have
        refused(
            lights(&format!("[{spot} :size 0.5 :shape :disc :extent [1 2]}}]")),
            ":extent and :up are a :shape :rect's",
        );
        refused(
            lights(&format!("[{spot} :up [0 1 0]}}]")),
            ":extent and :up are a :shape :rect's",
        );
        // ADR-959: a rectangle is one face, its shadow's too: no second size beside it
        refused(
            lights(&format!(
                "[{spot} :size 2.0 :shape :rect :extent [0.55 0.4]}}]"
            )),
            "drop its :size",
        );
        refused(
            lights("[{:position [0 2 0] :shape :rect :extent [1 2]}]"),
            "has no :extent (a :shape :rect's, which only a spot light takes)",
        );
        refused(
            lights("[{:position [0 2 0] :size 0.5 :shape :disc}]"),
            "a point light's :shape is :sphere",
        );
        refused(
            lights("[{:direction [0 -1 0] :angle 0.1 :shape :rect}]"),
            "a directional light's :shape is a :disc",
        );
        refused(
            lights("[{:direction [0 -1 0] :angle 0.1 :shape :disc :up [0 1 0]}]"),
            "has no :up",
        );
        // the emitters
        let emitters = |spec: &str| scene_keyed("[]", "{}", &format!(":emitters {spec}"));
        refused(emitters("{:shape :rect}"), ":emitters is a vector");
        refused(emitters("[:window]"), "emitter 0: an emitter is a map");
        refused(
            emitters("[{:position [0 1 0] :radiance [1 1 1]}]"),
            "an emitter needs a :shape",
        );
        refused(
            emitters("[{:shape :cube :position [0 1 0] :radiance [1 1 1]}]"),
            ":shape is :disc, :rect or :sphere",
        );
        let rect =
            "{:shape :rect :position [0 1 0] :direction [0 0 1] :extent [1 2] :radiance [1 1 1]";
        refused(
            emitters(&format!("[{rect}}} {rect} :color [1 1 1]}}]")),
            "emitter 1: a :rect emitter has no :color",
        );
        refused(
            emitters(&format!("[{rect} :size 2}}]")),
            "a :rect emitter has no :size",
        );
        refused(
            emitters("[{:shape :rect :direction [0 0 1] :extent [1 2] :radiance [1 1 1]}]"),
            "a :rect emitter needs a :position",
        );
        refused(
            emitters("[{:shape :rect :position [0 1 0] :extent [1 2] :radiance [1 1 1]}]"),
            "a :rect emitter needs a :direction",
        );
        refused(
            emitters("[{:shape :rect :position [0 1 0] :direction [0 0 1] :radiance [1 1 1]}]"),
            "a :rect emitter needs a :extent",
        );
        refused(
            emitters("[{:shape :rect :position [0 1 0] :direction [0 0 1] :extent [1 2]}]"),
            "a :rect emitter needs a :radiance",
        );
        refused(
            emitters(
                "[{:shape :rect :position [0 1 0] :direction [0 0 0] :extent [1 2] :radiance [1 1 1]}]",
            ),
            ":direction must not be [0 0 0]",
        );
        refused(
            emitters(
                "[{:shape :rect :position [0 1 0] :direction [0 0 1] :extent [1 0] :radiance [1 1 1]}]",
            ),
            ":extent is [width height], metres above 0",
        );
        refused(
            emitters(
                "[{:shape :rect :position [0 1] :direction [0 0 1] :extent [1 2] :radiance [1 1 1]}]",
            ),
            ":position is 3 numbers",
        );
        refused(
            emitters(&format!("[{rect} :up [0 0 0]}}]")),
            ":up must not be [0 0 0]",
        );
        refused(
            emitters(
                "[{:shape :rect :position [0 1 0] :direction [0 0 1] :extent [1 2] :radiance [1 -1 1]}]",
            ),
            ":radiance is 0 or more",
        );
        refused(
            emitters("[{:shape :disc :position [0 1 0] :direction [0 0 1] :radiance [1 1 1]}]"),
            "a :disc emitter needs a :size",
        );
        refused(
            emitters(
                "[{:shape :disc :position [0 1 0] :direction [0 0 1] :size 0 :radiance [1 1 1]}]",
            ),
            ":size is its diameter, metres above 0",
        );
        refused(
            emitters("[{:shape :sphere :position [0 1 0] :size [1 1] :radiance [1 1 1]}]"),
            ":size is its diameter, metres above 0",
        );
        refused(
            emitters(
                "[{:shape :sphere :position [0 1 0] :direction [0 0 1] :size 1 :radiance [1 1 1]}]",
            ),
            "a :sphere emitter has no :direction",
        );
        // more shapes than a scene's reflections show: nine emitters, or eight and a shaped light
        let sphere = "{:shape :sphere :position [0 1 0] :size 0.25 :radiance [2 2 2]} ";
        refused(
            emitters(&format!("[{}]", sphere.repeat(9))),
            "9 :emitters is more than the 8 shapes",
        );
        refused(
            scene_keyed(
                "[{:position [0 2 0] :size 0.1 :shape :sphere}]",
                "{}",
                &format!(":emitters [{}]", sphere.repeat(8)),
            ),
            "1 lights with a :shape and 8 :emitters are more than the 8 shapes",
        );
        // a coat
        let coat = ":coat is [strength roughness]";
        for given in [
            "0.5",
            "[0.5]",
            "[0.5 0.1 0.2]",
            "[1.5 0.1]",
            "[0.5 -0.1]",
            "[0.5 2]",
            ":wet",
            "true",
        ] {
            refused(scene_with("[]", &format!("{{:coat {given}}}")), coat);
        }
    }

    #[test]
    fn an_eyes_optics_read_and_default() {
        // ADR-796: where its eyes are in the mesh at rest, and their shape
        use crate::host::gui::mesh::{
            DEFAULT_CORNEA_RADIUS, DEFAULT_EYE_IOR, DEFAULT_EYE_RADIUS, DEFAULT_IRIS_CONCAVITY,
            DEFAULT_IRIS_DEPTH, DEFAULT_IRIS_RADIUS, DEFAULT_PUPIL, EyeAt, Surface,
        };
        let one = "{:centre [0.03 1.5 0.1] :axis [0 0 2] :iris-uv [0.3 0.7]}";
        let scene = scene_with(
            "[]",
            &format!("{{:surface :eye :eye {{:eyes [{one}] :iris-uv-radius 0.1}}}}"),
        )
        .expect("an eye");
        let material = &scene.draws[0].material;
        assert_eq!(material.surface, Surface::Eye);
        let eye = material.eye_optics().expect("its optics");
        // the axis made unit length; everything it did not say a grown person's
        assert_eq!(
            eye.eyes,
            [EyeAt {
                centre: [0.03, 1.5, 0.1],
                axis: [0.0, 0.0, 1.0],
                iris_uv: [0.3, 0.7],
                pupil_scale: 1.0,
                pupil_offset: [0.0, 0.0],
                pupil_waves: Default::default(),
            }]
        );
        assert_eq!(eye.up, [0.0, 1.0, 0.0]);
        assert_eq!(
            (
                eye.radius,
                eye.iris_radius,
                eye.cornea_radius,
                eye.iris_depth
            ),
            (
                DEFAULT_EYE_RADIUS,
                DEFAULT_IRIS_RADIUS,
                DEFAULT_CORNEA_RADIUS,
                DEFAULT_IRIS_DEPTH
            )
        );
        assert_eq!(
            (eye.ior, eye.pupil, eye.iris_uv_radius),
            (DEFAULT_EYE_IOR, DEFAULT_PUPIL, 0.1)
        );
        assert_eq!(eye.concavity, DEFAULT_IRIS_CONCAVITY);
        assert_eq!(
            (DEFAULT_EYE_IOR, DEFAULT_PUPIL, DEFAULT_IRIS_CONCAVITY),
            (1.376, 0.35, 0.35),
            "what std/gui.blsp says"
        );
        // a pair, every key given
        let other = "{:centre [-0.03 1.5 0.1] :axis [0 0 1] :iris-uv [0.7 0.3]}";
        let scene = scene_with(
            "[]",
            &format!(
                "{{:surface :eye :coat [1 0.04] :eye {{:eyes [{one} {other}] :iris-uv-radius 0.1 :up [0 3 0] :radius 0.016 :iris-radius 0.006 :cornea-radius 0.008 :iris-depth 0.003 :ior 1.3 :pupil 0 :concavity 0.6}}}}"
            ),
        )
        .expect("two eyes");
        let material = &scene.draws[0].material;
        let eye = material.eye_optics().expect("its optics");
        assert_eq!(eye.eyes.len(), 2);
        assert_eq!(eye.eyes[1].iris_uv, [0.7, 0.3]);
        assert_eq!(eye.up, [0.0, 1.0, 0.0]);
        assert_eq!(
            (
                eye.radius,
                eye.iris_radius,
                eye.cornea_radius,
                eye.iris_depth
            ),
            (0.016, 0.006, 0.008, 0.003)
        );
        assert_eq!((eye.ior, eye.pupil, eye.concavity), (1.3, 0.0, 0.6));
        assert_eq!(material.coat, Some([1.0, 0.04]), "an eye keeps its coat");
        // on another surface the optics are read and checked, and used by none
        let scene = scene_with(
            "[]",
            &format!("{{:surface :cutout :eye {{:eyes [{one}] :iris-uv-radius 0.1}}}}"),
        )
        .expect("a cutout");
        assert!(scene.draws[0].material.eye.is_some());
        assert!(scene.draws[0].material.eye_optics().is_none());
        // nil is none
        let scene = scene_with("[]", "{:eye nil}").expect("a scene");
        assert_eq!(scene.draws[0].material.eye, None);
    }

    #[test]
    fn each_eyes_pupil_reads_its_own_and_is_refused_with_why() {
        // ADR-835: two pupils of one material differ as real ones do
        use crate::host::gui::mesh::DEFAULT_PUPIL_RUFF;
        let left = "{:centre [0.03 1.5 0.1] :axis [0 0 1] :iris-uv [0.3 0.7] :pupil-scale 1.025 :pupil-offset [0.05 0.02] :pupil-waves [[2 0.03 1.0] [3 -0.02 0.5]]}";
        let right = "{:centre [-0.03 1.5 0.1] :axis [0 0 1] :iris-uv [0.7 0.7]}";
        let scene = scene_with(
            "[]",
            &format!(
                "{{:surface :eye :eye {{:eyes [{left} {right}] :iris-uv-radius 0.1 :pupil-ruff 0.03}}}}"
            ),
        )
        .expect("two eyes");
        let eye = scene.draws[0].material.eye_optics().expect("its optics");
        assert_eq!(eye.eyes[0].pupil_scale, 1.025);
        assert_eq!(eye.eyes[0].pupil_offset, [0.05, 0.02]);
        assert_eq!(
            eye.eyes[0].pupil_waves,
            [[2.0, 0.03, 1.0], [3.0, -0.02, 0.5]]
        );
        // what an eye does not say: the material's pupil, round and centred
        assert_eq!(eye.eyes[1].pupil_scale, 1.0);
        assert_eq!(eye.eyes[1].pupil_offset, [0.0, 0.0]);
        assert_eq!(eye.eyes[1].pupil_waves, [[0.0; 3]; 2]);
        assert_eq!(eye.pupil_ruff, 0.03);
        let plain = scene_with(
            "[]",
            &format!("{{:surface :eye :eye {{:eyes [{right}] :iris-uv-radius 0.1}}}}"),
        )
        .expect("an eye");
        assert_eq!(
            plain.draws[0]
                .material
                .eye_optics()
                .expect("optics")
                .pupil_ruff,
            DEFAULT_PUPIL_RUFF
        );
        let refused = |entry: &str, keys: &str, why: &str| {
            let error = scene_with(
                "[]",
                &format!("{{:surface :eye :eye {{:eyes [{entry}] :iris-uv-radius 0.1 {keys}}}}}"),
            )
            .expect_err(why);
            assert!(error.contains(why), "{error:?} does not say {why:?}");
        };
        let with =
            |keys: &str| format!("{{:centre [0 0 0] :axis [0 0 1] :iris-uv [0.5 0.5] {keys}}}");
        for given in ["0.2", "2", ":big"] {
            refused(
                &with(&format!(":pupil-scale {given}")),
                "",
                ":pupil-scale is its pupil's size",
            );
        }
        for given in ["[0.5 0]", "[0.1]", "0.1"] {
            refused(
                &with(&format!(":pupil-offset {given}")),
                "",
                ":pupil-offset is [across up]",
            );
        }
        for given in [
            "[[2.5 0.03 0]]",
            "[[2 0.5 0]]",
            "[[0 0.03 0]]",
            "[[2 0.03]]",
        ] {
            refused(
                &with(&format!(":pupil-waves {given}")),
                "",
                "wave 0 is [turns depth phase]",
            );
        }
        refused(
            &with(":pupil-waves [[2 0 0] [3 0 0] [4 0 0]]"),
            "",
            ":pupil-waves is a vector of at most 2",
        );
        for given in ["0.5", "-0.01", ":thin"] {
            refused(
                &with(""),
                &format!(":pupil-ruff {given}"),
                ":pupil-ruff is how wide",
            );
        }
    }

    #[test]
    fn a_malformed_eye_is_refused_with_why() {
        let refused = |material: String, why: &str| {
            let error = scene_with("[]", &material).expect_err(why);
            assert!(
                error.contains("%gui-draw") && error.contains(why),
                "{error:?} does not say {why:?}"
            );
        };
        let one = "{:centre [0 0 0] :axis [0 0 1] :iris-uv [0.5 0.5]}";
        let eye = |keys: &str| {
            format!("{{:surface :eye :eye {{:eyes [{one}] :iris-uv-radius 0.1 {keys}}}}}")
        };
        // an eye surface with nothing to draw an eye by
        refused(
            "{:surface :eye}".to_string(),
            "an :eye surface needs its :eye",
        );
        refused(
            "{:surface :eye :eye nil}".to_string(),
            "an :eye surface needs its :eye",
        );
        for given in ["true", "[0 0 0]", ":left"] {
            refused(format!("{{:eye {given}}}"), "a material's :eye is a map");
        }
        // its eyes: one or two, each whole
        for given in [
            "",
            ":eyes []",
            ":eyes 2",
            &format!(":eyes [{one} {one} {one}]"),
        ] {
            refused(
                format!("{{:eye {{{given} :iris-uv-radius 0.1}}}}"),
                ":eyes is a vector of one or two eyes",
            );
        }
        let with_eye = |entry: &str| format!("{{:eye {{:eyes [{entry}] :iris-uv-radius 0.1}}}}");
        refused(with_eye("7"), "eye 0 is a map");
        refused(
            with_eye("{:axis [0 0 1] :iris-uv [0.5 0.5]}"),
            "eye 0's :centre is missing",
        );
        refused(
            with_eye("{:centre [0 0] :axis [0 0 1] :iris-uv [0.5 0.5]}"),
            "eye 0's :centre is the eyeball's centre",
        );
        refused(
            with_eye("{:centre [0 0 0] :iris-uv [0.5 0.5]}"),
            "eye 0's :axis is missing",
        );
        refused(
            with_eye("{:centre [0 0 0] :axis [0 0 0] :iris-uv [0.5 0.5]}"),
            "it has no length",
        );
        refused(
            with_eye("{:centre [0 0 0] :axis :forward :iris-uv [0.5 0.5]}"),
            "eye 0's :axis is a direction [x y z]",
        );
        refused(
            with_eye("{:centre [0 0 0] :axis [0 0 1]}"),
            "eye 0's :iris-uv is missing",
        );
        refused(
            with_eye("{:centre [0 0 0] :axis [0 0 1] :iris-uv [0.5 0.5 0.1]}"),
            "eye 0's :iris-uv is where the middle of its iris is",
        );
        // the iris in the texture
        for given in [
            "",
            ":iris-uv-radius 0",
            ":iris-uv-radius 2",
            ":iris-uv-radius [0.1]",
        ] {
            refused(
                format!("{{:eye {{:eyes [{one}] {given}}}}}"),
                ":iris-uv-radius is how far the iris's edge is",
            );
        }
        // its shape
        refused(eye(":up [0 0 0]"), "an :eye's :up is a direction");
        refused(eye(":up [0 0 -5]"), ":up runs along eye 0's :axis");
        for key in ["radius", "iris-radius", "cornea-radius", "iris-depth"] {
            for given in ["0", "-1", ":big", "[1]"] {
                refused(
                    eye(&format!(":{key} {given}")),
                    &format!("an :eye's :{key} is"),
                );
            }
        }
        refused(
            eye(":iris-radius 0.02"),
            ":iris-radius (0.02) is under its :radius",
        );
        refused(
            eye(":cornea-radius 0.005"),
            "and its :cornea-radius (0.005)",
        );
        for given in ["0.9", "4", ":glass"] {
            refused(
                eye(&format!(":ior {given}")),
                ":ior is the refractive index",
            );
        }
        for given in ["-0.1", "4.5", ":deep"] {
            refused(
                eye(&format!(":concavity {given}")),
                ":concavity is how steeply the iris",
            );
        }
        for given in ["-0.1", "1.5", "[0.3]"] {
            refused(
                eye(&format!(":pupil {given}")),
                ":pupil is the pupil's radius",
            );
        }
    }

    #[test]
    fn bloom_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-860: as `:local-exposure` is read: absent, nil or false none; `true` and `{}` the
        // defaults; each key in its range; anything else refused
        use crate::host::gui::mesh::Bloom;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").bloom, None);
        assert_eq!(keyed(":bloom false").expect("a scene").bloom, None);
        let defaults = Some(Bloom {
            threshold: 3.0,
            knee: 0.5,
            intensity: 0.1,
            radius: 0.7,
        });
        assert_eq!(keyed(":bloom true").expect("a scene").bloom, defaults);
        assert_eq!(keyed(":bloom {}").expect("a scene").bloom, defaults);
        assert_eq!(
            keyed(":bloom {:threshold 1.5 :knee 0 :intensity 2 :radius 1}")
                .expect("a scene")
                .bloom,
            Some(Bloom {
                threshold: 1.5,
                knee: 0.0,
                intensity: 2.0,
                radius: 1.0,
            })
        );
        for (malformed, says) in [
            (
                ":bloom {:strength 1}",
                "has no :strength; it takes :threshold :knee :intensity :radius",
            ),
            (":bloom {:threshold -1}", ":threshold is a number 0 … 16"),
            (":bloom {:intensity 5}", ":intensity is a number 0 … 4"),
            (":bloom {:radius \"wide\"}", ":radius is a number 0 … 1"),
            (":bloom 0.5", ":bloom is {:threshold stops"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn gtao_and_contact_shadows_are_read_with_their_defaults_and_refused_when_malformed() {
        // ADR-885: absent, nil or false is none; `true` and `{}` the defaults; each key in its
        // range; anything else refused, naming the key and what it takes
        use crate::host::gui::mesh::{ContactShadows, Gtao};
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        let plain = keyed("").expect("a scene");
        assert_eq!((plain.gtao, plain.contact_shadows), (None, None));
        assert_eq!(keyed(":gtao false").expect("a scene").gtao, None);
        assert_eq!(
            keyed(":gtao true").expect("a scene").gtao,
            Some(Gtao {
                radius: 0.2,
                strength: 1.0
            })
        );
        assert_eq!(
            keyed(":gtao {:radius 0.5}").expect("a scene").gtao,
            Some(Gtao {
                radius: 0.5,
                strength: 1.0
            })
        );
        assert_eq!(
            keyed(":contact-shadows true")
                .expect("a scene")
                .contact_shadows,
            Some(ContactShadows { reach: 0.03 })
        );
        assert_eq!(
            keyed(":contact-shadows {:reach 0.05}")
                .expect("a scene")
                .contact_shadows,
            Some(ContactShadows { reach: 0.05 })
        );
        // `:keep-off` (ADR-890): none unless given; each a capsule's two ends and its radius
        assert!(keyed("").expect("a scene").keep_off.is_empty());
        assert_eq!(
            keyed(":keep-off [[0 1 2 3 4 5 0.5]]")
                .expect("a scene")
                .keep_off,
            vec![[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 0.5]]
        );
        assert!(keyed(":keep-off [[0 1 2 3 4 5]]").is_err());
        assert!(keyed(":keep-off [[0 1 2 3 4 5 0]]").is_err());
        assert!(keyed(":keep-off 3").is_err());
        for (malformed, says) in [
            (
                ":gtao {:reach 0.2}",
                "has no :reach; it takes :radius :strength",
            ),
            (":gtao {:radius 0}", ":radius is a number 0.01 … 2"),
            (":gtao {:strength 2}", ":strength is a number 0 … 1"),
            (":gtao 0.2", ":gtao is {:radius metres"),
            (
                ":contact-shadows {:reach 1}",
                ":reach is a number 0.005 … 0.2",
            ),
            (
                ":contact-shadows {:radius 0.03}",
                "has no :radius; it takes :reach",
            ),
            (":contact-shadows 3", ":contact-shadows is {:reach metres}"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn ssr_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-897: absent, nil or false is none; `true` and `{}` the defaults; each key in its
        // range, the steps whole; anything else refused, naming the key and what it takes
        use crate::host::gui::mesh::Ssr;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").ssr, None);
        assert_eq!(keyed(":ssr false").expect("a scene").ssr, None);
        let defaults = Ssr {
            roughness_cutoff: 0.4,
            reach: 4.0,
            steps: 32,
        };
        assert_eq!(keyed(":ssr true").expect("a scene").ssr, Some(defaults));
        assert_eq!(keyed(":ssr {}").expect("a scene").ssr, Some(defaults));
        assert_eq!(
            keyed(":ssr {:roughness-cutoff 0.3 :reach 2 :steps 48}")
                .expect("a scene")
                .ssr,
            Some(Ssr {
                roughness_cutoff: 0.3,
                reach: 2.0,
                steps: 48,
            })
        );
        for (malformed, says) in [
            (
                ":ssr {:radius 2}",
                "has no :radius; it takes :roughness-cutoff :reach :steps",
            ),
            (
                ":ssr {:roughness-cutoff 0}",
                ":roughness-cutoff is a number 0.05 … 1",
            ),
            (":ssr {:reach 50}", ":reach is a number 0.1 … 20"),
            (":ssr {:steps 2}", ":steps is a number 4 … 128"),
            (":ssr {:steps 10.5}", ":steps is a whole number 4 … 128"),
            (
                ":ssr 4",
                ":ssr is {:roughness-cutoff r :reach metres :steps n} or true",
            ),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn ssgi_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-898: absent, nil or false is none; `true` and `{}` the defaults; each key in its
        // range; anything else refused, naming the key and what it takes
        use crate::host::gui::mesh::Ssgi;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").ssgi, None);
        assert_eq!(keyed(":ssgi false").expect("a scene").ssgi, None);
        let defaults = Ssgi {
            radius: 1.0,
            strength: 1.0,
        };
        assert_eq!(keyed(":ssgi true").expect("a scene").ssgi, Some(defaults));
        assert_eq!(keyed(":ssgi {}").expect("a scene").ssgi, Some(defaults));
        assert_eq!(
            keyed(":ssgi {:radius 0.5 :strength 0.7}")
                .expect("a scene")
                .ssgi,
            Some(Ssgi {
                radius: 0.5,
                strength: 0.7,
            })
        );
        for (malformed, says) in [
            (
                ":ssgi {:reach 2}",
                "has no :reach; it takes :radius :strength",
            ),
            (":ssgi {:radius 0}", ":radius is a number 0.05 … 5"),
            (":ssgi {:strength 1.5}", ":strength is a number 0 … 1"),
            (":ssgi 4", ":ssgi is {:radius metres :strength s} or true"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn depth_of_field_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-902: absent, nil or false is none; `true` and `{}` the defaults; the focus a
        // distance, a point or :auto; each number in its range, the blades 0 or whole 3 … 16;
        // anything else refused, naming the key and what it takes
        use crate::host::gui::mesh::{DepthOfField, Focus};
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").depth_of_field, None);
        assert_eq!(
            keyed(":depth-of-field false")
                .expect("a scene")
                .depth_of_field,
            None
        );
        assert_eq!(
            keyed(":depth-of-field true")
                .expect("a scene")
                .depth_of_field,
            Some(DepthOfField::default())
        );
        assert_eq!(
            keyed(":depth-of-field {}").expect("a scene").depth_of_field,
            Some(DepthOfField::default())
        );
        assert_eq!(
            keyed(":depth-of-field {:focus 2.5 :aperture 1.4 :sensor 24 :blades 6}")
                .expect("a scene")
                .depth_of_field,
            Some(DepthOfField {
                focus: Focus::Distance(2.5),
                aperture: 1.4,
                sensor: 24.0,
                blades: 6,
            })
        );
        assert_eq!(
            keyed(":depth-of-field {:focus [0 1.6 -2]}")
                .expect("a scene")
                .depth_of_field
                .map(|lens| lens.focus),
            Some(Focus::Point([0.0, 1.6, -2.0]))
        );
        assert_eq!(
            keyed(":depth-of-field {:focus :auto :blades 0}")
                .expect("a scene")
                .depth_of_field
                .map(|lens| (lens.focus, lens.blades)),
            Some((Focus::Auto, 0))
        );
        for (malformed, says) in [
            (
                ":depth-of-field {:iso 100}",
                "has no :iso; it takes :focus :aperture :sensor :blades",
            ),
            (":depth-of-field {:focus 0}", ":focus is metres"),
            (":depth-of-field {:focus [0 1]}", ":focus is metres"),
            (":depth-of-field {:focus :near}", ":focus is metres"),
            (
                ":depth-of-field {:aperture 0.5}",
                ":aperture is a number 0.7 … 64",
            ),
            (":depth-of-field {:sensor 0}", ":sensor is a number 1 … 100"),
            (":depth-of-field {:blades 2}", ":blades is 0 (round)"),
            (":depth-of-field {:blades 5.5}", ":blades is 0 (round)"),
            (":depth-of-field {:blades 17}", ":blades is a number 0 … 16"),
            (":depth-of-field 2", ":depth-of-field is {:focus"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn motion_blur_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-903: absent, nil or false is none; `true` and `{}` a 180° shutter (0.5 of the
        // frame); the shutter a share 0 … 1; anything else refused, naming the key and what it
        // takes
        use crate::host::gui::mesh::MotionBlur;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").motion_blur, None);
        assert_eq!(
            keyed(":motion-blur nil").expect("a scene").motion_blur,
            None
        );
        assert_eq!(
            keyed(":motion-blur false").expect("a scene").motion_blur,
            None
        );
        assert_eq!(
            keyed(":motion-blur true").expect("a scene").motion_blur,
            Some(MotionBlur { shutter: 0.5 })
        );
        assert_eq!(
            keyed(":motion-blur {}").expect("a scene").motion_blur,
            Some(MotionBlur::default())
        );
        assert_eq!(
            keyed(":motion-blur {:shutter 1}")
                .expect("a scene")
                .motion_blur,
            Some(MotionBlur { shutter: 1.0 })
        );
        for (malformed, says) in [
            (
                ":motion-blur {:angle 180}",
                "has no :angle; it takes :shutter",
            ),
            (":motion-blur {:shutter 1.5}", ":shutter is a number 0 … 1"),
            (":motion-blur {:shutter -0.1}", ":shutter is a number 0 … 1"),
            (
                ":motion-blur {:shutter :open}",
                ":shutter is a number 0 … 1",
            ),
            (":motion-blur 0.5", ":motion-blur is {:shutter s} or true"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn tone_names_the_curve_and_is_refused_when_it_names_none() {
        // ADR-917: absent or nil is ADR-830's curve; each curve by its keyword; anything else
        // refused, naming the curves there are
        use crate::host::gui::mesh::Tone;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").tone, Tone::AcesLuminance);
        assert_eq!(
            keyed(":tone nil").expect("a scene").tone,
            Tone::AcesLuminance
        );
        for (name, tone) in Tone::ALL {
            assert_eq!(
                keyed(&format!(":tone :{name}")).expect("a scene").tone,
                tone
            );
        }
        for malformed in [":tone :filmic", ":tone \"agx\"", ":tone 1"] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(
                error.contains(":tone is one of :aces-luminance :agx :pbr-neutral"),
                "{malformed}: {error}"
            );
        }
    }

    #[test]
    fn physical_camera_is_read_with_its_defaults_shares_its_lens_and_is_refused_when_malformed() {
        // ADR-904: absent, nil or false is none; `true` and `{}` ISO 100, 1/60 s, f/2.8 at 30
        // frames a second; its aperture is `:depth-of-field`'s and its shutter `:motion-blur`'s,
        // whichever key gives it, refused when both give it differently; anything else refused,
        // naming the key and what it takes
        use crate::host::gui::mesh::{DepthOfField, MotionBlur, PhysicalCamera};
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").physical_camera, None);
        assert_eq!(
            keyed(":physical-camera nil")
                .expect("a scene")
                .physical_camera,
            None
        );
        assert_eq!(
            keyed(":physical-camera false")
                .expect("a scene")
                .physical_camera,
            None
        );
        assert_eq!(
            keyed(":physical-camera true")
                .expect("a scene")
                .physical_camera,
            Some(PhysicalCamera::default())
        );
        let read = keyed(":physical-camera {:iso 400 :shutter 1/125 :aperture 8 :frame-rate 25}")
            .expect("a scene");
        assert_eq!(
            read.physical_camera,
            Some(PhysicalCamera {
                iso: 400.0,
                shutter: 1.0 / 125.0,
                aperture: 8.0,
                frame_rate: 25.0
            })
        );
        // an explicit `:exposure` still scales the light, the camera's exposure times it
        let camera = read.physical_camera.expect("a camera");
        assert!((camera.ev100() - (64.0f32 * 125.0 * 100.0 / 400.0).log2()).abs() < 1e-5);
        assert!((camera.exposure() - 1.0 / (1.2 * camera.ev100().exp2())).abs() < 1e-9);
        let both = keyed(":exposure 2 :physical-camera {:iso 400 :shutter 1/125 :aperture 8}")
            .expect("a scene");
        assert!((both.light_exposure() - 2.0 * camera.exposure()).abs() < 1e-9);
        // the defaults agree with the lens keys' own: f/2.8, half a frame
        let defaults =
            keyed(":physical-camera true :depth-of-field true :motion-blur true").expect("a scene");
        assert_eq!(defaults.depth_of_field, Some(DepthOfField::default()));
        assert_eq!(defaults.motion_blur, Some(MotionBlur::default()));
        // the camera's aperture and shutter are the lens keys'
        let shared = keyed(
            ":physical-camera {:aperture 1.4 :shutter 1/100 :frame-rate 25} :depth-of-field true \
             :motion-blur true",
        )
        .expect("a scene");
        assert_eq!(shared.depth_of_field.expect("a lens").aperture, 1.4);
        assert!((shared.motion_blur.expect("a shutter").shutter - 0.25).abs() < 1e-6);
        // … and the lens keys' are the camera's
        let given = keyed(
            ":physical-camera {:frame-rate 24} :depth-of-field {:aperture 5.6} :motion-blur {:shutter 0.25}",
        )
        .expect("a scene");
        let camera = given.physical_camera.expect("a camera");
        assert_eq!(camera.aperture, 5.6);
        assert!((camera.shutter - 0.25 / 24.0).abs() < 1e-7);
        // the same value given by both keys is one value
        assert!(
            keyed(
                ":physical-camera {:aperture 4 :shutter 1/60} :depth-of-field {:aperture 4} \
                   :motion-blur {:shutter 0.5}"
            )
            .is_ok()
        );
        for (malformed, says) in [
            (
                ":physical-camera {:focal 50}",
                "has no :focal; it takes :iso :shutter",
            ),
            (":physical-camera {:iso 0}", ":iso is a number 1 … 1000000"),
            (":physical-camera {:shutter 0}", ":shutter is a number"),
            (
                ":physical-camera {:aperture 0.5}",
                ":aperture is a number 0.7 … 64",
            ),
            (
                ":physical-camera {:frame-rate 0}",
                ":frame-rate is a number 1 … 1000",
            ),
            (":physical-camera {:iso :auto}", ":iso is a number"),
            (":physical-camera 100", ":physical-camera is {:iso n"),
            (
                ":physical-camera {:aperture 2} :depth-of-field {:aperture 4}",
                "one lens's; give it once",
            ),
            (
                ":physical-camera {:shutter 1/30} :motion-blur {:shutter 0.5}",
                "one shutter; give it once",
            ),
            (
                ":physical-camera {:shutter 1/10} :motion-blur true",
                "open longer than a frame",
            ),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
        // a long shutter is a still's exposure, refused only where it is to be drawn as a blur
        assert!(keyed(":physical-camera {:shutter 2}").is_ok());
    }

    #[test]
    fn auto_exposure_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-905: absent, nil or false is none; `true` and `{}` the defaults; each key in its
        // range, `:min` at most `:max` and `:low` below `:high`; anything else refused, naming
        // the key and what it takes
        use crate::host::gui::mesh::AutoExposure;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").auto_exposure, None);
        assert_eq!(
            keyed(":auto-exposure nil").expect("a scene").auto_exposure,
            None
        );
        assert_eq!(
            keyed(":auto-exposure false")
                .expect("a scene")
                .auto_exposure,
            None
        );
        assert_eq!(
            keyed(":auto-exposure true").expect("a scene").auto_exposure,
            Some(AutoExposure::default())
        );
        assert_eq!(
            keyed(":auto-exposure {}").expect("a scene").auto_exposure,
            Some(AutoExposure::default())
        );
        assert_eq!(
            keyed(
                ":auto-exposure {:compensation -1 :min 2 :max 12 :low 0.05 :high 0.95 \
                 :brighter 6 :darker 0.5}"
            )
            .expect("a scene")
            .auto_exposure,
            Some(AutoExposure {
                compensation: -1.0,
                min: 2.0,
                max: 12.0,
                low: 0.05,
                high: 0.95,
                brighter: 6.0,
                darker: 0.5,
            })
        );
        for (malformed, says) in [
            (
                ":auto-exposure {:speed 2}",
                "has no :speed; it takes :compensation",
            ),
            (
                ":auto-exposure {:compensation 11}",
                ":compensation is a number -10 … 10",
            ),
            (":auto-exposure {:min -21}", ":min is a number -20 … 30"),
            (":auto-exposure {:high 1.5}", ":high is a number 0 … 1"),
            (
                ":auto-exposure {:brighter 0}",
                ":brighter is a number 0.01 … 100",
            ),
            (":auto-exposure {:darker :slow}", ":darker is a number"),
            (
                ":auto-exposure {:min 10 :max 5}",
                ":min 10 is above its :max 5",
            ),
            (
                ":auto-exposure {:low 0.6 :high 0.4}",
                ":low 0.6 is not below its :high 0.4",
            ),
            (":auto-exposure 1", ":auto-exposure is {:compensation"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn the_lens_and_film_keys_are_read_with_their_defaults_and_refused_when_malformed() {
        // ADR-906: each absent, nil or false is none; `true` and `{}` its defaults; each key in
        // its range, `:ghosts` a whole number; anything else refused, naming the key and what it
        // takes
        use crate::host::gui::mesh::{ChromaticAberration, FilmGrain, LensFlare, Vignette};
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        let bare = keyed("").expect("a scene");
        assert_eq!(
            (
                bare.film_grain,
                bare.chromatic_aberration,
                bare.vignette,
                bare.lens_flare
            ),
            (None, None, None, None)
        );
        let off =
            keyed(":film-grain false :chromatic-aberration nil :vignette false :lens-flare nil")
                .expect("a scene");
        assert_eq!(
            (
                off.film_grain,
                off.chromatic_aberration,
                off.vignette,
                off.lens_flare
            ),
            (None, None, None, None)
        );
        let on = keyed(":film-grain true :chromatic-aberration {} :vignette true :lens-flare true")
            .expect("a scene");
        assert_eq!(on.film_grain, Some(FilmGrain::default()));
        assert_eq!(
            on.chromatic_aberration,
            Some(ChromaticAberration::default())
        );
        assert_eq!(on.vignette, Some(Vignette::default()));
        assert_eq!(on.lens_flare, Some(LensFlare::default()));
        let given = keyed(
            ":film-grain {:intensity 0.2 :response 0 :size 2} :chromatic-aberration {:intensity 6} \
             :vignette {:intensity 1.5} :lens-flare {:intensity 1 :ghosts 8 :halo 0}",
        )
        .expect("a scene");
        assert_eq!(
            given.film_grain,
            Some(FilmGrain {
                intensity: 0.2,
                response: 0.0,
                size: 2.0
            })
        );
        assert_eq!(
            given.chromatic_aberration,
            Some(ChromaticAberration { intensity: 6.0 })
        );
        assert_eq!(given.vignette, Some(Vignette { intensity: 1.5 }));
        assert_eq!(
            given.lens_flare,
            Some(LensFlare {
                intensity: 1.0,
                ghosts: 8,
                halo: 0.0
            })
        );
        for (malformed, says) in [
            (
                ":film-grain {:amount 1}",
                "has no :amount; it takes :intensity :response :size",
            ),
            (":film-grain {:intensity 2}", ":intensity is a number 0 … 1"),
            (":film-grain {:size 0}", ":size is a number 1 … 8"),
            (":film-grain 0.1", ":film-grain is {:intensity i"),
            (
                ":chromatic-aberration {:intensity 40}",
                ":intensity is a number 0 … 32",
            ),
            (
                ":chromatic-aberration 3",
                ":chromatic-aberration is {:intensity px}",
            ),
            (":vignette {:intensity -1}", ":intensity is a number 0 … 4"),
            (
                ":vignette {:roundness 1}",
                "has no :roundness; it takes :intensity",
            ),
            (":lens-flare {:ghosts 9}", ":ghosts is a number 0 … 8"),
            (
                ":lens-flare {:ghosts 2.5}",
                ":ghosts is a whole number 0 … 8",
            ),
            (":lens-flare {:halo :wide}", ":halo is a number 0 … 4"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn fog_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-900: absent, nil or false is none; `true` and `{}` the light haze; each key in its
        // range, the colours three numbers; anything else refused, naming the key and what it takes
        use crate::host::gui::mesh::Fog;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").fog, None);
        assert_eq!(keyed(":fog nil").expect("a scene").fog, None);
        assert_eq!(keyed(":fog false").expect("a scene").fog, None);
        assert_eq!(
            keyed(":fog true").expect("a scene").fog,
            Some(Fog::default())
        );
        assert_eq!(keyed(":fog {}").expect("a scene").fog, Some(Fog::default()));
        assert_eq!(
            keyed(
                ":fog {:density 0.3 :albedo [0.9 0.8 0.7] :anisotropy -0.4 :height 1.5 \
                 :falloff 2 :emission [0 0.5 1]}"
            )
            .expect("a scene")
            .fog,
            Some(Fog {
                density: 0.3,
                albedo: [0.9, 0.8, 0.7],
                anisotropy: -0.4,
                height: 1.5,
                falloff: 2.0,
                emission: [0.0, 0.5, 1.0],
            })
        );
        for (malformed, says) in [
            (
                ":fog {:thickness 2}",
                "has no :thickness; it takes :density :albedo :anisotropy :height :falloff :emission",
            ),
            (":fog {:density -1}", ":density is a number 0 … 10"),
            (":fog {:density 11}", ":density is a number 0 … 10"),
            (
                ":fog {:anisotropy 1}",
                ":anisotropy is a number -0.95 … 0.95",
            ),
            (":fog {:falloff -0.5}", ":falloff is a number 0 … 100"),
            (
                ":fog {:albedo [1 1]}",
                ":albedo is [r g b], each a number 0 … 1",
            ),
            (
                ":fog {:albedo [1 1 2]}",
                ":albedo is [r g b], each a number 0 … 1",
            ),
            (
                ":fog {:emission 3}",
                ":emission is [r g b], each a number 0 … 1000",
            ),
            (":fog 4", ":fog is {:density d :albedo [r g b]"),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn local_exposure_is_read_with_its_defaults_and_refused_when_malformed() {
        // ADR-857: absent, nil or false is none; `true` and `{}` the defaults; each key in its
        // range; a key it does not take, a number out of range or not a number, or another shape,
        // refused (it would tone the whole picture wrongly without a word)
        use crate::host::gui::mesh::LocalExposure;
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        assert_eq!(keyed("").expect("a scene").local_exposure, None);
        assert_eq!(
            keyed(":local-exposure nil")
                .expect("a scene")
                .local_exposure,
            None
        );
        assert_eq!(
            keyed(":local-exposure false")
                .expect("a scene")
                .local_exposure,
            None
        );
        let defaults = Some(LocalExposure {
            highlights: 0.5,
            shadows: 0.85,
            detail: 1.0,
            blur: 0.6,
        });
        assert_eq!(
            keyed(":local-exposure true")
                .expect("a scene")
                .local_exposure,
            defaults
        );
        assert_eq!(
            keyed(":local-exposure {}").expect("a scene").local_exposure,
            defaults
        );
        assert_eq!(
            keyed(":local-exposure {:highlights 0.25 :shadows 1 :detail 1.5 :blur 0}")
                .expect("a scene")
                .local_exposure,
            Some(LocalExposure {
                highlights: 0.25,
                shadows: 1.0,
                detail: 1.5,
                blur: 0.0,
            })
        );
        assert_eq!(
            keyed(":local-exposure {:highlights 0.4}")
                .expect("a scene")
                .local_exposure,
            Some(LocalExposure {
                highlights: 0.4,
                ..LocalExposure::default()
            })
        );
        for (malformed, says) in [
            (":local-exposure {:highlight 0.5}", "has no :highlight"),
            (
                ":local-exposure {:highlights 1.5}",
                ":highlights is a number 0 … 1",
            ),
            (
                ":local-exposure {:shadows -0.1}",
                ":shadows is a number 0 … 1",
            ),
            (":local-exposure {:detail 3}", ":detail is a number 0 … 2"),
            (
                ":local-exposure {:blur \"a lot\"}",
                ":blur is a number 0 … 1",
            ),
            (":local-exposure 0.5", ":local-exposure is {:highlights"),
            (
                ":local-exposure [0.5 0.85 1 0.6]",
                ":local-exposure is {:highlights",
            ),
        ] {
            let error = keyed(malformed).expect_err(malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    /// `numbers` as the f32 bytes literal `#b"…"` a game hands `:probes :sh`.
    fn f32_bytes_literal(numbers: &[f32]) -> String {
        let escaped: String = numbers
            .iter()
            .flat_map(|number| number.to_le_bytes())
            .map(|byte| format!("\\x{byte:02x}"))
            .collect();
        format!("#b\"{escaped}\"")
    }

    #[test]
    fn probes_read_their_grid() {
        // ADR-861: the grid read as given, `:sh` as a vector or as f32 bytes alike; `:bias` 0.1 m
        // and `:reach` the nodes' box grown by half a spacing when not given; none without the key
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        let sh: Vec<f32> = (0..54).map(|index| index as f32 * 0.5 - 3.0).collect();
        let as_vector = sh
            .iter()
            .map(|number| number.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let read = keyed(&format!(
            ":probes {{:origin [0.5 0.25 1] :spacing [1 0.5 2] :counts [2 1 1] :sh [{as_vector}]}}"
        ))
        .expect("a scene")
        .probes
        .expect("its probes");
        assert_eq!(read.origin, [0.5, 0.25, 1.0]);
        assert_eq!(read.spacing, [1.0, 0.5, 2.0]);
        assert_eq!(read.counts, [2, 1, 1]);
        assert_eq!(read.count(), 2);
        assert_eq!(&*read.sh, sh.as_slice());
        assert_eq!(read.bias, 0.1);
        assert_eq!(read.reach, [0.0, 0.0, 0.0, 2.0, 0.5, 2.0]);
        let from_bytes = keyed(&format!(
            ":probes {{:origin [0.5 0.25 1] :spacing [1 0.5 2] :counts [2 1 1] :sh {} :bias 0.05 :reach [-1 -1 -1 4 4 4]}}",
            f32_bytes_literal(&sh)
        ))
        .expect("a scene")
        .probes
        .expect("its probes");
        assert_eq!(&*from_bytes.sh, sh.as_slice());
        assert_eq!(from_bytes.bias, 0.05);
        assert_eq!(from_bytes.reach, [-1.0, -1.0, -1.0, 4.0, 4.0, 4.0]);
        assert_eq!(keyed("").expect("a scene").probes, None);
        assert_eq!(keyed(":probes nil").expect("a scene").probes, None);
    }

    #[test]
    fn an_environment_is_read_as_given_and_refused_when_malformed() {
        // ADR-892: a 16 × 8 map's f32 bytes read texel for texel, `:intensity` 1 and `:rotation`
        // 0 when not given; none without the key; anything else refused, naming what it takes
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        let texels: Vec<f32> = (0..16 * 8 * 3).map(|index| index as f32 * 0.25).collect();
        let bytes = f32_bytes_literal(&texels);
        let read = keyed(&format!(
            ":environment {{:width 16 :height 8 :rgb {bytes}}}"
        ))
        .expect("a scene")
        .environment
        .expect("its environment");
        assert_eq!((read.width, read.height), (16, 8));
        assert_eq!(&*read.radiance, texels.as_slice());
        assert_eq!((read.intensity, read.rotation), (1.0, 0.0));
        assert_eq!(read.texel(1, 0), [0.75, 1.0, 1.25]);
        let turned = keyed(&format!(
            ":environment {{:width 16 :height 8 :rgb {bytes} :intensity 2.5 :rotation -1.5}}"
        ))
        .expect("a scene")
        .environment
        .expect("its environment");
        assert_eq!((turned.intensity, turned.rotation), (2.5, -1.5));
        assert!(
            std::sync::Arc::ptr_eq(&read.radiance, &turned.radiance),
            "the same bytes are read once"
        );
        // ADR-893: drawn where nothing is only when asked, at the roughness given
        assert_eq!((read.background, turned.background), (None, None));
        for (given, wanted) in [("0", Some(0.0)), ("0.25", Some(0.25)), ("nil", None)] {
            let shown = keyed(&format!(
                ":environment {{:width 16 :height 8 :rgb {bytes} :background {given}}}"
            ))
            .expect("a scene")
            .environment
            .expect("its environment");
            assert_eq!(shown.background, wanted, ":background {given}");
        }
        assert_eq!(keyed("").expect("a scene").environment, None);
        assert_eq!(
            keyed(":environment nil").expect("a scene").environment,
            None
        );
        let negative = f32_bytes_literal(&[vec![1.0f32; 7], vec![-1.0], vec![1.0; 376]].concat());
        let short = f32_bytes_literal(&texels[..300]);
        for (malformed, says) in [
            (
                format!(":environment {{:width 16 :height 8 :rgb {bytes}}} :sky [1 1 1]"),
                ":sky is gone (ADR-909)".to_string(),
            ),
            (
                format!(
                    ":environment {{:width 16 :height 8 :rgb {bytes}}} :ambient-sh [{}]",
                    "[1 1 1] ".repeat(9)
                ),
                "it takes no :ambient-sh beside it".to_string(),
            ),
            (
                format!(":environment {{:width 24 :height 12 :rgb {bytes}}}"),
                ":width is a power of two 16 … 2048, not 24".to_string(),
            ),
            (
                format!(":environment {{:width 4096 :height 2048 :rgb {bytes}}}"),
                ":width is a power of two 16 … 2048, not 4096".to_string(),
            ),
            (
                format!(":environment {{:width 16 :height 16 :rgb {bytes}}}"),
                ":height is half its :width (8), not 16".to_string(),
            ),
            (
                format!(":environment {{:width 16 :height 8 :rgb {short}}}"),
                "= 384 f32 numbers (1536 bytes), not 1200 bytes".to_string(),
            ),
            (
                ":environment {:width 16 :height 8 :rgb [1 2 3]}".to_string(),
                ":rgb is 16 × 8 × 3 = 384 numbers as little-endian f32 bytes".to_string(),
            ),
            (
                format!(":environment {{:width 16 :height 8 :rgb {negative}}}"),
                ":rgb's number 7 is not a finite number 0 or more (-1)".to_string(),
            ),
            (
                format!(":environment {{:width 16 :height 8 :rgb {bytes} :intensity -1}}"),
                ":intensity is a number 0 … 1000000, not -1".to_string(),
            ),
            (
                format!(":environment {{:width 16 :height 8 :rgb {bytes} :turn 1}}"),
                "has no :turn; it takes :width :height :rgb :intensity :rotation".to_string(),
            ),
            (
                ":environment true".to_string(),
                ":environment is {:width w :height h :rgb f32-bytes".to_string(),
            ),
            (
                format!(":environment {{:width 16 :height 8 :rgb {bytes} :background 1.5}}"),
                ":background is a roughness 0 … 1 it is drawn at where nothing is (0 the map \
                 itself), not 1.5"
                    .to_string(),
            ),
            (
                format!(":environment {{:width 16 :height 8 :rgb {bytes} :background true}}"),
                ":background is a roughness 0 … 1".to_string(),
            ),
        ] {
            let error = keyed(&malformed).expect_err(&malformed);
            assert!(error.contains(&says), "{malformed}: {error}");
        }
    }

    #[test]
    fn probes_read_a_next_grid_and_a_mix_and_refuse_them_malformed() {
        // ADR-862: `:next {:sh …}` of the same counts and `:mix` 0 … 1; without them, none and 0
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        let numbers = |value: &str, count: usize| vec![value; count].join(" ");
        let grid = |more: &str| {
            format!(
                ":probes {{:origin [0 0 0] :spacing [1 1 1] :counts [2 1 1] :sh [{}] {more}}}",
                numbers("1", 54)
            )
        };
        let read = keyed(&grid(&format!(
            ":next {{:sh [{}]}} :mix 0.25",
            numbers("3", 54)
        )))
        .expect("a scene")
        .probes
        .expect("its probes");
        assert_eq!(read.next.as_deref(), Some(&[3.0f32; 54][..]));
        assert_eq!(read.mix, 0.25);
        let plain = keyed(&grid(""))
            .expect("a scene")
            .probes
            .expect("its probes");
        assert_eq!((plain.next, plain.mix), (None, 0.0));
        for (malformed, says) in [
            (
                grid(&format!(":next {{:sh [{}]}}", numbers("3", 27))),
                ":probes :next :sh is 2 probes × 27 = 54 numbers",
            ),
            (grid(":next [1 2]"), ":probes :next is {:sh numbers}"),
            (
                grid(&format!(":next {{:sh [{}] :mix 1}}", numbers("3", 54))),
                ":probes :next has no :mix",
            ),
            (
                grid(&format!(":next {{:sh [{}]}} :mix 1.5", numbers("3", 54))),
                ":probes :mix is a number 0 … 1",
            ),
            (
                grid(&format!(":next {{:sh [{}]}} :mix -0.1", numbers("3", 54))),
                ":probes :mix is a number 0 … 1",
            ),
            (
                grid(":mix 0.5"),
                ":probes :mix draws toward :next, which it has not",
            ),
        ] {
            let error = keyed(&malformed).expect_err(&malformed);
            assert!(
                error.contains("%gui-draw") && error.contains(says),
                "{malformed}: {error}"
            );
        }
    }

    #[test]
    fn a_probe_grids_relight_reads_its_patches_and_its_rays_by_probe() {
        // ADR-948: `:relight`'s patches twelve numbers each; its transfer records, any order, kept
        // by probe (each probe's first entry an offset, one more than the probes); a probe or
        // patch out of range, a record cut short, or another key, refused naming it
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        let zeros = vec!["0"; 54].join(" ");
        let grid = |relight: &str| {
            format!(
                ":probes {{:origin [0 0 0] :spacing [1 1 1] :counts [2 1 1] :sh [{zeros}] :relight {relight}}}"
            )
        };
        let weights = "1 2 3 4 5 6 7 8 9";
        let read = keyed(&grid(&format!(
            "{{:patches [0 1 0 0 -1 0 0.5 0.5 0.5 0 0 0  2 1 0 0 -1 0 0.25 0.25 0.25 0.1 0.2 0.3] \
              :transfer [1 0 {weights}  0 1 {weights}  1 1 {weights}]}}"
        )))
        .expect("a scene")
        .probes
        .expect("its probes")
        .relight
        .expect("its relight");
        assert_eq!(read.patches.len(), 2);
        assert_eq!(
            read.patches[1],
            [
                2.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.25, 0.25, 0.25, 0.1, 0.2, 0.3
            ]
        );
        assert_eq!(&*read.offsets, &[0, 1, 3]);
        assert_eq!(read.entries[0].0, 1);
        assert_eq!(read.entries[0].1[8], 9.0);
        let unrelit = keyed(&grid("nil"))
            .expect("a scene")
            .probes
            .expect("its probes");
        assert!(unrelit.relight.is_none());
        for (malformed, says) in [
            (
                grid("[1 2]"),
                ":probes :relight is {:patches numbers :transfer numbers}",
            ),
            (
                grid(&format!(
                    "{{:patches [0 0 0 0 1 0 1 1 1] :transfer [0 0 {weights}]}}"
                )),
                ":probes :relight :patches is twelve numbers a patch",
            ),
            (
                grid(&format!(
                    "{{:patches [0 0 0 0 1 0 1 1 1 0 0 0] :transfer [2 0 {weights}]}}"
                )),
                "names probe 2 and patch 0",
            ),
            (
                grid(&format!(
                    "{{:patches [0 0 0 0 1 0 1 1 1 0 0 0] :transfer [0 1 {weights}]}}"
                )),
                "names probe 0 and patch 1",
            ),
            (
                grid("{:patches [0 0 0 0 1 0 1 1 1 0 0 0] :transfer [0 0 1 2]}"),
                ":probes :relight :transfer is eleven numbers a record",
            ),
            (
                grid("{:patches [0 0 0 0 1 0 1 1 1] :transfer [] :rays 4}"),
                ":probes :relight has no :rays",
            ),
        ] {
            let error = keyed(&malformed).expect_err(&malformed);
            assert!(error.contains(says), "{malformed}: {error}");
        }
    }

    #[test]
    fn probes_refuse_a_malformed_grid_naming_the_key_and_the_count() {
        // ADR-861: nothing malformed is dropped; the refusal names the key, and for `:sh` the
        // count it wanted
        let keyed = |more: &str| scene_keyed("[]", "{}", more);
        let zeros = |count: usize| vec!["0"; count].join(" ");
        let grid = |more: &str| {
            format!(":probes {{:origin [0 0 0] :spacing [1 1 1] :counts [2 1 1] {more}}}")
        };
        for (malformed, says) in [
            (":probes [1 2 3]".to_string(), ":probes is {:origin"),
            (
                grid(&format!(":sh [{}]", zeros(53))),
                ":probes :sh is 2 probes × 27 = 54 numbers",
            ),
            (
                grid(&format!(":sh {}", f32_bytes_literal(&[0.0; 27]))),
                ":probes :sh is 2 probes × 27 = 54 numbers (216 f32 bytes), not 108 bytes",
            ),
            (grid(""), ":probes :sh is 2 probes × 27 = 54 numbers"),
            (grid(&format!(":sh [{} :x]", zeros(53))), "not all numbers"),
            (
                format!(
                    ":probes {{:origin [0 0] :spacing [1 1 1] :counts [1 1 1] :sh [{}]}}",
                    zeros(27)
                ),
                ":probes :origin is [x y z]",
            ),
            (
                format!(
                    ":probes {{:origin [0 0 0] :spacing [1 0 1] :counts [1 1 1] :sh [{}]}}",
                    zeros(27)
                ),
                ":probes :spacing is [sx sy sz], metres between probes, each above 0",
            ),
            (
                format!(
                    ":probes {{:origin [0 0 0] :spacing [1 1 1] :counts [1 0 1] :sh [{}]}}",
                    zeros(27)
                ),
                ":probes :counts is [nx ny nz]",
            ),
            (
                format!(
                    ":probes {{:origin [0 0 0] :spacing [1 1 1] :counts [1.5 1 1] :sh [{}]}}",
                    zeros(27)
                ),
                ":probes :counts is [nx ny nz]",
            ),
            (
                ":probes {:origin [0 0 0] :spacing [1 1 1] :counts [100 100 1] :sh []}".to_string(),
                "(10000 probes)",
            ),
            (
                grid(&format!(":sh [{}] :bias -0.1", zeros(54))),
                ":probes :bias is 0 or more metres",
            ),
            (
                grid(&format!(":sh [{}] :reach [0 0 0 1 1]", zeros(54))),
                ":probes :reach is [x0 y0 z0 x1 y1 z1]",
            ),
            (
                grid(&format!(":sh [{}] :reach [2 0 0 1 1 1]", zeros(54))),
                ":probes :reach is [x0 y0 z0 x1 y1 z1], its low corner then its high one, not",
            ),
            (
                grid(&format!(":sh [{}] :spread 2", zeros(54))),
                ":probes has no :spread",
            ),
        ] {
            let error = keyed(&malformed).expect_err(&malformed);
            assert!(
                error.contains("%gui-draw") && error.contains(says),
                "{malformed}: {error}"
            );
        }
    }
}
