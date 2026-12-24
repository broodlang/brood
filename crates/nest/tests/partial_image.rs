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
//! template), which an edit that keeps its interface leaves alone. The registry tests below
//! cover a load that reads rows another module wrote (ADR-964, amended 2026-12-22).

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
    nest_run_with(dir, &[])
}

/// [`nest_run`] with `vars` set in its environment.
fn nest_run_with(dir: &Path, vars: &[(&str, &str)]) -> (String, BTreeSet<String>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .args(["run", "--no-check"])
        .current_dir(dir)
        .envs(vars.iter().copied())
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

/// `registry/lookup` reads through `registry/entries`. Where a load walks its readers' bodies
/// (KI-443: the tree-walker), the inner entry named the whole registry as read beside the one
/// row, so a row beside it reloaded the reader.
/// Sabotage: drop the `reader_is_pending` check and `opener` reloads.
#[test]
fn a_walked_lookup_reads_its_own_row_and_no_other() {
    let walked = [("BROOD_TIER", "0")];
    let dir = scratch("registry-walked");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfw\n  :main main)\n",
    );
    let items = |rows: &str| module("items", "", rows);
    let open_row = "(registry/put :pfw/menu :open \"Open\")";
    write(&dir, "src/items.blsp", &items(open_row));
    write(
        &dir,
        "src/opener.blsp",
        &module(
            "opener",
            " (:use items)",
            "(def open (registry/lookup :pfw/menu :open))",
        ),
    );
    write(
        &dir,
        "src/lister.blsp",
        &module(
            "lister",
            " (:use items)",
            "(def size [(registry/lookup :pfw/menu :open) (count (registry/entries :pfw/menu))])",
        ),
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use opener) (:use lister))\n\
         (io/puts \"SOURCE-LOAD: main\")\n\
         (defn main () (io/puts (str \"ANSWER open=\" opener/open \" size=\" lister/size)))\n",
    );
    nest_run_with(&dir, &walked);
    edit(
        &dir,
        "src/items.blsp",
        &items(&format!(
            "{open_row}\n(registry/put :pfw/menu :save \"Save\")"
        )),
    );
    let (out, loaded, answer) = nest_run_with(&dir, &walked);
    // `lister` reads the whole registry after it has read a row: that read still counts.
    assert_eq!(loaded, set(&["items", "lister"]), "{out}");
    assert!(answer.contains("open=Open size=[Open 2]"), "{answer}");
    edit(
        &dir,
        "src/items.blsp",
        &items("(registry/put :pfw/menu :open \"Opened\")"),
    );
    let (out, loaded, answer) = nest_run_with(&dir, &walked);
    assert_eq!(loaded, set(&["items", "lister", "opener"]), "{out}");
    assert!(answer.contains("open=Opened size=[Opened 1]"), "{answer}");
}

/// Registry rows another module wrote are read at load (ADR-964, amended 2026-12-22). `menu`
/// computes a global from the rows `items` put in a registry, through the registry API, and
/// `raw` from the registry's global itself, with no call into `items` and no name of it: no
/// global read and no function entry links them, so before the amendment an edit to `items`
/// reloaded `items` alone and both kept the old rows from the image. A reload that moves a row
/// reloads the modules that read it; one that leaves the rows as they were reloads none of
/// them. `unrelated` reads a row `items` never writes, and stays imaged; `raw`, which read the
/// whole global, also reads `others`'s rows.
#[test]
fn registry_rows_a_load_read_reload_it_when_their_writer_is_edited() {
    let dir = scratch("registry-read");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfr\n  :main main)\n",
    );
    let items = |rows: &str| module("items", "", rows);
    write(
        &dir,
        "src/items.blsp",
        &items("(registry/put :pfr/menu :open \"Open\")\n(registry/put :pfr/menu :save \"Save\")"),
    );
    write(
        &dir,
        "src/others.blsp",
        &module("others", "", "(registry/put :pfr/other :x 1)"),
    );
    write(
        &dir,
        "src/menu.blsp",
        &module(
            "menu",
            " (:use items)",
            "(def labels (sort (vals (registry/entries :pfr/menu))))",
        ),
    );
    write(
        &dir,
        "src/raw.blsp",
        &module(
            "raw",
            " (:use items)",
            "(def size (count (get registry/*registries* :pfr/menu)))",
        ),
    );
    write(
        &dir,
        "src/unrelated.blsp",
        &module(
            "unrelated",
            " (:use items) (:use others)",
            "(def other (registry/lookup :pfr/other :x))",
        ),
    );
    // One row: `lookup` reads the key under the registry, so rows beside it can move freely.
    write(
        &dir,
        "src/opener.blsp",
        &module(
            "opener",
            " (:use items)",
            "(def open (registry/lookup :pfr/menu :open))",
        ),
    );
    // Two parts in one load: a second part is recorded too, not only the first.
    write(
        &dir,
        "src/both.blsp",
        &module(
            "both",
            " (:use items) (:use others)",
            "(def pair [(registry/lookup :pfr/other :x) (count (registry/entries :pfr/menu))])",
        ),
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use menu) (:use raw) (:use unrelated) (:use both) (:use opener))\n\
         (io/puts \"SOURCE-LOAD: main\")\n\
         (defn main ()\n\
           (io/puts (str \"ANSWER labels=\" menu/labels \" size=\" raw/size \" other=\" unrelated/other \" pair=\" both/pair \" open=\" opener/open)))\n",
    );
    let (cold, _, first) = nest_run(&dir);
    assert!(
        cold.contains("Building pfr"),
        "the first run builds:\n{cold}"
    );
    assert!(
        first.contains("labels=(Open Save) size=2 other=1"),
        "{first}"
    );
    let (warm, loaded, _) = nest_run(&dir);
    assert!(
        loaded.is_empty(),
        "an unchanged project loads nothing from source:\n{warm}"
    );

    edit(
        &dir,
        "src/items.blsp",
        &items(
            "(registry/put :pfr/menu :open \"Open\")\n(registry/put :pfr/menu :save \"Save\")\n\
             (registry/put :pfr/menu :quit \"Quit\")",
        ),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["both", "items", "menu", "raw"]), "{out}");
    assert!(
        answer.contains("labels=(Open Quit Save) size=3 other=1"),
        "{answer}"
    );
    assert_eq!(answer, answer_from_scratch(&dir, "registry-read-oracle-1"));

    // The edge survives a rebuild in which `menu` was materialised: an edit elsewhere, then
    // `items` again.
    edit(
        &dir,
        "src/others.blsp",
        &module("others", "", "(registry/put :pfr/other :x 2)"),
    );
    // `raw` read the registry's whole global, `others`'s rows with it, so it reloads too;
    // `menu` read only `:pfr/menu`, which `others` never wrote.
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(
        loaded,
        set(&["both", "others", "raw", "unrelated"]),
        "{out}"
    );
    assert_eq!(answer, answer_from_scratch(&dir, "registry-read-oracle-2"));
    edit(
        &dir,
        "src/items.blsp",
        &items("(registry/put :pfr/menu :open \"Open\")"),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["both", "items", "menu", "raw"]), "{out}");
    assert!(answer.contains("labels=(Open) size=1"), "{answer}");
    assert_eq!(answer, answer_from_scratch(&dir, "registry-read-oracle-3"));

    // `menu` loads from source while `items` is materialised: the rows it reads must still
    // be credited to `items`, whose entries the image restored rather than its load wrote.
    edit(
        &dir,
        "src/menu.blsp",
        &module(
            "menu",
            " (:use items)",
            "(def labels (reverse (sort (vals (registry/entries :pfr/menu)))))",
        ),
    );
    let (out, loaded, _) = nest_run(&dir);
    assert_eq!(loaded, set(&["menu"]), "{out}");
    edit(
        &dir,
        "src/items.blsp",
        &items("(registry/put :pfr/menu :open \"Open\")\n(registry/put :pfr/menu :new \"New\")"),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["both", "items", "menu", "raw"]), "{out}");
    assert!(answer.contains("labels=(Open New) size=2"), "{answer}");
    assert_eq!(answer, answer_from_scratch(&dir, "registry-read-oracle-4"));

    // A module that STARTS writing under a part `menu` read: the rebuild compares the rows
    // `others` writes now with the record's, and reloads the modules that read one that moved.
    // `unrelated` read only `:pfr/other :x`, which `others` rewrote with the same value.
    edit(
        &dir,
        "src/others.blsp",
        &module(
            "others",
            "",
            "(registry/put :pfr/other :x 2)\n(registry/put :pfr/menu :help \"Help\")",
        ),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["both", "menu", "others", "raw"]), "{out}");
    assert!(answer.contains("labels=(Open New Help) size=3"), "{answer}");
    assert_eq!(answer, answer_from_scratch(&dir, "registry-read-oracle-5"));

    // An edit that leaves a writer's rows as they were reloads none of their readers: a
    // comment, here. bedit's ownership ledger is written and read by nearly every module, and
    // reloading each reader on any edit to a writer reloaded 224 of its 312 for a comment.
    edit(
        &dir,
        "src/items.blsp",
        &items(
            "(registry/put :pfr/menu :open \"Open\")\n(registry/put :pfr/menu :new \"New\")\n;; a comment",
        ),
    );
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["items"]), "{out}");
    assert_eq!(answer, answer_from_scratch(&dir, "registry-read-oracle-6"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A registry row holding a closure moved when the closure's source did: a reader that kept the
/// old hook answered with it (ADR-964, amended 2026-12-22). `%hash` hashes every closure alike,
/// so the row's digest takes the closure's parameters, body and captured values instead.
#[test]
fn a_registry_row_holding_an_edited_closure_reloads_its_readers() {
    let dir = scratch("registry-closure");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfc\n  :main main)\n",
    );
    let hooks = |text: &str| {
        module(
            "hooks",
            "",
            &format!("(registry/put :pfc/hooks :greet (fn () {text:?}))"),
        )
    };
    write(&dir, "src/hooks.blsp", &hooks("hi"));
    write(
        &dir,
        "src/greeter.blsp",
        &module(
            "greeter",
            " (:use hooks)",
            "(def greet (registry/lookup :pfc/hooks :greet))",
        ),
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use greeter))\n\
         (io/puts \"SOURCE-LOAD: main\")\n\
         (defn main ()\n\
           (io/puts (str \"ANSWER greet=\" (greeter/greet))))\n",
    );
    let (_, _, first) = nest_run(&dir);
    assert!(first.contains("greet=hi"), "{first}");
    let (warm, loaded, _) = nest_run(&dir);
    assert!(loaded.is_empty(), "{warm}");

    edit(&dir, "src/hooks.blsp", &hooks("hello"));
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["greeter", "hooks"]), "{out}");
    assert!(answer.contains("greet=hello"), "{answer}");
    assert_eq!(answer, answer_from_scratch(&dir, "registry-closure-oracle"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A setting declared without a `:rank` takes its declaration count, and a reload of its module
/// keeps it (`registry/previous`), as a load from scratch would give it: before, the reload took
/// the row out and declared it again at the end, so a comment edit moved it in the default file
/// and reloaded every module that read the settings (ADR-964, amended 2026-12-22). The rows kept
/// for the reload are gone once it is done (`stash=0`).
#[test]
fn a_reload_keeps_the_rank_of_a_setting_declared_in_order() {
    let dir = scratch("registry-settings-rank");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pfs\n  :main main)\n",
    );
    let early = |comment: &str| {
        module(
            "early",
            "",
            &format!(
                "{comment}(settings/define :pfs/settings :tabs {{:default 4}})\n\
                 (settings/define :pfs/settings :wrap {{:default true}})"
            ),
        )
    };
    write(&dir, "src/early.blsp", &early(""));
    write(
        &dir,
        "src/late.blsp",
        &module(
            "late",
            " (:use early)",
            "(settings/define :pfs/settings :font {:default \"mono\"})",
        ),
    );
    write(
        &dir,
        "src/lister.blsp",
        &module(
            "lister",
            " (:use late)",
            "(def order (map (registry/ranked :pfs/settings) first))",
        ),
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use lister))\n\
         (io/puts \"SOURCE-LOAD: main\")\n\
         (defn main ()\n\
           (io/puts (str \"ANSWER order=\" (pr-str lister/order)\n\
                         \" live=\" (pr-str (map (registry/ranked :pfs/settings) first))\n\
                         \" stash=\" (count registry/*reloading*))))\n",
    );
    let (_, _, first) = nest_run(&dir);
    assert!(first.contains("order=(:tabs :wrap :font)"), "{first}");
    let (warm, loaded, _) = nest_run(&dir);
    assert!(loaded.is_empty(), "{warm}");

    edit(&dir, "src/early.blsp", &early(";; a comment\n"));
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["early"]), "{out}");
    assert!(
        answer.contains("live=(:tabs :wrap :font) stash=0"),
        "{answer}"
    );
    assert_eq!(
        answer,
        answer_from_scratch(&dir, "registry-settings-rank-oracle")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A row a reload takes over from the module that wrote it last, with the value it had, has not
/// moved: its old value is read from the registry as it was before the pass took any rows out,
/// whoever held it, not only from the rows the reloaded module held (ADR-964, amended
/// 2026-12-22). Sabotage: read the old rows of only the module's own, red.
#[test]
fn a_row_a_reload_takes_over_unchanged_has_not_moved() {
    let dir = scratch("registry-takeover");
    write(
        &dir,
        "project.blsp",
        "(project\n  :name pft\n  :main main)\n",
    );
    let first =
        |comment: &str| module("first", "", &format!("{comment}(registry/put :pft/r :k 1)"));
    write(&dir, "src/first.blsp", &first(""));
    write(
        &dir,
        "src/second.blsp",
        &module("second", " (:use first)", "(registry/put :pft/r :k 1)"),
    );
    write(
        &dir,
        "src/reader.blsp",
        &module(
            "reader",
            " (:use second)",
            "(def k (registry/lookup :pft/r :k))",
        ),
    );
    write(
        &dir,
        "src/main.blsp",
        "(defmodule main (:use reader))\n\
         (io/puts \"SOURCE-LOAD: main\")\n\
         (defn main ()\n\
           (io/puts (str \"ANSWER k=\" reader/k)))\n",
    );
    let (_, _, answer) = nest_run(&dir);
    assert!(answer.contains("k=1"), "{answer}");
    let (warm, loaded, _) = nest_run(&dir);
    assert!(loaded.is_empty(), "{warm}");

    edit(&dir, "src/first.blsp", &first(";; a comment\n"));
    let (out, loaded, answer) = nest_run(&dir);
    assert_eq!(loaded, set(&["first"]), "{out}");
    assert_eq!(
        answer,
        answer_from_scratch(&dir, "registry-takeover-oracle")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
