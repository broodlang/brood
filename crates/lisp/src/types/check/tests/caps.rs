//! The checker's budgets DECLINE, never lie (B6): a fixpoint that does not
//! settle, a specialization budget that runs out, an expression past the depth cap — each
//! reads the affected answers as unknown (sound) and says so with one `checker gave up:`
//! note. These pin that the note appears when a cap is hit, that it is the ONLY diagnostic
//! (the decline never manufactures a warning), and that a return which merely grows
//! structurally is widened to a fixpoint rather than reported.

use super::*;

fn gave_up(warnings: &[String]) -> Vec<&String> {
    warnings
        .iter()
        .filter(|w| w.starts_with("checker gave up:"))
        .collect()
}

#[test]
fn a_same_file_macro_reports_the_opaque_derivation_once() {
    // The commonest cap: a macro defined and used in the same file is unexpanded when
    // the caller-derived parameters are collected, so every derivation in the file
    // declines, and must say so — silence reads as a fully checked file.
    let warnings = file_warnings(
        "(defmodule caps-opaque)
         (defmacro my-or (a b) `(let ((v ~a)) (if v v ~b)))
         (defn- pick (x) (my-or x 1))
         (defn use-pick () (pick 2))",
    );
    let notes = gave_up(&warnings);
    assert_eq!(
        notes.len(),
        1,
        "one note for the whole file, got {warnings:?}"
    );
    assert!(
        notes[0].contains("an unexpanded macro call keeps every caller-derived parameter unknown")
    );
    assert_eq!(
        warnings.len(),
        1,
        "the decline is the only diagnostic: {warnings:?}"
    );
}

#[test]
fn a_parameter_named_like_a_macro_is_not_an_unexpanded_macro_call() {
    // The parameter list is not code: `(fn (match) …)` walked as a form was a call of the
    // `match` macro, and one such lambda anywhere made every derivation in the file decline
    // (an unrelated helper's `(inc index)` then read `number`, and `--strict` blamed it).
    // The multi-clause form's parameter lists are skipped the same way.
    let warnings = file_warnings(
        "(defmodule caps-param-named-macro)
         (defn- step (i) (inc i))
         (defn use-step () (step 1))
         (defn found (xs column)
           (seq/find xs (fn (match) (< (:start match) column))))
         (defn arms (x) ((fn ((cond) cond) ((cond when) when)) x))",
    );
    assert!(gave_up(&warnings).is_empty(), "no decline: {warnings:?}");
}

#[test]
fn a_call_of_a_local_named_like_a_macro_is_not_an_unexpanded_macro_call() {
    // KI-433: `(defn due (model spawn) … (spawn model))` read as the `spawn` macro left
    // unexpanded, and every derivation in the file declined.
    for (bound_by, form) in [
        (
            "a parameter",
            "(defn due (model spawn) (spawn (step model)))",
        ),
        (
            "an optional one",
            "(defn due (model &optional (spawn nil)) (if spawn (spawn (step model)) 1))",
        ),
        (
            "a let",
            "(defn due (model action) (let (spawn action) (spawn (step model))))",
        ),
        (
            "a let, called by a later binding",
            "(defn due (model action) (let (spawn action moved (spawn (step model))) moved))",
        ),
        (
            "a let that names no private function",
            "(defn due (model action) (let (spawn action) (spawn model)))",
        ),
        (
            "a lambda's parameter",
            "(defn due (model actions) (map actions (fn (spawn) (spawn (step model)))))",
        ),
        (
            "a letrec",
            "(defn due (model) (letrec (spawn (fn (left) (if (= left 0) model (spawn (- left 1))))) (spawn 3)))",
        ),
    ] {
        let warnings = file_warnings(&format!(
            "(defmodule caps-local-named-macro)
             (defn- step (i) (inc i))
             (defn use-step () (step 1))
             {form}"
        ));
        assert!(
            gave_up(&warnings).is_empty(),
            "{bound_by}: no decline: {warnings:?}"
        );
    }
}

#[test]
fn a_macro_call_outside_the_local_that_has_its_name_still_declines() {
    // The local's name is the macro again past its scope.
    let warnings = file_warnings(
        "(defmodule caps-local-then-macro)
         (defmacro my-or (a b) `(let ((v ~a)) (if v v ~b)))
         (defn- pick (x) x)
         (defn use-pick (x) (do (let (my-or inc) (my-or 1)) (pick (my-or x 1))))",
    );
    assert_eq!(gave_up(&warnings).len(), 1, "one decline: {warnings:?}");
}

#[test]
fn a_macro_call_in_a_multi_clause_fn_still_declines() {
    // A multi-clause fn's first clause was read as a parameter list, which bound `my-or`
    // (the head of its body) as a local in every clause: no decline.
    let warnings = file_warnings(
        "(defmodule caps-multi-clause-macro)
         (defmacro my-or (a b) `(let ((v ~a)) (if v v ~b)))
         (defn- pick (x) x)
         (defn use-pick ((x) (my-or (pick x) 1)) ((x y) (my-or (pick x) y)))",
    );
    assert_eq!(gave_up(&warnings).len(), 1, "one decline: {warnings:?}");
}

#[test]
fn a_clause_parameter_named_like_a_macro_is_a_local_in_its_own_clause_alone() {
    let warnings = file_warnings(
        "(defmodule caps-clause-local)
         (defn- step (i) (inc i))
         (defn use-step () (step 1))
         (defn due ((spawn) (spawn (step 1))) ((model spawn) (spawn (step model))))",
    );
    assert!(gave_up(&warnings).is_empty(), "no decline: {warnings:?}");
    let warnings = file_warnings(
        "(defmodule caps-clause-local-leaks)
         (defmacro my-or (a b) `(let ((v ~a)) (if v v ~b)))
         (defn- pick (x) x)
         (defn use-pick ((my-or) (my-or 1)) ((x y) (my-or (pick x) y)))",
    );
    assert_eq!(gave_up(&warnings).len(), 1, "one decline: {warnings:?}");
}

#[test]
fn a_macro_call_in_a_parameter_default_still_declines() {
    // A default is code: an unexpanded macro there is walked, and still declines.
    let warnings = file_warnings(
        "(defmodule caps-default-macro)
         (defmacro my-or (a b) `(let ((v ~a)) (if v v ~b)))
         (defn- pick (x) x)
         (defn use-pick (&optional (y (my-or nil 1))) (pick y))",
    );
    assert_eq!(gave_up(&warnings).len(), 1, "one decline: {warnings:?}");
}

#[test]
fn a_form_past_the_depth_cap_is_reported_not_silently_unknown() {
    let mut interp = crate::Interp::new();
    let x = Value::Sym(crate::core::value::intern("x"));
    let deep = nest_form(
        &mut interp,
        "inc",
        (infer::MAX_EXPR_TY_DEPTH + 64) as usize,
        x,
    );
    let defn = reader::read_one(&mut interp.heap, "(defn f (x) nil)").unwrap();
    let items = items_of(&interp, defn);
    let deep_fn = mk_list(&mut interp, &[items[0], items[1], items[2], deep]);
    let warnings: Vec<String> = check_file(&mut interp.heap, &[deep_fn])
        .into_iter()
        .map(|(_, m)| m)
        .collect();
    let notes = gave_up(&warnings);
    assert_eq!(notes.len(), 1, "{warnings:?}");
    assert!(
        notes[0].contains("nested past the depth cap"),
        "{}",
        notes[0]
    );
}

#[test]
fn a_long_chain_of_lets_in_result_position_is_not_past_the_depth_cap() {
    // A `let`'s body, a `do`'s last form and an `if`'s arms ARE their parent's value: a
    // chain of them is one expression going on, and spends no level of the cap. A long
    // `let` reaches the checker as a let per binding, so b3d-stride's 79-binding `moved`
    // read "checker gave up" with no operand nested deeper than 17, and its return was
    // unknown. Here the chain's value is the string "zero", and only a typed chain says `inc`
    // gets it.
    let length = (infer::MAX_EXPR_TY_DEPTH + 72) as usize;
    let mut body = String::from("(if (= v0 0) \"zero\" (do v0 \"many\"))");
    for level in (0..length).rev() {
        let binder = if level == 0 {
            "v0".to_string()
        } else {
            format!("_v{level}")
        };
        body = format!("(let ({binder} {level}) {body})");
    }
    let warnings = file_warnings(&format!(
        "(defmodule caps-long-let)
         (defn chain () {body})
         (defn use-chain () (inc (chain)))"
    ));
    assert!(gave_up(&warnings).is_empty(), "no decline: {warnings:?}");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("inc") && w.contains("\"zero\"")),
        "the chain's string reaches inc: {warnings:?}"
    );
}

#[test]
fn a_structurally_growing_return_widens_to_a_fixpoint_without_a_note() {
    // Kleene-from-⊥ seeding: `bn`'s self-call reads `never` in round one, then `nil`,
    // then `nil | (list any)`, then a deeper list … — unbounded unless each round is
    // widened against the last. The joint loop always widened; same-file inference (the return
    // fixpoint) did not, and 34 std/tests functions "were still moving" after 16
    // rounds the day the note was added. Sabotage: drop the widening in same-file inference and
    // this reports a note.
    let warnings = file_warnings(
        "(defmodule caps-widen)
         (defn- nest (n) (if (= n 0) :leaf (list (nest (- n 1)))))
         (defn use-nest () (nest 3))",
    );
    assert!(gave_up(&warnings).is_empty(), "{warnings:?}");
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn a_clean_file_reports_no_cap() {
    let warnings = file_warnings(
        "(defmodule caps-clean)
         (defn- twice (x) (* 2 x))
         (defn four () (twice 2))",
    );
    assert!(gave_up(&warnings).is_empty(), "{warnings:?}");
}

#[test]
fn a_union_widened_blindly_is_reported() {
    // Unions keep eight alternatives; a ninth merges two that a check could tell apart, and a
    // finding against one of them can vanish. Five tagged arms, one past the cap of old, report
    // the `nil` reaching `string/upper`; nine say that something was merged.
    let five = file_warnings(
        "(defn r (k) (case k :a [:a 1] :b [:b \"x\"] :c [:c true] :e [:e \"s\"] [:d nil]))\n\
         (defn u (k) (match (r k) ([:d v] (string/upper v)) (_ \"\")))",
    );
    assert!(five.iter().any(|w| w.contains("got nil")), "{five:?}");
    let nine = file_warnings(
        "(defn r (k) (case k :a [:a 1] :b [:b \"x\"] :c [:c true] :e [:e \"s\"] :f [:f 2] \
                         :g [:g \"y\"] :h [:h false] :d [:d nil] [:i \"z\"]))\n\
         (defn u (k) (match (r k) ([:d v] (string/upper v)) (_ \"\")))",
    );
    assert!(
        nine.iter()
            .any(|w| w.contains("alternatives and") && w.contains("widened")),
        "{nine:?}"
    );
}

#[test]
fn a_table_of_tagged_rows_iterated_is_not_a_blind_widening() {
    // A vector literal of rows keyed by literals is a tuple of those rows, exact at every
    // position; iterating it reads the union of its slots, which past eight alternatives
    // merges columns. That loses which value went with which across rows, which is what "any
    // element of the table" means, not a finding: b3d's glTF attribute table was eight notes
    // at every re-typing (524 in all) before the element view stopped counting.
    let warnings = file_warnings(
        "(defmodule caps-table)
         (def attributes [[:positions :POSITION] [:normals :NORMAL] [:uvs :TEXCOORD_0]
                          [:tangents :TANGENT] [:weights :WEIGHTS_0] [:joints :JOINTS_0]
                          [:colours :COLOR_0] [:lightmap :TEXCOORD_1] [:detail :TEXCOORD_2]
                          [:mask :TEXCOORD_3]])
         (defn names () (map attributes (fn ([key name]) [key (->string name)])))",
    );
    assert!(gave_up(&warnings).is_empty(), "{warnings:?}");
}

#[test]
fn a_union_widened_blindly_counts_once_however_often_it_is_typed() {
    // The note counts distinct unions: the same nine tagged arms typed at three call sites
    // are one union lost, not three.
    let warnings = file_warnings(
        "(defn r (k) (case k :a [:a 1] :b [:b \"x\"] :c [:c true] :e [:e \"s\"] :f [:f 2] \
                         :g [:g \"y\"] :h [:h false] :d [:d nil] [:i \"z\"]))\n\
         (defn u (k) (match (r k) ([:d v] (string/upper v)) (_ \"\")))\n\
         (defn v (k) (match (r k) ([:a n] (+ n 1)) (_ 0)))\n\
         (defn w (k) (match (r k) ([:b s] (string/upper s)) (_ \"\")))",
    );
    let notes = gave_up(&warnings);
    assert!(
        notes.iter().any(|w| w.contains(" 1 union had more than")),
        "{warnings:?}"
    );
}

#[test]
fn a_recursive_call_that_nests_its_argument_settles_on_a_recursive_type() {
    // `acc` is `1`, then `1 | (list 1)`, then a level more each round: it never settled, and the
    // call had the function's general type. Folded, the result is known to be no string.
    let warnings = file_warnings(
        "(defmodule caps-nesting)
         (defn wrap (n acc) (if (= n 0) acc (wrap (- n 1) (list acc))))
         (defn use-wrap () (string/upper (wrap 400 1)))",
    );
    assert!(gave_up(&warnings).is_empty(), "{warnings:?}");
    assert!(
        warnings.iter().any(|w| w.contains("string/upper")),
        "the wrapped number reaches string/upper: {warnings:?}"
    );
}

#[test]
fn a_parameter_that_rises_to_any_is_unknown_and_not_every_kind() {
    // The recursive call passes an element of a map, which may be anything. Read as a value
    // that IS of every kind, what is left once a map is ruled out holds failures and vectors,
    // and testing a field of the result was reported (hatch's request bodies, 9 findings).
    // The function is a loaded one, as hatch's is: that is when a call is re-typed.
    let mut interp = crate::Interp::new();
    interp
        .eval_str(
            "(do (defn caps-text-keys (v)
                   (cond (map? v) (fold (%map-pairs v) {}
                                    (fn (m kv) (assoc m (->string (first kv)) (caps-text-keys (first (rest kv))))))
                         (vector? v) (seq/mapv v caps-text-keys)
                         else v))
                 (sig caps-text-keys (any -> any)))",
        )
        .unwrap_or_else(|e| panic!("{}", e.message()));
    let form = reader::read_one(
        &mut interp.heap,
        "(defn use-it (m:map) (if (get (caps-text-keys m) \"name\") 1 2))",
    )
    .unwrap();
    let warnings: Vec<String> = check_file(&mut interp.heap, &[form])
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn a_clause_that_earlier_ones_cover_together_is_found_among_many_shapes() {
    // `[:b (or :x :y)]` is covered by `[:b :x]` and `[:b :y]` between them and by neither
    // alone. Past four shapes that was not asked, and past eight the question was refused: the
    // shapes with another tag have to be left out of it.
    let shapes = "([:a _] 1) ([:b :x] 2) ([:b :y] 3) ([:c _] 4) ([:d _] 5) ([:e _] 6) \
                  ([:f _] 7) ([:g _] 8) ([:h _] 9) ([:i _] 10)";
    let covered = file_warnings(&format!(
        "(defmodule caps-covered) (defn pick (v) (match v {shapes} ([:b (or :x :y)] 7) (_ 8)))"
    ));
    assert!(
        covered.iter().any(|w| w.contains("unreachable clause")),
        "{covered:?}"
    );
    let open = file_warnings(&format!(
        "(defmodule caps-open) (defn pick (v) (match v {shapes} ([:b (or :x :z)] 7) (_ 8)))"
    ));
    assert!(open.is_empty(), "{open:?}");
}

#[test]
fn a_chain_of_aliases_past_the_limit_says_its_end_is_any() {
    let mut source = String::from("(defmodule caps-aliases) (type-alias link300 int)");
    for link in (0..300).rev() {
        source += &format!(" (type-alias link{link} link{})", link + 1);
    }
    source += " (defn use-link (v:link0) v)";
    let warnings = file_warnings(&source);
    assert!(
        gave_up(&warnings)
            .iter()
            .any(|w| w.contains("chain of type aliases")),
        "{warnings:?}"
    );
}

#[test]
fn an_answer_kept_for_the_run_reports_its_limits_in_every_file_that_uses_it() {
    // What a loaded function returns is worked out once. The second file is handed the kept
    // answer, which rests on the same limit, so its notes must not depend on being first.
    let mut interp = crate::Interp::new();
    let chain = (0..40).fold("x".to_string(), |inner, _| format!("(first {inner})"));
    interp
        .eval_str(&format!("(defn caps-deep-first (x) {chain})"))
        .unwrap_or_else(|e| panic!("{}", e.message()));
    let mut notes_of = |source: &str| -> Vec<String> {
        let form = reader::read_one(&mut interp.heap, source).unwrap();
        check_file(&mut interp.heap, &[form])
            .into_iter()
            .map(|(_, message)| message)
            .filter(|message| message.starts_with("checker gave up:"))
            .collect()
    };
    let first = notes_of("(defn one () (caps-deep-first (list 1)))");
    let second = notes_of("(defn two () (caps-deep-first (list 1)))");
    assert!(
        first.iter().any(|note| note.contains("chain of accessors")),
        "{first:?}"
    );
    assert_eq!(first, second);
    assert!(notes_of("(defn three () 3)").is_empty());
}

#[test]
fn a_loaded_function_that_builds_a_tree_has_a_recursive_result() {
    // b3d's box tree: a round's union took the reference for its own binder's (KI-464), so the
    // result alternated between two types and the function returned `any`.
    let mut interp = crate::Interp::new();
    interp
        .eval_str(
            "(defn caps-halve (n)
               (if (<= n 1) {:leaf n} {:halves [(caps-halve (- n 1)) (caps-halve (- n 2))]}))",
        )
        .unwrap_or_else(|e| panic!("{}", e.message()));
    let form = reader::read_one(
        &mut interp.heap,
        "(defn use-tree (n) (string/upper (caps-halve n)))",
    )
    .unwrap();
    let warnings: Vec<String> = check_file(&mut interp.heap, &[form])
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    assert!(gave_up(&warnings).is_empty(), "{warnings:?}");
    assert!(
        warnings.iter().any(|w| w.contains("string/upper")),
        "{warnings:?}"
    );
}
