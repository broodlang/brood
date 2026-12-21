//! The project image's partial rebuild (ADR-419, ADR-964): after an edit, only the edited
//! modules and the modules whose LOAD read one of them load from source — and, when an edited
//! module's interface moved, the modules that name it; the rest materialise from the image.
//!
//! What can go wrong is silent — a module reused from the image while something it was built
//! from moved answers with the OLD value, and nothing raises. So every case here asserts two
//! things after each edit: WHICH modules loaded from source (each prints a `SOURCE-LOAD:`
//! marker at top level, which a materialised module cannot), and that the program's answers
//! equal those of a from-scratch build of the same tree.
//!
//! The fixture covers each way a module's load can read another: a qualified call evaluated
//! at load time with no `:use`, a top-level `def` reading another module's value, a function of
//! the module run by a std function at load (`map`), a macro whose expansion reads a third
//! module, a closure another module registered and this load runs, a load that evaluates a
//! COMPUTED string (pinned: always reloads), an ability impl and a registry entry the edited
//! module stops making, and modules that only NAME another (a header `(:use …)`, a quoted
//! template), which an edit that keeps its interface leaves alone.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("brood-partial-image-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, src: &str) {
    std::fs::write(dir.join(rel), src).unwrap();
}

/// `nest run` in `dir`: (stdout+stderr, the modules that loaded from source, the answer line).
fn nest_run(dir: &Path) -> (String, BTreeSet<String>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .args(["run", "--no-check"])
        .current_dir(dir)
        .env("BROOD_NO_CRASH_REPORT", "1")
        .output()
        .expect("spawn nest");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "nest run failed:\n{combined}");
    let loaded = combined
        .lines()
        .filter_map(|l| l.strip_prefix("SOURCE-LOAD: "))
        .map(str::to_string)
        .collect();
    let answer = combined
        .lines()
        .find(|l| l.starts_with("ANSWER "))
        .unwrap_or_else(|| panic!("no ANSWER line:\n{combined}"))
        .to_string();
    (combined, loaded, answer)
}

/// The answer a from-scratch build of `dir`'s sources gives: a copy of `src/` and the
/// manifest with no `.brood/`, so nothing can be reused.
fn answer_from_scratch(dir: &Path, tag: &str) -> String {
    let fresh = scratch(tag);
    std::fs::copy(dir.join("project.blsp"), fresh.join("project.blsp")).unwrap();
    for entry in std::fs::read_dir(dir.join("src")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), fresh.join("src").join(entry.file_name())).unwrap();
    }
    let (out, _, answer) = nest_run(&fresh);
    assert!(
        out.contains("Building "),
        "the oracle must build from source:\n{out}"
    );
    let _ = std::fs::remove_dir_all(&fresh);
    answer
}

/// Rewrite a source file. The image's key is size + mtime, and an edit inside one clock tick
/// that kept the size would not move it; real edits get the tick, these force it.
fn edit(dir: &Path, rel: &str, src: &str) {
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(dir, rel, src);
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

/// A module that prints its marker when it loads from source. Each defines a global (`here`):
/// a module with NO globals — only an `impl` or a registry row — has no image section, so it
/// loads from source on every run, warm or not, and its marker would say nothing about reuse.
fn module(name: &str, header: &str, body: &str) -> String {
    format!(
        "(defmodule {name}{header})\n(io/puts \"SOURCE-LOAD: {name}\")\n(def here true)\n{body}\n"
    )
}

fn fixture(dir: &Path) {
    write(
        dir,
        "project.blsp",
        "(project\n  :name pfx\n  :main main)\n",
    );
    write(
        dir,
        "src/geom.blsp",
        &module("geom", "", "(def k 10)\n(defn sq (x) (* x x))"),
    );
    // A load-time value through a qualified reference, with no `(:use geom)`.
    write(
        dir,
        "src/shapes.blsp",
        &module("shapes", "", "(def area-k (geom/sq geom/k))"),
    );
    // A macro whose EXPANSION names `geom`; `usemac` never mentions geom itself.
    write(
        dir,
        "src/mac.blsp",
        &module("mac", "", "(defmacro scaled (x) `(* ~x geom/k))"),
    );
    write(
        dir,
        "src/usemac.blsp",
        &module("usemac", " (:use mac)", "(def m (scaled 3))"),
    );
    // A load that evaluates a string built at run time: no scan can see it names `geom`.
    write(
        dir,
        "src/dyn.blsp",
        &module(
            "dyn",
            "",
            "(def d (reflect/eval-string (str \"(\" \"geo\" \"m/sq 3)\")))",
        ),
    );
    write(dir, "src/other.blsp", &module("other", "", "(def v 1)"));
    // A top-level `def` reading another module's value: its right side runs on the VM.
    write(
        dir,
        "src/copy.blsp",
        &module("copy", "", "(def kk (+ 0 geom/k))"),
    );
    // A function of this module, run by a std function at load, reading another module.
    write(
        dir,
        "src/scaled.blsp",
        &module("scaled", "", "(def ks (map [1 2] (fn (x) (* x geom/k))))"),
    );
    // A closure `fmt` registers, run at load by `reader` through std's `map`: the read is
    // `fmt`'s function being entered, with nothing of `fmt` named in `reader`'s load. A
    // pass-through (one call of its parameter), which a call may skip straight to its head.
    write(
        dir,
        "src/fmt.blsp",
        &module("fmt", "", "(registry/put :pfx/fmt :f (fn (x) (inc x)))"),
    );
    write(
        dir,
        "src/reader.blsp",
        &module(
            "reader",
            " (:use fmt)",
            "(def bumped (first (map [5] (get (registry/entries :pfx/fmt) :f))))",
        ),
    );
    write(
        dir,
        "src/sizes.blsp",
        &module(
            "sizes",
            "",
            "(defability Size (size (self) :-> int))\n(impl Size :int (size (n) n))",
        ),
    );
    write(
        dir,
        "src/strsize.blsp",
        &module(
            "strsize",
            " (:use sizes)",
            "(impl Size :string (size (s) (count s)))",
        ),
    );
    write(
        dir,
        "src/hooks.blsp",
        &module(
            "hooks",
            "",
            "(registry/put :pfx/hooks :save 1)\n(registry/put :pfx/hooks :load 2)",
        ),
    );
    write(
        dir,
        "src/main.blsp",
        "(defmodule main (:use shapes) (:use usemac) (:use dyn) (:use other) (:use sizes) (:use strsize) (:use hooks) (:use copy) (:use scaled) (:use reader))\n\
         (io/puts \"SOURCE-LOAD: main\")\n\
         (defn main ()\n\
           (io/puts (str \"ANSWER area-k=\" shapes/area-k \" m=\" usemac/m \" d=\" dyn/d \" v=\" other/v\n\
                      \" kk=\" copy/kk \" ks=\" scaled/ks \" bumped=\" reader/bumped\n\
                      \" int=\" (size 4) \" str=\" (try (size \"abc\") (catch e \"no-impl\"))\n\
                      \" hooks=\" (sort (keys (or (registry/entries :pfx/hooks) {}))))))\n",
    );
}

#[test]
fn an_edit_reloads_the_edited_module_and_its_dependents_and_nothing_else() {
    let dir = scratch("edit");
    fixture(&dir);
    let (cold, _, first) = nest_run(&dir);
    assert!(
        cold.contains("Building pfx"),
        "the first run builds:\n{cold}"
    );
    let (warm, loaded, answer) = nest_run(&dir);
    assert!(
        loaded.is_empty(),
        "an unchanged project loads nothing from source:\n{warm}"
    );
    assert_eq!(answer, first);

    // `geom`'s body moves, its interface does not: everything whose load READ it — a qualified
    // call, a `def`'s right side, a function `map` ran, a macro's expansion, the pinned string
    // evaluation — reloads. `mac` only names geom in a quoted template and `main` only names
    // what it uses inside a function: they stay imaged, with `other`, `sizes`, `strsize`,
    // `hooks`, `fmt` and `reader`, which never touched it.
    edit(
        &dir,
        "src/geom.blsp",
        &module("geom", "", "(def k 20)\n(defn sq (x) (* x x))"),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert!(out.contains("Rebuilt pfx: 6 modules"), "{out}");
    assert_eq!(
        loaded,
        set(&["copy", "dyn", "geom", "scaled", "shapes", "usemac"]),
        "{out}"
    );
    assert_eq!(answer, answer_from_scratch(&dir, "edit-oracle-1"));
    assert!(
        answer.contains("area-k=400 m=60") && answer.contains("kk=20 ks=(20 40)"),
        "{answer}"
    );

    // The rewritten image serves the next run whole.
    let (out, loaded, again) = nest_run(&dir);
    assert!(loaded.is_empty(), "the rebuilt image is current:\n{out}");
    assert_eq!(again, answer);

    // A module nothing reads at load reloads alone with the pin: `main` `:use`s it, but reads
    // it only when `main` runs.
    edit(&dir, "src/other.blsp", &module("other", "", "(def v 2)"));
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["dyn", "other"]), "{out}");
    assert_eq!(answer, answer_from_scratch(&dir, "edit-oracle-2"));

    // A closure `fmt` registered changes: `reader`, whose load ran it through `map`, reloads.
    edit(
        &dir,
        "src/fmt.blsp",
        &module("fmt", "", "(registry/put :pfx/fmt :f (fn (x) (dec x)))"),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["dyn", "fmt", "reader"]), "{out}");
    assert!(answer.contains("bumped=4"), "{answer}");
    assert_eq!(answer, answer_from_scratch(&dir, "edit-oracle-3"));
}

/// `nest run` in `dir` that may fail: (succeeded?, stdout+stderr).
fn nest_run_raw(dir: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .args(["run", "--no-check"])
        .current_dir(dir)
        .env("BROOD_NO_CRASH_REPORT", "1")
        .output()
        .expect("spawn nest");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), combined)
}

/// When an edited module's INTERFACE moves, every module that names it reloads too (ADR-964):
/// `consumer` reads nothing of `lib` at load, so the edit's first wave leaves it imaged, but
/// `lib` now exports `first`, and `consumer`'s bare `first` resolved against `lib` when it
/// loaded. Reused, it would go on calling the language's `first` and answer 1; reloaded, it
/// raises the clash a from-scratch build raises.
#[test]
fn an_interface_that_moved_reloads_the_modules_that_name_it() {
    let dir = scratch("iface");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfi\n  :main main)\n",
    );
    write(&dir, "src/lib.blsp", &module("lib", "", "(def unused 0)"));
    write(
        &dir,
        "src/consumer.blsp",
        &module("consumer", " (:use lib)", "(defn pick () (first [1 2]))"),
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use consumer))\n(defn main () (io/puts (str \"ANSWER \" (consumer/pick))))\n",
    );
    let (_, _, first) = nest_run(&dir);
    assert_eq!(first, "ANSWER 1");

    // A body edit keeps the interface: `lib` alone reloads.
    edit(&dir, "src/lib.blsp", &module("lib", "", "(def unused 3)"));
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["lib"]), "{out}");
    assert_eq!(answer, "ANSWER 1", "{out}");

    // A new name nothing spells leaves `consumer` as it was resolved (ADR-996).
    edit(
        &dir,
        "src/lib.blsp",
        &module("lib", "", "(def unused 3)\n(def extra 1)"),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["lib"]), "{out}");
    assert_eq!(answer, "ANSWER 1", "{out}");

    // A name that changes moves the interface for every module naming `lib`: under `nest
    // eval`, which materialises the whole image first, `consumer` is taken out and loaded again
    // over its materialised self, and the next run finds the image current.
    edit(
        &dir,
        "src/lib.blsp",
        &module("lib", "", "(def- unused 3)\n(def extra 1)"),
    );
    let out = nest_ok(&dir, &["eval", "(consumer/pick)"]);
    assert!(out.contains("SOURCE-LOAD: consumer"), "{out}");
    assert!(out.lines().any(|line| line.trim() == "1"), "{out}");
    let (out, loaded, answer) = nest_run(&dir);
    assert!(loaded.is_empty(), "{out}");
    assert_eq!(answer, "ANSWER 1");

    // A new export: `consumer` reloads and meets the clash, as a fresh build does.
    edit(
        &dir,
        "src/lib.blsp",
        &module("lib", "", "(def unused 3)\n(defn first (xs) :lib-first)"),
    );
    let (ok, out) = nest_run_raw(&dir);
    assert!(!ok, "a reused `consumer` answered:\n{out}");
    assert!(out.contains("SOURCE-LOAD: consumer"), "{out}");
    assert!(out.contains("both an import"), "{out}");
    assert!(!out.contains("ANSWER"), "{out}");
}

/// A name new in `lib` reaches a module that does not spell it through a macro that writes it
/// out: `consumer` says only `(pick-it)`, whose expansion calls a bare `late`. `macros` does not
/// name `lib`, so what it spells is the only evidence. Reused, `consumer` would go on finding
/// no `late`.
#[test]
fn a_new_name_reaches_the_modules_that_ran_a_macro_spelling_it() {
    let dir = scratch("spelled");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfs\n  :main main)\n",
    );
    write(&dir, "src/lib.blsp", &module("lib", "", "(def kept 0)"));
    write(
        &dir,
        "src/macros.blsp",
        &module("macros", "", "(defmacro pick-it () (list 'late))"),
    );
    write(
        &dir,
        "src/consumer.blsp",
        &module(
            "consumer",
            " (:use lib) (:use macros)",
            "(defn pick () (try (pick-it) (catch _ kept)))",
        ),
    );
    write(
        &dir,
        "src/idle.blsp",
        &module("idle", " (:use lib)", "(defn nothing () kept)"),
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use consumer) (:use idle))\n(defn main () (io/puts (str \"ANSWER \" (consumer/pick) (idle/nothing))))\n",
    );
    let (out, _, first) = nest_run(&dir);
    assert_eq!(first, "ANSWER 00", "{out}");
    edit(
        &dir,
        "src/lib.blsp",
        &module("lib", "", "(def kept 0)\n(defn late () 1)"),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(answer, "ANSWER 10", "{out}");
    assert!(loaded.contains("consumer"), "{out}");
    assert!(!loaded.contains("idle"), "{out}");
}

#[test]
fn a_registration_the_edited_module_stops_making_is_gone() {
    let dir = scratch("regs");
    fixture(&dir);
    nest_run(&dir);
    let (_, _, before) = nest_run(&dir);
    assert!(
        before.contains("str=3") && before.contains("hooks=(:load :save)"),
        "{before}"
    );

    // The impl and one registry row go; the image's registry VALUES still hold them, so the
    // partial rebuild must take them out before `strsize` and `hooks` load again.
    edit(
        &dir,
        "src/strsize.blsp",
        &module("strsize", " (:use sizes)", "(def nothing 0)"),
    );
    edit(
        &dir,
        "src/hooks.blsp",
        &module("hooks", "", "(registry/put :pfx/hooks :save 1)"),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert!(out.contains("Rebuilt pfx"), "{out}");
    assert!(
        !loaded.contains("geom") && !loaded.contains("sizes"),
        "{out}"
    );
    assert!(
        answer.contains("str=no-impl") && answer.contains("hooks=(:save)"),
        "{answer}"
    );
    assert_eq!(answer, answer_from_scratch(&dir, "regs-oracle-1"));

    // A second, unrelated edit: `hooks` is materialised this time, and the ownership of its
    // remaining row has to survive in the record for the edit after.
    edit(&dir, "src/other.blsp", &module("other", "", "(def v 2)"));
    let (out, loaded, _) = nest_run(&dir);
    assert!(!loaded.contains("hooks"), "{out}");
    edit(&dir, "src/hooks.blsp", &module("hooks", "", "(def none 0)"));
    let (out, _, answer) = nest_run(&dir);
    assert!(!answer.contains(":save"), "{out}");
    assert_eq!(answer, answer_from_scratch(&dir, "regs-oracle-2"));
}

/// A closure a module's load conses onto a std LIST registry calls a function by name. The image
/// credits the member to that load, and the partial rebuild must take it out before the module
/// loads again: left in, it kept calling the function's OLD name after a rename, raising
/// `unbound` until `.brood/` was deleted (bedit's `register-file-type` predicate, which a
/// language module's load installs once per type).
#[test]
fn a_list_member_a_reloaded_module_wrote_is_taken_out_first() {
    let dir = scratch("members");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfm\n  :main main)\n",
    );
    let rules = |name: &str| {
        format!(
            "(defmodule rules)\n(def here true)\n\
             (defn {name} (file) (string/ends-with? file \"x\"))\n\
             (defn install (kind)\n  (when (nil? (registry/lookup :pfm/installed kind))\n    \
             (registry/put :pfm/installed kind true)\n    \
             (editor/layers/register-file-type (fn (file) ({name} file)) kind)))\n\
             (defn kinds (file)\n  (map (seq/filter editor/layers/*auto-type-by-file* (fn (rule) (fn? (:match rule))))\n    (fn (rule) ((:match rule) file))))\n"
        )
    };
    write(&dir, "src/rules.blsp", &rules("x-file?"));
    write(
        &dir,
        "src/lang.blsp",
        "(defmodule lang)\n(def here true)\n(rules/install :x)\n",
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main)\n(defn main () lang/here (io/puts (str \"ANSWER \" (pr-str (rules/kinds \"ax\")))))\n",
    );
    nest_run(&dir);
    let (_, _, before) = nest_run(&dir);
    assert_eq!(before, "ANSWER (true)");

    edit(&dir, "src/rules.blsp", &rules("ends-in-x?"));
    let (out, _, answer) = nest_run(&dir);
    assert!(out.contains("Rebuilt pfm"), "{out}");
    assert_eq!(answer, "ANSWER (true)", "{out}");
    assert_eq!(answer, answer_from_scratch(&dir, "members-oracle"));
}
#[test]
fn a_headerless_or_deleted_file_rebuilds_the_image_whole() {
    let dir = scratch("whole");
    fixture(&dir);
    nest_run(&dir);
    write(&dir, "src/loose.blsp", "(def top-level 1)\n");
    let (out, _, _) = nest_run(&dir);
    assert!(
        out.contains("Building pfx"),
        "a new headerless file rebuilds whole:\n{out}"
    );
    edit(&dir, "src/loose.blsp", "(def top-level 2)\n");
    let (out, _, _) = nest_run(&dir);
    assert!(
        out.contains("Building pfx"),
        "an edited headerless file rebuilds whole:\n{out}"
    );
    std::fs::remove_file(dir.join("src/loose.blsp")).unwrap();
    let (out, _, answer) = nest_run(&dir);
    assert!(
        out.contains("Building pfx"),
        "a deleted file rebuilds whole:\n{out}"
    );
    assert_eq!(answer, answer_from_scratch(&dir, "whole-oracle"));
}

/// `nest <args>` in `dir`, asserting success; the combined output.
fn nest_ok(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .args(args)
        .current_dir(dir)
        .env("BROOD_NO_CRASH_REPORT", "1")
        .output()
        .expect("spawn nest");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "nest {args:?} failed:\n{combined}");
    combined
}

/// A `nest run` after an edit writes the image with every unchanged section COPIED from the
/// image before it, not re-encoded. So after a chain of edits most sections are copies of
/// copies — and the tools that load the whole project (`--check-boot` here, as `nest test` and
/// `nest check` do) must read that image exactly as they read a fresh build.
#[test]
fn a_chain_of_copied_images_serves_every_consumer() {
    let dir = scratch("chain");
    fixture(&dir);
    nest_run(&dir);
    for (step, (rel, src)) in [
        (
            "src/geom.blsp",
            module("geom", "", "(def k 11)\n(defn sq (x) (* x x))"),
        ),
        ("src/other.blsp", module("other", "", "(def v 5)")),
        (
            "src/shapes.blsp",
            module("shapes", "", "(def area-k (+ 1 (geom/sq geom/k)))"),
        ),
        (
            "src/geom.blsp",
            module("geom", "", "(def k 12)\n(defn sq (x) (* x x))"),
        ),
    ]
    .iter()
    .enumerate()
    {
        edit(&dir, rel, src);
        let (out, loaded, answer) = nest_run(&dir);
        assert!(
            out.contains("Rebuilt pfx"),
            "step {step}: a partial rebuild:\n{out}"
        );
        assert!(
            !loaded.contains("sizes") && !loaded.contains("hooks"),
            "step {step}: an untouched module is reused:\n{out}"
        );
        assert_eq!(
            answer,
            answer_from_scratch(&dir, &format!("chain-oracle-{step}")),
            "step {step}"
        );
    }
    // The whole-project load, over the copied image: every module, no rebuild, no error.
    let out = nest_ok(&dir, &["run", "--check-boot"]);
    assert!(
        !out.contains("Building") && !out.contains("Rebuilt"),
        "the image is current for a whole-project load:\n{out}"
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert!(loaded.is_empty(), "{out}");
    assert!(answer.contains("area-k=145"), "{answer}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Several `nest run`s of one project right after an edit each make the partial rebuild and
/// each write the image (and the record beside it). The writes are atomic renames, and a copy
/// reads from the image file the run itself opened, so one run renaming a new image over the
/// path cannot change the bytes another is copying. Every run must answer like a fresh build,
/// and whichever image wins must serve the next run without a rebuild.
#[test]
fn concurrent_runs_after_an_edit_agree_and_leave_a_current_image() {
    let dir = scratch("concurrent");
    fixture(&dir);
    nest_run(&dir);
    for round in 0..3 {
        edit(
            &dir,
            "src/geom.blsp",
            &module(
                "geom",
                "",
                &format!("(def k {})\n(defn sq (x) (* x x))", 30 + round),
            ),
        );
        let oracle = answer_from_scratch(&dir, &format!("concurrent-oracle-{round}"));
        let answers: Vec<String> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..4).map(|_| s.spawn(|| nest_run(&dir).2)).collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        for answer in &answers {
            assert_eq!(
                answer, &oracle,
                "round {round}: a concurrent run answered differently"
            );
        }
        let (out, loaded, answer) = nest_run(&dir);
        assert!(
            loaded.is_empty(),
            "round {round}: the image a concurrent run left is current:\n{out}"
        );
        assert_eq!(answer, oracle);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Project code a load runs in ANOTHER process (`seq/pmap` spawns a worker per item) is read
/// on that process, whose reads no frame of the loading module records. So a module whose load
/// spawned a process is pinned, as a computed string evaluation is: it always reloads. Without
/// that, `top`, built from `mid/get-it` → `deep/val` in pmap's workers, kept `[10 20]` after
/// `deep/val` moved to 100. `copy` runs the same function in its own process (`map`), the
/// recorded edge, and is the control: it reloads by what it read, not by a pin.
#[test]
fn a_load_that_spawned_a_process_always_reloads() {
    let dir = scratch("spawn");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfs\n  :main main)\n",
    );
    write(&dir, "src/deep.blsp", &module("deep", "", "(def val 10)"));
    write(
        &dir,
        "src/mid.blsp",
        &module("mid", "", "(defn get-it (n) (* n deep/val))"),
    );
    write(
        &dir,
        "src/top.blsp",
        &module("top", "", "(def table (seq/pmap [1 2] mid/get-it))"),
    );
    write(
        &dir,
        "src/copy.blsp",
        &module("copy", "", "(def table (map [1 2] mid/get-it))"),
    );
    write(&dir, "src/other.blsp", &module("other", "", "(def v 1)"));
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use top) (:use copy) (:use other))\n\
         (io/puts \"SOURCE-LOAD: main\")\n\
         (defn main ()\n\
           (io/puts (str \"ANSWER top=\" top/table \" copy=\" copy/table \" v=\" other/v)))\n",
    );
    let (cold, _, first) = nest_run(&dir);
    assert!(
        cold.contains("Building pfs"),
        "the first run builds:\n{cold}"
    );
    assert!(first.contains("top=(10 20) copy=(10 20)"), "{first}");
    let (warm, loaded, _) = nest_run(&dir);
    assert!(
        loaded.is_empty(),
        "an unchanged project loads nothing from source:\n{warm}"
    );

    edit(&dir, "src/deep.blsp", &module("deep", "", "(def val 100)"));
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["copy", "deep", "top"]), "{out}");
    assert!(answer.contains("top=(100 200) copy=(100 200)"), "{answer}");
    assert_eq!(answer, answer_from_scratch(&dir, "spawn-oracle-1"));

    // The pin holds across rebuilds: an edit `top` never read still reloads it.
    edit(&dir, "src/other.blsp", &module("other", "", "(def v 2)"));
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["other", "top"]), "{out}");
    assert_eq!(answer, answer_from_scratch(&dir, "spawn-oracle-2"));
    let _ = std::fs::remove_dir_all(&dir);
}
