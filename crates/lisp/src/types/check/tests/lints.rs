//! The advisory lints: literal misuse of primitives, unused bindings, error-testing forms, unbound symbols in literals, reversed argument order.

use super::*;

#[test]
fn a_named_let_is_linted_as_the_loop_it_is() {
    // a target no round reads, reported once
    assert_eq!(
        file_warnings("(let go (index 0 other 1) (if (= index 3) 1 (go (inc index) 2)))"),
        ["unused loop binding: other"],
    );
    // a target spelled like a form is a binder, not that form's head
    assert_eq!(
        file_warnings("(let go (match 0) (if (= match 3) match (go (inc match))))"),
        [""; 0],
    );
    // the loop's own name, and a target's, are locals to the guard lint
    for loop_form in [
        "(let send (index 0) (match index (seen :when (send seen) seen) (_ 1)))",
        "(let go (send 0) (match send (seen :when (send seen) seen) (_ 1)))",
    ] {
        let warnings = file_warnings(loop_form);
        assert!(
            warnings.iter().all(|warning| !warning.contains("guard")),
            "{loop_form} gave {warnings:?}"
        );
    }
}

#[test]
fn unused_let_binding_lint() {
    // Basic unused binding — warned.
    let w = file_warnings("(let (x 1) 2)");
    assert!(
        w.iter()
            .any(|s| s.contains("unused let binding") && s.contains('x')),
        "expected unused-binding warning for x, got {w:?}"
    );
    // Binding used in body — silent.
    assert!(
        file_warnings("(let (x 1) x)").is_empty(),
        "used binding should be silent"
    );
    // Binding used in subsequent binding RHS — silent.
    assert!(
        file_warnings("(let (x 1 y (+ x 1)) y)").is_empty(),
        "x used by y's RHS should be silent"
    );
    // Only one of two is unused.
    let w = file_warnings("(let (x 1 y 2) x)");
    assert!(
        w.iter()
            .any(|s| s.contains("unused let binding") && s.contains('y')),
        "y should be flagged unused, got {w:?}"
    );
    assert!(
        w.iter().all(|s| !s.contains('x') || !s.contains("unused")),
        "x should not be flagged, got {w:?}"
    );
    // `_`-prefixed names are exempt.
    assert!(
        file_warnings("(let (_x 1) 2)").is_empty(),
        "_x should be exempt from unused-binding lint"
    );
    // Gensym temporaries (`<prefix>__<n>`) are exempt: a macro expansion can
    // attach its call-site position to the generated `let`, so the name — not
    // the position — is the reliable "compiler-generated" signal.
    assert!(
        file_warnings("(let (m__1380 1) 2)").is_empty(),
        "gensym-named binding should be exempt from unused-binding lint"
    );
    // …but a hand-written name that merely contains `__` (no trailing digits)
    // is still linted.
    assert!(
        file_warnings("(let (my__thing 1) 2)")
            .iter()
            .any(|s| s.contains("unused let binding")),
        "a non-gensym `__` name should still be flagged"
    );
    // match pattern variables lower to compiler-generated lets the main lint exempts; the
    // surface pass reports them as written, once each, and `_`-prefixing silences them
    assert_eq!(
        file_warnings("(match (list 1 2) ([a b] :vec) (_ :other))"),
        ["unused pattern binding: a", "unused pattern binding: b"],
    );
    assert!(
        file_warnings("(match (list 1 2) ([_a _b] :vec) (_ :other))").is_empty(),
        "`_`-prefixed match pattern variables are exempt"
    );
    // A binder list is data, not a call: a local named after a binding form, first in the
    // list, was read as that form, and the expression after it reported as its binder.
    assert!(
        file_warnings("(fn (m) (let (match (get m :a) match (if m 1 2)) match))").is_empty(),
        "a let whose first local is `match` is not a match form"
    );
    assert!(
        file_warnings("(fn (catch e) (list catch e))").is_empty(),
        "a parameter list beginning with `catch` is not a catch form"
    );
    // …while what the list evaluates is still walked.
    assert_eq!(
        file_warnings("(let (f (fn (a b) a)) (f 1 2))"),
        ["unused parameter: b"],
    );
    // Nested let: inner binding used only in inner body.
    assert!(
        file_warnings("(let (x 1) (let (y x) y))").is_empty(),
        "nested let: both x and y are used"
    );
    // letrec: mutual recursion keeps both used.
    assert!(
        file_warnings("(letrec (f (fn (n) (if (= n 0) 1 (g (- n 1)))) g (fn (n) (f n))) (f 5))")
            .is_empty(),
        "letrec mutual recursion: both f and g are used"
    );
    // Binding used only inside a map literal — silent. Map literals are
    // heap maps, not pairs, so the occurrence scan must descend into their
    // keys and values too (regression: the editor's `{:start s :end e}`
    // edit forms were all falsely flagged unused).
    assert!(
        file_warnings("(let (s 1) {:start s})").is_empty(),
        "binding used as a map value should be silent"
    );
    assert!(
        file_warnings("(let (k :a) {k 1})").is_empty(),
        "binding used as a map key should be silent"
    );
    // …and a binding used only inside a closure that is itself a map value
    // (the minibuffer `:on-complete (fn …)` pattern).
    assert!(
        file_warnings("(let (p 1) {:on-complete (fn (x) (+ x p))})").is_empty(),
        "binding captured by a closure inside a map should be silent"
    );
    // A set literal evaluates its elements as a map literal does (a writer set handed to
    // `registry/written-by`, `#{file}`, read as an unused `file`).
    assert!(
        file_warnings("(let (x 1) #{x})").is_empty(),
        "binding used as a set element should be silent"
    );
    // The map descent must not mask genuine dead bindings.
    let w = file_warnings("(let (s 1) {:start 2})");
    assert!(
        w.iter()
            .any(|s| s.contains("unused let binding") && s.contains('s')),
        "s unused even though a map literal is present, got {w:?}"
    );
}

#[test]
fn curated_equality_and_string_sigs() {
    // = / not= are multi-arm closures; pin bool result so numeric sinks catch it.
    assert!(
        warnings("(+ 1 (= x y))")
            .iter()
            .any(|w| w.contains('+') && w.contains("bool"))
    );
    assert!(
        warnings("(+ 1 (not= x y))")
            .iter()
            .any(|w| w.contains('+') && w.contains("bool"))
    );
    // string/->symbol requires a string.
    assert!(
        warnings("(string/->symbol 99)")
            .iter()
            .any(|w| w.contains("string/->symbol") && w.contains("string"))
    );
    // String predicates require string args.
    for f in ["string/starts-with?", "string/ends-with?"] {
        assert!(
            warnings(&format!("({f} 5 \"x\")"))
                .iter()
                .any(|w| w.contains(f) && w.contains("string")),
            "{f}: expected string-domain warning"
        );
    }
    assert!(
        warnings("(string/blank? 0)")
            .iter()
            .any(|w| w.contains("string/blank?") && w.contains("string"))
    );
    // String transforms require string args and return strings.
    for f in ["string/trim", "string/trim-left", "string/trim-right"] {
        assert!(
            warnings(&format!("({f} 5)"))
                .iter()
                .any(|w| w.contains(f) && w.contains("string")),
            "{f}: expected string-domain warning"
        );
        // Result is string — safe to pass to string-length.
        assert!(
            warnings(&format!("(%string-length ({f} s))")).is_empty(),
            "{f}: result should type as string"
        );
    }
    assert!(
        warnings("(string/replace 5 \"a\" \"b\")")
            .iter()
            .any(|w| w.contains("string/replace") && w.contains("string"))
    );
    assert!(
        warnings("(string/repeat 3 5)")
            .iter()
            .any(|w| w.contains("string/repeat") && w.contains("string"))
    );
    assert!(
        warnings("(string/format 5 \"extra\")")
            .iter()
            .any(|w| w.contains("format") && w.contains("string"))
    );
    // format returns a string.
    assert!(warnings("(%string-length (string/format \"hi %s\" x))").is_empty());
    // index-of and string/last-index-of return an int or nil: adding to one may be right.
    // (The curated `last-index-of` entry is keyed qualified; the bare name is unbound.)
    assert!(warnings("(+ 1 (index-of coll x))").is_empty());
    assert!(warnings("(+ 1 (string/last-index-of s needle))").is_empty());
    // Correct uses stay silent.
    for ok in [
        "(= 1 2)",
        "(not= x y)",
        "(string/starts-with? s \"pre\")",
        "(string/ends-with? s \".blsp\")",
        "(string/trim s)",
        "(string/replace s \"a\" \"b\")",
    ] {
        assert!(
            warnings(ok).iter().all(|w| !w.contains("expects")),
            "{ok} should be silent: {:?}",
            warnings(ok)
        );
    }
}

#[test]
fn skips_error_testing_forms() {
    // `try` and the error-asserting helpers deliberately exercise failures,
    // so misuse inside them is not flagged.
    assert!(warnings("(try (first 5) (catch e e))").is_empty());
    assert!(warnings("(error-of (first 5))").is_empty());
    assert!(warnings("(assert-error (first 5))").is_empty());
    // ...but a sibling form outside the skipped one is still checked.
    assert!(!warnings("(do (first 5) (try (first 6) (catch e e)))").is_empty());
}

/// KI-67. An error-testing form suppresses *misuse* — that is what it is for —
/// but an **unbound symbol** inside one is a dead call site, not the failure
/// under test. Skipping the body outright let a rename wave ship a broken `try`
/// with every gate green: hive's spool write was
/// `(try (bytes/append path piece) (catch e …))`, the callee was renamed to
/// `file/spit-bytes-append`, `nest check` said nothing, and every upload broke.
#[test]
fn unbound_inside_an_error_testing_form_is_still_flagged() {
    for src in [
        "(try (definitely-not-bound 1) (catch e e))",
        "(error-of (definitely-not-bound 1))",
        "(assert-error (definitely-not-bound 1))",
        // nested one level down, not just in head position
        "(try (first (definitely-not-bound 1)) (catch e e))",
    ] {
        let w = warnings(src);
        assert!(
            w.iter()
                .any(|m| m.contains("unbound symbol: definitely-not-bound")),
            "{src} should flag the unbound name, got {w:?}"
        );
    }
}

/// KI-71 — a **reversed-args rename** is the one rename mistake with no natural gate: the
/// arity is unchanged and no name is unbound, so `nest check` is silent and the wrong answer
/// surfaces somewhere else entirely (`seq/remove-nth` moving its index read as seven
/// unrelated buffer-lifecycle failures downstream). A declared `sig` is what makes it
/// visible, and the index/collection functions in `std/seq.blsp` now carry one.
///
/// Argument types are precise on purpose and the return is `any`: the reversal is an
/// ARGUMENT mistake, and a too-narrow return would false-positive at every call site.
#[test]
fn a_reversed_index_and_collection_call_is_flagged() {
    // Data-first (ADR-308): the COLLECTION comes first, so an index-first call is the
    // reversal.
    for (src, fname) in [
        ("(seq/remove-nth 1 [1 2 3])", "remove-nth"),
        ("(seq/take-last 2 (list 1 2 3))", "take-last"),
        ("(seq/chunk-every 2 [1 2 3 4])", "chunk-every"),
        ("(seq/split-at 1 [1 2 3])", "split-at"),
    ] {
        let w = warnings_with(&["seq"], src);
        assert!(
            w.iter()
                .any(|m| m.contains(fname) && m.contains("argument 1 expects seqable")),
            "{src} reverses index and collection and should be flagged, got {w:?}"
        );
    }
}

/// The false-positive half: the CORRECT (collection-first) order must stay silent, and so
/// must a call whose
/// arguments are untyped locals — the checker only knows a param's type when something
/// says so, and guessing would make these sigs unusable.
#[test]
fn the_correct_collection_first_order_stays_silent() {
    for src in [
        "(seq/remove-nth [1 2 3] 1)",
        "(seq/take-last (list 1 2 3) 2)",
        "(seq/chunk-every [1 2 3 4] 2)",
        "(seq/split-at [1 2 3] 1)",
        "(fn (coll i) (seq/remove-nth coll i))",
    ] {
        assert!(
            warnings_with(&["seq"], src).is_empty(),
            "{src} is correct and should be silent, got {:?}",
            warnings_with(&["seq"], src)
        );
    }
}

/// KI-70 — every expression nested inside a vector or map LITERAL must reach the lints;
/// hiccup-shaped code is written entirely that way.
#[test]
fn unbound_inside_a_vector_or_map_literal_is_flagged() {
    for src in [
        "[:tag (definitely-not-bound 1)]",            // vector literal
        "{:k (definitely-not-bound 1)}",              // map literal
        "{(definitely-not-bound 1) :v}",              // map literal, KEY position
        "[:tag {:k (definitely-not-bound 1)}]",       // map inside a vector
        "[:tag {:k (str (definitely-not-bound 1))}]", // the shape found in the wild
        "[[[(definitely-not-bound 1)]]]",             // nested vectors
    ] {
        let w = warnings(src);
        assert!(
            w.iter()
                .any(|m| m.contains("unbound symbol: definitely-not-bound")),
            "{src} should flag the unbound name, got {w:?}"
        );
    }
}

/// The false-positive half of KI-70. Descending into literals must not start
/// reading DATA as code: `quote`/`quasiquote` stop the walk before their contents
/// are ever handed down, and the checker runs on macroexpanded forms, so a `match`
/// pattern vector has already become `let`/`if` binders by the time we get here.
#[test]
fn descending_into_a_literal_does_not_read_data_as_code() {
    for src in [
        "'[a b c]",                                   // quoted vector of bare symbols
        "'{:k v}",                                    // quoted map
        "(quote [definitely-not-bound])",             // explicit quote
        "(match [1 2] ([a b] (+ a b)) (_ 0))",        // pattern binders, post-expansion
        "(let (xs [1 2 3]) (map xs (fn (n) [n n])))", // ordinary literal use
    ] {
        assert!(
            warnings(src).is_empty(),
            "{src} should stay silent, got {:?}",
            warnings(src)
        );
    }
}

/// The other half of KI-67: everything that is *not* an unbound symbol stays
/// suppressed inside an error-testing form. Filtering happens at the collection
/// point, so a lint added later is suppressed here by default — which is the
/// right default for a form whose purpose is to exercise a failure.
#[test]
fn only_unbound_survives_an_error_testing_form() {
    for src in [
        "(error-of (cons 1))",               // arity
        "(try (first 5) (catch e e))",       // type misuse
        "(assert-error (%string-length 5))", // sig mismatch
    ] {
        assert!(
            warnings(src).is_empty(),
            "{src} should stay silent, got {:?}",
            warnings(src)
        );
    }
}

/// A test that really does assert on an unbound name opts out explicitly.
#[test]
fn check_allow_unbound_still_silences_an_error_testing_body() {
    assert!(
        warnings("(check-allow :unbound (try (definitely-not-bound 1) (catch e e)))").is_empty()
    );
}

/// `:generated` is the compiler's marker for a copy of code it checks elsewhere (the
/// linear-map rewrite's unrewritten loop, ADR-360): the subtree is not walked at all.
/// Pinned against a body every other category would still lint — an unbound name and a
/// wrong-typed argument — so the skip is the whole subtree, not one lint's suppression.
#[test]
fn check_allow_generated_skips_the_subtree_entirely() {
    let body = "(do (definitely-not-bound 1) (math/abs \"s\"))";
    assert!(
        !warnings(body).is_empty(),
        "the body must lint on its own, or this test proves nothing"
    );
    assert!(warnings(&format!("(check-allow :generated {body})")).is_empty());
    // …while the linear-map split's wrapper still resolves the copy it calls: the def
    // inside the marker stays a definition for the rest of the file.
    let file =
        "(check-allow :generated (defn gen-copy__1 (x) x))\n(defn use-it () (gen-copy__1 1))";
    assert!(
        !file_warnings(file).iter().any(|w| w.contains("unbound")),
        "{:?}",
        file_warnings(file)
    );
}

#[test]
fn covers_the_other_signed_primitives() {
    assert!(warnings("(math/mod 7 3)").is_empty());
    assert!(
        warnings("(math/mod 7 \"x\")")
            .iter()
            .any(|w| w.contains("mod"))
    );
    assert!(
        warnings("(math/rem :a 3)")
            .iter()
            .any(|w| w.contains("rem"))
    );
    assert!(
        warnings("(%vector-length 5)")
            .iter()
            .any(|w| w.contains("vector-length"))
    );
    assert!(
        warnings("(string/substring \"hi\" \"a\" 1)")
            .iter()
            .any(|w| w.contains("string/substring") && w.contains("argument 2"))
    );
    assert!(warnings("(%lt 1 :k)").iter().any(|w| w.contains("%lt")));
}

#[test]
fn reports_each_bad_argument() {
    // Both args provably wrong → two distinct warnings (one per position).
    let w = warnings("(math/mod \"a\" :b)");
    assert_eq!(w.len(), 2, "{:?}", w);
    assert!(w.iter().any(|s| s.contains("argument 1")));
    assert!(w.iter().any(|s| s.contains("argument 2")));
}

#[test]
fn nested_misuse_is_found() {
    // A wrong call buried inside an argument is still reported.
    let w = warnings("(%vector-length (cons (first 5) 2))");
    assert!(w.iter().any(|s| s.contains("first")));
}

#[test]
fn atoms_and_malformed_forms_do_not_panic() {
    for src in [
        "5",
        "foo",
        "\"s\"",
        ":k",
        "()",
        "(5 6 7)",
        "(first)",
        // a bare `(fn)` — no params, no body — must not panic the recursion analyzer's
        // body slice (`&items[2..]` on length 1); the letrec shape is the path that
        // reaches it from a worker thread
        "(fn)",
        "(letrec (go (fn)) (go))",
        "(let (f (fn)) (f))",
        "(def g (fn))",
        "(defn h () (letrec (go (fn)) go))",
    ] {
        // No panic, and no spurious warning on a bare atom / non-symbol head /
        // missing argument.
        let _ = warnings(src);
    }
    assert!(warnings("(5 6 7)").is_empty()); // head isn't a symbol — no diagnostics
    // `(first)` is now an arity diagnostic (0 args; first needs 1).
    assert!(
        warnings("(first)")
            .iter()
            .any(|w| w.contains("first") && w.contains("expected 1"))
    );
}

#[test]
fn combinator_collection_slot_rejects_the_old_argument_order() {
    // The shape of bedit's seven 0.20-migration bugs: a callback or count in the
    // collection slot (pre-ADR-308 order), which sailed through the checker and
    // failed only at runtime. Two rules catch it now: the curated data-first
    // domains (take/drop/mapcat/…), and the fn-LITERAL rule — a lambda whose
    // result can't be inferred has no arrow type, but its tag is never in doubt,
    // so a parameter with no room for a function rejects it regardless.
    for (src, frag) in [
        ("(map (fn (x) x) [1])", "got a function"),
        ("(mapcat (fn (x) x) [1])", "got a function"),
        ("(any? (fn (x) x) [1])", "got a function"),
        ("(take 5 [1 2])", "argument 1 expects seqable"),
        ("(drop 3 [1 2])", "argument 1 expects seqable"),
        ("(map (fn (x) x) [1])", "the collection first"),
        // (the ones that build a vector or a view, or order what they are given)
        ("(seq/mapv (fn (x) x) [1])", "got a function"),
        ("(seq/mapcatv (fn (x) [x]) [1])", "got a function"),
        ("(seq/lmap (fn (x) x) [1])", "got a function"),
        ("(seq/lfilter (fn (x) x) [1])", "got a function"),
        ("(seq/sort-by (fn (x) x) [1])", "got a function"),
        // (a function by its name, a closure's and a builtin's)
        ("(map inc [1])", "got a function (inc)"),
        ("(seq/mapv inc [1])", "got a function (inc)"),
        ("(seq/mapv count [[1]])", "got a function (count)"),
        ("(fold + 0 [1])", "got a function (+)"),
    ] {
        let ws = warnings(src);
        assert!(ws.iter().any(|w| w.contains(frag)), "{src}: {ws:?}");
    }
    // …and the data-first order stays silent.
    for src in [
        "(map [1] (fn (x) x))",
        "(take [1 2] 5)",
        "(drop [1 2] 3)",
        "(mapcat [1] (fn (x) (list x)))",
        "(fold [1] 0 (fn (a x) a))",
        "(map [1] inc)",
        "(seq/mapv [1] inc)",
        "(seq/mapv [{:a 1}] :a)",
        "(seq/mapcatv [1] list)",
        "(seq/sort-by [3 1] (fn (x) x))",
        "(first (seq/lmap [1] inc))",
        // (a local, or a name this file gives a list, is no function though a global is one)
        "(let (inc [1 2]) (map inc (fn (x) x)))",
        "(fn (count) (seq/mapv count (fn (x) x)))",
        // (a name in earmuffs is rebound as a matter of course)
        "(do (defdyn *items* inc) (binding (*items* [1]) (map *items* inc)))",
    ] {
        assert!(warnings(src).is_empty(), "{src}: {:?}", warnings(src));
    }
}

#[test]
fn a_dynamic_function_in_the_collection_slot_is_silent() {
    // Its value is only the default; `binding` may give it a list.
    let w = check_with_defs(&["(defdyn *items* inc)"], "(map *items* inc)");
    assert!(w.is_empty(), "{w:?}");
    let w = check_with_defs(&["(defn mine (x) x)"], "(map mine [1])");
    assert!(
        w.iter().any(|m| m.contains("got a function (mine)")),
        "{w:?}"
    );
}

// ---- one file, one name, two definitions ----
// `project.blsp` carried a public sorted `source-files` and, 1,300 lines later, a private
// unsorted one; every caller ran the second while the first's docstring made the promise.
// The cross-file lint is per-namespace across files; this is the same-file half.

/// The file-mode warnings for `src`, filtered to the duplicate-definition lint.
fn duplicate_warnings(src: &str) -> Vec<String> {
    file_warnings(src)
        .into_iter()
        .filter(|w| w.contains("is defined twice in this file"))
        .collect()
}

#[test]
fn a_second_top_level_definition_of_a_name_is_flagged_once_naming_both() {
    let w = duplicate_warnings(
        "(defmodule dup)\n(defn helper (x) x)\n(defn other () 1)\n(defn- helper (x) (+ x 1))",
    );
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].contains("`helper`") && w[0].contains("line 2") && w[0].contains("dead code"),
        "{w:?}"
    );
    // Every definer counts, not just `defn`: a `def` shadowed by a `defdyn` is the same bug.
    let w = duplicate_warnings("(defmodule dup)\n(def *x* 1)\n(defdyn *x* 2)");
    assert_eq!(w.len(), 1, "{w:?}");
}

#[test]
fn the_duplicate_lint_stays_silent_where_a_second_binding_is_legitimate() {
    // Distinct names, and a name rebound inside a body (not top level).
    assert!(
        duplicate_warnings("(defmodule dup)\n(defn a () 1)\n(defn b () (def c 1) (def c 2))")
            .is_empty()
    );
    // A second module in the same file (ADR-223 regions) starts a fresh name set.
    assert!(
        duplicate_warnings(
            "(defmodule one)\n(defn helper () 1)\n(defmodule two)\n(defn helper () 2)"
        )
        .is_empty()
    );
    // A deliberate override says so.
    assert!(
        duplicate_warnings(
            "(defmodule dup)\n(def *x* :first)\n(check-allow :duplicate-def (def *x* :second))"
        )
        .is_empty()
    );
    // …and a `check-allow` for a DIFFERENT category does not silence it.
    assert_eq!(
        duplicate_warnings(
            "(defmodule dup)\n(def *x* :first)\n(check-allow :unbound (def *x* :second))"
        )
        .len(),
        1
    );
}

// ---- the constant-condition lint -------------------------------------------------
//
// Brood's falsy set is exactly `nil` and `false`. A test whose type admits neither is
// therefore true every time it runs, and the branch is not a branch. The class this
// exists for is a number tested for its truth, among them the SENTINEL: a function that
// answers -1 for "not found". `index-of` was one, until it answered nil (ADR-1015).

#[test]
fn a_search_is_a_test_of_whether_it_found_anything() {
    for search in [
        "(index-of hay needle)",
        "(string/last-index-of hay needle)",
        "(bytes/index-of hay needle)",
        "(seq/index-where hay needle)",
    ] {
        let w = warnings(&format!(
            "(defn f (hay needle) (if {search} :found :missing))"
        ));
        assert!(w.is_empty(), "{search}: {w:?}");
    }
}

#[test]
fn a_call_that_is_never_falsy_is_warned_about_as_a_condition() {
    // An int is never falsy, so the test cannot fail.
    let w = warnings("(defn f (xs) (if (count xs) :yes :no))");
    assert!(
        w.iter().any(|m| m.contains("always true")),
        "expected a constant-condition warning for `count`, got {w:?}"
    );
}

#[test]
fn comparing_a_search_with_the_old_sentinel_is_reported() {
    // (each of these was the way to ask before ADR-1015, and would now be wrong in silence)
    for test in ["(= i -1)", "(= -1 i)", "(not= i -1)"] {
        let w = warnings(&format!(
            "(defn f (hay needle) (let (i (index-of hay needle)) (if {test} :missing :found)))"
        ));
        assert!(
            w.iter().any(|m| m.contains("can never be equal")),
            "{test}: {w:?}"
        );
    }
}

#[test]
fn a_global_computed_at_load_does_not_prove_a_test_true() {
    // hatch's shape: `(def- *dev?* (web/env/dev?))` read once at load, returned by
    // `(defn dev? () *dev?*)`, tested as `(when (web/audit/dev?) …)` in another file.
    // The checker's process computed `true`, production computes `false` — the value
    // is one run's, so it must not prove the branch constant. Not earmuffed here, so
    // only the observation's widening to its kind can silence it.
    let w = check_with_defs(
        &["(def dev-flag (= 1 1))", "(defn dev? () dev-flag)"],
        "(defn g () (when (dev?) :audit))",
    );
    assert!(
        !w.iter().any(|m| m.contains("always true")),
        "a load-time value must not prove a test constant: {w:?}"
    );
}

#[test]
fn a_genuinely_nullable_result_is_not_flagged() {
    let w = warnings("(defn f (xs) (if (seq/find xs (fn (x) (= x 1))) :found :missing))");
    assert!(
        !w.iter().any(|m| m.contains("always true")),
        "a nil-able result is a real test: {w:?}"
    );
}

#[test]
fn a_literal_condition_is_left_alone() {
    // `:else` is how `cond` spells its default and `(if true …)` is how a test pins a
    // branch. Both are deliberate, and flagging them fired 70-odd times in this repo.
    let w = warnings("(defn f () (if true :yes :no))");
    assert!(
        !w.iter().any(|m| m.contains("always true")),
        "a literal test is deliberate: {w:?}"
    );
}

#[test]
fn a_failure_condition_is_left_to_the_failure_as_condition_lint() {
    // Both would fire; the other one names the actual mistake, so this must not repeat it
    // in vaguer words.
    let w = warnings("(defn f (s) (if (string/->number s) :parsed :nope))");
    assert_eq!(
        w.iter().filter(|m| m.contains("always true")).count(),
        0,
        "the failure lint owns this case: {w:?}"
    );
    assert!(
        w.iter().any(|m| m.contains("may be a FAILURE")),
        "…and it must still fire: {w:?}"
    );
}

// ---- list-truthiness (ADR-620) ----------------------------------------------------------
// `()` is `nil`, so an empty list is falsy while an empty vector is truthy: a truthiness test
// on a value that may be either answers by kind.

const LIST_OR_VECTOR: &str = "(defn pick (flag xs) (if flag (seq/filter xs int?) (into [] xs)))";

fn list_truthiness(w: &[String]) -> usize {
    w.iter()
        .filter(|m| m.contains("may be a list or a"))
        .count()
}

#[test]
fn a_test_on_a_list_or_a_vector_is_flagged_through_if_when_and_or() {
    for body in [
        "(defn f (flag xs) (if (pick flag xs) :some :none))",
        "(defn f (flag xs) (when (pick flag xs) :some))",
        "(defn f (flag xs) (or (pick flag xs) :default))",
        "(defn f (flag xs) (let (ys (pick flag xs)) (if ys :some :none)))",
    ] {
        let w = file_warnings(&format!("{LIST_OR_VECTOR} {body}"));
        assert_eq!(list_truthiness(&w), 1, "{body}: {w:?}");
    }
}

#[test]
fn a_list_alone_absence_or_a_non_empty_list_is_not_flagged() {
    for body in [
        // a list on its own: the classic `(if xs …)` recursion, one kind
        "(defn f (xs) (if (seq/filter xs int?) :some :none))",
        // nil as absence beside a vector: no list in the type
        "(defn f (flag) (if (if flag nil [1]) :a :b))",
        // the asked-alike spelling
        "(defn f (flag xs) (if (empty? (pick flag xs)) :none :some))",
        // nothing positively known
        "(defn f (x) (if x :a :b))",
    ] {
        let w = file_warnings(&format!("{LIST_OR_VECTOR} {body}"));
        assert_eq!(list_truthiness(&w), 0, "{body}: {w:?}");
    }
    // a list that cannot be empty is never the falsy kind; the constant-condition lint owns it
    let w = file_warnings("(defn f (flag) (if (if flag (list 1) [2]) :a :b))");
    assert_eq!(list_truthiness(&w), 0, "{w:?}");
}

#[test]
fn check_allow_list_truthiness_silences_it() {
    let w = file_warnings(&format!(
        "{LIST_OR_VECTOR} (defn f (flag xs) (check-allow :list-truthiness (if (pick flag xs) :a :b)))"
    ));
    assert_eq!(list_truthiness(&w), 0, "{w:?}");
}

// A manifest or config file — one form, a name nothing binds, keyword/value pairs — is read
// as DATA (`settings/read-form`, the project manifest reader), so checking it as code must not
// call its head unbound: every editor that opened `~/.config/brood/config.blsp` said
// `unbound symbol: config` about a correct file.
#[test]
fn a_data_file_is_not_checked_as_code() {
    for src in [
        "(config :git-init false :registry-token \"abc\")",
        "(project :name \"x\" :version \"0.1.0\" :dependencies [[agentkit :version \"^0.1.1\"]])",
        "(lock :version 1 :dependencies [])",
    ] {
        assert!(
            file_warnings(src).is_empty(),
            "{src}: {:?}",
            file_warnings(src)
        );
    }
}

#[test]
fn a_program_shaped_like_data_is_still_checked() {
    // not keyword/value pairs: a typo'd call, which does fail when run
    let ws = file_warnings("(prnt \"hi\")");
    assert!(
        ws.iter()
            .any(|warning| warning.contains("unbound symbol: prnt")),
        "{ws:?}"
    );
    // a second form makes it a program
    let ws = file_warnings("(config :a 1)\n(config :b 2)");
    assert!(
        ws.iter()
            .any(|warning| warning.contains("unbound symbol: config")),
        "{ws:?}"
    );
    // a dangling key is not a pair
    let ws = file_warnings("(config :a 1 :b)");
    assert!(
        ws.iter()
            .any(|warning| warning.contains("unbound symbol: config")),
        "{ws:?}"
    );
}

#[test]
fn a_data_shaped_line_about_to_be_evaluated_is_still_checked() {
    // a REPL line or `C-x C-e` is evaluated, and `(config :a 1)` there raises
    let interp = crate::Interp::new();
    let mut heap =
        crate::core::heap::Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
    heap.set_global(crate::core::value::EnvId::GLOBAL);
    let forms = crate::syntax::reader::read_all(&mut heap, "(config :a 1)").expect("parse");
    let ws: Vec<String> = super::super::check_forms_here(&mut heap, &forms)
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    assert!(
        ws.iter()
            .any(|warning| warning.contains("unbound symbol: config")),
        "{ws:?}"
    );
}

#[test]
fn an_or_whose_first_value_is_a_number_never_falls_back() {
    // `(or (count xs) 0)`: a number is never falsy, so the default is dead — the shape a
    // search answering -1 for "not found" had (ADR-373, until ADR-1015). The `if` lint
    // cannot see it (`or` tests its binding); this half reports the numeric case.
    let w = file_warnings("(defn g (xs) (or (count xs) 0))");
    assert!(
        w.iter().any(|m| m.contains("this `or` never falls back")),
        "{w:?}"
    );
    // A search answers nil for "not found", so its default is the point of it.
    let search = file_warnings("(defn g (xs) (or (index-of xs 3) 0))");
    assert!(
        search.iter().all(|m| !m.contains("never falls back")),
        "{search:?}"
    );
    // A defensive fallback over a value that may be absent, or over a bare symbol, is not
    // the trap: both stay silent.
    // So is a read of a field the checker knows is present (it types as the field's number:
    // the fallback is defensive), and a macro's own `or` with no literal default.
    let quiet = file_warnings(
        "(defn h (m) (or (get m :k) 0)) (defn k (s) (or s \"\")) \
         (defn r () (or (get {:n 1} :n) 0)) (defn a () (assert (+ 1 2)))",
    );
    assert!(
        quiet.iter().all(|m| !m.contains("never falls back")),
        "{quiet:?}"
    );
}

/// The shadowed-local lint's findings in `source` alone (ADR-956).
fn shadowed_local_warnings(source: &str) -> Vec<String> {
    file_warnings(source)
        .into_iter()
        .filter(|warning| warning.contains("rebinds the enclosing local"))
        .collect()
}

#[test]
fn shadowed_local_lint_flags_a_rebinding_of_another_kind() {
    // womanblend's viewer split, 2026-12-13: the bikini's worn share, a number or nil, bound
    // over by a part's map of ties, hair and cover in the same `let`.
    let plain = "(defn f (flag) (let (worn (when flag 1.0) worn {:ties 3}) (get worn :ties)))";
    let w = shadowed_local_warnings(plain);
    assert!(
        w.len() == 1 && w[0].contains("`worn`") && w[0].contains("nil | float"),
        "a map over a number in one let is flagged, got {w:?}"
    );
    // The outer one bound by destructuring, the case the split hit (the `let` is lowered).
    let destructured =
        "(defn f (flag) (let ([loaded worn] [flag 1.0] worn {:ties 3}) [loaded (get worn :ties)]))";
    assert_eq!(
        shadowed_local_warnings(destructured).len(),
        1,
        "after a pattern binder"
    );
    // An inner `let` rebinding an enclosing one.
    let inner = "(defn f (flag) (let (worn 1.0) (let (worn {:ties 3}) (get worn :ties))))";
    assert_eq!(shadowed_local_warnings(inner).len(), 1, "an inner let");
}

#[test]
fn shadowed_local_lint_leaves_a_rebinding_of_the_same_thing_alone() {
    for (source, why) in [
        // the same kind, a new value: `1` and `2` are both ints
        ("(defn f () (let (x 1) (let (x 2) x)))", "the same kind"),
        // a nil names no kind: an accumulator started empty
        (
            "(defn f () (let (x nil) (let (x {:a 1}) x)))",
            "an outer nil",
        ),
        // a value made from the old one: the same thing in another form
        (
            "(defn f () (let (s \"ab\") (let (s [s]) s)))",
            "made from the old one",
        ),
        // said on purpose
        (
            "(defn f () (let (x 1.0) (check-allow :shadowed-local (let (x {:a 1}) x))))",
            "check-allow",
        ),
        // a `_` name is one the author does not mean to read
        (
            "(defn f () (let (_x 1.0) (let (_x {:a 1}) _x)))",
            "a `_` name",
        ),
        // a parameter of no known type: nothing to say the two differ
        ("(defn f (x) (let (x {:a 1}) x))", "an untyped parameter"),
    ] {
        let w = shadowed_local_warnings(source);
        assert!(w.is_empty(), "{why}: expected no finding, got {w:?}");
    }
}
