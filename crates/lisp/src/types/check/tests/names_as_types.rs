//! Record and ability names as types in a `sig`: resolution, ambiguity, sealed-over-kinds membership.

use super::*;

#[test]
fn a_qualified_ability_name_is_read_like_its_bare_spelling() {
    // `shapes/Shape` and `Shape` name the same ability — the registry is keyed by the bare
    // CamelCase name (ADR-255) — so the two spellings get ONE verdict. Here no such ability
    // exists, so both are reported; once it is declared, neither is.
    let ws = file_warnings(
        "\
         (defmodule loose)\n\
         (sig a (Shape -> float))\n\
         (defn a (s) 1.0)\n\
         (sig b (shapes/Shape -> float))\n\
         (defn b (s) 1.0)",
    );
    assert!(
        ws.iter().any(|w| w.contains("unknown type `Shape`"))
            && ws.iter().any(|w| w.contains("unknown type `shapes/Shape`")),
        "both spellings of an undefined ability are reported — {ws:?}"
    );
    let ws = file_warnings(
        "\
         (defmodule shapes)\n\
         (defability Shape (area (self) :-> float))\n\
         (sig a (Shape -> float))\n\
         (defn a (s) 1.0)\n\
         (sig b (shapes/Shape -> float))\n\
         (defn b (s) 1.0)",
    );
    assert!(
        !ws.iter().any(|w| w.contains("unknown type")),
        "neither spelling of a declared ability is reported — {ws:?}"
    );
    // A qualified LOWERCASE name is an ordinary unknown type.
    let ws = file_warnings(
        "\
         (defmodule loose)\n\
         (sig c (shapes/strng -> float))\n\
         (defn c (s) 1.0)",
    );
    assert!(
        ws.iter().any(|w| w.contains("unknown type `shapes/strng`")),
        "a qualified lowercase name is still an unknown type — {ws:?}"
    );
}

#[test]
fn a_record_name_is_a_type_in_a_sig() {
    // A record is the language's nominal type and `defrecord` already emits one in its own
    // constructor sig — but the NAME could not be written in type position, so the natural
    // spelling warned "unknown type `circle`" about a type the checker held in
    // `*record-ids*` all along. Sealed ability names have resolved since ADR-181; a record
    // is the more obvious case. Bare and qualified spellings both resolve.
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord circle (r))\n\
         (sig area (circle -> float))\n\
         (defn area (c) (get c :r))\n\
         (sig qual (t/circle -> float))\n\
         (defn qual (c) (get c :r))\n\
         (defn ok () (area (circle 2)))\n\
         (defn okq () (qual (circle 2)))\n\
         (defn wider () (area (assoc (circle 2) :z 3)))",
    );
    assert!(!ws.iter().any(|w| w.contains("unknown type")), "{ws:?}");
    // The shape is `:__id__`-only and OPEN, so a record carrying extra fields is still one.
    assert!(!ws.iter().any(|w| w.contains("argument 1")), "{ws:?}");
}

#[test]
fn a_record_type_rejects_a_different_record_and_a_non_record() {
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord circle (r))\n\
         (defrecord square (s))\n\
         (sig area (circle -> float))\n\
         (defn area (c) (get c :r))\n\
         (defn bad1 () (area (square 2)))\n\
         (defn bad2 () (area 42))",
    );
    assert_eq!(
        ws.iter().filter(|w| w.contains("argument 1")).count(),
        2,
        "{ws:?}"
    );
}

#[test]
fn a_base_type_name_outranks_a_record_that_claimed_it() {
    // In a TYPE EXPRESSION `int` means the int kind, even where a root-namespace record has
    // taken the id `:int`. That is the opposite precedence to `sealed_members_ty` — there
    // the members are `impl` dispatch keys, here they are type syntax.
    let ws = file_warnings(
        "\
         (defrecord int (n))\n\
         (sig f (int -> int))\n\
         (defn f (n) (+ n 1))\n\
         (defn ok () (f 42))",
    );
    assert!(!ws.iter().any(|w| w.contains("argument 1")), "{ws:?}");
}

#[test]
fn an_ambiguous_bare_record_name_declines_rather_than_guessing() {
    // Two modules may each define `pt`. Choosing between them would produce a WRONG type
    // where declining produces a missing one — the ADR-181 "sound, not complete" rule. The
    // module naming it defines no `pt` of its own (its own would be the one it means).
    let ws = file_warnings_after(
        "(%load-string \"(defmodule amb-a) (defrecord pt (x y))\")\n\
         (%load-string \"(defmodule amb-b) (defrecord pt (m n))\")",
        "\
         (defmodule amb-c)\n\
         (sig amb (pt -> int))\n\
         (defn amb (p) 1)",
    );
    assert!(ws.iter().any(|w| w.contains("unknown type `pt`")), "{ws:?}");
}

/// [`file_warnings`] for a file checked once `loads` has loaded other modules into the
/// runtime it shares.
fn file_warnings_after(loads: &str, src: &str) -> Vec<String> {
    let mut interp = crate::Interp::new();
    interp.eval_str(loads).expect("load the other modules");
    let mut heap =
        crate::core::heap::Heap::with_regions(interp.heap.prelude_arc(), interp.heap.runtime_arc());
    heap.set_global(crate::core::value::EnvId::GLOBAL);
    let forms = crate::syntax::reader::read_all(&mut heap, src).expect("parse");
    check_file_mode(&mut heap, &forms, &[], false)
        .into_iter()
        .map(|(_, m)| m)
        .collect()
}

#[test]
fn sealed_over_builtin_kinds_accepts_its_own_members() {
    // `impl` dispatches on built-in kinds as well as records, so `:sealed [:int :float]` is
    // legal — and a member must not be turned into a record shape `%{__id__: :int}`, which
    // no int satisfies, or `(use-it 42)` warns on a program that runs correctly. Only
    // passing a real member exercises this: the exhaustiveness gate and the
    // reject-a-non-member path need just the id set.
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defability Sizey :sealed [:int :float] (sizey (self) :-> int))\n\
         (impl Sizey :int (sizey (n) n))\n\
         (impl Sizey :float (sizey (n) 0))\n\
         (sig use-it (Sizey -> int))\n\
         (defn use-it (x) (sizey x))\n\
         (defn good-int () (use-it 42))\n\
         (defn good-float () (use-it 1.5))",
    );
    assert!(!ws.iter().any(|w| w.contains("argument 1")), "{ws:?}");
}

#[test]
fn sealed_over_builtin_kinds_still_rejects_a_non_member() {
    // The other half of the contract: widening to the kinds' own lattice points must not cost
    // the rejection. A string is provably neither an int nor a float.
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defability Sizey :sealed [:int :float] (sizey (self) :-> int))\n\
         (impl Sizey :int (sizey (n) n))\n\
         (impl Sizey :float (sizey (n) 0))\n\
         (sig use-it (Sizey -> int))\n\
         (defn use-it (x) (sizey x))\n\
         (defn bad () (use-it \"not a number\"))",
    );
    assert!(
        ws.iter()
            .any(|w| w.contains("argument 1") && w.contains("int") && w.contains("float")),
        "{ws:?}"
    );
}

#[test]
fn sealed_over_records_keeps_its_id_precision() {
    // The control for the two above: a purely-record seal must still denote the precise
    // `%{__id__: …}` shape, not widen to `map`. This is what drives a precise non-member
    // rejection and sealed-`match` exhaustiveness (ADR-187 part 2).
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord circle (r))\n\
         (defrecord rect (w h))\n\
         (defability Shape :sealed [circle rect] (area (self) :-> float))\n\
         (impl Shape t/circle (area (c) (get c :r)))\n\
         (impl Shape t/rect (area (r) (get r :w)))\n\
         (sig total (Shape -> float))\n\
         (defn total (s) (area s))\n\
         (defn good () (total (circle 2)))\n\
         (defn bad () (total 42))",
    );
    // Pin the RENDERING, not the internal `:__id__` marker: a record type now prints as the
    // name you would write in a `sig`, never as the shape that carries its identity.
    assert!(
        ws.iter()
            .any(|w| w.contains("argument 1") && w.contains("t/circle | t/rect")),
        "{ws:?}"
    );
    assert_eq!(
        ws.iter().filter(|w| w.contains("argument 1")).count(),
        1,
        "only the int is a non-member; the circle must pass — {ws:?}"
    );
}

#[test]
fn sealed_member_id_that_collides_with_a_kind_name_is_the_record() {
    // A record declared at ROOT namespace registers under its bare name, so
    // `(defrecord ratio …)` owns the id `:ratio` — the identical dispatch key the built-in
    // ratio kind uses (the language conflates them: a real `1/2` reaches that record's impl).
    // Classifying members by spelling alone therefore read this member as the KIND and
    // rejected the record — reintroducing, in a narrower case, the bug being fixed. The
    // registry breaks the tie, and it must see THIS file's records: `nest check` expands but
    // never evaluates, so `*record-ids*` alone does not know them.
    let ws = file_warnings(
        "\
         (defrecord ratio (n d))\n\
         (defability Sz :sealed [ratio] (sz (self) :-> int))\n\
         (impl Sz ratio (sz (v) 1))\n\
         (sig g (Sz -> int))\n\
         (defn g (v) (sz v))\n\
         (defn ok () (g (ratio 1 2)))",
    );
    assert!(!ws.iter().any(|w| w.contains("argument 1")), "{ws:?}");
}

#[test]
fn sealed_member_colliding_with_a_kind_name_still_rejects_a_non_member() {
    let ws = file_warnings(
        "\
         (defrecord ratio (n d))\n\
         (defability Sz :sealed [ratio] (sz (self) :-> int))\n\
         (impl Sz ratio (sz (v) 1))\n\
         (sig g (Sz -> int))\n\
         (defn g (v) (sz v))\n\
         (defn bad () (g \"x\"))",
    );
    assert!(
        ws.iter()
            .any(|w| w.contains("argument 1") && w.contains("ratio")),
        "{ws:?}"
    );
}

#[test]
fn sealed_mixing_records_and_kinds_accepts_every_member() {
    // A seal may name both. The record half degrades to `map` in the union (`Ty::union`
    // widens a differing `fields` map away — sound, since it only ever accepts MORE), so a
    // mixed seal trades id precision for coverage. What must not happen is a member being
    // rejected.
    let ws = file_warnings(
        "\
         (defmodule t)\n\
         (defrecord money (cents))\n\
         (defability Amt :sealed [:int :float money] (amt (self) :-> float))\n\
         (impl Amt :int (amt (n) (* 1.0 n)))\n\
         (impl Amt :float (amt (n) n))\n\
         (impl Amt t/money (amt (m) (* 0.01 (get m :cents))))\n\
         (sig twice (Amt -> float))\n\
         (defn twice (x) (* 2.0 (amt x)))\n\
         (defn a () (twice 42))\n\
         (defn b () (twice 1.5))\n\
         (defn c () (twice (money 500)))",
    );
    assert!(!ws.iter().any(|w| w.contains("argument 1")), "{ws:?}");
}

// `(type-alias name T)` names a type for the checker (ADR-327): structural, so `name` in a
// `sig` IS `T` — a record shape, a tuple, another alias. Resolved for THIS file from its
// expanded `%register-type` forms (a checked file is never evaluated), qualified to the
// file's namespace; a recursive alias reads as `any` rather than looping; an unknown name
// is still an unknown type.
#[test]
fn type_alias_names_a_structural_type_for_sigs() {
    let src = "\
         (defmodule t)\n\
         (type-alias pane (record &open :rect (tuple int int int int) :selected bool))\n\
         (type-alias cell (tuple int int))\n\
         (type-alias maybe-cell (or nil cell))\n\
         (type-alias loopy (or nil (vector loopy)))\n\
         (sig rows (pane -> int))\n\
         (defn rows (p) (let ([_x _y _w h] (:rect p)) (math/quot (dec h) 2)))\n\
         (sig bad-field (pane -> int))\n\
         (defn bad-field (p) (%string-length (:rect p)))\n\
         (sig first-of (maybe-cell -> int))\n\
         (defn first-of (c) (if (nil? c) 0 (first c)))\n\
         (sig f-loop (loopy -> int))\n\
         (defn f-loop (l) 0)\n\
         (sig f-unknown (nosuch -> int))\n\
         (defn f-unknown (x) 0)\n\
         (defn bad-call () (rows \"not a pane\"))\n\
         (defn own-ns () (rows {:rect [0 0 80 24] :selected true}))";
    let strict = file_warnings_mode(src, true);
    // the alias resolves: a field read through it is typed, and a wrong argument is named
    assert!(
        strict.iter().any(|w| w
            .contains("%string-length: argument 1 expects string, got (tuple int, int, int, int)")),
        "{strict:?}"
    );
    // …and named as the alias the sig spelled, not as the shape it expands to
    assert!(
        strict
            .iter()
            .any(|w| w.contains("t/rows: argument 1 expects pane, got \"not a pane\"")),
        "{strict:?}"
    );
    // an unknown name is still reported (ADR-259); the alias names are not
    assert!(
        strict
            .iter()
            .any(|w| w.contains("sig f-unknown: unknown type `nosuch`")),
        "{strict:?}"
    );
    assert!(
        !strict.iter().any(|w| w.contains("unknown type `pane`")
            || w.contains("unknown type `cell`")
            || w.contains("unknown type `maybe-cell`")
            || w.contains("unknown type `loopy`")),
        "{strict:?}"
    );
    // `(dec h)` off the tuple is an int, `(first c)` off the narrowed alias is an int, and a
    // literal that fits the shape passes — strictly.
    assert!(
        !strict
            .iter()
            .any(|w| w.contains("t/rows: argument 1") && w.contains("own-ns")
                || w.contains("math/quot")
                || w.contains("first-of")),
        "{strict:?}"
    );
    assert_eq!(strict.len(), 3, "{strict:?}");
}

// `(type-alias (tree ?A) T)` is a type for each type it is given (ADR-1023).
#[test]
fn a_generic_alias_is_the_type_its_arguments_make_it() {
    let warnings = |body: &str| {
        file_warnings(&format!(
            "(defmodule t)\n\
             (type-alias (tree ?A) (or nil (tuple ?A (list (tree ?A)))))\n\
             (type-alias (entry ?K ?V) (tuple ?K ?V))\n\
             (type-alias row (entry int string))\n\
             (type-alias (rows ?V) (list (entry int ?V)))\n\
             (type-alias (nest ?A) (or nil (tuple ?A (nest (list ?A)))))\n\
             (sig depth ((tree int) -> int))\n(defn depth (t) 1)\n\
             (sig take-row (row -> int))\n(defn take-row (r) 1)\n\
             (sig take-rows ((rows keyword) -> int))\n(defn take-rows (r) 1)\n\
             (sig take-nest ((nest int) -> int))\n(defn take-nest (n) 1)\n\
             (sig root ((tree ?A) -> any))\n(defn root (t) (first t))\n\
             {body}"
        ))
    };
    for good in [
        "(depth nil)",
        "(depth [1 (list [2 (list [3 nil])])])",
        "(take-row [1 \"a\"])",
        "(take-rows (list [1 :a]))",
        "(take-nest [1 [(list 1) nil]])",
        "(root [1 nil])",
        "(root [\"a\" nil])",
    ] {
        let found = warnings(&format!("(defn go () {good})"));
        assert!(found.is_empty(), "{good}: {found:?}");
    }
    for (bad, expects) in [
        ("(depth [\"x\" nil])", "expects (tree int)"),
        (
            "(depth [1 (list [2 (list [3 (list [\"x\" nil])])])])",
            "expects (tree int)",
        ),
        ("(take-row [\"a\" 1])", "expects "),
        ("(take-rows (list [1 2]))", "expects (rows keyword)"),
        ("(take-nest [1 [1 nil]])", "expects (nest int)"),
    ] {
        let found = warnings(&format!("(defn go () {bad})"));
        assert!(
            found.len() == 1 && found[0].contains(expects),
            "{bad}: {found:?}"
        );
    }
    // Two applications of one alias are two types, each named as it was written.
    let found = warnings("(sig other ((tree string) -> int))\n(defn other (t) (depth t))");
    assert!(
        found.len() == 1 && found[0].contains("expects (tree int), got (tree string)"),
        "{found:?}"
    );
    let found = warnings("(sig other ((tree int) -> int))\n(defn other (t) (depth t))");
    assert!(found.is_empty(), "{found:?}");
}

// The argument can be a recursive type, whose reference to itself is its own; and a record the
// body names keeps its own `?A`, which is any type and not the alias's.
#[test]
fn a_generic_alias_leaves_other_types_references_and_variables_alone() {
    let warnings = |body: &str| {
        let loads = "(defmodule crates)\n(defrecord crate ((held ?A)))";
        let src = format!(
            "(defmodule t (:use crates))\n\
             (type-alias json (or nil bool string (vector json)))\n\
             (type-alias (tree ?A) (or nil (tuple ?A (list (tree ?A)))))\n\
             (type-alias (stack ?A) (tuple ?A crate))\n\
             (sig take-tree ((tree json) -> int))\n(defn take-tree (t) 1)\n\
             (type-alias (deep ?A) (or ?A (vector (deep ?A)) (map keyword (deep ?A))))\n\
             (sig take-deep ((deep json) -> int))\n(defn take-deep (d) 1)\n\
             (sig a-stack (int -> (stack int)))\n(defn a-stack (n) [n (crate n)])\n\
             (sig take-stack ((stack int) -> int))\n(defn take-stack (s) 1)\n\
             {body}"
        );
        file_warnings_after(loads, &src)
    };
    let mut wrong = Vec::new();
    for good in [
        "(take-tree [[true [\"a\"]] nil])",
        "(take-tree [\"a\" (list [[[\"b\"]] nil])])",
        "(take-tree [[[[[\"b\"]]]] (list [nil (list [true nil])])])",
        "(take-deep [{:a [true]}])",
        "(take-deep {:a [[{:b \"s\"}]]})",
        "(%string-length (:held (second (a-stack 1))))",
        "(take-stack [1 (crate 2)])",
        "(take-stack [1 (crate \"a\")])",
    ] {
        let found = warnings(&format!("(defn go () {good})"));
        if !found.is_empty() {
            wrong.push(format!("{good}: {found:?}"));
        }
    }
    for bad in [
        "(take-tree [1 nil])",
        "(take-tree [[true [1]] nil])",
        "(take-tree [\"a\" (list [[1] nil])])",
        "(take-tree [[\"a\" (list nil)] nil])",
        "(take-deep [{:a [1]}])",
        "(take-deep {:a [[{:b 1}]]})",
        "(take-deep [[[{:b [[1]]}]]])",
        "(take-stack [\"a\" (crate 2)])",
    ] {
        let found = warnings(&format!("(defn go () {bad})"));
        if found.len() != 1 {
            wrong.push(format!("{bad}: {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_generic_alias_applied_wrongly_is_reported() {
    for (form, problem) in [
        (
            "(sig f ((tree int int) -> int))\n(defn f (t) 1)",
            "`tree` takes 1 type, given 2",
        ),
        (
            "(sig f (tree -> int))\n(defn f (t) 1)",
            "`tree` takes 1 type, given 0",
        ),
        (
            "(sig f ((tree strng) -> int))\n(defn f (t) 1)",
            "unknown type `strng`",
        ),
        (
            "(sig f ((cell int) -> int))\n(defn f (t) 1)",
            "`cell` takes no types",
        ),
        (
            "(type-alias bad (list strng))",
            "type-alias bad: unknown type `strng`",
        ),
        (
            "(type-alias (bad ?A) (list strng ?A))",
            "type-alias bad: unknown type `strng`",
        ),
        (
            "(type-alias bad (tree))",
            "type-alias bad: `tree` takes 1 type, given 0",
        ),
    ] {
        let found = file_warnings(&format!(
            "(defmodule t)\n(type-alias (tree ?A) (tuple ?A))\n(type-alias cell (tuple int))\n{form}"
        ));
        assert!(
            found.len() == 1 && found[0].contains(problem),
            "{form}: {found:?}"
        );
    }
}

// A SELF-REFERENTIAL alias is a μ type (C14) — typed at EVERY depth, not one.
//
// `alias_ty` binds the alias's own name the way `(rec X …)` binds `X`, so the alias and
// the hand-written `(rec X …)` spellings agree at every depth (a fixed unroll would type
// `(:v (:l t))` and leave `(:v (:l (:l t)))` unknown).
#[test]
fn a_self_referential_alias_is_typed_at_every_depth() {
    let src = "\
         (defmodule t)\n\
         (type-alias tree (or nil (record :v int :l tree :r tree)))\n\
         (sig root (tree -> int))\n\
         (defn root (t) (%string-length (:v t)))\n\
         (sig one-deep (tree -> int))\n\
         (defn one-deep (t) (%string-length (:v (:l t))))\n\
         (sig two-deep (tree -> int))\n\
         (defn two-deep (t) (%string-length (:v (:l (:l t)))))\n\
         (sig four-deep (tree -> int))\n\
         (defn four-deep (t) (%string-length (:v (:l (:l (:l (:l t)))))))";
    let ws = file_warnings_mode(src, false);
    // Every level sees `:v` as `nil | int`, disjoint from string — including the ones past
    // the old unrolling bound, which is the whole point.
    for read in [
        "(:v t)",
        "(:v (:l t))",
        "(:v (:l (:l t)))",
        "(:v (:l (:l (:l (:l t)))))",
    ] {
        assert!(
            ws.iter()
                .any(|w| w.contains("expects string, got nil | int") && w.contains(read)),
            "depth {read} must be typed: {ws:?}"
        );
    }
    assert_eq!(ws.len(), 4, "{ws:?}");
}

/// The value side, both ways, at a depth the old unrolling could not reach: a valid tree is
/// accepted however deep it nests (the false-positive direction, which is what a μ type
/// that is too NARROW would break), and a bad leaf is caught however deep it sits.
#[test]
fn a_self_referential_alias_accepts_a_deep_value_and_refuses_a_deep_leaf() {
    let head = "(defmodule t)\n\
                (type-alias tree (or nil (record :v int :l tree :r tree)))\n\
                (sig take (tree -> int))\n\
                (defn take (t) 1)\n";
    // Valid to depth 4.
    let deep_ok = "(defn ok () (take {:v 1 :l {:v 2 :l {:v 3 :l {:v 4 :l nil :r nil} \
                   :r nil} :r nil} :r nil}))";
    let ws = file_warnings_mode(&format!("{head}{deep_ok}"), true);
    assert!(ws.is_empty(), "a deep valid tree must pass: {ws:?}");
    // A string `:v` at depth 2 — past the old bound — is refused.
    let deep_bad = "(defn bad () (take {:v 1 :l {:v 1 :l {:v \"bad\" :l nil :r nil} \
                    :r nil} :r nil}))";
    let ws = file_warnings_mode(&format!("{head}{deep_bad}"), true);
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(ws[0].contains("expects tree"), "{ws:?}");
}

/// Mutually recursive aliases collapse to ONE binder by substitution, which the lattice can
/// hold: `jval` references `jarr` references `jval`, and the inner reference binds to the
/// outer alias's binder. Deeper mutual cycles still unroll, because `Ty` carries one `mu`
/// flag and a boolean `rec_ref` — no de Bruijn index — so a reference inside two binders
/// could not say which it meant. That is the "nested self-reference across binders stays
/// out" the item reserved, and the pin below is that it stays SOUND there, not precise:
/// an alias whose body has a `(rec …)` of its own keeps the unrolling and must not reject
/// a valid value.
#[test]
fn mutual_aliases_collapse_to_one_binder_and_nested_binders_stay_sound() {
    let src = "(defmodule t)\n\
               (type-alias jarr (or nil (vector jval)))\n\
               (type-alias jval (or nil number string jarr))\n\
               (sig take (jval -> int))\n\
               (defn take (v) 1)\n\
               (defn ok () (take [1 \"a\" [2 [3]]]))\n\
               (defn bad () (take (fn () 1)))\n\
               (defn deep-bad () (take [[[[(fn () 1)]]]]))";
    let ws = file_warnings_mode(src, true);
    assert_eq!(ws.len(), 2, "{ws:?}");
    assert!(
        ws.iter().any(|w| w.contains("got a function")),
        "the shallow one: {ws:?}"
    );
    // The DEEP one is what needs the single binder: under the old unrolling the fourth
    // level read `any` and this passed, so it is the assertion that makes the collapse
    // claim non-vacuous.
    assert!(
        ws.iter().any(
            |w| w.contains("deep-bad") || w.contains("(tuple (tuple (tuple (tuple () -> 1))))")
        ),
        "a bad leaf four levels down must be caught: {ws:?}"
    );
    // An alias whose body carries its own `(rec …)` is left to the unrolling — no second
    // binder is created — and a valid value must still pass.
    let src = "(defmodule t)\n\
               (type-alias nested (or nil (rec Y (or nil (vector nested)))))\n\
               (sig take (nested -> int))\n\
               (defn take (n) 1)\n\
               (defn ok () (take nil))\n\
               (defn ok2 () (take [nil]))";
    let ws = file_warnings_mode(src, true);
    assert!(ws.is_empty(), "the widening must not reject: {ws:?}");
}

/// A μ is only a type when it is CONTRACTIVE — the recursive reference occurring guarded,
/// under a constructor, not as a bare alternative of the body. Each shape below is
/// writable and denotes nothing, and unguarded would **crash the checker**: unrolling
/// substitutes the body for the reference and reproduces a bare reference, forever, so one
/// call site is a stack overflow. The explicit `(rec X (or nil X))` is reachable from any
/// sig (ADR-349); the alias forms from C14.
///
/// Each answers `any` — the type with no content — so the relation terminates and nothing
/// is claimed. This test exists to fail by TIMING OUT or aborting if the guard goes, which
/// nextest contains to the one case.
#[test]
fn a_non_contractive_recursive_type_is_not_built() {
    for src in [
        // the explicit binder, ADR-349's own grammar
        "(sig f ((rec X X) -> int))\n(defn f (x) 1)\n(defn g () (f 42))",
        "(sig f ((rec X (or nil X)) -> int))\n(defn f (x) 1)\n(defn g () (f nil))",
        // an alias that is only itself
        "(type-alias loop loop)\n(sig f (loop -> int))\n(defn f (x) 1)\n(defn g () (f 42))",
        // two aliases that are only each other — a one-member `or` IS its member
        "(type-alias a (or b))\n(type-alias b (or a))\n\
         (sig f (a -> int))\n(defn f (x) 1)\n(defn g () (f 42))",
        // content beside the reference, but the reference still unguarded
        "(type-alias nilish (or nil nilish))\n\
         (sig f (nilish -> int))\n(defn f (x) 1)\n(defn g () (f nil))",
    ] {
        let ws = file_warnings_mode(&format!("(defmodule t)\n{src}"), true);
        assert!(
            !ws.iter().any(|w| w.contains("argument 1")),
            "a type with no content claims nothing about its argument: {src}\n{ws:?}"
        );
    }
    // The neighbour that must still be built: the reference is inside the record, so a
    // value has to be consumed to reach it, and the μ is a real type.
    let ws = file_warnings_mode(
        "(defmodule t)\n\
         (type-alias tree (or nil (record :v int :l tree :r tree)))\n\
         (sig f (tree -> int))\n\
         (defn f (t) 1)\n\
         (defn g () (f {:v 1 :l {:v \"bad\" :l nil :r nil} :r nil}))",
        true,
    );
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(ws[0].contains("expects tree"), "{ws:?}");
}

#[test]
fn a_bare_type_name_means_its_own_modules_type_before_any_other_modules() {
    // `web`'s `(sig parse-body (conn -> conn))` means `web`'s record `conn`. With a second
    // record `conn` loaded the global record rule declines, and the global alias rule then
    // found ANOTHER module's `(type-alias conn …)` — an open record shape `web`'s own record
    // does not have — so the module's own constructor call was reported as a mismatch. The
    // runtime contract had the same fault (builtins/type_scope.rs).
    let ws = file_warnings_after(
        "(%load-string \"(defmodule scope-pg) (type-alias conn (record &open :buf bytes :off int))\")\n\
         (%load-string \"(defmodule scope-other) (defrecord conn (fd))\")",
        "\
         (defmodule scope-web)\n\
         (defrecord conn (path))\n\
         (defrecord other (x))\n\
         (sig parse-body (conn -> conn))\n\
         (defn parse-body (c) c)\n\
         (defn ok () (parse-body (conn \"/\")))\n\
         (defn bad () (parse-body (other 1)))",
    );
    assert_eq!(
        ws.iter().filter(|w| w.contains("argument 1")).count(),
        1,
        "only `bad` passes a value that is not `web`'s conn — {ws:?}"
    );
}

// Two modules in one file (ADR-223) that each define a record of the same name: each
// constructor's declared result is ITS module's record. Every declaration in a file was
// qualified with the first module, so the second `(sig live-view …)` was filed over the
// first, and the first constructor read the other module's record as its declared result —
// a type-mismatch on correct code (hatch's markup test, five views in one file).
#[test]
fn same_named_records_in_two_modules_of_one_file_keep_their_own_types() {
    let ws = file_warnings_mode(
        "(defmodule views/both)\n(defrecord live-view ())\n(defn make () (live-view))\n\
         (defmodule views/both-second)\n(defrecord live-view ())\n(defn make () (live-view))\n",
        true,
    );
    assert!(
        !ws.iter().any(|w| w.contains("declared return type")),
        "{ws:?}"
    );
}

/// An opaque record's name is a type of its own (ADR-1026): two of them are apart, no field
/// is read from one, and the updater knows each field's name and type.
#[test]
fn an_opaque_record_is_a_type_with_no_fields_to_read() {
    let module = |body: &str| {
        file_warnings(&format!(
            "(defmodule bank)\n\
             (defrecord account (id:int balance:int) :opaque)\n\
             (defrecord email (text:string) :opaque)\n\
             (defn open (id:int) (account id 0))\n\
             {body}"
        ))
    };
    let fine = module(
        "(defn pay (acc:account amount:int -> account)\n\
           (account-with acc :balance (- (account-balance acc) amount)))\n\
         (sig worth ((or nil account) -> int))\n\
         (defn worth (acc) (if acc (account-balance acc) 0))\n\
         (defn used () (worth (pay (open 1) 5)))",
    );
    assert!(fine.is_empty(), "{fine:?}");
    for (misuse, said) in [
        ("(defn f (acc:account) (get acc :balance))", "bank/account"),
        ("(defn f () (:id (open 1)))", "bank/account"),
        ("(defn f (acc:account) (assoc acc :id 1))", "bank/account"),
        ("(defn f (acc:account) (keys acc))", "bank/account"),
        (
            "(defn f (mail:email) (account-balance mail))",
            "expects bank/account, got bank/email",
        ),
        (
            "(defn f () (account-balance {:id 1 :balance 2}))",
            "expects bank/account",
        ),
        (
            "(defn f (acc:account) (account-with acc :balnce 1))",
            "no field :balnce",
        ),
        // whichever pair it is in
        (
            "(defn f (acc:account) (account-with acc :id 1 :balance \"x\"))",
            "no clause accepts",
        ),
        (
            "(defn f (acc:account) (account-with acc :id 1 :balnce 2))",
            "account-with: bank/account has no field :balnce — it has :",
        ),
        (
            "(defn f (acc:account) (account-with acc :id 1 :balance))",
            "the field :balance is given no value",
        ),
        (
            "(defn f (acc:account) (do (account-with acc :id 1) acc))",
            "the result of `account-with` is discarded",
        ),
        (
            "(defn f (acc:account) (get acc :balance))",
            "only its own module reads its fields",
        ),
        (
            "(impl Seqable account (->seq (acc) [(account-id acc)]))",
            "would never be called",
        ),
        (
            "(defn f (acc:account) (account-with acc :balance \"x\"))",
            "no clause accepts",
        ),
        (
            "(defn f (acc:account) (string/upper (account-balance acc)))",
            "expects string, got int",
        ),
        ("(defn f (acc:account) (+ acc 1))", "bank/account"),
    ] {
        let warnings = module(misuse);
        assert!(
            warnings.iter().any(|warning| warning.contains(said)),
            "{misuse} — {warnings:?}"
        );
    }
}

/// Mistakes with a record that run without a word: each is reported, and the right spelling
/// beside it is not.
#[test]
fn a_mistake_with_a_record_that_runs_silently_is_reported() {
    let module = |body: &str| {
        file_warnings(&format!(
            "(defmodule geo)\n(defrecord point (x:int))\n(defrecord size (w:int))\n\
             (defrecord key (n:int))\n\
             (impl Comparable [key key] (compare-to (one two) (compare (key-n one) (key-n two))))\n\
             {body}"
        ))
    };
    for (wrong, said, right) in [
        (
            "(defn f (m:map) (do (assoc m :a 1) m))",
            "the result of `assoc` is discarded",
            "(defn f (m:map) (let (m (assoc m :a 1)) m))",
        ),
        (
            "(defn f (m:map) (conj [1] 2) m)",
            "the result of `conj` is discarded",
            "(defn f () (conj [1] 2))",
        ),
        (
            "(defn f (p:point) (match p ((record size) 1) (_ 0)))",
            "never size",
            "(defn f (p:(or point size)) (match p ((record size) 1) (_ 0)))",
        ),
        (
            "(defn f (p:(or point size)) (match p ((record point) 1)))",
            "no clause handles :geo/size",
            "(defn f (p:(or point size)) (match p ((record point) 1) ((record size) 2)))",
        ),
        (
            "(defn f (p:point) (if (= (record-id p) :geo/size) 1 0))",
            "never be equal",
            "(defn f (p:(or point size)) (if (= (record-id p) :geo/size) 1 0))",
        ),
        (
            "(defn f () (sort [(point 1) (point 2)]))",
            "sort: no impl of `compare-to`",
            "(defn f () (sort [(key 1) (key 2)]))",
        ),
    ] {
        let warnings = module(wrong);
        assert!(
            warnings.iter().any(|warning| warning.contains(said)),
            "{wrong} — {warnings:?}"
        );
        let warnings = module(right);
        assert!(warnings.is_empty(), "{right} — {warnings:?}");
    }
}
