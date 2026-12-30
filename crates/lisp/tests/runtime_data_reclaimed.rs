//! Large data the shared region no longer needs is freed (KI-474, ADR-1030).
//!
//! A value a `spawn` captures and a value a global is rebound to are promoted into the shared
//! RUNTIME region. Before ADR-1030 the region's collector counted functions only, so a
//! program that discarded such data round after round never started a cycle, and a cycle
//! that did start never ended: 2 000 rounds with a 20 000-float vector kept 930 MB.
//!
//! Each program below is one way a caller reaches that, and fails on the memory the process
//! holds at the end (`dev/mem-bytes`, process-wide; nextest gives each test its own process).
//! The bound is half of what the leak held. The fix holds 130 to 210 MiB at the end and up to
//! 400 on the way (a floor of 128 MiB of data, and the generation before it until it drains).
//!
//! Since ADR-1031 that data lives in a space of its own, and each program also fails when
//! freeing it moved shared code or threw away a function's native code.
//!
//! What each one needs of the fix, found by taking the part out:
//!
//! - all three: data counted by the trigger (`CodeSlabs::size_units`), and each process
//!   letting go of a replaced generation (`Heap::release_replaced_gens`);
//! - a root context blocked in a `receive` while a child drives: the root answering a drain
//!   from there (`report_blocked_wait_liveness` in `scan_until_answered`);
//! - a top-level form that runs for the whole program and holds literals: those moved
//!   under the running code (`rewrite_live_arm_handles`).

use brood::Interp;

/// The rounds, and the bound on what the process may have grown by when they are done.
const PRELUDE: &str = r#"
(def started (dev/mem-bytes))
(def code-moved (get (dev/gc-stats) :runtime-relocations))
(defn fresh-state () (vec (map (range 20000) (fn (index) (* index 1.5)))))
(defn spin (left total) (if (> left 0) (spin (- left 1) (+ total left)) total))
(defn spin-native? () (= :native (get (dev/jit-state spin 2) :state)))
(defn warm (tries)
  (spin 20000 0)
  (when (and (> tries 0) (not (spin-native?))) (proc/sleep 2) (warm (- tries 1))))
(warm 200)
(def native-at-start (spin-native?))
(defn check-growth (what)
  (let (grown (math/quot (- (dev/mem-bytes) started) 1048576)
        cycles (get (dev/gc-stats) :runtime-aged))
    (when (> grown 450)
      (error what ": the process grew by " grown " MiB over 2000 rounds (" cycles " cycles)"))
    ;; The rounds discard plain data, so the cycles that free it are the data space's
    ;; (ADR-1031): shared code never moves, and a function compiled before them is still
    ;; native after them without having been called again.
    (when (< cycles 1) (error what ": no cycle ran"))
    (when (not= code-moved (get (dev/gc-stats) :runtime-relocations))
      (error what ": shared code moved "
        (- (get (dev/gc-stats) :runtime-relocations) code-moved) " times in " cycles " cycles"))
    (when (and native-at-start (not (spin-native?)))
      (error what ": a native function was thrown away by " cycles " cycles of plain data"))))
"#;

/// Each round a fresh vector is captured by a child, which reads it and exits.
const SPAWN_CAPTURES: &str = r#"
(defn fan-out ()
  (let (state (fresh-state) me (self))
    (spawn (send me [:counted (count state)]))
    (receive ([:counted n] n) (after 20000 :none))))
(defn rounds (left) (when (> left 0) (fan-out) (rounds (- left 1))))
(rounds 2000)
(check-growth "spawn captures")
"#;

/// The same rounds inside ONE top-level form that also holds literals it has yet to use: the
/// form's code runs for the whole program, so a cycle must move those literals under it.
const ONE_FORM: &str = r#"
(defn fan-out ()
  (let (state (fresh-state) me (self))
    (spawn (send me [:counted (count state)]))
    (receive ([:counted n] n) (after 20000 :none))))
(defn rounds (left) (when (> left 0) (fan-out) (rounds (- left 1))))
(do
  (rounds 2000)
  (check-growth (str "spawn captures" " in one form" (count [1.5 "a vector literal" {:of "data"}]))))
"#;

/// The same rounds, driven by a child while the root context is blocked in a `receive` for
/// the whole run, as it is under `nest run` and `nest test`.
const ROOT_BLOCKED: &str = r#"
(defn fan-out ()
  (let (state (fresh-state) me (self))
    (spawn (send me [:counted (count state)]))
    (receive ([:counted n] n) (after 20000 :none))))
(defn rounds (left) (when (> left 0) (fan-out) (rounds (- left 1))))
(let (root (self))
  (spawn (do (rounds 2000) (send root :driven)))
  (receive (:driven :ok) (after 120000 (error "the driver did not finish"))))
(check-growth "spawn captures under a blocked root")
"#;

/// The same rounds beside a process that read the shared region once and then parked for
/// good: it allocates nothing, so it runs no collection of its own to let a replaced
/// generation go.
const PARKED_PEER: &str = r#"
(def shared-note (fresh-state))
(def parked (let (me (self))
              (let (peer (spawn (do (send me [:read (count shared-note)]) (receive (:stop :ok)))))
                (receive ([:read n] n) (after 20000 :none))
                peer)))
(defn fan-out ()
  (let (state (fresh-state) me (self))
    (spawn (send me [:counted (count state)]))
    (receive ([:counted n] n) (after 20000 :none))))
(defn rounds (left) (when (> left 0) (fan-out) (rounds (- left 1))))
(rounds 2000)
(check-growth "spawn captures beside a parked process")
(send parked :stop)
"#;

/// Each round one global is rebound to a fresh vector.
const REBOUND_GLOBAL: &str = r#"
(def state nil)
(defn rounds (left) (when (> left 0) (def state (fresh-state)) (rounds (- left 1))))
(rounds 2000)
(check-growth "a rebound global")
"#;

/// After rounds that leave the spawner's threshold above the floor, a child reports its own.
/// One that starts at the floor finds the region past it at its first promotion and takes the
/// collector's slow path there, in every process a server spawns (ADR-1031).
const CHILD_THRESHOLD: &str = r#"
(def state nil)
(defn rounds (left) (when (> left 0) (def state (fresh-state)) (rounds (- left 1))))
(rounds 2000)
(let (spawner-units (get (dev/gc-stats) :runtime-threshold) me (self))
  (spawn (send me [:threshold (get (dev/gc-stats) :runtime-threshold)]))
  (let (child-units (receive ([:threshold units] units) (after 20000 0)))
    (when (< child-units spawner-units)
      (error "a child checks the shared region at " child-units
        " units where its spawner checks at " spawner-units))))
"#;

fn run(program: &'static str, as_root: bool) -> Result<(), String> {
    std::thread::Builder::new()
        .stack_size(brood::process::WORKER_STACK_BYTES)
        .spawn(move || {
            let mut interp = Interp::new();
            let source = format!("{PRELUDE}\n{program}");
            if as_root {
                // The root context itself drives, as `nest`'s dispatcher does.
                interp
                    .eval_str(&format!("(do {source})"))
                    .map(|_| ())
                    .map_err(|e| e.message().to_string())
            } else {
                interp.eval_str("(self)").expect("mint the root context");
                interp
                    .run_program(&source, None)
                    .map_err(|e| e.message().to_string())
            }
        })
        .expect("spawn test thread")
        .join()
        .expect("test thread panicked")
}

#[test]
fn data_a_spawn_captured_is_freed() {
    assert_eq!(run(SPAWN_CAPTURES, false), Ok(()));
}

#[test]
fn data_a_global_was_rebound_from_is_freed() {
    assert_eq!(run(REBOUND_GLOBAL, false), Ok(()));
}

#[test]
fn data_is_freed_while_the_root_context_is_blocked_in_a_receive() {
    assert_eq!(run(ROOT_BLOCKED, true), Ok(()));
}

#[test]
fn data_is_freed_under_a_form_that_runs_for_the_whole_program() {
    assert_eq!(run(ONE_FORM, false), Ok(()));
}

#[test]
fn data_is_freed_beside_a_process_parked_for_good() {
    assert_eq!(run(PARKED_PEER, false), Ok(()));
}

#[test]
fn a_spawned_process_checks_the_shared_region_where_its_spawner_does() {
    assert_eq!(run(CHILD_THRESHOLD, false), Ok(()));
}

#[test]
fn data_a_spawn_captured_is_freed_when_the_root_context_drives() {
    assert_eq!(run(SPAWN_CAPTURES, true), Ok(()));
}
