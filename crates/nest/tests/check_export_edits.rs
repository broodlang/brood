//! A file that `(:use …)`s a module is checked again after an edit there only when an export
//! gained or lost is one of the names the file looks up (`deps::ModuleExports`). At every step
//! of a run of such edits the cached check must report what an uncached one does, and what is
//! written here; and an export nobody names must cost nobody a check.

use std::path::Path;
use std::process::Command;

/// The findings of `nest check` in `root`, sorted, with paths relative to it, and how many
/// files the cached check typed again.
fn findings(root: &Path, cache: bool) -> (Vec<String>, Option<usize>) {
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
    let rechecked = text
        .lines()
        .find_map(|line| line.strip_prefix("[check] reuse-test ("))
        .and_then(|rest| rest.split(' ').next()?.parse().ok());
    let prefix = format!("{}/", root.display());
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| line.contains("warning:") || line.contains("error:"))
        .map(|line| line.replace(&prefix, ""))
        .collect();
    lines.sort();
    (lines, rechecked)
}

#[test]
fn an_export_edit_moves_the_verdicts_that_name_it_and_no_other() {
    let root = std::env::temp_dir().join(format!("nest-export-edits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    let root = root.canonicalize().unwrap();
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
    let step = |what: &str, expected: &[&str], rechecked: Option<usize>| {
        let (cached, typed) = findings(&root, true);
        let (fresh, _) = findings(&root, false);
        assert_eq!(cached, fresh, "{what}: cached against uncached");
        assert_eq!(cached.len(), expected.len(), "{what}: {cached:?}");
        for part in expected {
            assert!(
                cached.iter().any(|line| line.contains(part)),
                "{what}: no `{part}` in {cached:?}"
            );
        }
        if rechecked.is_some() {
            assert_eq!(typed, rechecked, "{what}: files typed again");
        }
    };
    write(
        "project.blsp",
        "(project\n  :name exportrec\n  :main home)\n",
    );
    let first = "(defmodule first-lib)\n\n(defn shared (value) (+ value 1))\n";
    let second = "(defmodule second-lib)\n\n(defn other (value) (+ value 2))\n";
    write("src/first-lib.blsp", first);
    write("src/second-lib.blsp", second);
    write(
        "src/home.blsp",
        "(defmodule home\n  (:use first-lib))\n\n(defn main () (shared 1))\n",
    );
    // A test file is not loaded by a check, so a clash in it is the checker's to find.
    write(
        "tests/both_test.blsp",
        "(defmodule both-test\n  (:use first-lib)\n  (:use second-lib))\n\n\
         (defn go () (+ (shared 1) (other 2)))\n",
    );
    // Names `later`, which nothing defines yet.
    write(
        "src/waiting.blsp",
        "(defmodule waiting\n  (:use first-lib))\n\n(defn go () (shared (later 1)))\n",
    );
    // Names nothing of what it imports.
    write(
        "src/idle.blsp",
        "(defmodule idle\n  (:use second-lib))\n\n(defn rest-of-it () 1)\n",
    );
    let waiting = "src/waiting.blsp:4:21: warning: unbound symbol: later";
    let idle = "src/idle.blsp: warning: unused :use import: second-lib";
    step("from nothing", &[waiting, idle], None);

    write(
        "src/first-lib.blsp",
        &format!("{first}(defn nobody-says-this (value) value)\n"),
    );
    step("an export no importer names", &[waiting, idle], Some(1));

    write(
        "src/first-lib.blsp",
        &format!("{first}(defn later (value) (+ value 3))\n"),
    );
    step("the export a file was waiting for", &[idle], None);

    write(
        "src/first-lib.blsp",
        &format!("{first}(defn- later (value) (+ value 3))\n"),
    );
    let (hidden, _) = findings(&root, true);
    assert_eq!(hidden, findings(&root, false).0, "it turns private");
    assert!(
        hidden.iter().any(|line| line.contains("src/waiting.blsp")),
        "it turns private: {hidden:?}"
    );

    write(
        "src/first-lib.blsp",
        &format!("{first}(defn other (value) value)\n(defn later (value) (+ value 3))\n"),
    );
    let (clash, _) = findings(&root, true);
    assert_eq!(
        clash,
        findings(&root, false).0,
        "two modules export `other`"
    );
    assert!(
        clash
            .iter()
            .any(|line| line.contains("tests/both_test.blsp") && line.contains("other")),
        "two modules export `other`: {clash:?}"
    );

    write(
        "src/idle.blsp",
        "(defmodule idle\n  (:use second-lib)\n  (:use first-lib :only [shared]))\n\n\
         (defn rest-of-it () (shared 1))\n",
    );
    let (listed, _) = findings(&root, true);
    assert_eq!(listed, findings(&root, false).0, "an `:only` import");
    write(
        "src/first-lib.blsp",
        "(defmodule first-lib)\n\n(defn later (value) (+ value 3))\n",
    );
    let (gone, _) = findings(&root, true);
    assert_eq!(gone, findings(&root, false).0, "an `:only` name goes");
    assert!(
        gone.iter()
            .any(|line| line.contains("src/idle.blsp") && line.contains("shared")),
        "an `:only` name goes: {gone:?}"
    );

    write("src/first-lib.blsp", "(defmodule first-lib)\n");
    let (empty, _) = findings(&root, true);
    assert_eq!(
        empty,
        findings(&root, false).0,
        "a module left with no export"
    );
    let _ = std::fs::remove_dir_all(&root);
}
