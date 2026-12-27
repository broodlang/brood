//! The contract sweep's owner index stays the declared-sig store, grouped.
//!
//! `provide` offers a module's declared names to the contract policy
//! (`builtins::contracts::sweep`). It used to find them by walking every declaration in the
//! runtime and keeping the ones spelled `module/name`, once per provided module: 25 ms of a
//! one-file `nest test` on bedit, and quadratic in a project's size. The names now come from an
//! index the store's two writers keep beside it (`Heap::declared_sig_names_of`). These tests
//! hold the index to the old answer, the walk over every declaration, after the store has
//! been written, overwritten and unwritten, including from several processes at once.

use brood::Interp;
use brood::core::value::{self, Symbol};

/// The old answer: every declaration in both stores whose spelling `owner` owns.
fn by_walking(interp: &Interp, owner: Option<&str>) -> Vec<String> {
    let prefix = owner.map(|module| format!("{module}/"));
    let mut names: Vec<String> = interp
        .heap
        .declared_sigs_everywhere()
        .into_iter()
        .map(|(name, _)| value::symbol_name(name))
        .filter(|text| match &prefix {
            Some(prefix) => text
                .strip_prefix(prefix.as_str())
                .is_some_and(|rest| !rest.contains('/')),
            None => !text.contains('/'),
        })
        .collect();
    names.sort();
    names
}

fn by_index(interp: &Interp, owner: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = interp
        .heap
        .declared_sig_names_of(owner)
        .into_iter()
        .map(value::symbol_name)
        .collect();
    names.sort();
    names
}

fn assert_index_is_the_walk(interp: &Interp, owners: &[Option<&str>]) {
    for owner in owners {
        assert_eq!(
            by_index(interp, *owner),
            by_walking(interp, *owner),
            "the owner index for {owner:?} disagrees with the walk over every declaration"
        );
    }
}

#[test]
fn the_owner_index_answers_as_the_walk_did() {
    let mut interp = Interp::new();
    interp
        .eval_str(
            r#"
            (defmodule zzsweep)
            (defn first-one (a) a)
            (sig first-one (int -> int))
            (defn second-one (a) a)
            (sig second-one (string -> string))
            (type-alias zz-shape (or int string))
            ;; declared again: one entry, not two
            (sig first-one (int -> int))
            (defmodule zzsweep/inner)
            (defn deep (a) a)
            (sig deep (int -> int))
            (defmodule user)
            (defn zz-sweep-root (a) a)
            (sig zz-sweep-root (int -> int))
            "#,
        )
        .expect("declaring the probe sigs");
    let owners = [Some("zzsweep"), Some("zzsweep/inner"), None];
    assert_index_is_the_walk(&interp, &owners);
    assert!(
        by_index(&interp, Some("zzsweep")).contains(&"zzsweep/first-one".to_string())
            && by_index(&interp, Some("zzsweep/inner")).contains(&"zzsweep/inner/deep".to_string()),
        "the probe declarations are not in the index at all — the comparison would be vacuous"
    );
    assert_eq!(
        by_index(&interp, Some("zzsweep"))
            .iter()
            .filter(|name| *name == "zzsweep/first-one")
            .count(),
        1,
        "a declaration made twice is indexed twice"
    );

    // Unwritten: the store drops the name, and so must the index.
    let gone: Symbol = value::intern("zzsweep/second-one");
    assert!(
        interp.heap.env_undefine(gone),
        "the probe name was not bound"
    );
    assert_index_is_the_walk(&interp, &owners);
    assert!(
        !by_index(&interp, Some("zzsweep")).contains(&"zzsweep/second-one".to_string()),
        "an undefined name is still offered to the sweep"
    );
}

#[test]
fn the_owner_index_holds_when_processes_declare_at_once() {
    let mut interp = Interp::new();
    interp
        .eval_str(
            r#"
            (let (parent (self)
                  workers (map (range 8)
                            (fn (index)
                              (spawn
                                (do
                                  (reflect/eval-string
                                    (str "(defmodule zzsweep-proc" index ")"
                                         "(defn probe (a) a)"
                                         "(sig probe (int -> int))"
                                         "(defn other (a) a)"
                                         "(sig other (string -> string))"))
                                  (send parent [:done index]))))))
              (doseq (_ workers) (receive ([:done _] nil))))
            "#,
        )
        .expect("declaring sigs from eight processes");
    let names: Vec<String> = (0..8).map(|index| format!("zzsweep-proc{index}")).collect();
    let mut owners: Vec<Option<&str>> = names.iter().map(|name| Some(name.as_str())).collect();
    owners.push(None);
    assert_index_is_the_walk(&interp, &owners);
    for name in &names {
        assert_eq!(
            by_index(&interp, Some(name)).len(),
            2,
            "module {name}'s two declarations are not both in the index"
        );
    }
}
