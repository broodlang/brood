//! When each of a window's pictures was on the screen, for `gui/presents` (ADR-1042): told by
//! the system, later, for a picture that was handed over some refreshes ago.
//!
//! A present returns when the processor has handed a picture on, and says nothing of when it was
//! seen. Every system that knows has a way of its own to tell, a file here; what they answer is
//! one shape ([`Seen`]). A system without one answers nothing: a picture's entry then has no
//! `:seen`, which an app has to get by without in any case, as any source may fall silent.
//!
//! - `wayland`: the compositor's presentation feedback (`wp_presentation`).
//! - Windows, X11: none yet. Windows' swapchain keeps statistics (`IDXGISwapChain::
//!   GetFrameStatistics`), X11's Present extension tells of each completion.
//! - macOS: none yet. `CAMetalLayer`'s drawables have a `presentedTime`, and a display link
//!   (`CADisplayLink`) the time of the next; its screens may vary their refresh, which
//!   [`Refresh::Varies`] is for.

use crate::host::gui::{Seen, SeenBy};

#[cfg(target_os = "linux")]
mod wayland;

/// A source of seen times for one window, on the GUI thread.
pub(super) trait SeenSource {
    fn by(&self) -> SeenBy;
    /// The next picture that goes out is `picture`: its time is wanted. Called before its paint.
    fn ask(&mut self, picture: u64);
    /// What has been told since the last call, without waiting for anything.
    fn told(&mut self, tell: &mut dyn FnMut(u64, Seen));
}

/// The source there is for `window`, `None` where the system tells nothing.
pub(super) fn source_of(window: &winit::window::Window) -> Option<Box<dyn SeenSource>> {
    #[cfg(target_os = "linux")]
    if let Some(source) = wayland::Feedback::of(window) {
        return Some(Box::new(source));
    }
    let _ = window;
    None
}
