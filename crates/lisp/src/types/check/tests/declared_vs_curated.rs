//! Signature sources and lattice precision: the curated table holds only names nothing
//! else types, and the std corpus stays warning-free.

use super::*;

/// No name `std/` declares — by a `(sig …)` or by typed parameters — is also curated. A declaration outranks the
/// table, so an entry beside one is dead weight at best — and at worst a second, drifting
/// statement of the contract, consulted wherever the declaration is not (a module the
/// check did not load, a lookup chain that reads the table first).
#[test]
fn no_curated_name_is_declared_in_std() {
    let interp = crate::Interp::new();
    let std_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");

    let mut files = Vec::new();
    blsp_files(&std_root, &mut files);
    files.sort();
    assert!(
        files.len() > 40,
        "only {} .blsp files found under {} — the walk is broken, so a green result here \
         would mean nothing",
        files.len(),
        std_root.display()
    );

    let mut inspected: Vec<String> = Vec::new();
    let mut violations: Vec<String> = Vec::new();

    for path in &files {
        let Ok(src) = std::fs::read_to_string(path) else {
            continue;
        };
        let module = declared_module_name(&src);
        let mut heap = crate::core::heap::Heap::with_regions(
            interp.heap.prelude_arc(),
            interp.heap.runtime_arc(),
        );
        heap.set_global(crate::core::value::EnvId::GLOBAL);
        let Ok(forms) = crate::syntax::reader::read_all(&mut heap, &src) else {
            continue;
        };

        for form in &forms {
            // A `(sig …)`, or a definition whose typed parameters declare it (ADR-420).
            let Some(name) = super::annot::sig_decl_parts(&heap, *form)
                .map(|(name, _)| name)
                .or_else(|| crate::eval::macros::defn_param_types(&heap, *form).map(|(n, _)| n))
            else {
                continue;
            };
            let bare = crate::core::value::symbol_name(name);
            let qualified = match &module {
                Some(m) if !bare.contains('/') => format!("{m}/{bare}"),
                _ => bare.clone(),
            };
            inspected.push(qualified.clone());
            if super::sigs::curated_sig(crate::core::value::intern(&qualified)).is_some() {
                violations.push(format!(
                    "  {qualified} ({}): declared in std AND curated — delete the curated entry",
                    path.file_name().unwrap_or_default().to_string_lossy(),
                ));
            }
        }
    }

    // The gate must not be satisfiable by doing nothing: `math/abs` is declared in
    // `std/math.blsp`, so if the sig walk or the qualification (`math` + `abs`) breaks it
    // is missing from the inspected names and this fires.
    assert!(
        inspected.iter().any(|name| name == "math/abs"),
        "the std sig walk did not reach `math/abs` ({} names inspected) — the walk or the \
         module qualification broke, and a green result here would mean nothing",
        inspected.len()
    );
    assert!(
        violations.is_empty(),
        "{} std-declared name(s) are also curated:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn an_arrow_parameter_has_an_exact_arity() {
    // ADR-273 made an arrow parameter describe the call's TYPES. Its shape was still
    // unchecked, which is half a contract — and the arity half is the certain one: the
    // caller had to supply a one-argument function to satisfy `(int -> string)`, so
    // calling it with two arguments always raises.
    let w = file_warnings(
        r#"
        (sig apply-it ((int -> string) -> any))
        (defn apply-it (f) (f 1 2))
        "#,
    );
    assert!(
        w.iter().any(|s| s.contains("expected 1 argument, got 2")),
        "too many arguments through an arrow parameter: {w:?}"
    );

    let w = file_warnings(
        r#"
        (sig apply-it ((int -> string) -> any))
        (defn apply-it (f) (f))
        "#,
    );
    assert!(
        w.iter().any(|s| s.contains("expected 1 argument, got 0")),
        "too few arguments through an arrow parameter: {w:?}"
    );

    // `&optional` widens to a range and `&` to unbounded — the same mapping a declared
    // sig gets, because it is the same question asked of the same shape.
    for src in [
        "(sig f ((int -> string) -> any))\n(defn f (g) (g 1))",
        "(sig f ((int &optional int -> string) -> any))\n(defn f (g) (g 1 2))",
        "(sig f ((int &optional int -> string) -> any))\n(defn f (g) (g 1))",
        "(sig f ((int & int -> string) -> any))\n(defn f (g) (g 1 2 3))",
        // A bare `fn` carries no arrow, so it says nothing about arity.
        "(sig f (fn -> any))\n(defn f (g) (g 1 2 3))",
    ] {
        let w = file_warnings(src);
        assert!(
            w.iter()
                .all(|s| !s.contains(": expected") || !s.contains(", got")),
            "correct call flagged for `{src}`: {w:?}"
        );
    }
}

#[test]
fn a_structural_complement_is_sayable_and_checks() {
    // ADR-263 made `(not T)` sayable; ADR-268 made it exact for literals. A STRUCTURAL
    // `T` still widened to its tag — `¬(vector int)` was `any`, so the annotation parsed
    // and then checked nothing. ADR-288 makes it exact, so it finally rejects.
    let w = file_warnings(
        r#"
        (sig not-int-vec ((not (vector int)) -> any))
        (defn not-int-vec (v) v)
        (defn wrong () (not-int-vec [1 2 3]))
        "#,
    );
    assert!(
        w.iter()
            .any(|s| s.contains("not-int-vec") && s.contains("argument 1")),
        "a vector of ints is not in `(not (vector int))`: {w:?}"
    );

    // …and a value that genuinely is in the complement passes.
    let w = file_warnings(
        r#"
        (sig not-int-vec ((not (vector int)) -> any))
        (defn not-int-vec (v) v)
        (defn fine () (not-int-vec "hello"))
        "#,
    );
    assert!(
        w.iter().all(|s| !s.contains("not-int-vec")),
        "a string IS in `(not (vector int))`: {w:?}"
    );

    // The same for a tuple shape, intersected with `any` — the `(and …)` spelling.
    let w = file_warnings(
        r#"
        (sig no-pair ((and any (not (tuple int int))) -> any))
        (defn no-pair (t) t)
        (defn wrong () (no-pair [1 2]))
        "#,
    );
    assert!(
        w.iter()
            .any(|s| s.contains("no-pair") && s.contains("argument 1")),
        "an int pair is not in `(not (tuple int int))`: {w:?}"
    );
}

// `list<A> ∩ list<B>` is empty when `A` and `B` are disjoint — an argument list whose
// elements can never be strings is a bug, not "consistent" with `list<string>`. The
// empty list is `nil` in Brood, not a pair, so `list<T>` is the NON-empty list and the
// intersection of two non-empty lists over disjoint elements is genuinely uninhabited.
#[test]
fn lists_over_disjoint_element_types_do_not_intersect() {
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (sig want-strs ((list string) -> int))\n\
         (defn want-strs (xs) 0)\n\
         (defn call () (want-strs (list [:a 1])))",
    );
    assert!(ws.iter().any(|w| w.contains("want-strs")), "{ws:?}");
    // …while a list that MAY hold strings stays consistent (gradual: overlap suffices).
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (sig want-strs ((list string) -> int))\n\
         (defn want-strs (xs) 0)\n\
         (defn call (x) (want-strs (list x)))",
    );
    assert!(ws.is_empty(), "{ws:?}");
}

// A type variable inside `or`/`and`: `(or ?A nil)` binds `?A` to the argument MINUS the
// concrete alternatives, so the result type is the argument with `nil` carved off.
#[test]
fn a_type_variable_inside_or_binds_to_the_rest_of_the_argument() {
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (sig or-default ((or ?A nil) ?A -> ?A))\n\
         (defn or-default (x d) (if (nil? x) d x))\n\
         (sig g (int -> string))\n\
         (defn g (n) (or-default n 1))",
    );
    assert!(
        ws.iter()
            .any(|w| w.contains("declared return type string") && w.contains("int")),
        "{ws:?}"
    );
}

// A value that can be a `failure`, reaching a position that cannot take one, is reported
// in BOTH modes — the converse of ADR-315's impossible-`failure?` lint. That one names a
// guard that cannot fire; this one names a failure nothing guards, which is the direction
// deferred.md recorded as needing an effect system. It does not: the union already says
// which functions can fail, so what was missing was the reporting rule.
#[test]
fn an_unguarded_failure_is_reported_in_both_modes() {
    let producer = "(defmodule t)\n(sig p (string -> (or string failure)))\n(defn p (s) s)\n";
    let flows_into_a_native = format!("{producer}(defn q (s) (%string-length (p s)))");
    for strict in [false, true] {
        let ws = file_warnings_mode(&flows_into_a_native, strict);
        assert!(
            ws.iter()
                .any(|w| w.contains("expects string, got string | failure")),
            "strict={strict}: {ws:?}"
        );
    }
    // …a user function's declared domain, and a declared return, the same way
    let into_a_defn =
        format!("{producer}(sig r (string -> int))\n(defn r (s) 1)\n(defn q (s) (r (p s)))");
    assert!(
        file_warnings_mode(&into_a_defn, false)
            .iter()
            .any(|w| w.contains("string | failure")),
        "a user function's domain excludes a failure too"
    );
    let declared_return = format!("{producer}(sig q (string -> string))\n(defn q (s) (p s))");
    assert!(
        file_warnings_mode(&declared_return, false)
            .iter()
            .any(|w| w.contains("declared return type string") && w.contains("failure")),
        "a declared return excludes a failure too"
    );
}

// A guard that DIVERGES narrows everything after it. Brood has no early return — no
// `return`, no `guard` — so "refuse and stop" is spelled `(when bad (error …))`, and it is
// everywhere. Without this rule the value stays as wide as it was declared, and the only way
// to silence the callers is to declare the producer `-> any`, which is how a whole family of
// std signatures came to say nothing.
#[test]
fn a_diverging_guard_narrows_the_rest_of_the_body() {
    let base = "(defmodule t)\n(sig p (string -> (or nil string)))\n(defn p (s) s)\n\
                (sig q (string -> int))\n(defn q (s) 1)\n";
    // `when` — the diverging arm is the THEN, so the sequel gets the else-scope
    let guarded =
        format!("{base}(defn f (s) (let (r (p s)) (when (nil? r) (error \"no\")) (q r)))");
    assert!(file_warnings_mode(&guarded, true).is_empty(), "{guarded}");
    // the else-side guard — the diverging arm is the ELSE, so the sequel gets the then-scope
    let else_guard =
        format!("{base}(defn f (s) (let (r (p s)) (if r nil (do (error \"no\"))) (q r)))");
    assert!(
        file_warnings_mode(&else_guard, true).is_empty(),
        "{else_guard}"
    );
    // …and it reaches the INFERRED RETURN, not just the walk: a function that guards and
    // then answers the value must advertise the narrowed type, or its callers are reported
    // instead of it.
    let via_return = format!(
        "{base}(defn root (s) (let (r (p s)) (when (nil? r) (error \"no\")) r))\n\
         (defn use-it (s) (q (root s)))"
    );
    assert!(
        file_warnings_mode(&via_return, true).is_empty(),
        "{via_return}"
    );

    // What must STILL warn, or the rule is just a hole: a guard that does not diverge
    // proves nothing about the sequel.
    let non_diverging = format!("{base}(defn f (s) (let (r (p s)) (when (nil? r) 0) (q r)))");
    assert!(
        file_warnings_mode(&non_diverging, true)
            .iter()
            .any(|w| w.contains("nil | string")),
        "a `when` that falls through proves nothing: {non_diverging}"
    );
}

// A guard narrows THROUGH a deterministic parser, so re-evaluating it in the branch is the
// value the guard just tested. Without this, `(if (failure? (parse s)) d (parse s))` — the
// spelling that does not bind — inferred `… | failure`, and ADR-316 then reported that arm
// at every call site: a false positive on a function that provably cannot fail, which is
// the one class this checker is not allowed to have.
#[test]
fn a_guard_narrows_through_a_deterministic_parser() {
    let calc = "(defmodule t)\n\
                (defn calc (expr) (if (failure? (string/->number expr)) 0 (string/->number expr)))\n";
    // the value flows out and is used as a number — silent, because it cannot be a failure
    let used = format!("{calc}(defn use-it (s) (+ 1 (calc s)))");
    assert!(file_warnings_mode(&used, false).is_empty(), "{used}");
    // …and a `number` return may be declared over it
    let declared = "(defmodule t)\n(sig calc (string -> number))\n\
         (defn calc (expr) (if (failure? (string/->number expr)) 0 (string/->number expr)))";
    assert!(file_warnings_mode(declared, false).is_empty(), "{declared}");

    // What must NOT be narrowed away, or the fix would just be a hole in the lint:
    // an unguarded parse still reports…
    let unguarded = "(defmodule t)\n(defn calc (expr) (+ 1 (string/->number expr)))";
    assert!(
        file_warnings_mode(unguarded, false)
            .iter()
            .any(|w| w.contains("number | failure")),
        "an unguarded parse must still report"
    );
    // …and a guard on a DIFFERENT argument narrows nothing, since the path is keyed by its
    // base symbol — `(parse a)` and `(parse b)` are two paths, not one.
    let other_arg = "(defmodule t)\n\
         (defn calc (a b) (if (failure? (string/->number a)) 0 (+ 1 (string/->number b))))";
    assert!(
        file_warnings_mode(other_arg, false)
            .iter()
            .any(|w| w.contains("number | failure")),
        "a guard on another argument must not narrow this one"
    );
}

// The three shapes that must stay SILENT, which is what keeps the rule from being a
// strictness change in disguise.
#[test]
fn a_handled_or_merely_unknown_failure_is_not_reported() {
    let producer = "(defmodule t)\n(sig p (string -> (or string failure)))\n(defn p (s) s)\n";
    // 1. guarded with `failure?` — the whole point of the value being one
    let guarded =
        format!("{producer}(defn q (s) (let (v (p s)) (if (failure? v) 0 (%string-length v))))");
    assert!(file_warnings_mode(&guarded, false).is_empty(), "{guarded}");
    // 2. a position that ACCEPTS a failure: `failure?` and `error-message` take any, and
    //    `=` compares anything — a test asserting a failure came back must stay silent
    let accepted =
        format!("{producer}(defn q (s) (failure? (p s)))\n(defn r (s) (error-message (p s)))");
    assert!(
        file_warnings_mode(&accepted, false).is_empty(),
        "{accepted}"
    );
    // 3. the language's OWN failure mechanisms (ADR-315). A lint that fired on `ok->` and
    //    `with` would be fighting the two idioms the answer to it is written in.
    let mechanisms = format!(
        "{producer}(defn q (s) (ok-> s (p) (%string-length)))\n\
         (defn r (s) (with (v (p s)) (%string-length v)))"
    );
    assert!(
        file_warnings_mode(&mechanisms, false).is_empty(),
        "{mechanisms}"
    );
    // 4. a position that carries a failure rather than consuming it — `=`, a collection it
    //    is stored in, a message, `str`, and simply returning it. ADR-315 left storage
    //    deliberately silent: what it added was somewhere to SAY stop, not a guess.
    let carried = format!(
        "{producer}(defn q (s) (= (p s) \"x\"))\n(defn r (s) (conj (list) (p s)))\n\
         (defn u (s) [(p s)])\n(defn v (s) (str (p s)))\n(defn w (s) (p s))"
    );
    assert!(file_warnings_mode(&carried, false).is_empty(), "{carried}");
    // 5. an UNANNOTATED value. `any` admits a failure the way it admits everything; a
    //    bound known only by exclusion says nothing positive, so neither may be read as
    //    "this can fail" — that would fire on every unannotated parameter in the language.
    let unknown = "(defmodule t)\n(defn q (x) (%string-length x))\n                   (defn r (x) (when x (%string-length x)))";
    assert!(file_warnings_mode(unknown, false).is_empty(), "{unknown}");
}

// Strict mode (`nest check --strict`): a dynamic value with a precise bound is checked by
// inclusion. `(h x)` is `dynamic(number)` — consistent with `int` by overlap (the default,
// reload-safe reading), rejected strictly. A bare `dynamic()` (`any`) stays consistent in
// both modes: strictness sharpens what is known, it never invents a verdict.
#[test]
fn strict_mode_checks_a_precise_dynamic_bound_by_inclusion() {
    let src = "\
         (defmodule t)\n\
         (sig f (int -> int))\n\
         (defn f (x) x)\n\
         (sig h (int -> number))\n\
         (defn h (x) x)\n\
         (defn g (x) (f (h x)))\n\
         (defn k (y) (f (undeclared-thing y)))";
    let lax = file_warnings_mode(src, false);
    assert!(lax.iter().all(|w| !w.contains("argument 1")), "{lax:?}");
    let strict = file_warnings_mode(src, true);
    assert!(
        strict
            .iter()
            .any(|w| w.contains("t/f: argument 1 expects int, got number")),
        "{strict:?}"
    );
    assert_eq!(
        strict.iter().filter(|w| w.contains("argument 1")).count(),
        1,
        "{strict:?}"
    );
}

// Sets carry an element type, exactly as vectors and lists do (`set<E>`): the literal,
// `conj`/`into` onto one, and `(set T)` in a signature — including one with a type
// variable inside. `#{}` is `set<never>`, which every `set<T>` admits.
#[test]
fn sets_carry_their_element_type() {
    assert_eq!(ty_str("#{1 2}"), "set<1 | 2>");
    assert_eq!(ty_str("#{}"), "set<never>");
    assert_eq!(ty_str("(conj #{1} :a)"), "set<:a | 1>");
    assert_eq!(ty_str("(into #{1} (list :a))"), "set<:a | 1>");
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (sig want-ints ((set int) -> int))\n\
         (defn want-ints (xs) 0)\n\
         (defn ok () (want-ints #{}))\n\
         (defn bad () (want-ints #{:a}))",
    );
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(
        ws[0].contains("want-ints") && ws[0].contains("set<int>"),
        "{ws:?}"
    );
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (sig pick ((set ?A) -> ?A))\n\
         (defn pick (xs) (first xs))\n\
         (sig g (int -> string))\n\
         (defn g (n) (pick #{1 2}))",
    );
    assert!(
        ws.iter()
            .any(|w| w.contains("declared return type string") && w.contains("1 | 2")),
        "{ws:?}"
    );
}

// An operator's domain is what the ability registry covers (ADR-299): a number, plus
// exactly the records `num/*` (or `compare-to`) have methods for. With none loaded, `+`
// accepts `number` and nothing else — no more `number | map`, which read as "a map can be
// added" when it meant "a record with an `Add` impl can".
#[test]
fn an_operator_accepts_a_number_or_exactly_the_records_its_ability_covers() {
    let ws = file_warnings("(defmodule t)\n(sig g (string -> int))\n(defn g (s) (+ 1 s))");
    assert!(
        ws.iter()
            .any(|w| w.contains("+: argument 2 expects number, got string")),
        "{ws:?}"
    );
    let ws = file_warnings("(defmodule t)\n(sig g (string -> bool))\n(defn g (s) (< 1 s))");
    assert!(
        ws.iter()
            .any(|w| w.contains("<: argument 2 expects number, got string")),
        "{ws:?}"
    );
    // …and a record with an `Add` impl is in the domain, BY NAME.
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord usd (cents))\n\
         (impl Add [usd usd] (num/add (a b) (usd (+ (get a :cents) (get b :cents)))))\n\
         (sig g (string -> int))\n\
         (defn g (s) (+ (usd 1) s))",
    );
    assert!(
        ws.iter()
            .any(|w| w.contains("+: argument 2 expects number | t/usd, got string")),
        "{ws:?}"
    );
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord usd (cents))\n\
         (impl Add [usd usd] (num/add (a b) (usd (+ (get a :cents) (get b :cents)))))\n\
         (defn total (a b) (+ a b))",
    );
    assert!(ws.is_empty(), "{ws:?}");
}

// The sig spelling of a domain that names records (ADR-299): a nominal shape is spelled by
// its id — the name a `sig` takes — and the numeric half as `number`, one flat `(or …)`; a
// set carries its element type in that spelling too. This is what `--suggest-sigs` prints,
// so it must be something a reader would paste.
#[test]
fn a_record_domain_is_spelled_by_name_in_a_suggested_sig() {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        value::intern("__id__"),
        (Ty::keyword_lit(value::intern("t/usd")), true),
    );
    let usd = Ty::record_of_open(fields);
    assert_eq!(usd.to_source().as_deref(), Some("t/usd"));
    // an inferred field refinement is dropped from the spelling — the name is the sig
    let mut refined = std::collections::BTreeMap::new();
    refined.insert(
        value::intern("__id__"),
        (Ty::keyword_lit(value::intern("t/usd")), true),
    );
    refined.insert(value::intern("cents"), (Ty::of(Tag::Int), true));
    assert_eq!(
        Ty::record_of_open(refined).to_source().as_deref(),
        Some("t/usd")
    );
    assert_eq!(
        Ty::NUMBER.union(usd).to_source().as_deref(),
        Some("(or number t/usd)")
    );
    assert_eq!(
        Ty::set_of(Ty::of(Tag::Int)).to_source().as_deref(),
        Some("(set int)")
    );
}

// …and the spelling round-trips: the suggested `(or number t/usd)` is accepted back as a
// declaration, and means the same thing (a string is rejected, a `usd` is not).
#[test]
fn a_suggested_record_domain_parses_back_as_a_sig() {
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord usd (cents))\n\
         (sig f ((or number t/usd) -> int))\n\
         (defn f (x) 0)\n\
         (defn ok () (f (usd 1)))\n\
         (defn bad () (f \"s\"))",
    );
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(
        ws[0].contains("t/f: argument 1 expects number | t/usd, got \"s\""),
        "{ws:?}"
    );
}

// `countable` is a name, not a six-way union: `count`'s parameter is spelled by it in a
// suggested sig, and a `sig` accepts it back.
#[test]
fn countable_is_spelled_by_name() {
    assert_eq!(Ty::COUNTABLE.to_source().as_deref(), Some("countable"));
    assert_eq!(Ty::COUNTABLE.to_string(), "countable");
    let ws = file_warnings(
        "(defmodule t)\n(sig n (countable -> int))\n(defn n (xs) (count xs))\n(defn bad () (n 5))",
    );
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(ws[0].contains("expects countable, got 5"), "{ws:?}");
}

// `%max`/`%min` (behind `math/max`/`math/min`) route records through `compare-to` exactly as
// `<` does, so they take the same registry-derived domain — and return it, since the result
// is one of the operands. No more `(-> (or map number))` on a function that picks a max.
#[test]
fn max_and_min_take_and_return_the_ordered_domain() {
    // An extremum hands back one of its operands, so literal operands keep their literal
    // set — narrower than the `ordered` domain the sig declares, and still `⊆ number`.
    assert_eq!(ty_str("(%max 1 2)"), "1 | 2");
    assert_eq!(ty_str("(math/min 3 4)"), "3 | 4");
    assert_eq!(ty_str("(math/min 3 4 5)"), "3 | 4 | 5");
    // An untyped operand makes the result the UNKNOWN — `3 ∪ ?` — not the declared domain:
    // the value IS one of the operands, and an unknown operand is unknown wherever it goes
    // (arithmetic differs: `(dec x)` is a new value, positively `number`).
    assert_eq!(ty_str("(math/min 3 x)"), "any");
    let ws = file_warnings("(defmodule t)\n(sig g (string -> int))\n(defn g (s) (%max 1 s))");
    assert!(
        ws.iter()
            .any(|w| w.contains("%max: argument 2 expects number, got string")),
        "{ws:?}"
    );
}

// The named covers (ADR-299): `ordered` is `number` plus every record `compare-to` covers,
// `numeric` the same over `num/*`. A `sig` can write them; a suggestion prints them (never
// the list, which goes stale as the registry grows); a diagnostic prints the name once two
// or more records are in the cover, and the explicit `number | t/usd` while it is one.
#[test]
fn ordered_and_numeric_are_named_covers() {
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord date (d))\n\
         (defrecord time (t))\n\
         (impl Comparable [date date] (compare-to (a b) 0))\n\
         (impl Comparable [time time] (compare-to (a b) 0))\n\
         (sig before? (ordered ordered -> bool))\n\
         (defn before? (a b) (< a b))\n\
         (defn bad () (before? \"x\" 1))",
    );
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(
        ws[0].contains("t/before?: argument 1 expects ordered, got \"x\""),
        "{ws:?}"
    );
    // with a single record in the cover the diagnostic stays explicit
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord date (d))\n\
         (impl Comparable [date date] (compare-to (a b) 0))\n\
         (defn bad () (< \"x\" 1))",
    );
    assert!(
        ws.iter().any(|w| w.contains("expects number | t/date")),
        "{ws:?}"
    );
}

// A same-file function whose inferred return is a registry cover answers a call under
// that call's arguments, as a `number` return already did. `(< i n)` makes the index
// `digits` hands back `ordered`; once a loaded record has a `compare-to` method that cover
// is wider than `number`, and an escape (`keep-it`) keeps the callers from deriving `i`.
// Read flat, an int caller's `(+ acc (digits xs 0 9))` warned that `+` wants a number —
// the verdict depended on which modules happened to be loaded (`test` loads `datetime`).
#[test]
fn a_cover_return_is_specialized_under_the_call_like_a_number_return() {
    let src = "\
         (defmodule t)\n\
         (defrecord date (d))\n\
         (impl Comparable [date date] (compare-to (a b) 0))\n\
         (defn digits (xs i n) (if (< i n) (digits xs (+ i 1) n) i))\n\
         (def keep-it (fn () digits))\n\
         (defn run (acc) (+ acc (digits [1 2] 0 9)))\n\
         (defn bad () (digits [] \"a\" 1))";
    let ws = file_warnings_mode(src, true);
    assert!(
        !ws.iter().any(|w| w.contains("+: argument 2")),
        "an int call's result is an int, whatever compare-to covers: {ws:?}"
    );
    // the demand still stands at a call that breaks it
    assert!(
        ws.iter()
            .any(|w| w.contains("t/digits: argument 2 expects number | t/date, got \"a\"")),
        "{ws:?}"
    );
}

// Strict mode reads a bound by inclusion only when the bound is POSITIVELY known. The
// `(not nil)` a `when` guard leaves on an untyped parameter says nothing about what the
// value is, so it stays consistent by overlap — else every guarded use of every untyped
// parameter in std would warn.
#[test]
fn strict_mode_keeps_the_overlap_reading_for_a_bound_that_is_only_a_subtraction() {
    let src = "\
         (defmodule t)\n\
         (defn f (xs) (when xs (first xs)))\n\
         (defn g (x) (first (or x [])))";
    let strict = file_warnings_mode(src, true);
    assert!(
        strict.iter().all(|w| !w.contains("argument 1")),
        "{strict:?}"
    );
}

// The truthy half of `(or x default)` — `any` less `nil` and `false` — is a guard's
// leftover, not a 21-tag union: it renders as `(not (nil | false))`.
#[test]
fn a_guards_truthy_leftover_renders_as_a_negation() {
    assert_eq!(Ty::truthy().to_string(), "(not (nil | false))");
    assert_eq!(
        Ty::ANY.difference(Ty::of(Tag::Nil)).to_string(),
        "(not nil)"
    );
    assert!(Ty::truthy().is_known_only_by_exclusion());
    assert!(!Ty::of(Tag::Str).is_known_only_by_exclusion());
}

// A `& rest` function's fixed parameters bind positionally like any other's, so they keep
// their demands; the rest binder's demand becomes a per-argument one. And a known callback
// hands its demands to `fold`/`reduce`'s init and collection. Together:
// `(defn foo (x y & more) (+ (fold more x +) y))` is `(number number & number -> number)`.
#[test]
fn a_rest_function_keeps_its_positional_demands_and_fold_hands_down_the_callbacks() {
    let mut interp = crate::Interp::new();
    let form = reader::read_one(&mut interp.heap, "(fn (x y & more) (+ (fold more x +) y))")
        .expect("parse");
    let demands =
        super::sigs::infer_params_from_form(&interp.heap, form, &Ctx::default()).expect("demands");
    let params: Vec<String> = demands.params.iter().map(Ty::to_string).collect();
    assert_eq!(params, vec!["number", "number"]);
    assert_eq!(
        demands.rest.map(|t| t.to_string()).as_deref(),
        Some("number")
    );
    // a call site checks each rest argument against that element demand
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defn foo (x y & more) (+ (fold more x +) y))\n\
         (defn bad () (foo 1 2 3 \"four\"))",
    );
    assert!(
        ws.iter()
            .any(|w| w.contains("t/foo: argument 4 expects number, got \"four\"")),
        "{ws:?}"
    );
}

// The one length fact the lattice states — `list<T>` is non-empty (the empty list is `nil`)
// — carried through every combinator that preserves it. No `nil |` on the result of
// `append`/`map`/`sort`/`reverse`/`distinct`/`into` over a non-empty list, no `nil |` on its
// `first`/`last`, a literal `range` that cannot be empty; everything that CAN empty a
// sequence (`filter`, `rest`, `nth`, a vector input) keeps its `nil`.
#[test]
fn length_preserving_combinators_over_a_non_empty_list_drop_the_nil() {
    assert_eq!(
        ty_str("(append '(1 2 \"foo\") '(1 \"bar\"))"),
        "list<1 | 2 | string>"
    );
    assert_eq!(ty_str("(append '(1) nil)"), "list<1>");
    assert_eq!(ty_str("(map '(1 2) inc)"), "list<int[2..3]>[2]"); // the interval and the length carry
    assert_eq!(ty_str("(sort '(3 1))"), "list<1 | 3>[2]");
    assert_eq!(ty_str("(reverse '(1 2))"), "list<1 | 2>[2]");
    // (a quoted list is a positional shape, so its first and last are exact)
    assert_eq!(ty_str("(first '(1 2))"), "1");
    assert_eq!(ty_str("(last '(1 2))"), "2");
    assert_eq!(ty_str("(range 5)"), "list<int[0..4]>[5]"); // exact: a literal bound is the length
    assert_eq!(ty_str("(into '(1) '(2))"), "list<1 | 2>");
    // …and what may be empty keeps the nil
    assert!(ty_str("(seq/filter '(1 2) even?)").starts_with("nil | "));
    assert_eq!(ty_str("(rest '(1 2))"), "(list 2)"); // exact: the tail of a shape
    assert!(ty_str("(rest (seq/filter '(1 2) even?))").starts_with("nil | "));
    assert!(ty_str("(nth '(1 2) 5)").contains("nil"));
    assert!(ty_str("(first [1 2])").contains("nil") || ty_str("(first [1 2])") == "1");
    assert!(ty_str("(map [] inc)").starts_with("nil"));
}

// A module's OWN qualified definition of a name the by-name rules describe is that function:
// `math/max` defined in `std/math.blsp` is `math`'s `max`, not a shadow of it, so the
// extremum rule applies to the module's own call. Otherwise `clamp`'s body reads `max`'s
// inferred return — the registry-derived `ordered` cover, which grows with every record a
// loaded module registers `compare-to` for — and the verdict depends on what is loaded.
#[test]
fn a_modules_own_qualified_definition_is_the_function_the_rule_names() {
    let strict = file_warnings_mode(
        "\
         (defmodule math)\n\
         (defrecord date (d))\n\
         (impl Comparable [date date] (compare-to (a b) 0))\n\
         (defn max ((a b) (%max a b)) ((& xs) (apply %max xs)))\n\
         (defn min ((a b) (%min a b)) ((& xs) (apply %min xs)))\n\
         (sig clamp (number number number -> number))\n\
         (defn clamp (x lo hi) (math/max lo (math/min hi x)))",
        true,
    );
    assert!(strict.is_empty(), "{strict:?}");
}
