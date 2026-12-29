//! Asking the kernel for short turns, so a busy machine does not make Brood late (ADR-1032).
//!
//! When every core has more threads to run than it can, the kernel runs each for a turn of a
//! few milliseconds. A worker that wakes to answer a message, or the timer thread with a
//! deadline to deliver, waits for the turns of whoever is ahead of it, and one of our own
//! workers put aside in the middle of a queue holds up every process on that queue. Linux
//! lets a thread name the length of its turn (since 6.12, no privilege needed): it gets the
//! same share of the processor in smaller pieces, and is let in sooner.
//!
//! For the threads something waits on: the workers, the timer, the root and the window. Not
//! for the compiler or the background collector, whose work nobody waits for: those keep the
//! long turns that suit them, and so does every program Brood starts.

/// The shortest turn the kernel grants, in nanoseconds.
#[cfg(target_os = "linux")]
const SHORT_TURN_NS: u64 = 100_000;

/// Ask for short turns for the calling thread. A kernel that does not know the request
/// ignores it, and a refusal changes nothing, so there is no error to report.
#[cfg(target_os = "linux")]
pub(crate) fn ask() {
    // SAFETY: every field of `sched_attr` is an integer, for which zero is a value.
    let mut attributes: libc::sched_attr = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::sched_attr>() as u32;
    // SAFETY: thread 0 is the caller, and `attributes` is writable for `size` bytes.
    let read = unsafe { libc::syscall(libc::SYS_sched_getattr, 0, &mut attributes, size, 0) };
    // Only for an ordinary thread. One the user gave a policy of its own, or a priority
    // above the ordinary, is let in sooner already, and the reset below would keep the
    // priority from the threads it starts.
    if read != 0 || attributes.sched_policy != libc::SCHED_OTHER as u32 || attributes.sched_nice < 0
    {
        return;
    }
    attributes.size = size;
    attributes.sched_runtime = SHORT_TURN_NS;
    // What this thread starts, thread or program, goes back to the usual turn.
    attributes.sched_flags |= libc::SCHED_FLAG_RESET_ON_FORK as u64;
    // SAFETY: as above, and the kernel only reads `attributes`.
    unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &attributes, 0) };
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn ask() {}
