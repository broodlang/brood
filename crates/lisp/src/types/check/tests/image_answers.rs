//! What the checker works out about an IMAGE function is kept for the run
//! (`sigs::summaries`), across every file a thread checks. These pin the three ways a kept
//! answer could make one file's verdict depend on another's: an answer shaped by the file
//! that asked first, a reused answer that leaves out of a file's dependency record what it
//! read, and an answer that outlives the definition it describes.

use super::*;
use crate::core::heap::Heap;
use crate::core::value::EnvId;

/// A heap sharing `interp`'s runtime, as each file of a `nest check` run gets.
fn file_heap(interp: &crate::Interp) -> Heap {
    let mut heap = Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
    heap.set_global(EnvId::GLOBAL);
    heap
}

/// The signature the checker gives `name` in the file `src`.
fn signature_in(interp: &crate::Interp, src: &str, name: &str) -> String {
    let mut heap = file_heap(interp);
    let forms = reader::read_all(&mut heap, src).expect("parse");
    super::file_signatures(&mut heap, &forms)
        .into_iter()
        .find(|signature| signature.name == name)
        .map(|signature| signature.sig.to_string())
        .unwrap_or_else(|| panic!("no signature for {name}"))
}

/// The dependency record of checking the file `src`, rendered.
fn dependencies_of(interp: &crate::Interp, src: &str) -> String {
    let mut heap = file_heap(interp);
    let forms = reader::read_all(&mut heap, src).expect("parse");
    let (_, keys) = check_file_with_deps(&mut heap, &forms);
    crate::syntax::printer::print(&heap, keys)
}

const COMPARES: &str = "(defn image-probe-less (a b) (< a b))";
const USES_IT: &str = "(defmodule probe-plain)
(defn use-it (x) (image-probe-less x 1))";

#[test]
fn an_image_answer_does_not_carry_one_files_operator_domains_into_the_next() {
    // `image-probe-less`'s signature reads `<`'s domain, which is each file's own view of
    // the registry (ADR-299): `ordered` in a file that requires `datetime`, plain `number`
    // in one that does not. Kept for the run, the first file's answer must not answer for
    // the second.
    let mut fresh = crate::Interp::new();
    fresh.eval_str(COMPARES).expect("defn");
    let alone = signature_in(&fresh, USES_IT, "probe-plain/use-it");
    assert!(
        alone.starts_with("(number"),
        "a file that requires nothing compares numbers: {alone}"
    );

    let mut interp = crate::Interp::new();
    interp.eval_str(COMPARES).expect("defn");
    let first = signature_in(
        &interp,
        "(defmodule probe-dated (:use datetime))
(defn warm (x) (image-probe-less x 1))",
        "probe-dated/warm",
    );
    assert!(
        first.starts_with("(ordered"),
        "the file that requires `datetime` compares its records too: {first}"
    );
    assert_eq!(
        signature_in(&interp, USES_IT, "probe-plain/use-it"),
        alone,
        "the earlier file's operator domains leaked into this one through a kept answer"
    );
}

#[test]
fn a_reused_image_answer_records_what_it_read_in_every_file() {
    // `probe-outer`'s inferred signature reads `probe-inner`. The second file finds the
    // answer kept — and its dependency record must still name `probe-inner`, or an edit of
    // it would leave the second file's cached verdict standing.
    let mut interp = crate::Interp::new();
    interp
        .eval_str("(defn probe-inner (x) (+ x 1))")
        .expect("defn");
    interp
        .eval_str("(defn probe-outer (x) (probe-inner x))")
        .expect("defn");
    let first = dependencies_of(&interp, "(defn first-user (x) (probe-outer x))");
    assert!(first.contains("probe-inner"), "{first}");
    let second = dependencies_of(&interp, "(defn second-user (x) (probe-outer x))");
    assert!(
        second.contains("probe-inner"),
        "the kept answer's reads are missing from the second file's record: {second}"
    );
}

#[test]
fn redefining_an_image_function_drops_its_kept_answers() {
    let mut interp = crate::Interp::new();
    interp
        .eval_str("(defn probe-redefined (x) 1)")
        .expect("defn");
    let src = "(defmodule probe-user)
(defn use-it (x) (probe-redefined x))";
    let before = signature_in(&interp, src, "probe-user/use-it");
    assert!(before.ends_with("-> 1"), "{before}");
    interp
        .eval_str("(defn probe-redefined (x) \"s\")")
        .expect("redefine");
    let after = signature_in(&interp, src, "probe-user/use-it");
    assert!(
        after.ends_with("-> \"s\"") || after.ends_with("-> string"),
        "the answer about the old definition outlived it: {after}"
    );
}

#[test]
fn an_image_answer_sees_the_records_its_module_declares() {
    // `make-buffer` builds an `editor/buffer/buffer`, whose constructor's declared fields name
    // the module's own types (`rope`). Worked out with none of the file's view of the image
    // (no records, no aliases), the result read as a bare map, and handing it to a function
    // declared to take a buffer warned — as bedit's `pool.blsp` did.
    let interp = crate::Interp::new();
    let mut heap = file_heap(&interp);
    let src = "(defmodule probe-buffers (:use editor/buffer))
(sig takes (editor/buffer/buffer -> int))
(defn takes (buffer) (buffer-point buffer))
(defn loading (path name &optional (mark :file-loading))
  (assoc (set-read-only (make-buffer \"x\" name) true) mark path))
(defn use-it (path) (takes (loading path \"n\")))";
    let forms = reader::read_all(&mut heap, src).expect("parse");
    let warnings: Vec<String> = check_file_mode(&mut heap, &forms, &[], false)
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.contains("argument 1 expects")),
        "{warnings:?}"
    );
}

#[test]
fn a_chain_longer_than_the_working_cap_is_answered_in_full_in_each_files_view() {
    // A chain of image functions ending in `<`, whose domain is each file's own view (ADR-299).
    // The first file works the chain out callees-first and keeps its answers for its view. A
    // second file with another view holds none of them: when its components counted as
    // prepared for the run, the second file worked the chain out each link inside its caller,
    // past `MAX_WORKING` deep, and its innermost link was refused (2026-12-12). Prepared per
    // file, the second file answers callees-first too, as it does checked alone.
    const LINKS: usize = 24;
    let mut chain = String::from("(defn deep-view-link-0 (a b) (< a b))");
    for index in 1..LINKS {
        let previous = index - 1;
        chain.push_str(&format!(
            "\n(defn deep-view-link-{index} (a b) (deep-view-link-{previous} a b))"
        ));
    }
    let last = LINKS - 1;
    let plain_file =
        format!("(defmodule probe-deep-plain)\n(defn use-it (x) (deep-view-link-{last} x 1))");

    let mut fresh = crate::Interp::new();
    fresh.eval_str(&chain).expect("defns");
    let alone = signature_in(&fresh, &plain_file, "probe-deep-plain/use-it");
    assert!(
        alone.starts_with("(number"),
        "checked alone, the plain file reads the whole chain down to `<`: {alone}"
    );

    let mut interp = crate::Interp::new();
    interp.eval_str(&chain).expect("defns");
    let dated = signature_in(
        &interp,
        &format!(
            "(defmodule probe-deep-dated (:use datetime))\n(defn warm (x) (deep-view-link-{last} x 1))"
        ),
        "probe-deep-dated/warm",
    );
    assert!(
        dated.starts_with("(ordered"),
        "the dated file's view: {dated}"
    );
    assert_eq!(
        signature_in(&interp, &plain_file, "probe-deep-plain/use-it"),
        alone,
        "after another file's view, the chain was not answered in full"
    );
}
