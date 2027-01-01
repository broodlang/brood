//! `nest rename` and `nest rename-module` on disk: a rename rewrites the user's sources, so it
//! has to leave a project that still runs, or refuse and leave every file as it was.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A project directory, removed on drop.
struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PRICING: &str = "(defmodule pricing \"Prices.\")

(defn total (prices)
  \"The sum of `prices`.

    (pricing/total [1 2])   ;=> 3\"
  (fold prices 0 add))

(defn- add (sum price) (+ sum price))

(defn next (total) (inc total))
";

const TEST: &str = "(defmodule pricing-test (:use test) (:use pricing))
(describe \"total\"
  (test \"adds\"
    (assert= (total [1 2]) 3)
    (assert= (pricing/total []) 0)
    (assert= (next 1) 2)))
";

impl Project {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nest-rename-{tag}-{}", std::process::id()));
        let project = Project(dir);
        fs::create_dir_all(project.0.join("src")).expect("make src");
        fs::create_dir_all(project.0.join("tests")).expect("make tests");
        project.write(
            "project.blsp",
            "(project :name \"shop\" :version \"0.1.0\")\n",
        );
        project.write("src/pricing.blsp", PRICING);
        project.write("tests/pricing_test.blsp", TEST);
        project
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).expect("write a source");
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).expect("read a source")
    }

    /// Exit status, and stdout and stderr together.
    fn nest(&self, args: &[&str]) -> (Option<i32>, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_nest"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .expect("run nest");
        let text =
            [out.stdout, out.stderr].map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        (out.status.code(), text.concat())
    }

    /// Every `.blsp` file and what it holds.
    fn sources(&self) -> BTreeMap<PathBuf, String> {
        fn walk(dir: &Path, found: &mut BTreeMap<PathBuf, String>) {
            for entry in fs::read_dir(dir).expect("list a directory") {
                let path = entry.expect("read an entry").path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "blsp") {
                    let text = fs::read_to_string(&path).expect("read a source");
                    found.insert(path, text);
                }
            }
        }
        let mut found = BTreeMap::new();
        walk(&self.0, &mut found);
        found
    }

    fn assert_tests_pass(&self) {
        let (code, out) = self.nest(&["test"]);
        assert_eq!(code, Some(0), "{out}");
        assert!(out.contains("1 tests, 1 passed"), "{out}");
    }

    /// The command fails, says `why`, and has written nothing.
    fn assert_refused(&self, args: &[&str], why: &str) {
        let before = self.sources();
        let (code, out) = self.nest(args);
        assert_eq!(code, Some(1), "{args:?}: {out}");
        assert!(out.contains(why), "{args:?}: {out}");
        assert_eq!(self.sources(), before, "{args:?} wrote something");
    }
}

#[test]
fn a_renamed_global_and_then_its_module_leave_a_project_that_runs() {
    let project = Project::new("works");
    project.assert_tests_pass();

    let (code, out) = project.nest(&["rename", "pricing/total", "pricing/sum-of"]);
    assert_eq!(code, Some(0), "{out}");
    let pricing = project.read("src/pricing.blsp");
    assert!(pricing.contains("(defn sum-of (prices)"), "{pricing}");
    assert!(pricing.contains("(pricing/sum-of [1 2])"), "{pricing}");
    // `next`'s parameter is a local that happens to be spelled the same
    assert!(
        pricing.contains("(defn next (total) (inc total))"),
        "{pricing}"
    );
    project.assert_tests_pass();

    let (code, out) = project.nest(&["rename-module", "pricing", "money/costs"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(!project.0.join("src/pricing.blsp").exists());
    let costs = project.read("src/money/costs.blsp");
    assert!(costs.starts_with("(defmodule money/costs "), "{costs}");
    project.assert_tests_pass();
}

#[test]
fn a_rename_onto_a_name_in_use_is_refused_and_writes_nothing() {
    let project = Project::new("taken");
    project.write("src/tax.blsp", "(defmodule tax)\n\n(defn rate () 15)\n");
    project.assert_refused(
        &["rename", "pricing/total", "pricing/add"],
        "pricing.blsp already defines add",
    );
    // `add`'s own parameter is no obstacle to calling it `sum`, but `fold` is called here
    project.assert_refused(
        &["rename", "pricing/add", "pricing/fold"],
        "already uses fold for something else",
    );
    project.write(
        "src/pricing.blsp",
        &format!("{PRICING}\n(defn both (more) (add more (total [])))\n"),
    );
    project.assert_refused(
        &["rename", "pricing/add", "pricing/more"],
        "has a local more where add is used",
    );
    project.assert_refused(&["rename-module", "pricing", "tax"], "already declares tax");
}

#[test]
fn a_rename_to_text_that_is_no_name_is_refused_and_writes_nothing() {
    let project = Project::new("unreadable");
    for bad in ["bad name", "42", "a;b", ""] {
        project.assert_refused(&["rename", "pricing/total", bad], "is not a name");
        project.assert_refused(&["rename", "total", bad], "is not a name");
        project.assert_refused(&["rename-module", "pricing", bad], "is not a module name");
    }
    project.assert_refused(
        &["rename-module", "pricing", "../outside"],
        "is not a module name",
    );
}

/// "0 file(s) changed" and a success read as done, and a script went on.
#[test]
fn a_rename_that_finds_nothing_says_so_and_fails() {
    let project = Project::new("unknown");
    for args in [
        &["rename", "totl", "sum-of"][..],
        &["rename", "pricing/totl", "pricing/sum-of"],
        &["rename", "--text", "totl", "sum-of"],
        &["rename", "--refs-only", "totl", "sum-of"],
        &["rename", "--swap", "totl", "sum-of"],
    ] {
        project.assert_refused(args, "rename: found no `");
    }
    let (code, out) = project.nest(&["rename", "--text", "total", "sum-of"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(!out.contains("found no"), "{out}");
}

/// `:main` names its module and function bare, where no rewrite of references looks. Each of the
/// three commands that can rename or move an entry point has to take it along.
#[test]
fn a_renamed_or_moved_entry_point_is_still_the_one_that_runs() {
    let project = Project::new("entry");
    let manifest = |main: &str| {
        project.write(
            "project.blsp",
            &format!(
                "(project :name \"shop\" ; the :name\n  :main {main}\n  :version \"0.1.0\")\n"
            ),
        )
    };
    let runs = |step: &str, main: &str| {
        let text = project.read("project.blsp");
        assert!(text.contains(&format!(":main {main}\n")), "{step}: {text}");
        let (code, out) = project.nest(&["run"]);
        assert_eq!(code, Some(0), "{step}: {out}");
        assert!(out.contains("open for business"), "{step}: {out}");
    };
    let does = |args: &[&str]| {
        let (code, out) = project.nest(args);
        assert_eq!(code, Some(0), "{args:?}: {out}");
    };
    project.write(
        "src/till.blsp",
        "(defmodule till)\n\n(defn main () (io/puts \"open for business\"))\n\n(defn other () 1)\n",
    );
    manifest("till");
    runs("as written", "till");

    does(&["rename-module", "till", "desk"]);
    runs("module renamed", "desk");
    does(&["rename", "desk/main", "desk/start"]);
    runs("function renamed", "(desk start)");
    does(&["rename-module", "desk", "front/desk"]);
    runs("module renamed under a pair", "(front/desk start)");
    does(&["move", "src/front/desk.blsp", "src/pricing.blsp", "start"]);
    runs("function moved", "(pricing start)");
    does(&["rename", "pricing/start", "pricing/main"]);
    runs("renamed to the default", "pricing");

    // What `:main` does not name leaves it alone.
    does(&["rename", "pricing/add", "pricing/plus"]);
    does(&["rename-module", "front/desk", "price"]);
    runs("others renamed", "pricing");
}
