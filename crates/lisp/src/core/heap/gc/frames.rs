//! A process that names its frames (ADR-944): `(proc/frame-end)` once a frame. Its nursery
//! is sized to a few frames' allocation and its minors run at a frame's end, so the state a
//! frame makes, which lives about two frames (the next frame's update reads it), meets at most
//! one minor and dies young instead of being aged twice and tenured (ADR-872).

use super::*;

/// How many frames' allocation a framed process's nursery holds past its survivors. A frame's
/// state lives across two frame ends; minors at least two frame ends apart never age it twice,
/// and three frames' room leaves one frame of slack for a heavier frame before it overruns.
pub(in crate::core::heap) const FRAMES_PER_MINOR: usize = 3;

/// How long after its last frame end a process still counts as framed. A game paused in a
/// menu that stops calling `proc/frame-end` is an ordinary process again after this, and its
/// parks collect and trim as ADR-727 has them.
const FRAME_LAPSE: std::time::Duration = std::time::Duration::from_millis(250);

/// The frame cadence of a framed process, in the heap's extras (no field in the heap itself,
/// which every process pays for).
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameCadence {
    /// When the process last said a frame ended.
    last_end: web_time::Instant,
    /// The nursery's object count when the last frame ended or the last minor left it, and what
    /// this frame made before a minor in it, so a frame's allocation is counted across a minor.
    object_mark: usize,
    objects_before_minor: usize,
    /// The byte budget left at the same moments (in `BUDGET_UNIT`s), and what the frame spent
    /// before a minor.
    budget_mark: u32,
    units_before_minor: u64,
    /// A frame's allocation, objects and budget units: the largest lately, falling by an eighth a
    /// frame, so a burst raises the room at once and a lull lets it back down slowly.
    frame_objects: usize,
    frame_units: u64,
    /// What the last minor kept young: the room is this plus the frames'.
    survivors: usize,
}

impl Heap {
    /// The frame cadence, while the process counts as framed (a frame end in the last
    /// `FRAME_LAPSE`).
    pub(in crate::core::heap) fn framed(&self) -> Option<&FrameCadence> {
        self.extras()
            .and_then(|extras| extras.frame.as_ref())
            .filter(|cadence| cadence.last_end.elapsed() < FRAME_LAPSE)
    }

    /// `(proc/frame-end)`: a frame's work is done. Measures what the frame made, sizes the
    /// triggers to `FRAMES_PER_MINOR` frames of it, and runs the minor now when the next frame
    /// would overrun the nursery, so the collection falls between frames, not inside one.
    /// Answers whether it collected.
    ///
    /// Safe where a nullary builtin's collection is (`%gc-collect`): it holds no unrooted value.
    pub fn frame_end(&mut self) -> bool {
        if !self.gc_enabled {
            return false;
        }
        let now = web_time::Instant::now();
        let live = self.local_live_count();
        let left = self.nursery_budget_left;
        let cadence = match self.extras().and_then(|extras| extras.frame) {
            // a lapsed cadence measures from here: the time since says nothing of a frame
            Some(cadence) if now.duration_since(cadence.last_end) < FRAME_LAPSE => {
                let objects = cadence
                    .objects_before_minor
                    .saturating_add(live.saturating_sub(cadence.object_mark));
                let units = cadence
                    .units_before_minor
                    .saturating_add(u64::from(cadence.budget_mark.saturating_sub(left)));
                FrameCadence {
                    last_end: now,
                    object_mark: live,
                    objects_before_minor: 0,
                    budget_mark: left,
                    units_before_minor: 0,
                    frame_objects: objects.max(cadence.frame_objects - cadence.frame_objects / 8),
                    frame_units: units.max(cadence.frame_units - cadence.frame_units / 8),
                    survivors: cadence.survivors,
                }
            }
            other => FrameCadence {
                last_end: now,
                object_mark: live,
                objects_before_minor: 0,
                budget_mark: left,
                units_before_minor: 0,
                frame_objects: other.map_or(0, |cadence| cadence.frame_objects),
                frame_units: other.map_or(0, |cadence| cadence.frame_units),
                survivors: other.map_or(live, |cadence| cadence.survivors),
            },
        };
        self.extras_mut().frame = Some(cadence);
        self.size_to_frames();
        // the next frame would overrun the nursery: collect now, between frames
        let objects_short = live.saturating_add(cadence.frame_objects) >= self.gc_threshold;
        let units_short = u64::from(self.nursery_budget_left) <= cadence.frame_units;
        if (objects_short || units_short) && !crate::process::macro_block_active() {
            self.collect(&mut [], &mut []);
            return true;
        }
        false
    }

    /// A framed process's object trigger held to at least its survivors plus `FRAMES_PER_MINOR`
    /// frames' allocation, within the nursery's cap. Run at each frame end and after each
    /// collection (which sets the trigger by the live set first); a no-op for a process that
    /// does not name its frames. (The byte budget is sized at the refill, `frame_after_minor`.)
    pub(in crate::core::heap) fn size_to_frames(&mut self) {
        let Some(cadence) = self.framed().copied() else {
            return;
        };
        if pinned_floor() {
            return;
        }
        let objects = cadence
            .survivors
            .saturating_add(cadence.frame_objects.saturating_mul(FRAMES_PER_MINOR))
            .min(NURSERY_MAX);
        self.gc_threshold = self.gc_threshold.max(objects);
    }

    /// Before a minor in a framed process: what the frame has made so far is carried past it.
    pub(in crate::core::heap) fn frame_before_minor(&mut self) {
        let live = self.local_live_count();
        let left = self.nursery_budget_left;
        if let Some(cadence) = self.extras_mut().frame.as_mut() {
            cadence.objects_before_minor = cadence
                .objects_before_minor
                .saturating_add(live.saturating_sub(cadence.object_mark));
            cadence.units_before_minor = cadence
                .units_before_minor
                .saturating_add(u64::from(cadence.budget_mark.saturating_sub(left)));
        }
    }

    /// After a minor in a framed process: the marks restart from what it kept young, which is
    /// also the survivors the room is sized over; then the triggers are sized to the frames.
    pub(in crate::core::heap) fn frame_after_minor(&mut self) {
        let live = self.local_live_count();
        let left = self.nursery_budget_left;
        let mut frame_units = None;
        if let Some(cadence) = self.extras_mut().frame.as_mut() {
            cadence.object_mark = live;
            cadence.survivors = live;
            frame_units = Some(cadence.frame_units);
        }
        if self.framed().is_none() || pinned_floor() {
            return;
        }
        self.size_to_frames();
        // the budget the collection refilled holds at least `FRAMES_PER_MINOR` frames' spending
        let wanted = frame_units
            .unwrap_or(0)
            .saturating_mul(FRAMES_PER_MINOR as u64)
            .min(u64::from(budget_units(NURSERY_BYTE_MAX)));
        let wanted = u32::try_from(wanted).unwrap_or(u32::MAX);
        if wanted > left {
            self.nursery_budget_left = wanted;
        }
        let left = self.nursery_budget_left;
        if let Some(cadence) = self.extras_mut().frame.as_mut() {
            cadence.budget_mark = left;
        }
    }
}

/// Whether an override pins the object floor (`BROOD_GC_FLOOR`, `BROOD_GC_STRESS`): then the
/// frames size nothing, so a pinned floor means what it says.
fn pinned_floor() -> bool {
    gc_stress() || gc_count_env("BROOD_GC_FLOOR").is_some()
}
