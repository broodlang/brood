//! A call to a function with a checked result, made from native code, keeps the contract
//! shim for the length of the call to check the value it returns. The shared region's
//! collector may complete a cycle meanwhile, so the shim has to be where that finds it (KI-476).

use brood::Interp;

const PROGRAM: &str = r#"
(def parked (spawn (receive (:stop :ok))))
(defn redefined (n last)
  (when (< n last)
    (reflect/eval-string (str "(defn churned (x) (+ x " n "))"))
    (redefined (+ n 1) last)))
(sig checked (int int -> int) CONTRACT)
(defn checked (x churn)
  (do
    (when (> churn 0)
      (redefined 0 churn)
      (let (closures (get (dev/gc-stats) :runtime-closures))
        (when (> closures 20000) (error "no cycle completed: " closures " closures"))))
    (+ x 1)))
(defn hot (i n total churn)
  (if (= i n)
    total
    (hot (+ i 1) n (+ total (checked i (if (= i (- n 1)) churn 0))) churn)))
(hot 0 20000 0 0)
(def answer (hot 0 20000 0 36000))
(send parked :stop)
(when (not= answer 200010000) (error "wrong answer: " answer))
"#;

fn run(contract: &str) -> Result<(), String> {
    let program = PROGRAM.replace("CONTRACT", contract);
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

/// One test, not two: each program needs the live processes of the runtime to itself, or a
/// cycle does not complete. The unchecked run shows the program is sound without a shim.
#[test]
fn a_checked_result_survives_a_cycle_during_the_call() {
    assert_eq!(run(""), Ok(()));
    assert_eq!(run(":enforced"), Ok(()));
}
