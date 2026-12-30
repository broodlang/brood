//! `nest check` is incremental FOR REAL (ADR-119, finished 2026-09-21): after a cold build
//! the next check re-derives nothing; an edit re-derives the edited file and its dependents
//! and no other.
//!
//! What broke it before: the ADR-119 cache reuses a file's verdict when its dependency
//! FINGERPRINT is unchanged, and a user global's fact in that fingerprint is its definition
//! site (`D<file>@<mtime>`, `types::check::deps::fact_of_sym`). A module materialised from
//! the project image carried no definition sites, so the fact of every project global read
//! `F` after an imaged start and `D…` after a source load — and no cached fingerprint could
//! match across the flip. The cache only ever hit image → image: every check after a cold
//! build re-checked the whole project, and so did every check after an edit (the edit makes
//! the image stale, so that check loads from source). Measured on 1 000 × 3k-line files:
//! unchanged re-check 154 s, then 15 s; a one-function edit 188 s. The image carries def
//! sites now (`boot/image.rs` `KIND_DEF_SITE`).
//!
//! And an UNCHANGED project is answered without loading it (ADR-382): the driver keys the
//! whole run's printed lines on the project fingerprint (every source and test file's path,
//! size and mtime, the dependency files, the binary), the checking mode, the walk-changing
//! flags and the list of files asked about, and replays them when the key recurs — no image
//! materialised, no file parsed, no fingerprint recomputed (15 s → tens of ms at 1 000 × 3k).
//!
//! Observables, under `BROOD_DERIVE_DBG=1`: `[check] reuse-test (N to re-check)` is the count
//! of files whose verdict the per-file cache could not reuse; `[check] replayed K lines` says
//! the run was a replay, and `[check] ensure-loaded` that it was not. Sabotage-verified: with
//! the def-site entries not written, the listed re-check reads `N == files`; with the replay
//! key comparison forced true, the arity-edit case replays the stale, warning-free verdict.

use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "brood-check-incremental-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}

fn write(dir: &Path, rel: &str, src: &str) {
    std::fs::write(dir.join(rel), src).unwrap();
}

/// `n` leaf modules nobody imports, plus `app` which `:use`s `helper`.
fn gen_project(dir: &Path, n: usize) {
    write(
        dir,
        "project.blsp",
        "(project\n  :name incr\n  :main app)\n",
    );
    write(
        dir,
        "src/app.blsp",
        "(defmodule app (:use helper))\n\n(defn main ()\n  (io/puts (str \"ANSWER: \" (helper-scale 4))))\n",
    );
    write(
        dir,
        "src/helper.blsp",
        "(defmodule helper)\n\n(defn helper-scale (x) (* x 10))\n",
    );
    for i in 0..n {
        write(
            dir,
            &format!("src/leaf{i}.blsp"),
            &format!(
                "(defmodule leaf{i})\n\n(defn leaf{i}-f (x) (+ x {i}))\n(defn leaf{i}-g (x) (leaf{i}-f (* x 2)))\n"
            ),
        );
    }
}

/// `nest check ARGS…` in `dir` with the check-phase trace on: (exit code, stdout + stderr).
/// A private cache dir per project, so cases never see each other's verdicts.
fn nest_check_with(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nest"));
    cmd.arg("check")
        .args(args)
        .env("BROOD_DERIVE_DBG", "1")
        .env("XDG_CACHE_HOME", dir.join(".xdg-cache"))
        .current_dir(dir);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn nest");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), combined)
}

fn nest_check(dir: &Path) -> (i32, String) {
    nest_check_with(dir, &[], &[])
}

fn replayed(output: &str) -> bool {
    output.lines().any(|l| l.starts_with("[check] replayed "))
}

fn loaded(output: &str) -> bool {
    output
        .lines()
        .any(|l| l.starts_with("[check] ensure-loaded "))
}

/// The `N` of `[check] reuse-test (N to re-check)`.
fn to_recheck(output: &str) -> usize {
    let line = output
        .lines()
        .find(|l| l.starts_with("[check] reuse-test ("))
        .unwrap_or_else(|| panic!("no reuse-test line in:\n{output}"));
    line.trim_start_matches("[check] reuse-test (")
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// The image was (re)built this run: whole (`Building …`) or, after an edit, partially —
/// the edited modules and their dependents from source (`Rebuilt …`, ADR-419).
fn built_from_source(output: &str) -> bool {
    output
        .lines()
        .any(|l| l.starts_with("Building ") || l.starts_with("Rebuilt "))
}

#[test]
fn the_check_after_a_cold_build_reuses_every_verdict() {
    let dir = scratch("cold");
    gen_project(&dir, 6);
    let files = 8;

    let (code, out1) = nest_check(&dir);
    assert_eq!(code, 0, "cold check failed:\n{out1}");
    assert!(
        built_from_source(&out1),
        "the first check should build the image:\n{out1}"
    );
    assert_eq!(
        to_recheck(&out1),
        files,
        "a cold cache re-checks everything:\n{out1}"
    );

    // Nothing changed: the whole run is replayed from its record — the image is not even
    // installed, and no file is parsed.
    let (code, out2) = nest_check(&dir);
    assert_eq!(code, 0, "warm check failed:\n{out2}");
    assert!(
        replayed(&out2),
        "an unchanged project should replay:\n{out2}"
    );
    assert!(
        !loaded(&out2),
        "a replay must not load the project:\n{out2}"
    );
    assert!(
        !built_from_source(&out2),
        "a replay must not build:\n{out2}"
    );

    // The same files LISTED is a different question (a different key), so this run takes
    // the per-file cache, materialising from the image — the arrival that used to flip every
    // global's fact and re-check the whole project. Every verdict must be reused.
    let listed: Vec<String> = (0..6)
        .map(|i| format!("src/leaf{i}.blsp"))
        .chain(["src/app.blsp".to_string(), "src/helper.blsp".to_string()])
        .collect();
    let args: Vec<&str> = listed.iter().map(|s| s.as_str()).collect();
    let (code, out3) = nest_check_with(&dir, &args, &[]);
    assert_eq!(code, 0, "listed check failed:\n{out3}");
    assert!(
        !replayed(&out3) && loaded(&out3),
        "the listed form should take the cached path:\n{out3}"
    );
    assert!(
        !built_from_source(&out3),
        "the listed check should read the image:\n{out3}"
    );
    assert_eq!(
        to_recheck(&out3),
        0,
        "an unchanged project after a cold build re-checked files:\n{out3}"
    );

    // A flag that changes what a walk does is part of the key: no replay under it.
    let (_, out4) = nest_check_with(&dir, &[], &[("BROOD_NO_IMAGE_SIGS", "1")]);
    assert!(
        !replayed(&out4) && loaded(&out4),
        "a walk flag must defeat the replay:\n{out4}"
    );
}

#[test]
fn an_edit_re_derives_the_edited_file_and_its_dependents_only() {
    let dir = scratch("edit");
    gen_project(&dir, 6);
    nest_check(&dir);
    let (_, warm) = nest_check(&dir);
    assert!(replayed(&warm), "not warm before the edit:\n{warm}");

    // A leaf nobody imports: itself alone. The edit makes the image stale, so this check
    // loads from SOURCE — the other direction of the flip the cache used to fall over.
    write(
        &dir,
        "src/leaf3.blsp",
        "(defmodule leaf3)\n\n(defn leaf3-f (x) (+ x 300))\n(defn leaf3-g (x) (leaf3-f (* x 2)))\n",
    );
    let (code, out) = nest_check(&dir);
    assert_eq!(code, 0, "leaf edit check failed:\n{out}");
    assert!(!replayed(&out), "an edit must not be replayed:\n{out}");
    assert!(
        built_from_source(&out),
        "an edit should rebuild the image:\n{out}"
    );
    assert_eq!(
        to_recheck(&out),
        1,
        "a leaf edit should re-check the leaf alone:\n{out}"
    );

    // A dependency whose ARITY changes: the dependent's verdict must move too — `app` calls
    // `(helper-scale 4)`, which is now an arity error — so both re-derive, and nothing else.
    write(
        &dir,
        "src/helper.blsp",
        "(defmodule helper)\n\n(defn helper-scale (x y) (* x y))\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        !replayed(&out),
        "a dependency edit must not be replayed:\n{out}"
    );
    assert_eq!(
        to_recheck(&out),
        2,
        "a dependency edit should re-check it and its dependent:\n{out}"
    );
    assert_eq!(
        code, 1,
        "the dependent's new arity warning should fail the check:\n{out}"
    );
    assert!(
        out.contains("app.blsp") && out.contains("helper-scale"),
        "the dependent's warning names the call:\n{out}"
    );

    // And once more unchanged: the recorded verdict — warning, exit code and all — replays.
    let (code, out) = nest_check(&dir);
    assert!(
        replayed(&out) && !loaded(&out),
        "unchanged after the edits should replay:\n{out}"
    );
    assert_eq!(
        code, 1,
        "the replayed warning still fails the check:\n{out}"
    );
    assert!(
        out.contains("helper-scale"),
        "the reused verdict names the call:\n{out}"
    );
}

/// KI-186: a listed file outside the source and test trees (`nest check bin/x.blsp`) was
/// keyed by its PATH alone, so an edit to it replayed the previous verdict — here, a clean
/// one over a file that now calls an unbound function. Asserted on the exit code and the
/// warning, the two things a gate reads, not on the key.
#[test]
fn an_edit_to_a_listed_file_outside_the_source_paths_is_not_replayed() {
    let dir = scratch("listed");
    gen_project(&dir, 2);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    write(&dir, "bin/tool.blsp", "(defn tool () (+ 1 2))\n");
    let (code, out) = nest_check_with(&dir, &["bin/tool.blsp"], &[]);
    assert_eq!(code, 0, "the clean tool should check clean:\n{out}");
    let (_, warm) = nest_check_with(&dir, &["bin/tool.blsp"], &[]);
    assert!(
        replayed(&warm),
        "an unchanged listed file should replay:\n{warm}"
    );

    write(
        &dir,
        "bin/tool.blsp",
        "(defn tool () (no-such-function 1 2))\n",
    );
    let (code, out) = nest_check_with(&dir, &["bin/tool.blsp"], &[]);
    assert!(
        !replayed(&out),
        "an edited listed file must not be replayed:\n{out}"
    );
    assert_eq!(
        code, 1,
        "the new unbound call should fail the check:\n{out}"
    );
    assert!(
        out.contains("no-such-function"),
        "the warning names the unbound call:\n{out}"
    );
}

/// An `impl` added in ANOTHER file moves the verdict of the file that declares the ability.
/// `shapes.blsp` calls `(area (circle 2))`; the impl lives in `impls.blsp`, which `shapes`
/// never mentions. The ability checks read the process registries (`*impls*`, `*sealed*`,
/// `*abilities*`, …), and until 2026-10-02 the dependency record observed none of them — so
/// `shapes`' fingerprint (its own mtime, the globals it names) could not move, and the
/// re-check replayed `no impl of area` from the cache while `BROOD_NO_CHECK_CACHE=1` was
/// clean. The registries are observed now, their fact the project's entries.
#[test]
fn an_impl_added_in_another_file_moves_the_cached_verdict() {
    let dir = scratch("impl");
    write(&dir, "project.blsp", "(project\n  :name impl)\n");
    write(
        &dir,
        "src/shapes.blsp",
        "(defmodule shapes)\n(defability Area (area (self) :-> int))\n(defrecord circle (r))\n(defn use-it () (area (circle 2)))\n",
    );
    write(
        &dir,
        "src/impls.blsp",
        "(defmodule impls (:use shapes))\n(defn placeholder () 1)\n",
    );
    let (code, out) = nest_check(&dir);
    assert_eq!(
        code, 1,
        "the missing impl should fail the first check:\n{out}"
    );
    assert!(
        out.contains("no impl of `area`"),
        "the first check names the missing impl:\n{out}"
    );

    write(
        &dir,
        "src/impls.blsp",
        "(defmodule impls (:use shapes))\n(defn placeholder () 1)\n(impl Area shapes/circle (area (c) (* 3 (get c :r))))\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        !out.contains("no impl of `area`"),
        "the impl in another file must reach shapes' cached verdict:\n{out}"
    );
    assert_eq!(code, 0, "the check is clean once the impl exists:\n{out}");
    assert!(
        to_recheck(&out) >= 2,
        "the impl must re-check the file whose verdict it moves:\n{out}"
    );
}

/// A `sig` deleted from a module stops applying after the partial rebuild. The project
/// image's root section carried EVERY declared sig, and the partial rebuild (ADR-419) always
/// restores the root: the edited module was reloaded from source without its `sig`, the old
/// one came back from the root, and the rewritten image kept it — every caller stayed held
/// to a signature no source declared, across every later run.
#[test]
fn a_deleted_sig_stops_applying_after_the_partial_rebuild() {
    let dir = scratch("deleted-sig");
    write(&dir, "project.blsp", "(project\n  :name dsig)\n");
    write(
        &dir,
        "src/lib.blsp",
        "(defmodule lib)\n(sig same (int -> int))\n(defn same (x) x)\n",
    );
    write(
        &dir,
        "src/app.blsp",
        "(defmodule app (:use lib))\n(defn go () (same \"s\"))\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 1 && out.contains("expects int"),
        "the sig holds the call to int:\n{out}"
    );

    write(&dir, "src/lib.blsp", "(defmodule lib)\n(defn same (x) x)\n");
    let (code, out) = nest_check(&dir);
    assert!(
        built_from_source(&out),
        "the edit rebuilds the image:\n{out}"
    );
    assert!(
        code == 0 && !out.contains("expects int"),
        "the deleted sig must not apply:\n{out}"
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 0 && !out.contains("expects int"),
        "nor in the run after, from the rewritten image:\n{out}"
    );
}

/// The nested case: section `web` took sigs by PREFIX, so it carried `web/admin`'s too, and a
/// sig deleted from `web/admin` came back from the kept `web` section on the partial rebuild.
#[test]
fn a_deleted_sig_in_a_nested_module_stops_applying() {
    let dir = scratch("deleted-nested-sig");
    write(&dir, "project.blsp", "(project\n  :name nsig)\n");
    std::fs::create_dir_all(dir.join("src/web")).unwrap();
    write(
        &dir,
        "src/web.blsp",
        "(defmodule web)\n(defn home () :home)\n",
    );
    write(
        &dir,
        "src/web/admin.blsp",
        "(defmodule web/admin)\n(sig same (int -> int))\n(defn same (x) x)\n",
    );
    write(
        &dir,
        "src/app.blsp",
        "(defmodule app (:use web/admin))\n(defn go () (same \"s\"))\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 1 && out.contains("expects int"),
        "the sig holds the call to int:\n{out}"
    );
    write(
        &dir,
        "src/web/admin.blsp",
        "(defmodule web/admin)\n(defn same (x) x)\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 0 && !out.contains("expects int"),
        "the deleted sig must not come back from the kept `web` section:\n{out}"
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 0 && !out.contains("expects int"),
        "nor in the run after:\n{out}"
    );
}

/// A file outside the source paths that calls a project function by its qualified name
/// (`nest check tools/t.blsp`, `(helper/reads …)`) re-derives its verdict when that function's
/// BODY changes what it returns. The fact of `helper/reads` in the file's fingerprint was the
/// bare kind `F`: its definition site is recorded under the project's ROOTED name, and the
/// lookup by the name the script writes found none — so no body edit moved the fingerprint,
/// and the cached `failure would not` warning outlived the cure (womanblend's
/// tools/clip-read.blsp, 2026-12-12). Asserted on the warning, both ways: a cure clears it,
/// and the fault put back brings it back.
#[test]
fn a_body_edit_moves_the_verdict_of_a_script_that_calls_it_qualified() {
    let dir = scratch("qualified-body");
    gen_project(&dir, 1);
    std::fs::create_dir_all(dir.join("tools")).unwrap();
    let raw = "(defmodule helper)\n\n(defn helper-scale (x) (* x 10))\n(defn reads (w) [(string/->number w)])\n";
    let strict = "(defmodule helper)\n\n(defn helper-scale (x) (* x 10))\n(defn strict-number (w) (let (r (string/->number w)) (if (number? r) r (error \"no\"))))\n(defn reads (w) [(strict-number w)])\n";
    write(&dir, "src/helper.blsp", raw);
    write(
        &dir,
        "tools/t.blsp",
        "(defn probe () (> (nth (helper/reads \"1\") 0) 1))\n",
    );
    let (_, out) = nest_check_with(&dir, &["tools/t.blsp"], &[]);
    assert!(
        out.contains("failure"),
        "a raw string/->number result compared should warn:\n{out}"
    );

    write(&dir, "src/helper.blsp", strict);
    let (code, out) = nest_check_with(&dir, &["tools/t.blsp"], &[]);
    assert!(
        !out.contains("failure"),
        "the cured body must clear the script's cached warning:\n{out}"
    );
    assert_eq!(code, 0, "the cured script should check clean:\n{out}");

    write(&dir, "src/helper.blsp", raw);
    let (code, out) = nest_check_with(&dir, &["tools/t.blsp"], &[]);
    assert!(
        out.contains("failure") && code == 1,
        "the fault put back must warn again:\n{out}"
    );
}

// ── after an edit, a verdict the reload cannot have moved is kept unread (ADR-968) ──
//
// `nest check` after an edit loads only the reload, and keeps each cached verdict stamped
// against the image the edit started from unless it observed something the reload moved: a
// global of a reloaded module, a name a load wrote (a `sig` for another module's function
// included), a registry whose project entries changed, or a reloaded module's export set or
// namespace. Every other verdict is stamped afresh. Each case below is a dependency that only
// one of those paths sees; each asserts the warning a gate reads, and was sabotage-verified by
// taking that path out.

/// The `K` of `[check] reuse-test (N to re-check, K kept unread)`; 0 when the run kept none
/// unread (a cold or whole build).
fn kept_unread(output: &str) -> usize {
    output
        .lines()
        .find(|l| l.starts_with("[check] reuse-test ("))
        .and_then(|l| l.split(", ").nth(1))
        .and_then(|rest| rest.split(' ').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

#[test]
fn an_edit_keeps_the_verdicts_it_cannot_move_unread() {
    let dir = scratch("kept-unread");
    gen_project(&dir, 6);
    nest_check(&dir);
    write(
        &dir,
        "src/leaf3.blsp",
        "(defmodule leaf3)\n\n(defn leaf3-f (x) (+ x 300))\n(defn leaf3-g (x) (leaf3-f (* x 2)))\n",
    );
    let (code, out) = nest_check(&dir);
    assert_eq!(code, 0, "leaf edit check failed:\n{out}");
    assert_eq!(to_recheck(&out), 1, "the leaf alone is re-checked:\n{out}");
    assert_eq!(
        kept_unread(&out),
        7,
        "every other verdict is kept without a fact read:\n{out}"
    );
}

/// The caller names the function BARE, through `(:use lib)`: what links its verdict to `lib`
/// is `lib`'s export set, not any name of `lib`'s it recorded.
#[test]
fn a_name_added_to_a_used_module_moves_a_bare_callers_verdict() {
    let dir = scratch("export-moved");
    write(&dir, "project.blsp", "(project\n  :name exm)\n");
    write(&dir, "src/lib.blsp", "(defmodule lib)\n(defn one () 1)\n");
    write(
        &dir,
        "src/app.blsp",
        "(defmodule app (:use lib))\n(defn go () (two))\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 1 && out.contains("two"),
        "the unbound call fails the first check:\n{out}"
    );
    write(
        &dir,
        "src/lib.blsp",
        "(defmodule lib)\n(defn one () 1)\n(defn two () 2)\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 0 && !out.contains("unbound"),
        "the new export must reach the caller's cached verdict:\n{out}"
    );
}

/// `decl` declares the signature of `lib`'s function: an edit to `decl` moves the verdict of
/// a caller that never names `decl`, and `lib`, whose name it is, is not reloaded.
#[test]
fn a_sig_another_module_declares_moves_its_callers_verdict() {
    let dir = scratch("foreign-sig");
    write(&dir, "project.blsp", "(project\n  :name fsig)\n");
    write(&dir, "src/lib.blsp", "(defmodule lib)\n(defn same (x) x)\n");
    write(
        &dir,
        "src/decl.blsp",
        "(defmodule decl (:use lib))\n(sig lib/same (string -> string))\n(defn other () 1)\n",
    );
    write(
        &dir,
        "src/app.blsp",
        "(defmodule app (:use lib))\n(defn go () (lib/same \"s\"))\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 0 && !out.contains("expects"),
        "the string sig takes the string:\n{out}"
    );
    write(
        &dir,
        "src/decl.blsp",
        "(defmodule decl (:use lib))\n(sig lib/same (int -> int))\n(defn other () 1)\n",
    );
    let (code, out) = nest_check(&dir);
    assert!(
        code == 1 && out.contains("expects int"),
        "the sig decl now declares must reach the caller's cached verdict:\n{out}"
    );
}

/// A verdict stamped against an older image than the one this check's load started from is
/// stamped afresh, whatever this reload moved: here a strict check (its own manifest) took
/// the edit and rewrote the image, so the plain check's load reloads nothing.
#[test]
fn a_verdict_from_an_older_image_is_stamped_afresh() {
    let dir = scratch("older-image");
    gen_project(&dir, 2);
    let (code, out) = nest_check(&dir);
    assert_eq!(code, 0, "the first check is clean:\n{out}");
    write(
        &dir,
        "src/helper.blsp",
        "(defmodule helper)\n\n(defn helper-scale (x y) (* x y))\n",
    );
    let (_, strict) = nest_check_with(&dir, &["--strict"], &[]);
    assert!(
        built_from_source(&strict),
        "the strict check takes the edit:\n{strict}"
    );
    let (code, out) = nest_check(&dir);
    assert!(
        !built_from_source(&out),
        "the image is current for the plain check:\n{out}"
    );
    assert!(
        code == 1 && out.contains("helper-scale"),
        "the plain check's verdict for app must not be kept from before the edit:\n{out}"
    );
}

/// The observer is a TEST file, which no reload loads and no module requires: its fresh stamp
/// reads `leaf0`'s facts only if the check materialises `leaf0` first.
#[test]
fn a_comment_edit_keeps_a_test_files_verdict() {
    let dir = scratch("comment-test-file");
    gen_project(&dir, 2);
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    write(
        &dir,
        "tests/probe_test.blsp",
        "(defmodule probe-test (:use test) (:use helper) (:use leaf0))\n\n(describe \"probe\"\n  (test \"scales\" (assert (= 50 (helper-scale (leaf0-f 5))))))\n",
    );
    let (code, out) = nest_check(&dir);
    assert_eq!(code, 0, "the first check is clean:\n{out}");
    write(
        &dir,
        "src/helper.blsp",
        "(defmodule helper)\n\n;; scaled by ten\n(defn helper-scale (x) (* x 10))\n",
    );
    let (code, out) = nest_check(&dir);
    assert_eq!(code, 0, "the comment edit is clean:\n{out}");
    assert_eq!(
        to_recheck(&out),
        1,
        "a comment edit re-checks the edited file alone, not the test that calls it:\n{out}"
    );
}

/// KI-424: `decl` declares the sig of `lib`'s function. Filed by the name, `lib`'s image section
/// carried it, so a partial rebuild that reloaded `decl` and kept `lib` restored the sig `decl`
/// declared before the edit — over the one it declares now, and after it stopped declaring one.
fn foreign_sig_project(tag: &str, sig: &str) -> PathBuf {
    let dir = scratch(tag);
    write(&dir, "project.blsp", "(project\n  :name dsig)\n");
    write(&dir, "src/lib.blsp", "(defmodule lib)\n(defn same (x) x)\n");
    write_decl(&dir, sig);
    write(
        &dir,
        "src/app.blsp",
        "(defmodule app (:use lib))\n(defn go () (lib/same \"s\"))\n",
    );
    dir
}

fn write_decl(dir: &Path, sig: &str) {
    write(
        dir,
        "src/decl.blsp",
        // Loads `lib` and imports nothing, so dropping the sig leaves no unused import.
        &format!("(defmodule decl (:load lib))\n{sig}(defn other () 1)\n"),
    );
}

/// Through the cache: deleting the sig writes nothing a reload's journal sees, so only the
/// project record's foreign sigs say `app`'s verdict moved.
#[test]
fn a_deleted_sig_another_module_declared_moves_its_callers_verdict() {
    let dir = foreign_sig_project("foreign-sig-deleted", "(sig lib/same (int -> int))\n");
    let (code, out) = nest_check(&dir);
    assert!(
        code == 1 && out.contains("expects int"),
        "decl's int sig holds the call:\n{out}"
    );
    write_decl(&dir, "");
    let (code, out) = nest_check(&dir);
    assert!(
        built_from_source(&out) && code == 0 && !out.contains("expects"),
        "no sig applies once decl declares none:\n{out}"
    );
}

/// Without the cache, every fact read in a fully loaded heap: the sig comes from `decl`'s
/// section and load, never `lib`'s.
#[test]
fn a_sig_another_module_declares_goes_with_its_declarer() {
    let uncached = [("BROOD_NO_CHECK_CACHE", "1")];
    let dir = foreign_sig_project("foreign-sig-uncached", "(sig lib/same (int -> int))\n");
    let (code, out) = nest_check_with(&dir, &[], &uncached);
    assert!(
        code == 1 && out.contains("expects int"),
        "decl's int sig holds the call:\n{out}"
    );
    write_decl(&dir, "(sig lib/same (string -> string))\n");
    let (code, out) = nest_check_with(&dir, &[], &uncached);
    assert!(
        built_from_source(&out) && code == 0 && !out.contains("expects"),
        "the string sig decl declares now must replace the int one:\n{out}"
    );
    write_decl(&dir, "");
    let (code, out) = nest_check_with(&dir, &[], &uncached);
    assert!(
        built_from_source(&out) && code == 0 && !out.contains("expects"),
        "no sig applies once decl declares none:\n{out}"
    );
}

/// A file outside the source tree that uses a module beside it, which is found only through the
/// directory `nest` is started in (KI-494). `check` runs there, or at the root.
fn gen_neighbours(tag: &str) -> PathBuf {
    let dir = scratch(tag);
    gen_project(&dir, 2);
    std::fs::create_dir_all(dir.join("tools")).unwrap();
    write(
        &dir,
        "tools/near.blsp",
        "(defmodule near)\n\n(defn near-one () 1)\n",
    );
    write(
        &dir,
        "tools/uses.blsp",
        "(defmodule uses (:use near))\n\n(defn go () (near-one))\n",
    );
    dir
}

/// The verdict of `tools/uses.blsp` from `from`. Every run shares the project's one cache.
fn check_uses(dir: &Path, from: &str) -> String {
    let cache = dir.join(".cache");
    let env = [("XDG_CACHE_HOME", cache.to_str().unwrap())];
    let file = dir.join("tools/uses.blsp");
    nest_check_with(&dir.join(from), &[file.to_str().unwrap()], &env).1
}

const NEAR_ONE_UNBOUND: &str = "unbound symbol: near-one";

#[test]
fn a_verdict_from_one_directory_is_not_replayed_in_another() {
    let dir = gen_neighbours("elsewhere");
    for from in ["tools", ".", "tools", "."] {
        let printed = check_uses(&dir, from);
        assert_eq!(
            printed.contains(NEAR_ONE_UNBOUND),
            from == ".",
            "from `{from}`, where the module is {}found:\n{printed}",
            if from == "." { "not " } else { "" }
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_edit_to_a_module_outside_the_project_is_seen() {
    let dir = gen_neighbours("neighbour-edit");
    assert!(!check_uses(&dir, "tools").contains(NEAR_ONE_UNBOUND));
    write(
        &dir,
        "tools/near.blsp",
        "(defmodule near)\n\n(defn near-two () 1)\n",
    );
    let printed = check_uses(&dir, "tools");
    assert!(
        printed.contains(NEAR_ONE_UNBOUND),
        "the function was renamed away:\n{printed}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// …and a listed file that uses only the project's and bundled modules is kept, as is a file that
/// requires a module by a name it computes.
#[test]
fn a_listed_file_that_uses_nothing_outside_is_still_replayed() {
    let dir = gen_neighbours("inside");
    write(
        &dir,
        "tools/uses.blsp",
        "(defmodule uses (:use seq :only [find]))\n\n(defn go () (find [1] int?))\n",
    );
    write(
        &dir,
        "src/computes.blsp",
        "(defmodule computes)\n\n(defn load-it (chosen) (require-one chosen))\n",
    );
    check_uses(&dir, "tools");
    // the second run stamps what the first built the image for; the third has it all
    check_uses(&dir, "tools");
    let third = check_uses(&dir, "tools");
    assert!(replayed(&third), "the listed file:\n{third}");
    // the whole project, whose `computes` reads as requiring a module called `chosen`
    nest_check(&dir);
    nest_check(&dir);
    let (_, third) = nest_check(&dir);
    assert!(replayed(&third), "the project:\n{third}");
    let _ = std::fs::remove_dir_all(&dir);
}
