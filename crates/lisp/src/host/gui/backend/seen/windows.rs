//! The beat of the screen a window is on, on Windows: its vertical blanks, waited for by a thread
//! (`screen_beat`). Which of them showed a picture is not known here, so what is told of a
//! picture is when the screen last refreshed ([`Seen::Beat`]): enough to begin the next ones in
//! time for a refresh.

use super::{Seen, SeenBy, SeenSource};
use crate::host::gui::Refresh;
use crate::host::gui::backend::screen_beat::ScreenBeat;
use crate::host::gui::backend::{present_ns, refresh_millihertz};
use winit::window::Window;

pub(super) struct ScreenTold {
    beat: Option<ScreenBeat>,
    refresh: Refresh,
    asked: Option<u64>,
}

impl ScreenTold {
    pub(super) fn of(window: &Window) -> ScreenTold {
        ScreenTold {
            beat: ScreenBeat::of(window),
            refresh: refresh_of(window),
            asked: None,
        }
    }
}

/// How long a refresh of `window`'s screen is, `Varies` where Windows does not say.
fn refresh_of(window: &Window) -> Refresh {
    let millihertz = u64::from(refresh_millihertz(window).unwrap_or(0));
    Refresh::of_ns(1_000_000_000_000_u64.checked_div(millihertz).unwrap_or(0))
}

impl SeenSource for ScreenTold {
    fn by(&self) -> SeenBy {
        SeenBy::Screen
    }

    fn ask(&mut self, picture: u64) {
        self.asked = Some(picture);
    }

    fn told(&mut self, tell: &mut dyn FnMut(u64, Seen)) {
        let last = self.beat.as_ref().and_then(ScreenBeat::last);
        if let (Some(picture), Some(at)) = (self.asked.take(), last) {
            let (at_ns, refresh) = (present_ns(at), self.refresh);
            tell(picture, Seen::Beat { at_ns, refresh });
        }
    }

    fn look(&mut self, window: &Window) {
        self.refresh = refresh_of(window);
        let screen = window.current_monitor().and_then(|screen| screen.name());
        let kept = self.beat.as_ref().map(ScreenBeat::screen);
        if kept != screen.as_deref() {
            self.beat = ScreenBeat::of(window);
        }
    }
}
