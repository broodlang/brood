//! The GUI threads' exit gate: held while a thread that paints (the GUI thread, the offscreen
//! painter) handles an event, and shut once at process exit — before a GPU driver's own C
//! exit handler tears its state down — so no queued frame is painted into a driver that is
//! going away.

use super::*;
use std::cell::Cell;
use std::sync::atomic::AtomicBool;

/// `std::process::exit` — `nest run --for` running out, a game quitting, any CLI exit —
/// runs the C exit handlers on its own thread while a painting thread may still be painting
/// a queued frame, and a GPU driver's handler tears its state down under it (NVIDIA's
/// `vkCreateBuffer` segfaulted in a `write_buffer`, every `nest run --for` on the GPU
/// target). `cli_support::exit` shuts the gate before any exit handler runs (ADR-858);
/// `close_at_exit` is the backstop for an exit that did not go through it.
static EXIT_GATE: ExitGate = ExitGate::new();

thread_local! {
    /// This thread is inside an event of the gate's: an exit called from here waits for no one.
    static HOLDING: Cell<bool> = const { Cell::new(false) };
}

/// How long the exit waits for the event in hand before it says, once, that it is still
/// waiting. It goes on waiting: the event is in the GPU driver, and the driver's own exit
/// handler is not to run under it (ADR-858).
#[cfg(feature = "gui-gpu")]
const EVENT_IN_HAND_NOTE: Duration = Duration::from_secs(5);

/// The gate for one event: `None` once the process is exiting, when the event is dropped.
pub(super) fn enter_gate() -> Option<Entered<'static>> {
    EXIT_GATE.enter()
}

/// Inside the gate, for as long as it is kept.
pub(super) struct Entered<'gate> {
    _held: std::sync::MutexGuard<'gate, ()>,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        HOLDING.with(|holding| holding.set(false));
    }
}

/// The exiting flag is read before an event starts, and the lock is held through the event.
/// The flag is what keeps a new event out: a painter with frames queued lets go of the lock
/// and takes it again at once for the next one, so an exit that waited to win the lock
/// first lost that race for as long as it waited, gave up, and the driver was torn down
/// under a painter still painting (the offscreen painter's SIGSEGVs at exit, 2026-11-28,
/// every one on `brood-offscreen`, at about 15 an hour with several sessions drawing).
struct ExitGate {
    exiting: AtomicBool,
    held: Mutex<()>,
}

impl ExitGate {
    const fn new() -> ExitGate {
        ExitGate {
            exiting: AtomicBool::new(false),
            held: Mutex::new(()),
        }
    }

    fn enter(&self) -> Option<Entered<'_>> {
        if self.exiting.load(Ordering::SeqCst) {
            return None;
        }
        let held = lock(&self.held);
        // The exit may have come while this thread waited for the lock.
        if self.exiting.load(Ordering::SeqCst) {
            return None;
        }
        HOLDING.with(|holding| holding.set(true));
        Some(Entered { _held: held })
    }

    /// Shut the gate: no event starts from now on, and the one in hand is waited out, however
    /// long it takes — an event in hand is a thread inside the GPU driver (a pipeline compiled,
    /// a frame painted), and the exit's next step is the driver's own exit handler tearing its
    /// state down. `note` is called once if the event is still in hand after `note_after`.
    ///
    /// No give-up: an exit that went on after a few seconds ran the driver's teardown under a
    /// painter still compiling the scene's pipelines, the SIGSEGVs on `brood-offscreen` at the
    /// end of a run that quit before its first frame was painted (ADR-858). The wait ends,
    /// by construction: a gated event never waits on a Brood thread (it takes its request
    /// from a channel and answers by `send`), so nothing the exiting thread holds keeps it.
    #[cfg(any(feature = "gui-gpu", test))]
    fn shut(&self, note_after: Duration, note: impl FnOnce()) {
        self.exiting.store(true, Ordering::SeqCst);
        // An exit called from inside an event (the GUI thread, mid-event) never returns to
        // it, and every other thread is kept out now.
        if HOLDING.with(Cell::get) {
            return;
        }
        let noted_at = Instant::now() + note_after;
        let mut note = Some(note);
        loop {
            match self.held.try_lock() {
                Ok(_) | Err(std::sync::TryLockError::Poisoned(_)) => return,
                Err(std::sync::TryLockError::WouldBlock) => {
                    if Instant::now() >= noted_at
                        && let Some(note) = note.take()
                    {
                        note();
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

/// Shut the gate for the process's exit and wait out the event in hand
/// (`cli_support::before_exit`, before any C exit handler runs: ADR-858).
#[cfg(feature = "gui-gpu")]
pub(crate) fn shut_for_exit() {
    EXIT_GATE.shut(EVENT_IN_HAND_NOTE, || {
        eprintln!(
            "brood gui: exiting: waiting for the GPU to finish the work in hand (still busy after {} s)",
            EVENT_IN_HAND_NOTE.as_secs()
        );
    });
}

/// Shut the gate when the process exits, for an exit that did not go through
/// `cli_support::exit` (a C library's own `exit`). Registered once the GPU driver is
/// loaded (a GPU window's device made), so it runs before the handlers the driver registered
/// while loading — but after any it registers later, as it works: the brood exits shut the
/// gate first themselves (`cli_support::before_exit`). The brood exits also end the process
/// without the driver's exit handlers from now on (`cli_support::forgo_exit_handlers`,
/// ADR-911): its own threads would go on running under them.
#[cfg(feature = "gui-gpu")]
pub(crate) fn close_at_exit() {
    crate::cli_support::forgo_exit_handlers();
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    // `atexit` is the C runtime's on Windows as on Unix.
    REGISTERED.call_once(|| {
        // SAFETY: `atexit` takes a plain `extern "C" fn()` that lives for the process.
        unsafe {
            libc::atexit(close_gate);
        }
    });
}

#[cfg(feature = "gui-gpu")]
extern "C" fn close_gate() {
    shut_for_exit();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A painter with frames queued holds the gate nearly all the time, letting go of it only
    /// between one frame and the next: the exit still shuts the gate at once, and the painter
    /// paints nothing more.
    #[test]
    fn an_exit_shuts_the_gate_on_a_painter_that_is_never_idle() {
        let gate = Arc::new(ExitGate::new());
        let (painted, first_frame) = std::sync::mpsc::channel();
        let painter = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || {
                let mut frames = 0u64;
                while let Some(_entered) = gate.enter() {
                    let painting = Instant::now() + Duration::from_millis(5);
                    while Instant::now() < painting {
                        std::hint::spin_loop();
                    }
                    frames += 1;
                    let _ = painted.send(());
                }
                frames
            })
        };
        // the painter is painting frame after frame (a sleep here was too short on a loaded
        // machine: the exit came before the painter's first frame)
        first_frame.recv().unwrap();
        let started = Instant::now();
        gate.shut(Duration::from_secs(1), || {
            panic!("the painter kept the gate")
        });
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "shut took {:?}",
            started.elapsed()
        );
        assert!(painter.join().unwrap() > 0);
        assert!(gate.enter().is_none());
    }

    /// An event in hand that outlasts the note (a pipeline compile in the GPU driver, many
    /// seconds on a cold shader cache) is waited out to its end: the exit says it is waiting
    /// and goes on only once the event is over, never into the driver's teardown under it
    /// (ADR-858: it gave up after five seconds, and the run's end segfaulted in the driver).
    #[test]
    fn an_exit_waits_out_an_event_longer_than_its_note() {
        use std::sync::atomic::AtomicUsize;
        let gate = Arc::new(ExitGate::new());
        let finished = Arc::new(AtomicBool::new(false));
        let (entered, inside) = std::sync::mpsc::channel();
        let painter = {
            let (gate, finished) = (Arc::clone(&gate), Arc::clone(&finished));
            std::thread::spawn(move || {
                let _entered = gate.enter().expect("open");
                entered.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                finished.store(true, Ordering::SeqCst);
            })
        };
        inside.recv().unwrap();
        let notes = AtomicUsize::new(0);
        gate.shut(Duration::from_millis(20), || {
            notes.fetch_add(1, Ordering::SeqCst);
        });
        assert!(
            finished.load(Ordering::SeqCst),
            "the exit went on while the event was still in hand"
        );
        assert_eq!(notes.load(Ordering::SeqCst), 1, "said once that it waits");
        painter.join().unwrap();
        assert!(gate.enter().is_none());
    }

    /// An exit from inside an event does not wait on itself.
    #[test]
    fn an_exit_from_inside_an_event_shuts_the_gate_at_once() {
        let gate = ExitGate::new();
        let entered = gate.enter().expect("open");
        let started = Instant::now();
        gate.shut(Duration::from_secs(2), || panic!("waited on itself"));
        assert!(started.elapsed() < Duration::from_millis(100));
        drop(entered);
        assert!(gate.enter().is_none());
    }
}
