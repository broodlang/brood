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
