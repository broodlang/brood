//! An uncaught `throw` of a value that needs no heap to print — an int, a keyword, a float
//! — renders that value. Its error's message is not printed when it is thrown
//! (`LispError::thrown` defers it), and an uncaught error is reported after the program
//! process, and the heap the value lived in, have gone; the message must read the same
//! there as it did when it was printed eagerly.

use std::process::Command;

mod support;
use support::script;

fn stderr_of(tag: &str, source: &str) -> String {
    let path = script(tag, source);
    let output = Command::new(env!("CARGO_BIN_EXE_brood"))
        .env("BROOD_NO_CHECK", "1")
        .env("BROOD_NO_CRASH_REPORT", "1")
        .arg(&path)
        .output()
        .expect("run brood");
    assert!(!output.status.success(), "{source} exited 0");
    String::from_utf8_lossy_owned(output.stderr)
}

#[test]
fn an_uncaught_thrown_immediate_renders_its_value() {
    for (tag, source, headline) in [
        (
            "throw-int",
            "(defn f (n) (throw (+ n 1)))\n(f 41)\n",
            "error: 42",
        ),
        (
            "throw-keyword",
            "(defn f () (throw :not-found))\n(f)\n",
            "error: :not-found",
        ),
        ("throw-float", "(throw (* 1.5 1.0))\n", "error: 1.5"),
    ] {
        let stderr = stderr_of(tag, source);
        assert!(
            stderr.lines().any(|line| line.ends_with(headline)),
            "{tag}: no `{headline}` line in: {stderr}"
        );
    }
}

/// A process that dies of a thrown keyword: the reason its monitor receives carries the
/// message, read in the dying process while its heap still lives.
#[test]
fn a_process_killed_by_a_thrown_keyword_names_it_in_its_reason() {
    // (spawned and monitored in one step: a `spawn` then a `monitor` let a worker that threw
    // first be watched only as already gone, a `:noproc` down with no message, in CI 2026-12-13)
    let path = script(
        "throw-reason",
        "(let ([_worker _ref] (spawn-monitor (throw :worker-gave-up)))
  (receive
    ([:down _ _ reason] (io/puts (str \"reason: \" (get (second reason) :message))))))\n",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_brood"))
        .env("BROOD_NO_CHECK", "1")
        .env("BROOD_NO_CRASH_REPORT", "1")
        .arg(&path)
        .output()
        .expect("run brood");
    let stdout = String::from_utf8_lossy_owned(output.stdout);
    assert!(
        stdout.lines().any(|line| line == "reason: :worker-gave-up"),
        "no reason message in: {stdout}"
    );
}
