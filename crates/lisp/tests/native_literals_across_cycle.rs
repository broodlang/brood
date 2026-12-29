//! A function that native code calls directly keeps the literals of its body in the shared
//! region: the text of a `(fn …)` it builds, a quoted list. The region's collector may
//! complete a cycle while the function runs, so it has to know that the function is running
//! (KI-477).

use brood::Interp;

const PROGRAM: &str = r#"
(def parked (spawn (receive (:stop :ok))))
(defn redefined (n last)
  (when (< n last)
    (reflect/eval-string (str "(defn churned (x) (+ x " n "))"))
    (redefined (+ n 1) last)))
(defn churn-through (churn)
  (redefined 0 churn)
  (let (closures (get (dev/gc-stats) :runtime-closures))
    (when (> closures 20000) (error "no cycle completed: " closures " closures"))))
(defn called (function value) (function value))
(defn literal-user (x churn)
  (do
    (when (> churn 0) (churn-through churn))
    LITERAL))
(defn hot (i n total churn)
  (if (= i n)
    total
    (hot (+ i 1) n (+ total (literal-user i (if (= i (- n 1)) churn 0))) churn)))
(hot 0 20000 0 0)
(def answer (hot 0 20000 0 36000))
(send parked :stop)
(when (not= answer 200010000) (error "wrong answer: " answer))
"#;

/// A function that calls itself is spliced into itself once it is hot, literals and all.
const RECURSIVE: &str = r#"
(def parked (spawn (receive (:stop :ok))))
(defn redefined (n last)
  (when (< n last)
    (reflect/eval-string (str "(defn churned (x) (+ x " n "))"))
    (redefined (+ n 1) last)))
(defn bottom (churn)
  (do
    (when (> churn 0)
      (redefined 0 churn)
      (let (closures (get (dev/gc-stats) :runtime-closures))
        (when (> closures 20000) (error "no cycle completed: " closures " closures"))))
    1))
(defn weight (items) (- (count items) 3))
(defn branching (n churn)
  (if (< n 2)
    (bottom churn)
    (+ (+ (branching (- n 1) churn) (branching (- n 2) 0)) (weight (quote (7 8 9))))))
(branching 24 0)
(branching 24 0)
(def answer (branching 24 36000))
(send parked :stop)
(when (not= answer 75025) (error "wrong answer: " answer))
"#;

/// One program at a time: tests that share a process run side by side, and each one's parked
/// process and running code keep the others' cycles from completing.
static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn run(program: String) -> Result<(), String> {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    std::thread::Builder::new()
        .stack_size(brood::process::WORKER_STACK_BYTES)
        .spawn(move || {
            let mut interp = Interp::new();
            interp.eval_str("(self)").expect("mint the root context");
            interp
                .run_program(&program, None)
                .map_err(|error| error.message().to_string())
        })
        .expect("spawn test thread")
        .join()
        .expect("test thread panicked")
}

#[test]
fn a_function_built_after_a_cycle_has_its_own_text() {
    assert_eq!(
        run(PROGRAM.replace("LITERAL", "(called (fn (y) (+ x y)) 1)")),
        Ok(())
    );
}

#[test]
fn a_quoted_list_read_after_a_cycle_is_itself() {
    assert_eq!(
        run(PROGRAM.replace("LITERAL", "(+ x (first (quote (1 2 3))))")),
        Ok(())
    );
}

#[test]
fn a_function_spliced_into_itself_keeps_its_literals() {
    assert_eq!(run(RECURSIVE.to_string()), Ok(()));
}

/// Every kind of literal lives in the shared region, not only the nine a literal's cell once
/// knew: the rest read as atoms, so no collector moved them or saw that running code held
/// them, and after a cycle the function read a freed cell (KI-480).
#[test]
fn a_literal_of_any_kind_read_after_a_cycle_is_itself() {
    for (literal, text) in [
        ("1.5M", "1.5M"),
        ("3/4", "3/4"),
        (
            "123456789012345678901234567890",
            "123456789012345678901234567890",
        ),
    ] {
        let read = format!("(if (= (str {literal}) \"{text}\") (+ x 1) -1)");
        assert_eq!(run(PROGRAM.replace("LITERAL", &read)), Ok(()), "{literal}");
    }
    let read = "(+ x (- (count #b\"Hi\") 1))";
    assert_eq!(run(PROGRAM.replace("LITERAL", read)), Ok(()), "bytes");
}

/// What is hot stays native through a cycle that moves its code: the collector carries the
/// runtime's compiled functions along (ADR-1031). One function for each place an arm holds a
/// moved handle or is asked for by one: a literal, a `(fn …)` it builds, a call to itself (is
/// the name still this arm?), and a leaf spliced into its caller. Each is called ONCE after
/// the cycle: an arm that was reset would need its 128 calls again and reads as untried.
#[test]
fn a_hot_function_stays_native_through_a_cycle() {
    let program = r#"
(def parked (spawn (receive (:stop :ok))))
(defn redefined (n last)
  (when (< n last)
    (reflect/eval-string (str "(defn churned (x) (+ x " n "))"))
    (redefined (+ n 1) last)))
(defn quoting (x) (+ x (first (quote (1 2 3)))))
(defn building (x) (let (add (fn (y) (+ x y))) (+ (add 1) (* x 2))))
(defn itself (n) (if (< n 2) n (+ (itself (- n 1)) (itself (- n 2)))))
(defn leaf (x) (* x 3))
(defn calling (x) (+ (leaf x) (leaf (+ x 1))))
(defn state (function argc) (get (%jit-arm-state function argc) :state))
(defn warm (function left)
  (if (= left 0) nil (do (function 5) (warm function (- left 1)))))
(defn native-by (function deadline)
  (do
    (warm function 400)
    (cond
      (= (state function 1) :native) true
      (> (%now) deadline) false
      else (do (proc/sleep 5) (native-by function deadline)))))
(def hot [quoting building itself calling])
(def ready (seq/mapv hot (fn (function) (native-by function (+ (%now) 20000)))))
(when (not= ready [true true true true]) (error "never native: " ready))
(def answers (seq/mapv hot (fn (function) (function 5))))
(def moved (get (dev/gc-stats) :runtime-relocations))
(redefined 0 36000)
(when (< (get (dev/gc-stats) :runtime-relocations) (+ moved 2)) (error "no cycle completed"))
(def after (seq/mapv hot (fn (function) (function 5))))
(when (not= after answers) (error "wrong answers: " after " for " answers))
(def states (seq/mapv hot (fn (function) (state function 1))))
(send parked :stop)
(when (not= states [:native :native :native :native]) (error "reset: " states))
"#;
    assert_eq!(run(program.to_string()), Ok(()));
}

/// A redefinition still takes hold of a function carried through a cycle: the arm that
/// spliced the old leaf, or calls it, answers with the new one.
#[test]
fn a_function_carried_through_a_cycle_sees_a_redefinition() {
    let program = r#"
(def parked (spawn (receive (:stop :ok))))
(defn redefined (n last)
  (when (< n last)
    (reflect/eval-string (str "(defn churned (x) (+ x " n "))"))
    (redefined (+ n 1) last)))
(defn leaf (x) (* x 3))
(defn calling (x) (+ (leaf x) (leaf (+ x 1))))
(defn warm (left total) (if (= left 0) total (warm (- left 1) (+ total (calling 5)))))
(warm 20000 0)
(redefined 0 36000)
(when (not= (warm 200 0) 6600) (error "wrong before"))
(defn leaf (x) (* x 100))
(when (not= (warm 200 0) 220000) (error "the old leaf still answers"))
(redefined 0 36000)
(def answer (warm 20000 0))
(send parked :stop)
(when (not= answer 22000000) (error "wrong after: " answer))
"#;
    assert_eq!(run(program.to_string()), Ok(()));
}

/// Processes that call a new function at once each compile a copy of it, and one copy could
/// adopt the native code lowered from another. That code reads its literals from the copy it
/// came from, which no collector moved: after a cycle it read whatever had taken their place
/// (KI-481). Sixty functions, each raced by twelve processes; without the fix two to twelve of
/// them answered wrong, every run.
#[test]
fn a_function_raced_by_many_processes_keeps_its_literals() {
    let program = r##"
(def parked (spawn (receive (:stop :ok))))
(defn each-of (items action) (fold items nil (fn (_ item) (do (action item) nil))))
(defn redefined (n last)
  (when (< n last)
    (reflect/eval-string (str "(defn churned (x) (+ x " n "))"))
    (redefined (+ n 1) last)))
(def names (vec (map (range 60) (fn (index) (symbol (str "racer-" index))))))
(each-of names
  (fn (name)
    (reflect/eval-string
      (str "(defn " name " (x) (if (= (first (quote (\"" name "\" 2))) \"" name "\") (+ x 1) -1))"))))
(defn warm (function left)
  (if (= left 0) nil (do (function 5) (warm function (- left 1)))))
(defn race (name)
  (let (function (reflect/eval name)
        me (self)
        workers (vec (map (range 12)
                       (fn (_) (spawn (receive (:go (do (warm function 3000) (send me :done)))))))))
    (each-of workers (fn (worker) (send worker :go)))
    (each-of workers (fn (_) (receive (:done nil))))))
(each-of names race)
(redefined 0 36000)
(redefined 0 36000)
(def wrong (seq/filter names (fn (name) (not= 6 ((reflect/eval name) 5)))))
(send parked :stop)
(when (> (count wrong) 0) (error "read another's literal: " wrong))
"##;
    assert_eq!(run(program.to_string()), Ok(()));
}
