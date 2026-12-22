//! Embedded-host teardown (the mailbox waiter-slot leak, fixed 2026-07-23):
//! dropping an `Interp` reaps its permanently-parked green processes — a
//! `(receive)` nothing will ever send to no longer pins its process + heap
//! for the life of the host.

use brood::Interp;

/// Poll until `cond` or ~30 s. The scheduler parks and reaps asynchronously, so tests
/// wait for the state rather than assuming it. The deadline is generous on purpose: a pass
/// returns as soon as the state holds, and ~2 s (the old figure) was overrun once by a
/// loaded debug-build tree-walker run of `make test-both` — the reap was still in progress
/// when the test gave up (failed at 2.655 s; 50/50 green on demand, 20 of them under load).
fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..6000 {
        if cond() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    cond()
}

#[test]
fn dropping_an_interp_reaps_permanently_parked_waiters() {
    let parked_before = brood::process::parked_process_count();
    let exited_before = brood::process::exit_count();
    {
        let mut interp = Interp::new();
        // Three processes parked forever: nothing will ever send to them.
        interp
            .eval_str("(do (spawn (receive)) (spawn (receive)) (spawn (receive)) :ok)")
            .unwrap();
        assert!(
            wait_until(|| brood::process::parked_process_count() >= parked_before + 3),
            "the spawned processes never parked"
        );
    } // Interp drops here — the teardown must reap all three.
    // KI-397: overran the 30 s once under a full `make test`; the counts say how far the reap got.
    assert!(
        wait_until(|| brood::process::parked_process_count() <= parked_before),
        "parked waiters survived the Interp drop (the embedded-host leak): parked {} (was {} \
         before the Interp), exits {} (was {})",
        brood::process::parked_process_count(),
        parked_before,
        brood::process::exit_count(),
        exited_before
    );
    assert!(
        brood::process::exit_count() >= exited_before + 3,
        "reaped processes must go through the normal death path (deregister)"
    );
}

/// KI-397: `receive` marks a process waiting before it takes its waiter slot, and on the way
/// a process that grew its heap collects with the mailbox's lock released. A drop whose one
/// sweep of the slots fell in that window missed the process, which then parked for good (one
/// run in ~160 under load, `parked 1 (was 0) … exits 2`). Here every process allocates before
/// its `receive`, so each has a collection to run as it parks, and the drop comes as soon as
/// the first of them reads as waiting, with the rest still running or in that window: a
/// process of a dropped runtime that comes to park later is retired instead
/// (`RuntimeCode::close_parking`). Red 48 of 48 with that check removed.
#[test]
fn a_process_still_parking_when_the_interp_drops_is_reaped_too() {
    const FLEET: usize = 64;
    let parked_before = brood::process::parked_process_count();
    let exited_before = brood::process::exit_count();
    let fleet = {
        let mut interp = Interp::new();
        interp
            .eval_str(
                "(defn grow-then-park () (count (seq/mapv (range 20000) (fn (index) [index]))) (receive))
                 (seq/mapv (range 64) (fn (_) (spawn (grow-then-park))))
                 :ok",
            )
            .unwrap();
        assert!(
            wait_until(|| brood::process::parked_process_count() > parked_before),
            "none of the spawned processes parked"
        );
        FLEET
    };
    assert!(
        wait_until(|| brood::process::parked_process_count() <= parked_before),
        "a process parking as the Interp dropped outlived it: parked {} (was {} before the \
         Interp), exits {} (was {})",
        brood::process::parked_process_count(),
        parked_before,
        brood::process::exit_count(),
        exited_before
    );
    assert!(
        wait_until(|| brood::process::exit_count() >= exited_before + fleet as u64),
        "every process of the dropped Interp dies through the normal death path: exits {} (was {})",
        brood::process::exit_count(),
        exited_before
    );
}

#[test]
fn a_woken_process_is_not_reaped_by_another_interps_drop() {
    // Interp A parks a process; Interp B (a different runtime) drops. A's
    // parked process must survive — the drain is runtime-scoped.
    let mut a = Interp::new();
    let parked_before = brood::process::parked_process_count();
    a.eval_str("(def p (spawn (receive)))").unwrap();
    assert!(wait_until(|| {
        brood::process::parked_process_count() > parked_before
    }));
    {
        let _b = Interp::new();
    } // B drops — must not touch A's waiter.
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(
        brood::process::parked_process_count() > parked_before,
        "another runtime's drop reaped our parked process"
    );
    // A's process is still alive and wakeable: send to it and let it finish.
    a.eval_str("(send p :wake)").unwrap();
    assert!(
        wait_until(|| brood::process::parked_process_count() <= parked_before),
        "the parked process did not wake on send"
    );
}
