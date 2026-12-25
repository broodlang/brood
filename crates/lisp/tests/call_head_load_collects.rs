//! **A module first reached by a qualified call loads with the collector running** (KI-445).
//!
//! `(module/name …)` loads its module while the form that says it is compiled. The load used
//! to run inside the macro expansion, which blocks collection, so the module and all it
//! loaded in turn kept every byte of their garbage: a project whose modules reach each other
//! by qualified calls held gigabytes at once where the same modules reached by `:use` held a
//! hundred megabytes, and `nest test -j1` died at its memory limit building the image.
//!
//! The module here makes garbage as it loads and notes how many collections ran meanwhile.
//! Each case reaches one of its own, for a module loads once.

use std::path::PathBuf;

use brood::Interp;

/// A runtime with a load path of its own holding one module, `name`, and that directory.
fn runtime_with_module(name: &str) -> (Interp, PathBuf) {
    let directory = std::env::temp_dir().join(format!("brood-ki445-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create the scratch directory");
    std::fs::write(
        directory.join(format!("{name}.blsp")),
        format!(
            "(defmodule {name})\n\
             (def- collections-before (get (dev/gc-stats) :collections))\n\
             (defn- churn (rounds total)\n\
             \x20 (if (= rounds 0)\n\
             \x20   total\n\
             \x20   (churn (- rounds 1) (+ total (count (map (range 200) inc))))))\n\
             (def- churned (churn 2000 0))\n\
             (def- collections-while-loading\n\
             \x20 (- (get (dev/gc-stats) :collections) collections-before))\n\
             (defn collected? () (> collections-while-loading 0))\n"
        ),
    )
    .expect("write the module");
    let mut interp = Interp::new();
    evaluate(
        &mut interp,
        &format!("(do (reflect/add-load-path {directory:?}) nil)"),
    );
    // `dev` loaded beforehand, so its own load is not what is counted.
    evaluate(&mut interp, "(do (dev/gc-stats) nil)");
    (interp, directory)
}

fn evaluate(interp: &mut Interp, source: &str) -> String {
    let value = interp
        .eval_str(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    interp.print(value)
}

fn assert_collects(name: &str, source: &str) {
    let (mut interp, directory) = runtime_with_module(name);
    let answer = evaluate(&mut interp, source);
    let _ = std::fs::remove_dir_all(&directory);
    assert_eq!(
        answer, "true",
        "{source}: nothing was collected while the module loaded"
    );
}

#[test]
fn a_module_a_call_names_collects_while_it_loads() {
    assert_collects("bulkyplain", "(bulkyplain/collected?)");
}

#[test]
fn so_does_one_called_deep_in_a_definition() {
    assert_collects(
        "bulkynested",
        "(do (defn ask () (when true (let (answer (bulkynested/collected?)) [answer]))) (first (ask)))",
    );
}

/// What only looks like a call loads nothing: expansion never loaded these either, and a
/// load here could close a cycle between two modules that is not there.
#[test]
fn what_is_no_call_loads_nothing() {
    let (mut interp, directory) = runtime_with_module("bulkyunused");
    for source in [
        "(def quoted '(bulkyunused/collected? 1))",
        "(def template `(bulkyunused/collected? 1))",
        "(sig pick ((bulkyunused/collected? int) -> int))",
        "(defn pick (number:int -> int) number)",
    ] {
        evaluate(&mut interp, source);
    }
    let loaded = evaluate(&mut interp, "(contains? *features* \"bulkyunused\")");
    let _ = std::fs::remove_dir_all(&directory);
    assert_eq!(loaded, "false");
}
