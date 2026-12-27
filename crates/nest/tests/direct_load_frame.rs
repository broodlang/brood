//! **A directly loaded module file behaves as a required one does — and is scoped to the
//! isolate that loaded it** (KI-170's frame, and the two things it broke on landing).
//!
//! KI-170 wrapped a direct `reflect/load` of a `defmodule` file in the ADR-344 staging frame
//! so its provide and its definitions publish in one journalled write. Two consequences the
//! first cut missed, both red on CI at `c8c58c41`:
//!
//! 1. The journal replayed the file's own defs over its OWN isolate's restore, so every test
//!    file's top-level def leaked into the next file (`nest::named_files_scoped`,
//!    `bare_names_test`). A direct frame's journal entries now carry a `direct` tag: replayed
//!    for a bystander's restore (the window KI-170 closes), discarded — and dropped from the
//!    journal — by the loading isolate's own.
//! 2. A staged REGISTRY op bumped `version` but not `code_epoch`, so a compiled arm that had
//!    read the registry through a `GlobalIc` kept serving the earlier map: the second
//!    `defmulti` of a file was invisible to its `defmethod` ("no `(defmulti mm-cmp …)` is in
//!    scope"), deterministically, through the scoped runner. A `require`d module of that
//!    shape had the same latent bug.
//!
//! Both are pinned through the real entry point — `nest test` over two files, the scoped
//! runner's direct load — because a bare `reflect/load` or `brood --test` takes neither path.

use std::process::Command;

#[test]
fn a_directly_loaded_file_sees_its_second_ability_and_does_not_leak_into_the_next_file() {
    let dir = std::env::temp_dir().join(format!("brood-direct-load-frame-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // File A: two abilities, an impl registered between them — the epoch shape — and
    // a top-level def that must NOT reach file B.
    std::fs::write(
        dir.join("aa_multi_test.blsp"),
        "(defmodule aa-multi-test (:use test))\n\
         (defability DlfA :dispatch [0 1] :mirror :same (dlf-a (left right)))\n\
         (impl DlfA [:int :string] (dlf-a (n s) (str n s)))\n\
         (defability DlfB :dispatch [0 1] :mirror :negated (dlf-b (left right)))\n\
         (impl DlfB [:int :string] (dlf-b (n s) 1))\n\
         (def dlf-leak-probe 1)\n\
         (describe \"a\"\n\
           (test \"both abilities dispatch\"\n\
             (assert= \"1x\" (dlf-a 1 \"x\"))\n\
             (assert= -1 (dlf-b \"x\" 1))))\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("zz_scope_test.blsp"),
        "(defmodule zz-scope-test (:use test))\n\
         (describe \"b\"\n\
           (test \"does not see file a's top-level def\"\n\
             (is (not (bound? 'aa-multi-test/dlf-leak-probe)))))\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .current_dir(&dir)
        .env("BROOD_NO_CRASH_REPORT", "1")
        .args(["test", "aa_multi_test.blsp", "zz_scope_test.blsp"])
        .output()
        .expect("run nest test");
    let _ = std::fs::remove_dir_all(&dir);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("2 tests, 2 passed"),
        "the scoped runner over the two files:\n{text}"
    );
}

/// 3. A module a directly loaded file requires AFTER its own `defmodule` has provided itself
///    is a runtime-wide load, not the file's. The file's frame holds a view of `*features*`
///    from that first provide, and the nested load's `provide` used to be routed into the
///    frame holding any staged binding of the registry — so the file's own restore discarded
///    it, and the next file found the module's bindings live but `*features*` not listing it
///    (`lazy_load_test`'s macro-head case after `registry_test`, under the stdlib image).
///    The file also sees the nested provide while it is still loading.
#[test]
fn a_module_required_by_a_directly_loaded_file_stays_provided_for_the_next_file() {
    let dir =
        std::env::temp_dir().join(format!("brood-direct-load-provide-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("aa_require_test.blsp"),
        "(defmodule aa-require-test (:use test))\n\
         (def dlf-seen (do (require-one 'telemetry) (contains? *features* \"telemetry\")))\n\
         (describe \"a\"\n\
           (test \"sees the nested provide while loading\" (is dlf-seen)))\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("zz_provided_test.blsp"),
        "(defmodule zz-provided-test (:use test))\n\
         (describe \"b\"\n\
           (test \"the module file a required is still provided\"\n\
             (is (contains? *features* \"telemetry\"))))\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .current_dir(&dir)
        .env("BROOD_NO_CRASH_REPORT", "1")
        .args(["test", "aa_require_test.blsp", "zz_provided_test.blsp"])
        .output()
        .expect("run nest test");
    let _ = std::fs::remove_dir_all(&dir);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("2 tests, 2 passed"),
        "the scoped runner over the two files:\n{text}"
    );
}
