//! The whole-project lints (unused-private, duplicate-defs) answer an edit from a record of
//! their last answer, rescanning the edited files alone. At every step of a run of edits the
//! recorded answer must be the one a check with no cache gives, and the one written here.
//!
//! The steps are the ways one file's edit moves another file's verdict: the file a private was
//! used from stops using it while another, unedited, still does; the last such file stops; a
//! new file starts; a file goes; a private loses its last use at home; a global is defined
//! twice, and then once.

use std::path::Path;
use std::process::Command;

/// The lint lines of `nest check` in `root`, sorted, with paths relative to it.
fn lints(root: &Path, cache: bool) -> Vec<String> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nest"));
    command
        .current_dir(root)
        .arg("check")
        .env("XDG_CACHE_HOME", root.join(".xdg-cache"))
        .env("BROOD_DERIVE_DBG", "1")
        .env_remove("BROOD_NO_CHECK_CACHE");
    if !cache {
        command.env("BROOD_NO_CHECK_CACHE", "1");
    }
    let out = command.output().expect("run nest");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let scanned = text
        .lines()
        .find(|line| line.starts_with("[check] lints-extract"))
        .unwrap_or_else(|| panic!("the lints did not run:\n{text}"));
    // With a record only what was edited is read: a run that always scanned everything would
    // agree with the uncached one and prove nothing.
    if cache && root.join("recorded").exists() {
        assert!(
            scanned.contains("(1 of ") || scanned.contains("(0 of "),
            "{scanned}"
        );
    }
    let prefix = format!("{}/", root.display());
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| line.contains("unused private function") || line.contains("is defined in"))
        .map(|line| line.replace(&prefix, ""))
        .collect();
    lines.sort();
    lines
}

fn step(root: &Path, what: &str, expected: &[&str]) {
    let recorded = lints(root, true);
    assert_eq!(
        recorded,
        lints(root, false),
        "{what}: recorded against uncached"
    );
    assert_eq!(recorded.len(), expected.len(), "{what}: {recorded:?}");
    for part in expected {
        assert!(
            recorded.iter().any(|line| line.contains(part)),
            "{what}: no `{part}` in {recorded:?}"
        );
    }
    std::fs::write(root.join("recorded"), "").unwrap();
}

#[test]
fn an_edit_moves_the_lints_as_a_whole_scan_would() {
    let root = std::env::temp_dir().join(format!("nest-lint-record-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    let root = root.canonicalize().unwrap();
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
    write("project.blsp", "(project\n  :name lintrec\n  :main home)\n");
    let home = "(defmodule home)\n\n(defn- at-home () 1)\n(defn- lent () 2)\n(defn- dead () 3)\n";
    write(
        "src/home.blsp",
        &format!("{home}(defn main () (at-home))\n"),
    );
    write(
        "src/first.blsp",
        "(defmodule first-user)\n\n(defn names () 'home/lent)\n",
    );
    write(
        "src/second.blsp",
        "(defmodule second-user)\n\n(defn names () 'home/lent)\n",
    );
    // The stdlib image first, by the engine that is quick at it. Left to the first check it is
    // most of the test: 129 of its 267 billion cycles under the tree-walker, which passed the
    // 120 s a test may take on a laptop throttled to 800 MHz. The checks stay on the job's engine.
    let image = Command::new(env!("CARGO_BIN_EXE_nest"))
        .current_dir(&root)
        .arg("stdimage")
        .env("XDG_CACHE_HOME", root.join(".xdg-cache"))
        .env("BROOD_TIER", "2")
        .output()
        .expect("run nest stdimage");
    assert!(image.status.success(), "{image:?}");
    let dead = "src/home.blsp: warning: unused private function: dead";
    let lent = "src/home.blsp: warning: unused private function: lent";
    let at_home = "src/home.blsp: warning: unused private function: at-home";
    step(&root, "from nothing", &[dead]);

    // Whichever of the two files the record names, one of these edits takes its witness.
    write(
        "src/first.blsp",
        "(defmodule first-user)\n\n(defn names () 'none)\n",
    );
    step(&root, "one user of two stops", &[dead]);
    write(
        "src/first.blsp",
        "(defmodule first-user)\n\n(defn names () 'home/lent)\n;; again\n",
    );
    step(&root, "and starts again", &[dead]);
    write(
        "src/second.blsp",
        "(defmodule second-user)\n\n(defn names () 'none)\n",
    );
    step(&root, "the other user stops", &[dead]);
    write(
        "src/first.blsp",
        "(defmodule first-user)\n\n(defn names () 'none)\n",
    );
    step(&root, "no user is left", &[dead, lent]);

    write(
        "src/third.blsp",
        "(defmodule third-user)\n\n(defn names () ['home/lent 'home/dead])\n",
    );
    step(&root, "a new file uses both", &[]);
    std::fs::remove_file(root.join("src/third.blsp")).unwrap();
    step(&root, "and goes", &[dead, lent]);

    write("src/home.blsp", &format!("{home}(defn main () 1)\n"));
    step(
        &root,
        "a private's last use at home goes",
        &[dead, lent, at_home],
    );
    write(
        "src/second.blsp",
        "(defmodule second-user)\n\n(defn names () 'home/at-home)\n",
    );
    step(&root, "another file takes it up", &[dead, lent]);
    write(
        "src/home.blsp",
        &format!("{home}(defn main () (at-home))\n"),
    );
    step(&root, "it is used at home too", &[dead, lent]);
    write(
        "src/home.blsp",
        &format!("{home}(defn main () 1)\n;; and not\n"),
    );
    step(&root, "and only elsewhere", &[dead, lent]);

    let twice = "global 'first-user/names' is defined in 2 source files";
    write(
        "src/fourth.blsp",
        "(defmodule first-user)\n\n(defn names () 1)\n",
    );
    step(&root, "a global defined twice", &[dead, lent, twice]);
    write("src/home.blsp", &format!("{home}(defn main () 2)\n"));
    step(&root, "an edit elsewhere", &[dead, lent, twice]);
    std::fs::remove_file(root.join("src/fourth.blsp")).unwrap();
    step(&root, "and once again", &[dead, lent]);
    let _ = std::fs::remove_dir_all(&root);
}
