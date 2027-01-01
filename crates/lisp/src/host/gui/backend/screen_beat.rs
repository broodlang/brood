//! The beat of the screen a window is on, for a window that paces its app by its presents.
//!
//! With two screens of different refresh, Windows hands a window's pictures over on the beat of
//! the FASTEST one, whichever the window is on: a game on a 60 Hz screen beside one of 144 Hz
//! was given 65 presents a second, five of them never shown, and looked jerky although every
//! frame was in time (2026-12-28). So on the slower screen each present is told to the app at
//! that screen's own next refresh ([`ScreenBeat::next`]). On the fastest screen, or with one
//! alone, the swapchain keeps the beat as before and there is no `ScreenBeat`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Whether a screen of `own` millihertz is beside a faster one of `all`: over a hundredth
/// faster, as 59.94 and 60 Hz are one beat to a compositor.
pub(super) fn beside_a_faster(own: u32, all: impl IntoIterator<Item = u32>) -> bool {
    own > 0
        && all
            .into_iter()
            .any(|other| u64::from(other) * 100 > u64::from(own) * 101)
}

#[derive(Default)]
struct Beats {
    /// The refreshes counted so far.
    count: u64,
    /// When the last of them was.
    last: Option<Instant>,
    /// The screen's refreshes are not to be had any more: nobody waits for one.
    over: bool,
}

/// The refreshes of one screen, counted by a thread of its own till this is dropped.
pub(super) struct ScreenBeat {
    screen: String,
    beats: Arc<(Mutex<Beats>, Condvar)>,
    dropped: Arc<AtomicBool>,
    /// The refresh the last present was told at.
    told: u64,
}

impl ScreenBeat {
    /// The refreshes of `screen`, each waited for by `refresh`, which answers false when there
    /// are no more to be had. `None` when no thread can be started.
    pub(super) fn counted(
        screen: String,
        mut refresh: impl FnMut() -> bool + Send + 'static,
    ) -> Option<ScreenBeat> {
        let beats = Arc::new((Mutex::new(Beats::default()), Condvar::new()));
        let dropped = Arc::new(AtomicBool::new(false));
        let (counted, stop) = (beats.clone(), dropped.clone());
        std::thread::Builder::new()
            .name("brood-refresh".into())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let more = refresh();
                    let at = more.then(Instant::now);
                    let mut beats = counted.0.lock().unwrap_or_else(PoisonError::into_inner);
                    beats.count += u64::from(more);
                    beats.last = at.or(beats.last);
                    beats.over = !more;
                    counted.1.notify_all();
                    if !more {
                        return;
                    }
                }
            })
            .ok()?;
        Some(ScreenBeat {
            screen,
            beats,
            dropped,
            told: 0,
        })
    }

    pub(super) fn screen(&self) -> &str {
        &self.screen
    }

    /// When the screen last refreshed, without waiting: `None` before the first, and where its
    /// refreshes are not to be had any more.
    #[cfg(any(windows, test))]
    pub(super) fn last(&self) -> Option<Instant> {
        let beats = self.beats.0.lock().unwrap_or_else(PoisonError::into_inner);
        beats.last.filter(|_| !beats.over)
    }

    /// The refreshes of the screen `window` is on, whatever screens are beside it.
    #[cfg(windows)]
    pub(super) fn of(window: &winit::window::Window) -> Option<ScreenBeat> {
        let screen = window.current_monitor()?.name()?;
        let mut refreshes = vertical_blank::Refreshes::of(&screen)?;
        ScreenBeat::counted(screen, move || refreshes.wait())
    }

    /// Waits for the first refresh since the last present was told: at once when one has gone
    /// by, so a frame that took longer than a refresh is not made to wait for another. `most`
    /// at the longest, as a screen put to sleep has none.
    pub(super) fn next(&mut self, most: Duration) {
        let beats = self.beats.0.lock().unwrap_or_else(PoisonError::into_inner);
        let told = self.told;
        let (beats, _) = self
            .beats
            .1
            .wait_timeout_while(beats, most, |beats| beats.count == told && !beats.over)
            .unwrap_or_else(PoisonError::into_inner);
        self.told = beats.count;
    }
}

impl Drop for ScreenBeat {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Relaxed);
    }
}

/// The beat `window` is to be told its presents by, `kept` when that is still the one: `None`
/// where the swapchain keeps it.
#[cfg(windows)]
pub(super) fn beat_of(
    window: &winit::window::Window,
    kept: Option<ScreenBeat>,
) -> Option<ScreenBeat> {
    let monitor = window.current_monitor()?;
    let own = monitor.refresh_rate_millihertz()?;
    let all = window
        .available_monitors()
        .filter_map(|other| other.refresh_rate_millihertz());
    if !beside_a_faster(own, all) {
        return None;
    }
    let screen = monitor.name()?;
    match kept {
        Some(beat) if beat.screen() == screen => Some(beat),
        _ => {
            let mut refreshes = vertical_blank::Refreshes::of(&screen)?;
            ScreenBeat::counted(screen, move || refreshes.wait())
        }
    }
}

/// The vertical blank of a screen, waited for in the kernel (`gdi32`'s doors to it): what the
/// swapchain's own wait should have been.
#[cfg(windows)]
mod vertical_blank {
    #[repr(C)]
    struct OpenAdapter {
        device_name: [u16; 32],
        adapter: u32,
        adapter_luid: [u32; 2],
        source: u32,
    }

    #[repr(C)]
    struct WaitForVerticalBlank {
        adapter: u32,
        device: u32,
        source: u32,
    }

    #[repr(C)]
    struct CloseAdapter {
        adapter: u32,
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn D3DKMTOpenAdapterFromGdiDisplayName(asked: *mut OpenAdapter) -> i32;
        fn D3DKMTWaitForVerticalBlankEvent(asked: *const WaitForVerticalBlank) -> i32;
        fn D3DKMTCloseAdapter(asked: *const CloseAdapter) -> i32;
    }

    pub(super) struct Refreshes {
        adapter: u32,
        source: u32,
    }

    impl Refreshes {
        /// Those of the screen Windows calls `name` (`\\.\DISPLAY2`).
        pub(super) fn of(name: &str) -> Option<Refreshes> {
            let mut asked = OpenAdapter {
                device_name: [0; 32],
                adapter: 0,
                adapter_luid: [0; 2],
                source: 0,
            };
            let wide: Vec<u16> = name.encode_utf16().collect();
            // (one place is left for the zero at the end)
            asked.device_name[..31]
                .get_mut(..wide.len())?
                .copy_from_slice(&wide);
            // SAFETY: a structure laid out as `d3dkmthk.h` has it, alive for the call.
            let status = unsafe { D3DKMTOpenAdapterFromGdiDisplayName(&mut asked) };
            (status == 0).then_some(Refreshes {
                adapter: asked.adapter,
                source: asked.source,
            })
        }

        /// Waits for the next; false when the screen has none any more.
        pub(super) fn wait(&mut self) -> bool {
            let asked = WaitForVerticalBlank {
                adapter: self.adapter,
                device: 0,
                source: self.source,
            };
            // SAFETY: as above; the adapter is open till `self` is dropped.
            unsafe { D3DKMTWaitForVerticalBlankEvent(&asked) == 0 }
        }
    }

    impl Drop for Refreshes {
        fn drop(&mut self) {
            let asked = CloseAdapter {
                adapter: self.adapter,
            };
            // SAFETY: as above, and it is closed once.
            unsafe {
                D3DKMTCloseAdapter(&asked);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn only_a_screen_beside_a_faster_one_keeps_its_own_beat() {
        assert!(beside_a_faster(60_000, [144_001, 60_000]));
        assert!(!beside_a_faster(144_001, [144_001, 60_000]));
        assert!(!beside_a_faster(59_940, [59_940, 60_000]));
        assert!(!beside_a_faster(60_000, [60_000]));
        assert!(!beside_a_faster(0, [60_000]));
    }

    #[test]
    fn a_present_waits_for_one_refresh_and_a_late_one_for_none() {
        let (refresh, refreshes) = mpsc::channel::<()>();
        let mut beat =
            ScreenBeat::counted("screen".into(), move || refreshes.recv().is_ok()).unwrap();
        assert_eq!(beat.screen(), "screen");
        let long = Duration::from_secs(20);
        let start = Instant::now();
        refresh.send(()).unwrap();
        beat.next(long);
        assert_eq!(beat.told, 1);
        // (none comes: no longer than it is given)
        beat.next(Duration::from_millis(5));
        assert_eq!(beat.told, 1);
        // (no more are to be had: nobody waits)
        drop(refresh);
        beat.next(long);
        beat.next(long);
        assert!(start.elapsed() < long);
    }

    #[test]
    fn the_last_refresh_is_told_without_waiting_and_not_of_a_screen_that_fell_silent() {
        let (refresh, refreshes) = mpsc::channel::<()>();
        let mut beat =
            ScreenBeat::counted("screen".into(), move || refreshes.recv().is_ok()).unwrap();
        assert!(beat.last().is_none());
        let before = Instant::now();
        refresh.send(()).unwrap();
        beat.next(Duration::from_secs(20));
        assert!(beat.last().is_some_and(|at| at >= before));
        drop(refresh);
        beat.next(Duration::from_secs(20));
        assert!(beat.last().is_none());
    }
}
