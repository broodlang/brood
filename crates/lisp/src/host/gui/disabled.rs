//! The stub the GUI surface resolves to when the `gui` feature is off: every entry point
//! keeps its real signature and reports that no backend was compiled in.

use super::NOT_COMPILED;
use super::Op;

/// No GUI is compiled in, so nothing will ever want the process main thread: this is
/// the plain `join` it stands in for. The signature matches the real backend's so
/// `cli_support::run_on_main_stack` needs no `cfg` of its own.
pub fn host_main_thread<T: Send + 'static>(handle: std::thread::JoinHandle<T>, name: &str) -> T {
    handle
        .join()
        .unwrap_or_else(|_| panic!("{name} thread panicked"))
}

pub fn open(_subscriber: u64, _spec: super::WindowSpec) -> Result<u64, String> {
    Err(NOT_COMPILED.into())
}
pub fn close(_id: u64) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn title(_id: u64, _title: String) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn icon(_id: u64, _rgba: Vec<u8>, _w: u32, _h: u32) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn focus(_id: u64) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn grab(_id: u64, _on: bool) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn busy(_id: u64, _on: bool) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn maximize(_id: u64, _on: bool) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn minimize(_id: u64) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn drag_move(_id: u64) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn drag_resize(_id: u64, _dir: &str) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn fullscreen(_id: u64, _on: bool) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn size(_id: u64) -> Result<(u16, u16), String> {
    Err(NOT_COMPILED.into())
}
pub fn size_px(_id: u64) -> Result<(u32, u32), String> {
    Err(NOT_COMPILED.into())
}
pub fn texture(
    _id: u64,
    _tex: u32,
    _rgba: Vec<u8>,
    _w: u32,
    _h: u32,
    _filter: super::TextureFilter,
) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn texture_free(_id: u64, _tex: u32) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn input_mode(_id: u64, _pixels: bool) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn sound(_id: u64, _snd: u32, _rate: u32, _channels: u16, _pcm: Vec<u8>) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn sound_free(_id: u64, _snd: u32) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn next_texture_id() -> u32 {
    0
}
pub fn cell_size(_id: u64, _px: Option<f32>) -> Result<(u16, u16), String> {
    Err(NOT_COMPILED.into())
}
pub fn held_key(_id: u64) -> Result<Option<super::Keystroke>, String> {
    Err(NOT_COMPILED.into())
}
pub fn key_repeats(_id: u64) -> Result<super::RepeatCounts, String> {
    Err(NOT_COMPILED.into())
}
pub fn latency(_id: u64) -> Result<Vec<super::LatencySample>, String> {
    Err(NOT_COMPILED.into())
}
pub fn refresh_hz(_id: u64) -> Result<Option<f64>, String> {
    Err(NOT_COMPILED.into())
}
pub fn latency_histograms(
    _id: u64,
) -> Result<(super::LatencyHistogram, super::LatencyHistogram), String> {
    Err(NOT_COMPILED.into())
}
pub fn scene_refusal(_id: u64) -> Result<Option<String>, String> {
    Err(NOT_COMPILED.into())
}
pub fn key_repeat(_id: u64) -> bool {
    false
}
pub fn draw(_id: u64, _ops: Vec<Op>) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn settle(_id: u64) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn font(_id: Option<u64>, _family: Option<u32>, _px: Option<f32>) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn inset(_px: f32) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn bg(_rgb: Option<[u8; 3]>) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn fg(_rgb: Option<[u8; 3]>) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn line_height(_mult: f32) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn text_aa(_mode: TextAa) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn text_contrast(_gamma: f32) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn text_hinting(_mode: TextHinting) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
/// The hinting styles `gui/text-hinting` names, so the builtin parses its argument identically
/// with or without the GUI compiled in.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TextHinting {
    Auto,
    None,
    Slight,
    Full,
}
/// The text anti-aliasing modes `gui-text-aa!` names, so the builtin parses its
/// argument identically with or without the GUI compiled in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextAa {
    Auto,
    Gray,
    Subpixel,
    Bgr,
}
pub fn register_family(
    _name: u32,
    _faces: [Vec<u8>; 4],
    _paths: [String; 4],
) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn register_installed_family(_name: u32, _family_name: String) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
/// No GUI backend at all: nothing is headless (`gui/available?` is the question).
pub fn headless() -> bool {
    false
}
pub fn font_info(_family: Option<u32>) -> Result<super::FontInfo, String> {
    Err(NOT_COMPILED.into())
}
pub fn ligatures(_on: bool) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn render_frame(_ops: Vec<Op>, _spec: super::RenderSpec) -> Result<super::FrameImage, String> {
    Err(NOT_COMPILED.into())
}
pub fn capture(_id: u64) -> Result<super::FrameImage, String> {
    Err(NOT_COMPILED.into())
}
pub fn posed(
    _id: u64,
    _scene: super::mesh::Scene,
    _draws: Vec<usize>,
) -> Result<super::scene_posed::Posed, String> {
    Err(NOT_COMPILED.into())
}
pub fn kernel(_id: u64, _run: super::KernelRun) -> Result<Vec<u8>, String> {
    Err(NOT_COMPILED.into())
}
/// No backend, so no window is ever open.
pub fn window_ids() -> Vec<u64> {
    Vec::new()
}
pub fn lose_display(_why: &str) {}
pub fn mesh(
    _id: u64,
    _handle: u32,
    _mesh: std::sync::Arc<super::mesh::Mesh>,
) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
pub fn mesh_free(_id: u64, _handle: u32) -> Result<(), String> {
    Err(NOT_COMPILED.into())
}
