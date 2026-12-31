//! `nest new` where files already are: each that differs is asked about, and nothing is
//! overwritten without a yes. `scaffold_quality.rs` has the projects it makes from nothing.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

mod support;
use support::temp_dir;

/// `nest new ARGS…` in `dir`, given `answers` on stdin: stdout, stderr, and whether it succeeded.
fn new(dir: &Path, args: &[&str], answers: &str) -> (String, bool) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nest"))
        .current_dir(dir)
        .arg("new")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run nest new");
    // It may well end without reading them all.
    let _ = child
        .stdin
        .take()
        .expect("its stdin")
        .write_all(answers.as_bytes());
    let out = child.wait_with_output().expect("wait for nest new");
    let text = [out.stdout, out.stderr].map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    (text.concat(), out.status.success())
}

const QUESTION: &str = "already exists, overwrite? [y/N]";
const MINE: &str = "mine, and not the scaffold's\n";

fn assert_line(text: &str, line: &str) {
    assert!(
        text.lines().any(|found| found == line),
        "no line {line:?} in:\n{text}"
    );
}

#[test]
fn each_file_that_differs_is_asked_about_and_only_a_yes_overwrites_it() {
    let dir = temp_dir("new-asks");
    let (text, ok) = new(&dir.path, &["demo"], "");
    assert!(ok, "{text}");
    assert!(!text.contains(QUESTION), "nothing was there: {text}");
    let demo = dir.path.join("demo");
    let scaffolded = fs::read_to_string(demo.join("project.blsp")).expect("the manifest");

    // In the order they are asked about: yes, enter, no.
    for file in ["project.blsp", "CLAUDE.md", "src/main.blsp"] {
        fs::write(demo.join(file), MINE).expect("write a file");
    }
    fs::remove_file(demo.join(".gitignore")).expect("remove .gitignore");
    fs::write(demo.join("src/other.blsp"), MINE).expect("write a file");

    let (text, ok) = new(&dir.path, &["demo"], "y\n\nno\n");
    assert!(ok, "{text}");
    assert_eq!(text.matches(QUESTION).count(), 3, "{text}");
    let read = |file: &str| fs::read_to_string(demo.join(file)).expect("read a file");
    assert_eq!(read("project.blsp"), scaffolded);
    assert_eq!(read("CLAUDE.md"), MINE);
    assert_eq!(read("src/main.blsp"), MINE);
    assert_eq!(read("src/other.blsp"), MINE);
    assert_line(&text, "  demo/project.blsp (overwritten)");
    assert_line(&text, "  demo/CLAUDE.md (kept)");
    assert_line(&text, "  demo/src/main.blsp (kept)");
    assert_line(&text, "  demo/.gitignore");
    assert_line(&text, "  demo/tests/main_test.blsp (unchanged)");
}

/// A script or a CI job answers nothing, and an unanswered question is not a yes.
#[test]
fn with_nobody_to_answer_every_file_is_kept() {
    let dir = temp_dir("new-unanswered");
    let here = dir.path.join("shop");
    fs::create_dir_all(&here).expect("make the directory");
    // the second is no text at all, which is a difference and not an error
    fs::write(here.join("CLAUDE.md"), MINE).expect("write a file");
    fs::write(here.join("project.blsp"), [0xff, 0xfe, 0x00]).expect("write a file");
    let (text, ok) = new(&here, &["."], "");
    assert!(ok, "{text}");
    assert_eq!(text.matches(QUESTION).count(), 2, "{text}");
    assert_eq!(
        fs::read_to_string(here.join("CLAUDE.md")).expect("read"),
        MINE
    );
    assert_eq!(
        fs::read(here.join("project.blsp")).expect("read"),
        [0xff, 0xfe, 0x00]
    );
    assert_line(&text, "  ./CLAUDE.md (kept)");
    assert_line(&text, "  ./src/main.blsp");
}

/// A package's template brings its own manifest, which stands in for the shared one: one file,
/// one question.
#[test]
fn a_file_both_the_template_and_the_scaffold_have_is_asked_about_once() {
    let dir = temp_dir("new-template");
    let starter = dir.path.join("kit/starter");
    fs::create_dir_all(&starter).expect("make the template");
    fs::write(
        dir.path.join("kit/project.blsp"),
        "(project :name \"kit\" :version \"0.1.0\" :templates {\"app\" {:dir \"starter\"}})\n",
    )
    .expect("write the package");
    fs::write(
        starter.join("project.blsp"),
        "(project :name \"{{name}}\" :version \"9.9.9\")\n",
    )
    .expect("write the template's manifest");
    let demo = dir.path.join("demo");
    fs::create_dir_all(&demo).expect("make the directory");
    fs::write(demo.join("project.blsp"), MINE).expect("write a file");

    let (text, ok) = new(&dir.path, &["demo", "--from", "./kit"], "yes\n");
    assert!(ok, "{text}");
    assert_eq!(text.matches(QUESTION).count(), 1, "{text}");
    let manifest = fs::read_to_string(demo.join("project.blsp")).expect("read");
    assert!(manifest.contains("9.9.9"), "{manifest}");
}
