//! A project image claims the files as its build READ them, not as they are when it is written.
//!
//! A file edited while a `nest` was loading the project used to be stamped into that run's image
//! with its NEW size and mtime beside bindings made from its OLD text: every later run found the
//! stamps equal, installed the image and ran the old forms, with no `Rebuilt` line, until the
//! file was touched again (womanblend, 2026-11-27, `docs/research/nest-stale-image.md` there).
//! And an older build finishing last wrote its stale image over a newer, fresh one.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

fn scratch(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("brood-image-stamped-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}

/// The module under test: `value` answers `answer`, and its load sleeps `load_ms` first.
fn write_answer(dir: &Path, answer: &str, load_ms: u32) {
    std::fs::write(
        dir.join("src/answer.blsp"),
        format!(
            "(defmodule answer \"The value under test.\")\n(defn value () \"{answer}\")\n(def waited (do (proc/sleep {load_ms}) 1))\n"
        ),
    )
    .unwrap();
}

fn eval(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nest"));
    command
        .args(["eval", "(answer/value)"])
        .current_dir(dir)
        .env("BROOD_NO_CRASH_REPORT", "1");
    command
}

fn spawn_eval(dir: &Path) -> Child {
    eval(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nest")
}

/// (stdout, stderr) of a finished run, which must have succeeded.
fn finished(output: Output) -> (String, String) {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "nest eval failed:\n{stdout}{stderr}"
    );
    (stdout, stderr)
}

fn answer_now(dir: &Path) -> (String, String) {
    finished(eval(dir).output().expect("run nest"))
}

#[test]
fn a_file_edited_while_the_project_loads_is_not_claimed_by_the_image() {
    let dir = scratch("edited");
    std::fs::write(dir.join("project.blsp"), "(project\n  :name stamped)\n").unwrap();
    write_answer(&dir, "one", 0);
    assert!(
        answer_now(&dir).0.contains("one"),
        "the first build answers the file"
    );

    // A load that takes two seconds, and the edit landing while it runs.
    std::thread::sleep(Duration::from_millis(20));
    write_answer(&dir, "old-slow", 2000);
    let slow = spawn_eval(&dir);
    std::thread::sleep(Duration::from_millis(700));
    write_answer(&dir, "NEW", 0);
    // A second run started after the edit: it reads the new file and writes a fresh image,
    // which the slow run, finishing later, must not write over.
    let (after_edit, _) = answer_now(&dir);
    assert!(
        after_edit.contains("NEW"),
        "a run started after the edit answers it:\n{after_edit}"
    );

    let (slow_out, slow_err) = finished(slow.wait_with_output().expect("wait for nest"));
    assert!(
        slow_out.contains("old-slow"),
        "the slow run answers the file it read:\n{slow_out}"
    );
    for run in 1..=2 {
        let (out, err) = answer_now(&dir);
        assert!(
            out.contains("NEW") && !out.contains("old-slow"),
            "run {run} after the edit answers the file on disk, not the slow run's image:\n{out}{err}\n(the slow run said: {slow_err})"
        );
    }
    assert!(
        slow_err.contains("changed while the project was loading"),
        "the slow run says it wrote no image:\n{slow_err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
