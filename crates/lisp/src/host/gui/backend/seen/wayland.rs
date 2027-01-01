//! Wayland's presentation feedback (`wp_presentation`): asked of the window's surface before a
//! picture is committed to it, answered once that picture has been shown, or never will be.
//!
//! The window's connection is winit's. This has an event queue of its own on it: whoever reads the
//! socket (winit's loop, the graphics driver) puts our answers there, and [`Feedback::told`] takes
//! what has come. Nothing here reads, or waits, after the first look at what the compositor has.

use super::{Seen, SeenBy, SeenSource};
use crate::host::gui::Refresh;
use crate::host::gui::backend::present_ns;
use std::time::Instant;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};

/// What the compositor has told and nobody has taken yet.
#[derive(Default)]
struct Told {
    /// The clock its times are on (`clock_gettime`'s), once it has said.
    clock: Option<libc::clockid_t>,
    seen: Vec<(u64, Seen)>,
}

pub(super) struct Feedback {
    connection: Connection,
    queue: EventQueue<Told>,
    told: Told,
    presentation: WpPresentation,
    surface: WlSurface,
}

impl Feedback {
    /// Of `window`, when it is a Wayland one and its compositor tells.
    pub(super) fn of(window: &winit::window::Window) -> Option<Feedback> {
        let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: winit's live connection, which outlives its windows; a foreign one is never
        // closed by this side.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<Told>(&connection).ok()?;
        let presentation: WpPresentation = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
        // SAFETY: the window's own surface, alive as long as the window this is kept beside.
        let surface =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(&connection, surface).ok()?;
        let mut told = Told::default();
        // (the clock's number comes as the global is bound)
        queue.roundtrip(&mut told).ok()?;
        told.clock?;
        Some(Feedback {
            connection,
            queue,
            told,
            presentation,
            surface,
        })
    }
}

impl SeenSource for Feedback {
    fn by(&self) -> SeenBy {
        SeenBy::Compositor
    }

    fn ask(&mut self, picture: u64) {
        self.presentation
            .feedback(&self.surface, &self.queue.handle(), picture);
        // (the commit that follows may be the driver's, on a thread of its own)
        let _ = self.connection.flush();
    }

    fn told(&mut self, tell: &mut dyn FnMut(u64, Seen)) {
        if self.queue.dispatch_pending(&mut self.told).is_err() {
            return;
        }
        for (picture, seen) in self.told.seen.drain(..) {
            tell(picture, seen);
        }
    }
}

/// `seconds` and `nanoseconds` on the clock `clock`, on the clock `[:presented t-ns]` is on.
/// `None` when that clock cannot be read.
#[allow(clippy::unnecessary_cast)] // (a 32-bit Linux has both parts narrower)
fn on_our_clock(clock: libc::clockid_t, seconds: u64, nanoseconds: u32) -> Option<i64> {
    let mut read = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: writes the one structure it is given.
    if unsafe { libc::clock_gettime(clock, &mut read) } != 0 {
        return None;
    }
    let now = present_ns(Instant::now());
    let ago = (read.tv_sec as i64)
        .wrapping_sub(seconds as i64)
        .wrapping_mul(1_000_000_000)
        .wrapping_add(read.tv_nsec as i64 - i64::from(nanoseconds));
    Some(now.wrapping_sub(ago))
}

impl Dispatch<WpPresentation, ()> for Told {
    fn event(
        told: &mut Told,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Told>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            told.clock = Some(clk_id as libc::clockid_t);
        }
    }
}

impl Dispatch<WpPresentationFeedback, u64> for Told {
    fn event(
        told: &mut Told,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        picture: &u64,
        _: &Connection,
        _: &QueueHandle<Told>,
    ) {
        let seen = match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                ..
            } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let Some(at_ns) = told
                    .clock
                    .and_then(|clock| on_our_clock(clock, seconds, tv_nsec))
                else {
                    return;
                };
                Seen::At {
                    at_ns,
                    refresh: Refresh::of_ns(u64::from(refresh)),
                }
            }
            wp_presentation_feedback::Event::Discarded => Seen::Never,
            _ => return,
        };
        told.seen.push((*picture, seen));
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
    fn event(
        _: &mut Told,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Told>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A moment of the compositor's clock is the same moment on ours.
    #[test]
    fn a_time_of_the_monotonic_clock_is_put_on_ours() {
        let mut read = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: as above.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut read) };
        let here = present_ns(Instant::now());
        let put = on_our_clock(
            libc::CLOCK_MONOTONIC,
            read.tv_sec as u64,
            read.tv_nsec as u32,
        )
        .unwrap();
        assert!((here - put).abs() < 50_000_000, "{here} {put}");
        // (one clock's seconds apart are ours)
        let later = on_our_clock(
            libc::CLOCK_MONOTONIC,
            read.tv_sec as u64 + 1,
            read.tv_nsec as u32,
        )
        .unwrap();
        assert!((later - put - 1_000_000_000).abs() < 50_000_000);
    }

    #[test]
    fn a_clock_there_is_none_of_tells_nothing() {
        assert_eq!(on_our_clock(9_999, 1, 1), None);
    }
}
