//! What is queued behind a call that waits for another program runs meanwhile (KI-450).
//!
//! `os/run-process`, the package manager's `git` and `tar`, and `%run-program-file` hold their
//! worker until the program ends. The caller here first wakes a parked process, which queues
//! it on the caller's own worker, and twice as many loops as workers keep every other worker
//! from going idle and stealing it. The program waited for outlives the 5 s the woken process
//! is given.
//!
//! Sabotage-verified: without the `dirty_block` in each of the four, its case prints `STUCK`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

mod support;
use support::script;

/// Run a program whose caller makes `call` with a process queued behind it.
fn assert_what_is_queued_behind_runs(name: &str, call: &str) {
    let program = format!(
        r#"
(defn spin (n) (spin (+ n 1)))
(def me (self))
(def peer (spawn (receive (:go (send me :ran)))))
(def loops (seq/mapv (range 6) (fn (_index) (spawn (spin 0)))))
(receive (:never nil) (after 200 nil))
(spawn (do (send peer :go) (try {call} (catch error (io/puts (str "CALL FAILED " error))))))
(io/puts (receive (:ran "RAN") (after 5000 "STUCK")))
(each loops (fn (pid) (exit pid :kill)))
"#
    );
    let path = script(name, &program);
    // `git` and `tar` that do nothing but take their time, with this test's streams let go so
    // that reading the output does not wait for them.
    let programs = path.with_extension("bin");
    std::fs::create_dir_all(&programs).expect("a directory for the slow programs");
    for slow in ["git", "tar", "slow-program"] {
        let file = programs.join(slow);
        std::fs::write(&file, "#!/bin/sh\nexec >/dev/null 2>&1\nexec sleep 8\n").expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let search = format!(
        "{}:{}",
        programs.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_brood"))
        .env("BROOD_NO_CHECK", "1")
        .env("BROOD_J", "3")
        .env("PATH", search)
        .arg(&path)
        .output()
        .expect("run brood");
    let _ = std::fs::remove_dir_all(&programs);
    let stdout = String::from_utf8_lossy_owned(output.stdout);
    let stderr = String::from_utf8_lossy_owned(output.stderr);
    assert!(
        stdout.contains("RAN") && !stdout.contains("CALL FAILED"),
        "the process woken before `{call}` waited for it.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn a_process_queued_behind_a_run_process_runs() {
    assert_what_is_queued_behind_runs(
        "run-process-leaves",
        r#"(os/run-process "slow-program" [])"#,
    );
}

#[test]
fn a_process_queued_behind_a_git_call_runs() {
    assert_what_is_queued_behind_runs(
        "git-leaves",
        r#"(%git-resolve-ref "https://example.invalid/none" "main")"#,
    );
}

#[test]
fn a_process_queued_behind_an_archive_being_unpacked_runs() {
    assert_what_is_queued_behind_runs(
        "tar-leaves",
        r#"(%untar-gz "none.tar.gz" "/tmp/brood-untar-leaves-none" 0)"#,
    );
}

#[test]
fn a_process_queued_behind_a_program_file_runs() {
    let waited = script(
        "program-file-waited",
        "(receive (:never nil) (after 8000 nil))\n",
    );
    assert_what_is_queued_behind_runs(
        "program-file-leaves",
        &format!("(%run-program-file {:?})", waited.display().to_string()),
    );
}
