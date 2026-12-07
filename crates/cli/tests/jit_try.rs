//! **A function holding a `try` lowers natively, and answers exactly what it answers on the
//! VM** (ADR-891).
//!
//! Native code catches with a block of its own per region and makes no handler record; the
//! VM gets the records when a frame of it continues there mid-region. Each shape below is one
//! way that can go wrong: an error from a native callee and from a VM-only (variadic) callee,
//! a type error raised by the arm itself, a handler that raises to a `try` in its caller,
//! nested regions in one arm, a slot the body rebinds while the stack beneath the `try` reads
//! it, `finally`, a deopt inside a body that the VM then finishes and catches in (the records
//! made when the frame was handed over), what a caught built-in error carries (`:line`,
//! `:kind`, the names on its `:trace`), and the same functions run from many processes at once.
//!
//! Two runs of the same program: `BROOD_NO_JIT_TRY=1` (the baseline — every one of these arms
//! is refused by the subset, which the test asserts, so the lever is what changes the tier)
//! and the default (every arm must settle `:native`). The answers must match line for line.

use std::path::PathBuf;
use std::process::Command;

mod support;
use support::{TempDir, temp_dir};

fn fixture(source: &str) -> (TempDir, PathBuf) {
    let dir = temp_dir("jit-try");
    let file = dir.path.join("probe.blsp");
    std::fs::write(&file, source).expect("write fixture");
    (dir, file)
}

fn run(file: &PathBuf, native_try: bool) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brood"));
    cmd.arg(file)
        .env("BROOD_NO_CHECK", "1")
        // The tier this test is about; the differential job's `BROOD_TIER=0` would leave
        // nothing to compare.
        .env_remove("BROOD_TIER");
    if native_try {
        cmd.env_remove("BROOD_NO_JIT_TRY");
    } else {
        cmd.env("BROOD_NO_JIT_TRY", "1");
    }
    support::dies_with_parent(&mut cmd);
    let out = cmd.output().expect("run brood");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const PROGRAM: &str = r#"
;; Callees: a native recursion that throws at its bottom, and the variadic `error`, which
;; native code reaches through the slow call path into a nested VM run.
(defn descend (d i) (if (= d 0) (throw (math/rem i 100)) (+ 1 (descend (- d 1) i))))
(defn boom (x) (if (= (math/rem x 3) 0) (error "bad " x) x))

;; An error from a native callee, caught as the value it threw.
(defn deep (i) (+ 1 (try (descend 6 i) (catch e e))))
;; An error from a VM-only callee, caught by a pattern on the raised map.
(defn caught (i) (try (boom i) (catch {:message m} (count m))))
;; A type error raised by the arm's own arithmetic.
(defn own (i) (try (+ i (if (= (math/rem i 5) 0) "s" 1)) (catch {:kind k} [:own k])))
;; A handler that raises, caught by the `try` in its caller.
(defn rethrows (i) (try (boom i) (catch e (throw [:wrapped i]))))
(defn outer (i) (try (rethrows i) (catch [:wrapped v] (- v))))
;; Nested regions in one arm: the inner handler's raise is the outer region's to catch.
(defn nested (i) (try (+ 1 (try (boom i) (catch e (throw :inner)))) (catch :inner 1000)))
;; The body rebinds a slot (`z`) while `y`, bound before the `try`, waits beneath it.
(defn rebind (i)
  (let (y (* i 2))
    (+ y (try (let (z (boom i)) (* z 3)) (catch e y)))))
;; The value beneath the `try` reads a slot (`a`, out of scope once its `let` returns) that the
;; body reuses for `b` and writes before it raises: the handler's stack must keep `a`'s value.
(defn reuse (i) (+ (let (a (+ i 1)) a) (try (let (b (* i 10)) (+ b (boom b))) (catch e 0))))
;; `finally` is a `try` around a `try`.
(defn fin (i) (try (boom i) (catch e 0) (finally nil)))
;; A deopt inside the body: `(* a scale)` is an int multiply until `scale` is a float, and it
;; deopts to the checkpoint after `(ident i)`, inside the region. The VM finishes the body
;; there, and `boom` raises into the handler record the frame was handed with.
(defn ident (x) x)
(defn mid (i scale)
  (try (let (a (ident i) b (* a scale)) (+ b (boom i))) (catch e [:mid (math/rem i 7)])))
;; What a caught built-in error carries.
(defn where (i) (try (boom i) (catch e [(get e :line) (get e :kind) (map (get e :trace) (fn (frame) (get frame :fn)))])))

(defn round (i)
  [(deep i) (caught i) (own i) (outer i) (nested i) (rebind i) (reuse i) (fin i) (where i)
   (mid i (if (< i 2500) 2 2.5))])

(defn drive (i acc) (if (= i 0) acc (drive (- i 1) (round i))))
(def last-round (drive 3000 nil))
(io/puts (str "answer " (pr-str last-round)))
(io/puts (str "answer " (pr-str (round 9))))
(io/puts (str "answer sums " (pr-str (fold (range 1 3001) 0 (fn (acc i) (+ acc (deep i) (caught i)))))))

;; The same functions from sixteen processes at once, each hot in its own right.
(def me (self))
(defn worker (parent seed) (send parent [seed (do (drive 500 nil) (round (+ 9 seed)))]))
(doseq (seed (range 16)) (spawn (worker me seed)))
(defn gather (got acc) (if (= got 16) acc (gather (+ got 1) (receive ([seed r] (assoc acc seed r))))))
(def gathered (gather 0 {}))
(io/puts (str "answer workers " (pr-str (map (range 16) (fn (seed) (get gathered seed))))))

(io/puts (str "native-tier " (%native-tier?)))
;; A hot arm may still be in its re-lowering (`:queued`): wait for the compile to land.
(defn settle (f argc tries)
  (if (and (= (get (dev/jit-state f argc) :state) :queued) (> tries 0))
    (do (receive (after 10 nil)) (settle f argc (- tries 1)))
    nil))
(defn state-of (f argc)
  (settle f argc 500)
  (let (s (dev/jit-state f argc)) [(get s :state) (get s :reason)]))
(io/puts (str "state deep " (pr-str (state-of deep 1))))
(io/puts (str "state caught " (pr-str (state-of caught 1))))
(io/puts (str "state outer " (pr-str (state-of outer 1))))
(io/puts (str "state rethrows " (pr-str (state-of rethrows 1))))
(io/puts (str "state nested " (pr-str (state-of nested 1))))
(io/puts (str "state rebind " (pr-str (state-of rebind 1))))
(io/puts (str "state reuse " (pr-str (state-of reuse 1))))
(io/puts (str "state fin " (pr-str (state-of fin 1))))
(io/puts (str "state where " (pr-str (state-of where 1))))
"#;

const ARMS: [&str; 9] = [
    "deep", "caught", "outer", "rethrows", "nested", "rebind", "reuse", "fin", "where",
];

fn lines_with<'a>(output: &'a str, prefix: &str) -> Vec<&'a str> {
    output.lines().filter(|l| l.starts_with(prefix)).collect()
}

#[test]
fn try_lowers_natively_and_answers_as_the_vm_does() {
    let (_dir, file) = fixture(PROGRAM);
    let off = run(&file, false);
    let on = run(&file, true);

    // The summary lines are PRESENT (a dead runner prints none, and "none differ" would pass).
    let off_answers = lines_with(&off, "answer ");
    let on_answers = lines_with(&on, "answer ");
    assert_eq!(off_answers.len(), 4, "baseline run did not finish:\n{off}");
    assert_eq!(
        on_answers.len(),
        4,
        "default (native try) run did not finish:\n{on}"
    );
    assert_eq!(
        off_answers, on_answers,
        "a native `try` changed an ANSWER\n--- off ---\n{off}\n--- on ---\n{on}"
    );

    if !on.contains("native-tier true") {
        return; // no native tier in this binary: the answers are all there is to compare
    }
    for arm in ARMS {
        let off_state = lines_with(&off, &format!("state {arm} "));
        let on_state = lines_with(&on, &format!("state {arm} "));
        assert_eq!(
            off_state,
            [format!("state {arm} [:bailed \"chunk-outside-jit-subset\"]").as_str()],
            "BROOD_NO_JIT_TRY=1: `{arm}` should be refused by the subset — if it lowers \
             anyway, this test no longer shows the `try` is what kept it out\n{off}"
        );
        assert_eq!(
            on_state,
            [format!("state {arm} [:native nil]").as_str()],
            "default: `{arm}` did not settle native\n{on}"
        );
    }
}
