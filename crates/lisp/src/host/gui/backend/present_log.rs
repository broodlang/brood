//! Where each of a window's paints spent its time, kept for `gui/presents` (ADR-1028): from
//! the app handing a frame over to the present returning, for a window that reports its presents.

use super::*;
use crate::host::gui::{PresentLog, PresentSample};
#[cfg(test)]
use crate::host::gui::{Refresh, Seen, SeenBy};

/// The frame a window has been handed and has not painted yet.
#[derive(Clone, Copy, Debug)]
pub(super) struct Handed {
    /// When the app called `gui-draw`.
    pub(super) at: Instant,
    /// When the GUI thread took it.
    pub(super) taken: Instant,
}

/// What a window keeps between its paints for the log.
#[derive(Default)]
pub(super) struct PresentClock {
    handed: Option<Handed>,
    replaced: u32,
    /// The GUI thread's `run_delay_ns` at the last entry.
    waited_ns: Option<u64>,
    /// The paints so far, by which each is named.
    pictures: u64,
    log: Arc<Mutex<PresentLog>>,
}

impl PresentClock {
    pub(super) fn log(&self) -> Arc<Mutex<PresentLog>> {
        self.log.clone()
    }

    /// A frame arrived. One still unpainted is never shown: the new one takes its place.
    pub(super) fn frame_arrived(&mut self, handed: Handed) {
        if self.handed.replace(handed).is_some() {
            self.replaced += 1;
        }
    }

    /// The number of the paint that comes next.
    pub(super) fn next_picture(&self) -> u64 {
        self.pictures + 1
    }

    /// A paint ended at `ended`: its entry goes into the log. `reached_compositor` is false for
    /// a paint the swapchain had no image for, whose frame is still owed: the next paint's
    /// entry tells of the hand-over again.
    pub(super) fn painted(
        &mut self,
        paint_start: Instant,
        ended: Instant,
        split: Option<PaintSplit>,
        reached_compositor: bool,
        waited_ns: Option<u64>,
    ) {
        let micros = |from: Instant, to: Instant| to.duration_since(from).as_micros() as u64;
        let sample = PresentSample {
            at_ns: present_ns(ended),
            taken_us: self.handed.map(|handed| micros(handed.at, handed.taken)),
            begun_us: self.handed.map(|handed| micros(handed.taken, paint_start)),
            paint_us: micros(paint_start, ended),
            split,
            starved_us: waited_ns
                .zip(self.waited_ns)
                .map(|(now, before)| now.saturating_sub(before) / 1000),
            replaced: self.replaced,
            skipped: !reached_compositor,
            picture: self.next_picture(),
            seen: None,
        };
        self.pictures += 1;
        self.waited_ns = waited_ns;
        if reached_compositor {
            self.handed = None;
            self.replaced = 0;
        }
        lock(&self.log).record(sample);
    }
}

/// How long the calling thread has been ready to run without a core to run on, in
/// nanoseconds since it started (`run_delay`, the second field of Linux's `schedstat`).
/// `None` where the system does not say. One `pread` of an open file.
#[cfg(target_os = "linux")]
pub(super) fn run_delay_ns() -> Option<u64> {
    use std::os::unix::fs::FileExt;
    thread_local! {
        // `thread-self` is resolved as it is opened: this thread's own, whoever reads it later
        static SCHEDSTAT: Option<std::fs::File> =
            std::fs::File::open("/proc/thread-self/schedstat").ok();
    }
    SCHEDSTAT.with(|file| {
        let mut buffer = [0u8; 96];
        let length = file.as_ref()?.read_at(&mut buffer, 0).ok()?;
        run_delay_of(std::str::from_utf8(&buffer[..length]).ok()?)
    })
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run_delay_ns() -> Option<u64> {
    None
}

/// The `run_delay` in a `schedstat` line: `<ns on a core> <ns waiting for one> <timeslices>`.
#[cfg(any(target_os = "linux", test))]
fn run_delay_of(schedstat: &str) -> Option<u64> {
    schedstat.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(clock: &PresentClock, since_ns: Option<i64>) -> Vec<PresentSample> {
        lock(&clock.log).since(since_ns)
    }

    /// The stages of one frame, each from where the one before it ended, and `at` the number
    /// its `[:presented t-ns]` carries.
    #[test]
    fn a_frame_is_timed_from_its_hand_over_to_its_present() {
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        let mut clock = PresentClock::default();
        clock.frame_arrived(Handed {
            at: start,
            taken: after(30),
        });
        clock.painted(after(32), after(40), None, true, Some(5_000_000));
        // a repeat: no frame was handed over for it
        clock.painted(after(50), after(51), None, true, Some(7_500_000));
        let seen = entries(&clock, None);
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].at_ns, present_ns(after(40)));
        assert_eq!(
            (seen[0].taken_us, seen[0].begun_us),
            (Some(30_000), Some(2_000))
        );
        assert_eq!(seen[0].paint_us, 8_000);
        assert_eq!(seen[0].starved_us, None, "nothing before it to count from");
        assert_eq!((seen[1].taken_us, seen[1].begun_us), (None, None));
        assert_eq!(seen[1].starved_us, Some(2_500));
        assert_eq!(entries(&clock, Some(seen[0].at_ns)), vec![seen[1]]);
        assert!(entries(&clock, Some(seen[1].at_ns)).is_empty());
    }

    /// Frames handed over before one paint: the last is shown and timed, the others counted.
    #[test]
    fn frames_that_were_never_shown_are_counted() {
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        let mut clock = PresentClock::default();
        for ms in [0, 10, 20] {
            clock.frame_arrived(Handed {
                at: after(ms),
                taken: after(ms + 1),
            });
        }
        clock.painted(after(22), after(23), None, true, None);
        clock.frame_arrived(Handed {
            at: after(30),
            taken: after(31),
        });
        clock.painted(after(32), after(33), None, true, None);
        let seen = entries(&clock, None);
        assert_eq!((seen[0].replaced, seen[0].begun_us), (2, Some(1_000)));
        assert_eq!(seen[1].replaced, 0);
    }

    /// What the system tells of a picture, later, is with that picture; of one that is not kept,
    /// or never was, it is nowhere.
    #[test]
    fn a_picture_is_told_when_it_was_seen() {
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        let mut clock = PresentClock::default();
        for ms in [0, 16, 33] {
            assert_eq!(clock.next_picture(), ms / 16 + 1);
            clock.painted(after(ms), after(ms + 5), None, true, None);
        }
        let seen = Seen::At {
            at_ns: present_ns(after(20)),
            refresh: Refresh::Every(16_666_667),
        };
        lock(&clock.log).tell(1, seen, SeenBy::Compositor);
        lock(&clock.log).tell(3, Seen::Never, SeenBy::Compositor);
        lock(&clock.log).tell(9, seen, SeenBy::Compositor);
        let entries = entries(&clock, None);
        assert_eq!(
            entries.iter().map(|entry| entry.seen).collect::<Vec<_>>(),
            vec![
                Some((seen, SeenBy::Compositor)),
                None,
                Some((Seen::Never, SeenBy::Compositor))
            ]
        );
    }

    /// A paint without a swapchain image is in the log as skipped, and its frame is still owed.
    #[test]
    fn a_skipped_paint_leaves_its_frame_owed() {
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        let mut clock = PresentClock::default();
        clock.frame_arrived(Handed {
            at: start,
            taken: after(1),
        });
        clock.painted(after(2), after(1002), None, false, None);
        clock.painted(after(1003), after(1004), None, true, None);
        let seen = entries(&clock, None);
        assert_eq!((seen[0].skipped, seen[0].paint_us), (true, 1_000_000));
        assert!(!seen[1].skipped);
        assert_eq!(seen[1].begun_us, Some(1_002_000));
    }

    #[test]
    fn the_log_keeps_the_newest() {
        let start = Instant::now();
        let mut clock = PresentClock::default();
        let paints = PresentLog::KEPT as u64 + 10;
        for ms in 0..paints {
            let at = start + Duration::from_millis(ms);
            clock.painted(at, at, None, true, None);
        }
        let seen = entries(&clock, None);
        assert_eq!(seen.len(), PresentLog::KEPT);
        assert_eq!(seen[0].at_ns, present_ns(start + Duration::from_millis(10)));
    }

    #[test]
    fn the_wait_for_a_core_is_read_off_schedstat() {
        assert_eq!(run_delay_of("8135792 40411 12\n"), Some(40_411));
        assert_eq!(run_delay_of(""), None);
        #[cfg(target_os = "linux")]
        if std::path::Path::new("/proc/thread-self/schedstat").exists() {
            assert!(run_delay_ns().is_some());
        }
    }
}
