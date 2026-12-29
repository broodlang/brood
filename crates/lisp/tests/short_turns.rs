//! The threads something waits on ask the kernel for short turns, and what they start does
//! not inherit them (ADR-1032). Read from the kernel, per thread, by name.
#![cfg(target_os = "linux")]

use brood::Interp;

/// The turn the kernel gives thread `tid`, in nanoseconds; 0 where it does not say (before
/// Linux 6.12).
fn turn_of(tid: i32) -> u64 {
    // SAFETY: every field of `sched_attr` is an integer, for which zero is a value.
    let mut attributes: libc::sched_attr = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::sched_attr>() as u32;
    // SAFETY: `attributes` is writable for `size` bytes; an unknown thread is an error.
    unsafe { libc::syscall(libc::SYS_sched_getattr, tid, &mut attributes, size, 0) };
    attributes.sched_runtime
}

/// The name and turn of every thread of this process.
fn turns() -> Vec<(String, u64)> {
    std::fs::read_dir("/proc/self/task")
        .expect("the threads of this process")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = std::fs::read_to_string(entry.path().join("comm")).ok()?;
            let tid = entry.file_name().to_str()?.parse().ok()?;
            Some((name.trim().to_string(), turn_of(tid)))
        })
        .collect()
}

#[test]
fn workers_and_the_timer_have_short_turns_and_a_program_they_start_does_not() {
    let usual = turn_of(0);
    if usual == 0 {
        eprintln!("this kernel names no turn: nothing to check");
        return;
    }
    let mut interp = Interp::new();
    // A process that waits on a timer, and starts a program that says what turn it has.
    let started = interp
        .eval_str(
            "(do (def me (self))
                 (spawn (do (receive (after 5 nil))
                            (send me [:turn (:stdout (os/cmd \"chrt\" [\"--pid\" \"0\"]))])))
                 (receive ([:turn text] text) (after 20000 :none)))",
        )
        .map(|value| interp.print(value))
        .unwrap_or_else(|error| error.message().to_string());
    let turns = turns();
    let short = |prefix: &str| {
        let found: Vec<_> = turns
            .iter()
            .filter(|(name, _)| name.starts_with(prefix))
            .collect();
        assert!(!found.is_empty(), "no {prefix} thread: {turns:?}");
        assert!(
            found.iter().all(|(_, turn)| *turn < usual),
            "usual turn {usual}: {found:?}"
        );
    };
    short("brood-worker");
    short("brood-timer");
    // An older `chrt` does not print the turn of an ordinary thread.
    if started.contains("runtime parameter") {
        assert!(
            started.contains(&usual.to_string()),
            "a program a worker starts has the usual turn {usual}: {started}"
        );
    }
}
