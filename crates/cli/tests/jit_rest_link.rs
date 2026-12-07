//! **Native code links straight to a `&` rest callee's native code, and answers exactly what
//! the VM answers.** A call from native code to a function with a rest parameter used to take
//! the VM's full entry to reach the callee's own native code; the link now builds the frame
//! itself, folding the arguments past the fixed ones into the rest list as `push_frame` does.
//!
//! Each shape is one way that frame can be wrong: no extra arguments (an empty rest), many, an
//! `&optional` the call omits beside the rest, a closure's captures above the rest slot, an
//! error raised from the callee, and a deopt in the callee before any checkpoint, which re-runs
//! it on the VM from the arguments read back out of its frame — the rest list unfolded. That
//! last shape reaches the re-run only through the link, so it is also what shows the link is
//! taken: read the arguments as a fixed-arity frame's and its answer changes.
//!
//! Two runs of the same program, the VM (`BROOD_TIER=1`) and the default; the answers must match
//! line for line, and the native caller and every rest callee must settle `:native`.

use std::path::PathBuf;
use std::process::Command;

mod support;
use support::{TempDir, temp_dir};

fn fixture(source: &str) -> (TempDir, PathBuf) {
    let dir = temp_dir("jit-rest-link");
    let file = dir.path.join("probe.blsp");
    std::fs::write(&file, source).expect("write fixture");
    (dir, file)
}

fn run(file: &PathBuf, tier: Option<&str>) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brood"));
    cmd.arg(file).env("BROOD_NO_CHECK", "1");
    match tier {
        Some(tier) => cmd.env("BROOD_TIER", tier),
        None => cmd.env_remove("BROOD_TIER"),
    };
    support::dies_with_parent(&mut cmd);
    let out = cmd.output().expect("run brood");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const PROGRAM: &str = r#"
;; Callees with a rest parameter.
(defn tally (base & more) [base (count more) (first more) (last more)])
(defn opt-rest (a &optional b & more) [a b more])
(defn make-adder (step) (fn (x & more) (+ x step (count more))))
(def add3 (make-adder 3))
(defn fails (x & more) (if (= (math/rem x 4) 0) (error "four " x " " (count more)) x))
;; `(* a 2)` is an int multiply until `a` is a float: the callee deopts before it has made a
;; call, so there is no checkpoint and the VM re-runs it from its arguments.
(defn scale (a & more) [(* a 2) more])

;; Native callers.
(defn none (i) (tally i))
(defn many (i) (tally i 1 2 3 4 5 6 7 8 9 i))
(defn omitted (i) (opt-rest i))
(defn given (i) (opt-rest i 1 2 3))
(defn closed (i) (add3 i 1 2))
(defn caught (i) (try (fails i 1 2) (catch {:message m} m)))
(defn scaled (i) (scale (if (< i 2500) i 2.5) :a i))

(defn round (i)
  [(none i) (many i) (omitted i) (given i) (closed i) (caught i) (scaled i)])
(defn drive (i acc) (if (= i 0) acc (drive (- i 1) (conj acc (round i)))))
(def rounds (drive 3000 []))
(io/puts (str "answer last " (pr-str (last rounds))))
(io/puts (str "answer first " (pr-str (first rounds))))
(io/puts (str "answer some " (pr-str (map (range 0 3000 271) (fn (index) (nth rounds index))))))

;; The same calls from sixteen processes at once.
(def me (self))
(defn worker (parent seed) (send parent [seed (do (drive 500 []) (round (+ 2600 seed)))]))
(doseq (seed (range 16)) (spawn (worker me seed)))
(defn gather (got acc) (if (= got 16) acc (gather (+ got 1) (receive ([seed r] (assoc acc seed r))))))
(def gathered (gather 0 {}))
(io/puts (str "answer workers " (pr-str (map (range 16) (fn (seed) (get gathered seed))))))

(io/puts (str "native-tier " (%native-tier?)))
(defn settle (f argc tries)
  (if (and (= (get (dev/jit-state f argc) :state) :queued) (> tries 0))
    (do (receive (after 10 nil)) (settle f argc (- tries 1)))
    nil))
(defn state-of (f argc)
  (settle f argc 500)
  (get (dev/jit-state f argc) :state))
(io/puts (str "state round " (pr-str (state-of round 1))))
(io/puts (str "state tally " (pr-str (state-of tally 1))))
(io/puts (str "state tally-11 " (pr-str (state-of tally 11))))
(io/puts (str "state opt-rest " (pr-str (state-of opt-rest 1))))
(io/puts (str "state opt-rest-4 " (pr-str (state-of opt-rest 4))))
(io/puts (str "state fails " (pr-str (state-of fails 3))))
"#;

// The native caller and each rest callee, at the arity it is called with. Not the one-call
// wrappers (`none`, `many`, …): `round` tiers and splices them in, after which a wrapper never
// runs as itself, so whether its own arm reached the tier-up count is a matter of timing.
// Either way the call to the rest callee is made from native code, `round`'s or the wrapper's.
const ARMS: [&str; 6] = [
    "round",
    "tally",
    "tally-11",
    "opt-rest",
    "opt-rest-4",
    "fails",
];

fn lines_with<'a>(output: &'a str, prefix: &str) -> Vec<&'a str> {
    output.lines().filter(|l| l.starts_with(prefix)).collect()
}

#[test]
fn a_rest_callee_linked_from_native_code_answers_as_the_vm_does() {
    let (_dir, file) = fixture(PROGRAM);
    let vm = run(&file, Some("1"));
    let native = run(&file, None);

    // The summary lines are PRESENT (a dead runner prints none, and "none differ" would pass).
    let vm_answers = lines_with(&vm, "answer ");
    let native_answers = lines_with(&native, "answer ");
    assert_eq!(vm_answers.len(), 4, "VM run did not finish:\n{vm}");
    assert_eq!(
        native_answers.len(),
        4,
        "native run did not finish:\n{native}"
    );
    assert_eq!(
        vm_answers, native_answers,
        "a native link to a rest callee changed an ANSWER\n--- vm ---\n{vm}\n--- native ---\n{native}"
    );

    if !native.contains("native-tier true") {
        return; // no native tier in this binary: the answers are all there is to compare
    }
    for arm in ARMS {
        assert_eq!(
            lines_with(&native, &format!("state {arm} ")),
            [format!("state {arm} :native").as_str()],
            "`{arm}` did not settle native\n{native}"
        );
    }
}
