//! What is queued behind a `node/connect` runs while it dials (KI-449).
//!
//! A dial holds its worker until the handshake answers, 10 s for a listener that says
//! nothing. The dialler here first wakes a parked process, which queues it on the dialler's
//! own worker, and twice as many loops as workers keep every other worker from going idle and
//! stealing it. The listener is closed once the woken process has answered, or after 5 s, so
//! neither outcome waits for the handshake.
//!
//! A program of its own, not a suite test: a runtime becomes a node once and for good.
//!
//! Sabotage-verified: without the `dirty_block` in `dist::dialing::node_connect` it prints
//! `STUCK`.

use std::process::Command;

mod support;
use support::script;

const PROGRAM: &str = r#"
(defn spin (n) (spin (+ n 1)))
(def me (self))
(def silent (tcp/listen "127.0.0.1" 0))
(node/start :dialler "127.0.0.1:0" "a-cookie-for-this-test-only-0123456789")
(def peer (spawn (receive (:go (send me :ran)))))
(def loops (seq/mapv (range 6) (fn (_index) (spawn (spin 0)))))
(receive (:never nil) (after 200 nil))
(spawn (do (send peer :go)
           (try (node/connect (str "nobody@127.0.0.1:" (tcp/local-port silent))) (catch _ nil))))
(io/puts (receive (:ran "RAN") (after 5000 "STUCK")))
(tcp/close silent)
(each loops (fn (pid) (exit pid :kill)))
"#;

#[test]
fn a_process_queued_behind_a_dial_runs() {
    let path = script("dial-leaves-the-pool", PROGRAM);
    let output = Command::new(env!("CARGO_BIN_EXE_brood"))
        .env("BROOD_NO_CHECK", "1")
        .env("BROOD_J", "3")
        .arg(&path)
        .output()
        .expect("run brood");
    let stdout = String::from_utf8_lossy_owned(output.stdout);
    let stderr = String::from_utf8_lossy_owned(output.stderr);
    assert!(
        stdout.contains("RAN"),
        "the process woken before the dial waited for it.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}
