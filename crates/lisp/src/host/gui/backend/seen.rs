//! When each of a window's pictures was on the screen, for `gui/presents` (ADR-1042): told by
//! the system, later, for a picture that was handed over some refreshes ago.
//!
//! A present returns when the processor has handed a picture on, and says nothing of when it was
//! seen. Every system that knows has a way of its own to tell, a file here; what they answer is
//! one shape ([`Seen`]). A system without one answers nothing: a picture's entry then has no
//! `:seen`, which an app has to get by without in any case, as any source may fall silent.
//!
//! - `wayland`: the compositor's presentation feedback (`wp_presentation`).
//! - `windows`: the screen's beat alone ([`Seen::Beat`]), not which picture it showed. The
//!   swapchain keeps statistics that would say (`IDXGISwapChain::GetFrameStatistics`), and wgpu
//!   keeps the swapchain to itself under Vulkan, which is what draws here.
//! - X11: none yet. Its Present extension tells of each completion.
//! - macOS: none yet. `CAMetalLayer`'s drawables have a `presentedTime`, and a display link
//!   (`CADisplayLink`) the time of the next; its screens may vary their refresh, which
//!   [`Refresh::Varies`] is for.

use crate::host::gui::{Seen, SeenBy};

#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod windows;

/// A source of seen times for one window, on the GUI thread.
pub(super) trait SeenSource {
    fn by(&self) -> SeenBy;
    /// The next picture that goes out is `picture`: its time is wanted. Called before its paint.
    fn ask(&mut self, picture: u64);
    /// What has been told since the last call, without waiting for anything.
    fn told(&mut self, tell: &mut dyn FnMut(u64, Seen));
    /// Looked at now and then: `window` may be on another screen by now, or its screen at
    /// another rate.
    #[cfg(windows)]
    fn look(&mut self, window: &winit::window::Window);
}

/// The source there is for `window`, `None` where the system tells nothing.
pub(super) fn source_of(window: &winit::window::Window) -> Option<Box<dyn SeenSource>> {
    #[cfg(target_os = "linux")]
    if let Some(source) = wayland::Feedback::of(window) {
        return Some(Box::new(source));
    }
    #[cfg(windows)]
    return Some(Box::new(windows::ScreenTold::of(window)));
    #[cfg(not(windows))]
    {
        let _ = window;
        None
    }
}
