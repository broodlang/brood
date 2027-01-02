//! Evaluating and loading code at runtime: `eval`, `load`, the `%load-string` /
//! `%eval-string` family the REPL and `nest` ride on, `%reload-defs` (hot reload),
//! `%isolate` (the per-file globals scope `nest test` runs each file in), and the
//! debugger's eval-in-paused-context primitives.

use crate::core::heap::Heap;
use crate::core::value::{self, EnvId, Value};
use crate::error::{LispError, LispResult};
use crate::eval::compile::apply_engine;
use crate::syntax::reader;

use super::args::{arg, expect_string};
use super::realize_seqview;
use crate::core::registries as reg;

/// Every primitive this file contributes: name, arity, signature, arglist, docstring.
pub(super) fn register(primitives: &mut super::Primitives) {
    use super::signature_types::*;
    use crate::core::value::{Arity, Tag};
    use crate::types::{Sig, Ty};
    // self-hosting — eval/load/etc. take and return arbitrary forms / values.
    primitives.def(
        "reflect/eval",
        Arity::exact(1),
        Sig::new(vec![any], any),
        &["form"],
        "Evaluate a form in the global environment. A lone symbol naming a bound global is read directly, without the compile pass, so a name kept for late binding (a keymap command, a layer, a hook) costs a table read.\n\n    (reflect/eval '(+ 1 2))   ;=> 3\n    ((reflect/eval 'inc) 41)   ;=> 42",
        eval_builtin,
    );
    primitives.def(
        "reflect/eval-string",
        Arity::exact(1),
        Sig::new(vec![string], any),
        &["s"],
        "Read and evaluate every form in string s (the string analogue of load), in the CALLER'S namespace — and a `(defmodule …)` in s moves the caller there for good, as it does at the REPL. To evaluate a module source without that side effect, `%load-string` brackets the namespace.\n\n    (reflect/eval-string \"(+ 1 2)\")   ;=> 3",
        eval_string,
    );
    primitives.def(
        "%load-string",
        Arity::range(1, 2),
        Sig::new(vec![string, string], any),
        &[],
        "",
        load_string,
    );
    primitives.def(
        "%dynamic-loaders",
        Arity::exact(0),
        Sig::nullary(Ty::of(Tag::Pair).union(Ty::of(Tag::Nil))),
        &[],
        "The modules whose load evaluated source text (`reflect/eval-string`, `%load-string`, `%eval-in` with the module's namespace open) or spawned a process, sorted — what the project image never reuses across an edit (ADR-419, ADR-964).",
        dynamic_loaders,
    );
    primitives.def(
        "%load-reads-watch!",
        Arity::exact(1),
        Sig::new(vec![string.union(Ty::of(Tag::Nil))], Ty::of(Tag::Nil)),
        &["root"],
        "Arm (a project root such as `\"app/\"`) or disarm (nil) the recording of what each module file a load reads takes from the other modules under that root (ADR-964). While armed, the project's own functions run on the tree-walker during a module load, so its reads are seen.",
        load_reads_watch,
    );
    primitives.def(
        "%load-reads",
        Arity::exact(0),
        Sig::nullary(Ty::of(Tag::Map)),
        &[],
        "Each module a recorded load completed for, mapped to the modules under the watched root whose globals it read or whose functions it ran while it loaded (ADR-964) — `{\"app/shapes\" (\"app/geom\")}`.",
        load_reads,
    );
    primitives.def(
        "%load-registry-reads",
        Arity::exact(0),
        Sig::nullary(Ty::of(Tag::Map)),
        &[],
        "Each module a recorded load completed for, mapped to the registry parts it read while it loaded (ADR-964, amended 2026-12-22): `[registry key]` vectors, the key printed, nil for the whole registry — `{\"app/menu\" ([registry/*registries* \":app/menu\"])}`.",
        load_registry_reads,
    );
    primitives.def(
        "%module-interfaces",
        Arity::exact(1),
        Sig::new(vec![any], Ty::of(Tag::Map)),
        &["modules"],
        "For each module named in the list `modules`, a digest of what other modules resolve against in it (ADR-964): its globals with their privacy and whether each is a macro, and its declared signatures and types. Equal digests mean a module that named it resolves as before.",
        module_interfaces,
    );
    // The embedded-std-module loader: `%load-string` plus the reserved-name
    // exemption, held across the load and released even on a throw (ADR-166).
    primitives.def(
        "%load-module-source",
        Arity::range(1, 2),
        // The second argument is the module's source or nil (`load_module_source` reads
        // the file itself then); `%builtin-module-file` legitimately hands it nil.
        Sig::new(vec![string, string.union(Ty::of(Tag::Nil))], any),
        &[],
        "",
        load_module_source,
    );
    primitives.def(
        "reflect/load",
        Arity::exact(1),
        Sig::new(vec![string], any),
        &["path"],
        "Read and evaluate every form in the file at path.\n\n    (reflect/load \"scratch.blsp\")   ;~> the value of the file's last form",
        load,
    );
    primitives.def(
        "%load-source",
        Arity::exact(2),
        Sig::new(vec![string, string], any),
        &["path", "text"],
        "`reflect/load` of the file at `path` as if it held `text`; the file is not read. What takes a program back to sources that are no longer on disk.",
        load_source_text,
    );
    primitives.def(
        "%run-program-file",
        Arity::exact(1),
        Sig::new(vec![string], any),
        &["path"],
        "Run the program file at `path` as its own green process (ADR-135) and block until it finishes; nil, or raises if a top-level form did. Unlike `load` (which tree-walks inline, so a top-level `receive` blocks the caller), the file runs on a worker in capture mode — top-level `receive`s park-and-capture and message-passing uses the userspace direct-handoff path. Shares this runtime's globals/`*load-path*`. `nest run FILE` routes here.",
        run_program_file);
    primitives.def(
        "system/reload-defs",
        Arity::exact(1),
        Sig::new(vec![string], nil_ty),
        &["path"],
        "Re-evaluate only the def-style top-level forms in `path` (def, defn, defmacro, defmodule, defdyn, …, and `impl`) — skipping other top-level calls. Used by file watchers to refresh code without re-running side-effecting top-level calls like a `(main-loop)`. Returns nil.\n\n    (system/reload-defs \"src/app.blsp\")   ;~> nil",
        reload_defs);
    // `apply`'s last positional arg must be a sequence (it's spliced); the
    // intermediate args can be anything. The `Sig` algebra can express
    // "prefix + repeating tail" but not "the *last* item of the tail is
    // special", so the Sig is `(callable, ...any) -> any` — the closest
    // honest approximation. The sequence-at-tail constraint is checked at
    // call time by `apply_builtin` via `heap.seq_items(args[last])`, which
    // surfaces a `wrong_type` error if the last arg isn't a seq. So the
    // Sig is loose, but the runtime is tight.
    primitives.def(
        "apply",
        Arity::at_least(2),
        Sig::with_rest(vec![callable], any, any),
        &["f", "&", "args"],
        "Call f with the leading args plus the final list argument spliced in as trailing args.\n\n    (apply + (list 1 2 3))   ;=> 6",
        apply_builtin,
    );
    primitives.def(
        "%isolate",
        Arity::exact(1),
        Sig::new(vec![callable], any),
        &[],
        "",
        isolate,
    );
    // ADR-339: the isolate for a SCRATCH world — everything rolls back, module loads
    // included. The stdlib image builder probes each module inside one to learn what that
    // module introduces on its own; `nest run` checks inside one so the check's loads do
    // not stay bound for the run. `%isolate` itself keeps a load (KI-134): isolation undoes
    // what a TEST did, and a module load is a runtime-wide fact.
    primitives.def(
        "%isolate-discard-loads",
        Arity::exact(1),
        Sig::new(vec![callable], any),
        &[],
        "",
        isolate_discard_loads,
    );
    // KI-134 / ADR-339: `require-one` runs every load between these two, so the load's
    // writes survive an `%isolate` restore — the loader's counterpart to `%isolate` itself.
    // A PAIR rather than one native taking the load as a thunk: a native that calls back into
    // Brood leaves its frame under the whole load, and a `receive` under a native frame cannot
    // park — every wait a loader made for a dependency another process was mid-load of blocked
    // its OS worker. `%with-load-journal` is the prelude's `try` around the pair.
    primitives.def(
        "%load-journal-open",
        Arity::exact(0),
        Sig::new(vec![], any),
        &[],
        "",
        load_journal_open,
    );
    primitives.def(
        "%load-journal-close",
        Arity::exact(1),
        Sig::new(vec![any], any),
        &["published?"],
        "",
        load_journal_close,
    );
    // The debugger's eval-in-paused-context primitives (ADR-174) — capture a
    // breakpoint's locals and evaluate expressions in that scope. `dev-tools` only.
    // `%scope` captures the caller's lexical scope; the VM compiles it to the scope map
    // (see `compile_scope_map`), and this registration is the tree-walker fallback
    // (env-frame read).
    #[cfg(feature = "dev-tools")]
    primitives.def(
        "%scope",
        Arity::exact(0),
        Sig::new(vec![], any),
        &[],
        "",
        locals,
    );
    #[cfg(feature = "dev-tools")]
    primitives.def(
        "%eval-in",
        Arity::exact(2),
        Sig::new(vec![any, any], any),
        &[],
        "",
        eval_in,
    );
}

pub(super) fn eval_builtin(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    // A lone symbol naming a bound global is a table read (ADR-465): the late-bound lookups
    // the editor runs per key (a keymap command, a layer, a hook kept as a symbol) asked
    // the whole compile pass below — macroexpand, resolve, a known-names clone and a VM
    // run — for what is one global read. The fast path resolves the name exactly as that
    // pass would and declines whenever the pass could do anything but read it (a macro, a
    // foreign private name, an ambiguous import, an unbound name), so every error and every
    // other answer still comes from the full pass.
    if let Value::Sym(s) = arg(args, 0)
        && let Some(found) = crate::eval::macros::resolve_bound_global(heap, s, heap.env_root(env))
    {
        return Ok(found);
    }
    let root = heap.env_root(env);
    // Route a runtime-evaluated form through the compiling VM when it's enabled, so a form
    // handed to `eval` isn't stuck on the ~10-14× tree-walker (deferred.md #9): `compile::run`
    // compiles what it can and falls back to the tree-walker per-form for anything outside
    // the VM's vocabulary, so semantics are unchanged; only the top-level call (which
    // dispatches into the VM, where a callee's arm compiles and tail-recurses in O(1) stack)
    // stops being interpreted.
    //
    // The full `compile` pass, matching `reflect/eval-string` and the file loader — so an eval'd
    // form gets namespace resolution, `(:use …)` imports, `(:alias …)`, privacy enforcement
    // and static-quasiquote lowering, and an eval'd `defn` inside a module defines
    // `mod/name` rather than leaking a bare ROOT global.
    //
    // `compile`'s resolve step qualifies a bare reference only on positive evidence, which
    // a file loader supplies by pre-scanning its def heads (`scan_def_names`) — lookahead a
    // one-form-at-a-time `eval` does not have, so a forward reference to a name a LATER
    // `eval` defines was left bare and missed the qualified global (KI-24). `ns_assume_own`
    // supplies the missing conclusion instead of dropping the pass: a bare name bound
    // nowhere is taken to be this namespace's. A no-op at root, where resolve already is.
    let prev_assume = heap.set_ns_assume_own(true);
    // The caller's known-name set comes back after the compile (KI-196, see
    // `eval_string_inner`): a `def` head this form qualifies must not stay "known" in
    // every namespace for the rest of the process.
    let known = heap.set_ns_known_names(std::collections::HashSet::new());
    heap.set_ns_known_names(known.clone());
    let compiled = crate::eval::macros::compile(heap, arg(args, 0), root);
    heap.set_ns_known_names(known);
    heap.set_ns_assume_own(prev_assume);
    let form = compiled?;
    crate::eval::compile::run_top_form(heap, form, root)
}

/// Is `form` one a file reload runs again — a *definition* — and not a side-effecting
/// top-level form (`(require …)`, `(load …)`, a `(main-loop 0)` entry call)?
///
/// A form is one when its head symbol starts with "def" **and** is actually a definer: `def`
/// or `defmacro`, or a symbol bound to a macro (`defn`/`defmodule`/`defdyn`/`defonce` and any
/// user `def…` macro). The macro check drops the false positive on a plain top-level *call*
/// to a function whose name merely starts with "def" (`(default-config)`). The
/// `(defmodule …)` header is caught by it too, so the reloaded file's namespace and imports
/// are re-established for its defs (ADR-065).
///
/// Three heads define with no `def` in their name: an `impl`, which binds an ability's methods
/// for a value (a module contract is one, ADR-761); a `type-alias`; and a `sig`, without
/// which an edited signature went on being enforced as it was before the save (KI-461). And a
/// `do` or `check-allow` around nothing but definitions is one.
///
/// Known limitation (accepted — docs/live-editing.md Stage 2): a definer macro *not* named
/// `def…` (`(register-handler …)` expanding to a `def`) is skipped; prefix it with `def`, the
/// Lisp convention anyway. Skipping `require` is intentional: other modules are not
/// transitively reloaded, the user watches each path explicitly with `reload/on-change`.
fn is_definition(heap: &Heap, form: Value, root: EnvId) -> bool {
    let Some(items) = heap.list_items(form) else {
        return false;
    };
    let Some(Value::Sym(head)) = items.first().copied() else {
        return false;
    };
    match value::symbol_name_ref(head) {
        "def" | "defmacro" => true,
        "do" | "check-allow" => {
            let mut inner = items[1..]
                .iter()
                .filter(|item| !matches!(item, Value::Keyword(_)))
                .peekable();
            inner.peek().is_some() && inner.all(|&item| is_definition(heap, item, root))
        }
        name if {
            // `(gen/defserver cart …)` is the same form as the bare one (KI-470).
            let last = name.rsplit('/').next().unwrap_or(name);
            last.starts_with("def") || matches!(last, "impl" | "type-alias" | "sig")
        } =>
        {
            // Resolved through the current namespace and imports, so a definer macro used
            // bare from its module (`deflive` from `(:use web/live)`) is recognised.
            let resolved = crate::eval::macros::resolve_reference(heap, head);
            matches!(heap.env_get(root, resolved), Some(Value::Macro(_)))
        }
        _ => false,
    }
}

/// Every symbol in `form`, at any depth.
fn symbols_in(heap: &Heap, form: Value, found: &mut std::collections::HashSet<value::Symbol>) {
    let mut waiting = vec![form];
    while let Some(next) = waiting.pop() {
        match next {
            Value::Sym(symbol) => {
                found.insert(symbol);
            }
            Value::Pair(pair) => {
                let (head, tail) = heap.pair(pair);
                waiting.push(head);
                waiting.push(tail);
            }
            Value::Vector(vector) => waiting.extend(heap.vector(vector).iter().copied()),
            Value::Map(entries) | Value::Set(entries) => {
                for (key, value) in heap.map_entries(entries) {
                    waiting.push(key);
                    waiting.push(value);
                }
            }
            _ => {}
        }
    }
}

/// `(system/reload-defs path)` — like `load`, but only re-evaluates **definitions**
/// (`def`/`defmacro` and `def…`-named macros: `defn`, `defmodule`, `defdyn`,
/// `defonce`, user definers). All other top-level forms — `(require …)`,
/// `(load …)`, a `(main-loop 0)` entry call — are silently skipped. Used by the
/// file watcher (`std/tool/reload.blsp`): on the **second** and subsequent visits to
/// a file we want to refresh the code (so the running program sees the new
/// behaviour via late binding) but **not** re-run side-effecting top-level calls
/// — re-executing those would spawn a duplicate long-running process (a
/// tail-recursive loop) or block the watcher itself.
///
/// A signature is a definition too: one the file no longer declares is no longer enforced.
///
/// **All or nothing** (ADR-1018): the file is read before any form runs, and what its forms
/// define and register is staged (ADR-344) until the last one has run. A form that throws
/// leaves the image as it was before the save, and so does the read of a half-saved file.
///
/// **A name the file no longer defines is removed**, unless it is one the file never bound with
/// a `def` of its own: a `defonce` is state and stays. Returns `nil`.
pub(super) fn reload_defs(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "system/reload-defs", arg(args, 0))?;
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!("system/reload-defs: cannot read {}: {}", path, e))
            .with_code(crate::error::error_codes::FILE_IO)
    })?;
    // File current BEFORE the read — the reader stamps records with the ambient file;
    // see `load` above (the same ordering bug broke attribution there).
    let prev = heap.set_current_file(Some(path.clone()));
    let forms = match reader::read_all_positioned(heap, &src) {
        Ok(f) => f,
        Err(e) => {
            heap.set_current_file(prev);
            return Err(e.or_file(path.clone()));
        }
    };
    let root = heap.env_root(env);
    // Namespace bracketing + forward-ref pre-scan, like `load` (ADR-065): a reloaded
    // namespaced file re-establishes its own namespace (its `(defmodule …)` form is
    // re-evaluated below) so its re-saved defs are qualified correctly. `NsLoadScope`
    // restores the caller's ns-state on every exit path (incl. panic).
    let form_vals: Vec<Value> = forms.iter().map(|(f, _)| *f).collect();
    let mut scope = crate::eval::macros::NsLoadScope::enter(heap, &form_vals);
    let heap = scope.heap();
    // The frame a `require` has (ADR-344): the reload publishes whole, or not at all. Under an
    // open load its writes join that load's frame.
    let own_frame = !heap.in_journalled_load();
    if own_frame {
        heap.enter_journalled_load(true);
    }
    // What the file defined until now. Its sites are recorded again as its forms are, so a
    // name still without one at the end is a name the file no longer defines.
    let sites_before = heap.def_sites_in_file(&path);
    for (name, _) in &sites_before {
        heap.forget_def_site(*name);
    }
    // And what it declared, whose forms say it again (KI-461).
    let modules: Vec<value::Symbol> = crate::eval::macros::file_modules(heap, &form_vals)
        .into_iter()
        .map(|module| heap.root_module_name(module))
        .collect();
    let mut names_before: Vec<value::Symbol> = sites_before.iter().map(|&(name, _)| name).collect();
    // A loose file's aliases are filed under no module and bind no name: by its own forms.
    let loose = if modules.is_empty() {
        &form_vals[..]
    } else {
        &[]
    };
    names_before.extend(loose.iter().filter_map(|&form| {
        let items = heap.list_items(form)?;
        // `(type-alias name T)`, or a generic one, `(type-alias (name ?A) T)`
        let name = match *items.get(1)? {
            named @ Value::Pair(_) => *heap.list_items(named)?.first()?,
            name => name,
        };
        match (items.first()?, name) {
            (Value::Sym(head), Value::Sym(name)) if crate::symbol_is!(*head, "type-alias") => {
                Some(super::modules::type_alias_key(name))
            }
            _ => None,
        }
    }));
    let declared_before = heap.take_declarations(&modules, &names_before);
    let mut skipped = Vec::new();
    let mut result = Ok(Value::nil());
    // Root the unevaluated forms across the per-form eval — a collection at any
    // depth (ADR-061) relocates the LOCAL forms this loop still holds; re-fetch
    // each from the (relocated) root stack rather than the stale `forms` Vec. Same
    // discipline as `load`.
    let base = heap.roots_len();
    for (form, _) in &forms {
        heap.push_root(*form);
    }
    for (i, &(_, pos)) in forms.iter().enumerate() {
        let form = heap.root_at(base + i);
        if !is_definition(heap, form, root) {
            skipped.push(i);
            continue;
        }
        // Same def-site recording / expand / eval shape as `load` for the
        // forms we *do* evaluate, so cross-file goto still lands at the
        // re-saved def site.
        heap.note_definition(form, pos);
        result = crate::eval::macros::compile(heap, form, root)
            .and_then(|f| {
                // Also record the *expanded* form's def sites, so a macro-defined
                // global whose raw head isn't a def*` (a `defrecord` constructor /
                // accessor, a `defability` op) gets a site too — matching the
                // file-runner (`lib.rs`). Without this, cross-file goto-definition
                // on those names finds nothing under `(load …)` / project modules.
                heap.note_definition(f, pos);
                crate::eval::eval(heap, f, root)
            })
            .map_err(|e| e.or_pos(pos).or_file(path.clone()));
        if result.is_err() {
            break;
        }
    }
    if result.is_ok() {
        let mut dropped: Vec<value::Symbol> = sites_before
            .iter()
            .map(|&(name, _)| name)
            .filter(|&name| heap.def_site(name).is_none())
            .collect();
        // A skipped form may define a name too, `(register-handler …)`: it is expanded, not
        // run, for the names in it, and one that does not expand keeps every name.
        if !dropped.is_empty() {
            let every_form_was_read = skipped.iter().all(|&i| {
                let form = heap.root_at(base + i);
                heap.note_definition(form, forms[i].1);
                crate::eval::macros::compile(heap, form, root)
                    .map(|expanded| heap.note_definition(expanded, forms[i].1))
                    .is_ok()
            });
            dropped.retain(|&name| every_form_was_read && heap.def_site(name).is_none());
        }
        // A declaration a skipped form makes was not made again: it stands.
        let unsaid: Vec<_> = declared_before
            .into_iter()
            .filter(|declaration| heap.declared_sig_value(declaration.name).is_none())
            .collect();
        if !unsaid.is_empty() && !skipped.is_empty() {
            let mut mentioned = std::collections::HashSet::new();
            for &i in &skipped {
                symbols_in(heap, heap.root_at(base + i), &mut mentioned);
            }
            for declaration in unsaid {
                let name = value::symbol_name_ref(declaration.name);
                let bare = value::intern(name.rsplit(['/', ':']).next().unwrap_or(name));
                if mentioned.contains(&bare) || mentioned.contains(&declaration.name) {
                    heap.restore_declaration(declaration);
                }
            }
        }
        for name in dropped {
            super::tooling::remove_global(heap, name);
        }
    } else {
        let mut names = names_before;
        for (name, _) in heap.def_sites_in_file(&path) {
            heap.forget_def_site(name);
            names.push(name);
        }
        heap.take_declarations(&modules, &names);
        for declaration in declared_before {
            heap.restore_declaration(declaration);
        }
        for (name, location) in sites_before {
            heap.set_def_site(name, location);
        }
    }
    if own_frame {
        if result.is_ok() {
            heap.publish_module_load();
        } else {
            heap.discard_module_load();
        }
    }
    heap.truncate_roots(base);
    heap.set_current_file(prev);
    result.map(|_| Value::Nil)
    // `scope` drops here → the caller's ns-state is restored (also on panic).
}

pub(super) fn load(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "reflect/load", arg(args, 0))?;
    let _loading = crate::core::alloc::LoadingNote::enter(&path);
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!("reflect/load: cannot read {}: {}", path, e))
            .with_code(crate::error::error_codes::FILE_IO)
    })?;
    load_source(&path, &src, env, heap)
}

/// `(%load-source path text)`: `reflect/load` of the file `path` as it would be with `text` in it.
/// What puts a program back on sources that are no longer on disk (`project/reload-sources`).
pub(super) fn load_source_text(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "%load-source", arg(args, 0))?;
    let src = expect_string(heap, "%load-source", arg(args, 1))?;
    let _loading = crate::core::alloc::LoadingNote::enter(&path);
    load_source(&path, &src, env, heap)
}

fn load_source(path: &str, src: &str, env: EnvId, heap: &mut Heap) -> LispResult {
    // The file must be CURRENT before the READ, not just before the eval: the reader
    // stamps every form's position record with `current_source_file` at read time, so a
    // read-then-set ordering would give every loaded form the CALLER's file (or none) at
    // birth — and rebuilds copy that original record (ADR-297), breaking
    // coverage/attribution for loaded modules.
    let prev = heap.set_current_file(Some(path.to_string()));
    // Read positioned so errors point at a line; tag every error with the file
    // (`FILE:LINE:COL:`, see docs/tooling.md).
    let forms = match reader::read_all_positioned(heap, src) {
        Ok(f) => f,
        Err(e) => {
            heap.set_current_file(prev);
            return Err(e.or_file(path.to_string()));
        }
    };
    let root = heap.env_root(env);
    // A loaded file starts at the ROOT namespace; its own `(defmodule …)` sets the
    // namespace for the rest of the file (ADR-065). `NsLoadScope` resets compile-ns +
    // imports + this file's forward-ref pre-scan + assume-own, and restores the
    // caller's ns-state on EVERY exit path (normal return, `?`, or a panic unwinding
    // through the load) — so ns state never leaks out of a file and the four ns fields
    // stay in sync. It owns the heap for the load; reach it via `scope.heap()`.
    let form_vals: Vec<Value> = forms.iter().map(|(f, _)| *f).collect();
    let declares_module = crate::eval::macros::file_opens_ns(heap, &form_vals);
    let mut scope = crate::eval::macros::NsLoadScope::enter(heap, &form_vals);
    // A file with no `defmodule` loads in the root namespace, where a registry write has no
    // module to credit: it credits the FILE, by its absolute path (ADR-582), so what a
    // plugin's loose file registered can be found and taken back like a module's.
    if !declares_module {
        let absolute = std::path::absolute(path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string());
        scope.credit_file(crate::core::value::intern(&absolute));
    }
    let heap = scope.heap();

    // **Bounded loading — the core memory guarantee (docs/memory-review.md).**
    // The collector now reclaims at ANY eval depth (ADR-061), so a file loaded
    // here is bounded no matter how deep `(load …)` sits — no `GcBlockReset`
    // depth-1 trick is needed any more. We still root the unevaluated forms across
    // the per-form eval: a collection during form `i` relocates the LOCAL forms
    // `i+1..` this loop still holds, so we re-fetch each from the (relocated) root
    // stack via `root_at` rather than the stale `forms` Vec. (Living in `load`,
    // the core, means every entry path — `brood`, `nest`, MCP `eval`, the future
    // editor — inherits the bound for free.)
    // **A direct load of a MODULE file gets the frame a required one has (KI-170).**
    // `defmodule` `provide`s the file's feature key at the TOP of the file when no `require`
    // is driving the load (`%defmodule-provide`) — before a single definition exists. Outside
    // a load frame those writes land in the live table one at a time, journalled by nobody,
    // so a globals snapshot taken in that window records the module as **loaded with nothing
    // bound**, and the `%isolate` restore that follows makes it permanent: the provide was in
    // the saved table, the definitions came after it and nothing replays them (ADR-339), and
    // `require-one` short-circuits on `*features*` so the module is never repaired. Every
    // later `(:use m)` then imports nothing and each bare use dies `unbound symbol` in some
    // other process — the shape `[refer] … imported NOTHING` reports, and the end state
    // KI-119/KI-120 both landed in.
    //
    // A frame gives the file the contract `require-one` already provides: everything the
    // module defines and registers publishes in ONE write (ADR-344), so no snapshot can fall
    // between the provide and the definitions, and the whole batch is journalled, so a
    // concurrent restore replays it rather than discarding it. Only for a file that declares
    // a module: a plain script has no feature key, nothing to be half-published, and staging
    // its defs would change when another process can see them.
    //
    // Only when no frame is open already (KI-194). Under `require-one` the file is loaded
    // INSIDE `%with-load-journal`'s frame, and a second frame here published the module's
    // definitions to the live table when the file ended — while the `provide` that
    // `%require-force` makes after it landed in the outer frame and published later. Between
    // the two, another process saw the module's names bound and the module not provided
    // (`module_publish_test`'s observer, 1-6 runs in 40 on a loaded tree). A load inside an
    // open frame IS that frame's load, so its writes join it and publish with the provide.
    let module_load = !heap.in_journalled_load()
        && forms
            .first()
            .is_some_and(|(f, _)| crate::eval::macros::defmodule_form_name(heap, *f).is_some());
    if module_load {
        heap.enter_journalled_load(true);
    }
    // ADR-964: a module file a project build loads records which project modules it reads.
    let recording = declares_module && heap.open_load_reads();
    // Expanded WITH the optimiser's rewrites whoever triggered the load (KI-173) — a file
    // loaded from inside a check is still the runtime's code.
    let _rewrites = crate::eval::macros::SourceRewritesOn::enter();
    let mut result = Ok(Value::nil());
    let base = heap.roots_len();
    for (form, _) in &forms {
        heap.push_root(*form);
    }
    for (i, &(_, pos)) in forms.iter().enumerate() {
        let form = heap.root_at(base + i);
        heap.note_definition(form, pos);
        result = crate::eval::macros::compile(heap, form, root)
            .and_then(|f| {
                // Also record the *expanded* form's def sites, so a macro-defined
                // global whose raw head isn't a def*` (a `defrecord` constructor /
                // accessor, a `defability` op) gets a site too — matching the
                // file-runner (`lib.rs`). Without this, cross-file goto-definition
                // on those names finds nothing under `(load …)` / project modules.
                heap.note_definition(f, pos);
                crate::eval::eval(heap, f, root)
            })
            .map_err(|e| e.or_pos(pos).or_file(path.to_string()));
        if result.is_err() {
            break;
        }
    }
    if recording {
        // The file's own namespace, still current: credited only when the load completed.
        let module = result.is_ok().then(|| heap.compile_ns()).flatten();
        heap.close_load_reads(module);
    }
    if module_load {
        // ADR-344's two exits: a completed module publishes whole, a throwing one leaves no
        // half-module behind — and either way the frame is released, since a leaked one would
        // stage the CALLER's later defs as if they were this module's.
        if result.is_ok() {
            heap.publish_module_load();
        } else {
            heap.discard_module_load();
        }
    }
    heap.truncate_roots(base);
    heap.set_current_file(prev);
    result
    // `scope` drops here → the caller's compile-ns / known-names / imports / assume-own
    // are restored (also on a panic unwinding through the load).
}

/// `(%run-program-file "path")` — run a program **file** as its own green process
/// (ADR-135) and block until it finishes, returning nil (or raising if a top-level form
/// did). Unlike `load` — which tree-walks the file's forms inline, so a top-level
/// `receive` blocks the caller's thread — this drives the file as a real process on a
/// worker in capture mode: a top-level driver talking to a spawned worker uses the
/// userspace direct-handoff path, and top-level `receive`s park-and-capture. It shares
/// this runtime's globals/`*load-path*`, so a preceding `project-setup` (which `def`s the
/// path) is visible to the file's `(require …)`. `nest run FILE` routes here so a run
/// script gets the same fast path as `brood FILE`.
pub(super) fn run_program_file(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "%run-program-file", arg(args, 0))?;
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!("%run-program-file: cannot read {}: {}", path, e))
            .with_code(crate::error::error_codes::FILE_IO)
    })?;
    // `false`: this path returns nil/raises, never the printed value — see
    // `ProgramExit::want_result`. `nest run FILE` comes through here, so a run script with a
    // large top-level binding would otherwise render it to a string and drop it.
    let exit = crate::process::spawn_root_program(heap, &src, Some(path.clone()), None, false)
        .map_err(|e| e.or_file(path.clone()))?;
    let outcome = {
        // The program may be queued on this very worker (KI-450).
        let _out_of_pool = crate::process::dirty_block();
        exit.wait()
    };
    match outcome {
        Ok(()) => Ok(Value::nil()),
        // The program raised. The error is already file/pos-tagged by the program
        // driver, so render the full report (caret, hint, call trace) and exit 1
        // exactly as `brood FILE` does (run_files) rather than returning an error the
        // caller would re-decorate with a meaningless position inside the generated run
        // script. Restore the terminal first (a TUI that threw before its `term-leave`
        // would otherwise wedge the shell); `process::exit` skips Drop, so do it
        // explicitly — the same no-op-unless-raw call the CLI makes.
        Err(e) => {
            crate::builtins::restore_terminal_on_exit();
            crate::cli_support::report_error(&e);
            crate::cli_support::exit(1);
        }
    }
}

/// `(reflect/eval-string "src")` — read and evaluate every form in a string against the
/// global environment. Inherits the current namespace (ADR-065): the REPL evaluates
/// each entry through here, so a `(ns foo)` typed at the REPL sticks to later
/// entries. To load a *module* source at the root namespace, use `%load-string`.
/// `(%load-reads-watch! root)` — arm or disarm the load-read record (ADR-964).
pub(super) fn load_reads_watch(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let root = match arg(args, 0) {
        Value::Nil => None,
        other => Some(expect_string(heap, "%load-reads-watch!", other)?),
    };
    heap.set_load_read_root(root.as_deref());
    Ok(Value::Nil)
}

/// `(%load-reads)` — the reads each recorded module load completed with (ADR-964).
pub(super) fn load_reads(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let recorded = heap.recorded_load_reads();
    let mut pairs = Vec::with_capacity(recorded.len());
    for (module, reads) in recorded {
        let key = heap.alloc_string(&value::symbol_name(module));
        let names: Vec<Value> = reads
            .into_iter()
            .map(|read| heap.alloc_string(&value::symbol_name(read)))
            .collect();
        let list = heap.list(names);
        pairs.push((key, list));
    }
    Ok(heap.map_from_pairs(pairs))
}

/// `(%load-registry-reads)` — the registry parts each recorded module load read (ADR-964).
pub(super) fn load_registry_reads(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let recorded = heap.recorded_load_registry_reads();
    let mut pairs = Vec::with_capacity(recorded.len());
    for (module, parts) in recorded {
        let key = heap.alloc_string(&value::symbol_name(module));
        let rows: Vec<Value> = parts
            .into_iter()
            .map(|(registry, part)| {
                let part = match part {
                    Some(printed) => heap.alloc_string(&printed),
                    None => Value::Nil,
                };
                heap.alloc_vector(vec![Value::symbol(registry), part])
            })
            .collect();
        let list = heap.list(rows);
        pairs.push((key, list));
    }
    Ok(heap.map_from_pairs(pairs))
}

/// `(%module-interfaces modules)` — for each module named, what a module that names it
/// resolves against: each global of exactly that module (not of a module below it) with its
/// privacy and whether it is a macro, and each declared signature or type with its form
/// (ADR-964). One line a name, `name digest`, sorted, so two can be compared name by name
/// (ADR-996). One pass over the globals for all of them.
pub(super) fn module_interfaces(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use std::hash::{Hash, Hasher};
    let wanted: Vec<String> = heap
        .list_to_vec(arg(args, 0))?
        .into_iter()
        .map(|name| expect_string(heap, "%module-interfaces", name))
        .collect::<Result<_, _>>()?;
    let mut entries: std::collections::HashMap<&str, Vec<(String, String)>> = wanted
        .iter()
        .map(|module| (module.as_str(), Vec::new()))
        .collect();
    for global in heap.global_symbols() {
        let name = value::symbol_name_ref(global);
        let Some(slash) = name.rfind('/') else {
            continue;
        };
        let Some(list) = entries.get_mut(&name[..slash]) else {
            continue;
        };
        let macro_flag = matches!(heap.env_get(EnvId::GLOBAL, global), Some(Value::Macro(_)));
        list.push((
            name[slash + 1..].to_string(),
            format!(
                "{} {}",
                if heap.is_private(global) {
                    "private"
                } else {
                    "public"
                },
                if macro_flag { "macro" } else { "value" }
            ),
        ));
    }
    let mut pairs = Vec::with_capacity(wanted.len());
    for module in &wanted {
        let mut list = entries.remove(module.as_str()).unwrap_or_default();
        // The types a module declares are owned under their own key (`type_alias_key`).
        let types = format!("{}{module}", super::modules::TYPE_ALIAS_KEY_PREFIX);
        let mut declared_names = heap.declared_sig_names_of(Some(module));
        declared_names.extend(heap.declared_sig_names_of(Some(&types)));
        for declared in declared_names {
            let form = heap
                .declared_sig_value(declared)
                .map(|value| crate::syntax::printer::print(heap, value))
                .unwrap_or_default();
            let name = value::symbol_name_ref(declared);
            let bare = name.rsplit('/').next().unwrap_or(name);
            list.push((bare.to_string(), format!("sig {name} {form}")));
        }
        list.sort();
        let lines: Vec<String> = list
            .chunk_by(|left, right| left.0 == right.0)
            .map(|facts| {
                let mut hasher = std::hash::DefaultHasher::new();
                facts.hash(&mut hasher);
                format!("{} {:016x}", facts[0].0, hasher.finish())
            })
            .collect();
        let key = heap.alloc_string(module);
        let interface = heap.alloc_string(&lines.join("\n"));
        pairs.push((key, interface));
    }
    Ok(heap.map_from_pairs(pairs))
}

/// `(%dynamic-loaders)` — see [`Heap::pin_loading_module`] (ADR-419, ADR-964).
pub(super) fn dynamic_loaders(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let names: Vec<Value> = heap
        .dynamic_loaders()
        .into_iter()
        .map(|s| heap.alloc_string(&value::symbol_name(s)))
        .collect();
    Ok(heap.list(names))
}

pub(super) fn eval_string(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "reflect/eval-string", arg(args, 0))?;
    heap.pin_loading_module();
    // The string's forms are in no file. Left as they were, they took the name of whatever
    // file was loading — so an error in the string reported `caller.blsp:1:25`, the string's
    // line and column under the caller's name, a place in the caller where nothing failed.
    // An error leaving with a position but no file is the string's (`or_file` keeps the file
    // of one raised inside a std or project function), as `reflect/read-string`'s are.
    let previous_file = heap.set_current_file(None);
    let result = eval_string_inner(heap, env, &src, false);
    heap.set_current_file(previous_file);
    result.map_err(|error| error.or_file(super::source::STRING_SOURCE))
}

/// `(%load-string "src")` / `(%load-string "src" "name")` — the string analogue of
/// `load`: read+eval every form, but bracket the current namespace (reset to root,
/// restore the caller's after), so an embedded module's own `(ns …)` governs it and ns
/// state doesn't leak to the caller. Used by `require-one` for baked-in std modules
/// (ADR-065).
///
/// The optional `name` is what the forms are attributed to for the duration. A baked-in
/// module has no path on disk, and without a name its forms inherit whatever file
/// happened to be loading when the `require` ran — so `std/log`'s lines were reported as
/// the requiring file's, which line coverage caught by crediting a 21-line `main.blsp`
/// with std's line 175. The attribution feeds `CompiledArm::src_file`, hence `:trace`
/// frames too. `require--force` passes the module's real repo-relative path, from
/// `%builtin-module-file` — see [`EmbeddedModule`], which keeps that path in step with
/// the `include_str!` it was baked in from.
pub(super) fn load_string(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "%load-string", arg(args, 0))?;
    heap.pin_loading_module();
    let name = match arg(args, 1) {
        Value::Nil => None,
        v => Some(expect_string(heap, "%load-string", v)?),
    };
    let previous_file = name.clone().map(|n| heap.set_current_file(Some(n)));
    let result = eval_string_inner(heap, env, &src, true);
    if let Some(previous) = previous_file {
        heap.set_current_file(previous);
    }
    result.map_err(|error| in_module(error, name))
}

/// An error loading a module's source, named by the module's `name` when it names no file
/// itself: a parse error of the source does not (the reader knows text, not files), and left
/// so it took the name of whatever file was loading when the `require` ran — a line of
/// `std/editor/display.blsp` reported as `src/xrefgrep.blsp:36:7` (ADR-740).
fn in_module(error: LispError, name: Option<String>) -> LispError {
    match name {
        Some(name) => error.or_file(name),
        None => error,
    }
}

/// `(%load-module-source src file)` — load an **embedded std module**'s source with
/// the reserved-name exemption held (ADR-166).
///
/// Identical to `%load-string` except that the module's own `def`s are permitted to
/// (re)bind reserved names *and* become reserved themselves. Two reasons it has to be
/// a primitive rather than a flag `require` sets and clears in Brood: the exemption
/// must be released even when the load **throws** (a leaked one would silently
/// un-reserve the language for the rest of the process's life), and it must not be
/// reachable as an on/off pair that user code could straddle. `require` uses it for
/// baked-in source only — a project file loaded off `*load-path*` goes through the
/// ordinary `load`, so a package's names are never reserved.
pub(super) fn load_module_source(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "%load-module-source", arg(args, 0))?;
    let name = match arg(args, 1) {
        Value::Nil => None,
        v => Some(expect_string(heap, "%load-module-source", v)?),
    };
    let previous_file = name.clone().map(|n| heap.set_current_file(Some(n)));
    heap.enter_module_load();
    // A module's bodies are expanded WITH the optimiser's rewrites whoever triggered the
    // load — the checker holds `NoSourceRewrites` across a compile pass that loads (KI-173).
    let rewrites = crate::eval::macros::SourceRewritesOn::enter();
    let _loading = name.as_deref().map(crate::core::alloc::LoadingNote::enter);
    let result = eval_string_inner(heap, env, &src, true);
    drop(rewrites);
    heap.leave_module_load();
    if let Some(previous) = previous_file {
        heap.set_current_file(previous);
    }
    result.map_err(|error| in_module(error, name))
}

/// Shared body of `reflect/eval-string` / `%load-string` / `%load-module-source`. When
/// `reset_ns` the source is a module being LOADED: it runs in a fresh file scope
/// ([`NsLoadScope`](crate::eval::macros::NsLoadScope) — the root namespace, its own
/// forward-reference pre-scan, no imports, no assume-own, and no namespace-less file to
/// credit its registry writes to), and the caller's is restored after on every exit path.
/// That scope is the one every file loader uses; a hand-kept copy of it here missed the
/// registry writer, so a std module loaded from source in the middle of a namespace-less
/// file credited its `defmodule`'s doc to that file. Otherwise (the REPL, inline eval) it
/// inherits the current namespace (ADR-065).
pub(super) fn eval_string_inner(
    heap: &mut Heap,
    env: EnvId,
    src: &str,
    reset_ns: bool,
) -> LispResult {
    let root = heap.env_root(env);
    let forms = reader::read_all(heap, src)?;
    if reset_ns {
        let mut scope = crate::eval::macros::NsLoadScope::enter(heap, &forms);
        return run_forms(scope.heap(), root, &forms);
    }
    // The inheriting path keeps the caller's known-name set for the call and puts it back
    // afterwards (KI-196): the resolver adds every `def` head it qualifies to that set, so a
    // `(defn map …)` evaluated here would otherwise leave bare `map` "known" for the rest
    // of the process — in EVERY namespace, since the set is not keyed by module — and a
    // later `(reflect/eval-string "(defmodule other) (map …)")` would compile `other/map`.
    // A name the call defined is bound once it returns, which is the evidence the resolver
    // reads from then on, so nothing needs the addition to outlive the call.
    let known = heap.set_ns_known_names(std::collections::HashSet::new());
    heap.set_ns_known_names(known.clone());
    // No pre-scan on this path, so a reference to a name a LATER call will define has no
    // evidence to qualify against and would be left bare, missing the module-qualified
    // global (KI-24) — in the REPL that is just typing `(defmodule m)` and then two
    // mutually recursive `defn`s. Tell the resolver to fall back to the current namespace
    // for a name bound nowhere else; a no-op at root.
    let prev_assume = heap.set_ns_assume_own(true);
    let result = run_forms(heap, root, &forms);
    heap.set_ns_assume_own(prev_assume);
    heap.set_ns_known_names(known);
    result
}

/// Compile and run `forms` in order, stopping at the first error; the last form's value.
fn run_forms(heap: &mut Heap, root: EnvId, forms: &[Value]) -> LispResult {
    // Root the unevaluated forms across the per-form eval — a collection at any
    // depth (ADR-061) relocates the LOCAL forms this loop still holds.
    let base = heap.roots_len();
    for &form in forms {
        heap.push_root(form);
    }
    let mut result: LispResult = Ok(Value::nil());
    for i in 0..forms.len() {
        let form = heap.root_at(base + i);
        // Same as `eval_builtin`/the file loader: compile then run on the VM when enabled
        // (deferred.md #9), tree-walker under `BROOD_TIER=0`. `compile::run` falls back to the
        // tree-walker per-form, so a form outside the VM's vocabulary still evaluates.
        match crate::eval::macros::compile(heap, form, root)
            .and_then(|f| crate::eval::compile::run_top_form(heap, f, root))
        {
            Ok(v) => result = Ok(v),
            Err(e) => {
                // An error with no position yet is the form's: tag it here, as the file
                // runner does, before it leaves the string. Left untagged, the caller's
                // frame gave it the caller's position, and the boundary then named the
                // string as its file — `<string>:1176:26`, a line of `std/tool/nest.blsp`,
                // for `nest eval '(error "mine")'` on the tree-walker (whose top-level call
                // tags nothing; the VM compiles the form into an arm that does).
                let form = heap.root_at(base + i);
                result = Err(e.or_form_pos(heap, form));
                break;
            }
        }
    }
    heap.truncate_roots(base);
    result
}

/// `(%scope)` — the CALLER's in-scope local bindings as a `{:name → value}`
/// map (innermost binding of each name wins; globals excluded). This is the tree-walker
/// fallback: under the VM it is a compiler intrinsic that reads the
/// lexical-scope table directly (see `compile_scope_map`), which is why a compiled arm's
/// call never reaches here. Keyed by the name as a **keyword** to match the intrinsic and
/// the debugger's explicit `:vals`, so a named value overrides a captured local on `merge`
/// and `%eval-in` (which binds keyword- and symbol-keyed entries alike) resolves it.
/// `dev-tools` only (its sole consumer is the `debug` DEV_MODULE).
#[cfg(feature = "dev-tools")]
pub(super) fn locals(_: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let mut seen: Vec<value::Symbol> = Vec::new();
    let mut pairs: Vec<(Value, Value)> = Vec::new();
    let mut cur = Some(env);
    while let Some(e) = cur {
        if e == EnvId::GLOBAL {
            break;
        }
        // Collect this frame's bindings (innermost binding last → scan reversed) into an
        // owned Vec, releasing the borrow before touching `heap` again.
        let (parent, vars) = heap.env_frame_ref(e);
        let frame: Vec<(value::Symbol, Value)> = vars.iter().rev().copied().collect();
        cur = parent;
        for (s, v) in frame {
            if !seen.contains(&s) {
                seen.push(s);
                pairs.push((Value::keyword(s), v));
            }
        }
    }
    Ok(heap.map_from_pairs(pairs))
}

/// `(%eval-in "src" locals-map)` — read + evaluate `src`'s forms in a fresh environment
/// holding `locals-map`'s `{name → value}` bindings over the globals; returns the last
/// result. Lets the debugger evaluate an expression in a paused worker's captured scope,
/// so a breakpoint's locals resolve. GC-safe: a fresh frame per form (used by exactly one
/// `run`, so it can't go stale across a collection); held forms + local values are rooted
/// across the eval. `dev-tools` only.
#[cfg(feature = "dev-tools")]
pub(super) fn eval_in(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "%eval-in", arg(args, 0))?;
    heap.pin_loading_module();
    let entries: Vec<(value::Symbol, Value)> = match arg(args, 1) {
        Value::Map(mid) => heap
            .map_entries(mid)
            .into_iter()
            .filter_map(|(k, v)| match k {
                Value::Sym(s) | Value::Keyword(s) => Some((s, v)),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let forms = reader::read_all(heap, &src)?;
    let fbase = heap.roots_len();
    for &form in &forms {
        heap.push_root(form);
    }
    let lbase = heap.roots_len();
    for &(_, v) in &entries {
        heap.push_root(v);
    }
    let mut result: LispResult = Ok(Value::nil());
    for i in 0..forms.len() {
        let form = heap.root_at(fbase + i);
        let frame = heap.new_env(Some(EnvId::GLOBAL));
        for (j, &(s, _)) in entries.iter().enumerate() {
            let v = heap.root_at(lbase + j);
            heap.env_define(frame, s, v);
        }
        match crate::eval::compile::run_top_form(heap, form, frame) {
            Ok(v) => result = Ok(v),
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    heap.truncate_roots(fbase);
    result
}

pub(super) fn apply_builtin(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    if args.len() < 2 {
        return Err(LispError::arity(
            "apply: expected a function and an argument list",
        ));
    }
    // Bind `last` after the guard so the slice indexing below is robust to
    // refactors of the guard: anyone moving / tightening it can't accidentally
    // leave a bare `args[args.len() - 1]` indexing into an empty slice.
    let last = args.len() - 1;
    // The spliced final arg may be a lazy seq-view (`(apply f (map g xs))`) whose
    // realisation re-enters `eval` — a safepoint that can collect and *relocate*
    // LOCAL handles. So the callee `f` and the spliced middle args must be rooted
    // across the realise and re-read after, never trusted as pre-safepoint copies
    // (the re-read discipline ADR-114 requires of any Rust glue holding a LOCAL
    // handle across a GC-capable call; mirrors `prim_eq` / `range_reduce_general`).
    // Today the only native caller (`%range-fold-span` via `apply_value`) never passes
    // a seq-view here, so the realise branch is latent — but the rooting keeps the
    // invariant intact for any future Rust HOF that does.
    heap.root_scope(|heap| {
        let f_r = heap.root(args[0]);
        let mid_roots: Vec<_> = args[1..last].iter().map(|&v| heap.root(v)).collect();
        // `seq_items` can't run a seq-view's transducer, so realise it first.
        let tail = match args[last] {
            sv @ Value::SeqView(_) => realize_seqview(heap, env, sv)?,
            other => other,
        };
        // Re-read across the (possible) collection above before use.
        let f = heap.read_root(f_r);
        let mut argv: Vec<Value> = mid_roots.iter().map(|&r| heap.read_root(r)).collect();
        argv.extend(heap.seq_items(tail)?);
        // Run the target through the active engine (the VM when on), so `apply`-as-a-value
        // — `(map apply …)`, `(reduce apply …)`, apply stored in data — runs its callee
        // compiled, consistent with a direct `(apply f …)` call. This is safe against the
        // `(apply f …)`-driven tail recursion that once forced the tree-walker here
        // (`apply_tail_recursion_does_not_overflow`): a **direct** `apply` call is unfolded
        // by the VM's `dispatch` (it matches the resolved callee, so even `apply` bound to
        // another name unfolds) and TCO'd by the driver, so it never reaches this native;
        // `apply_builtin` is now only hit when a *native* HOF invokes `apply` per element,
        // which loops rather than tail-recurses — one `apply_engine` frame per call, never
        // accumulating. (Deep non-tail recursion in the callee lives in the VM's heap
        // frames, bounded by the call stack's memory ceiling, ADR-751.)
        apply_engine(heap, f, &argv, env)
    })
}

/// Waiting on other processes from inside a builtin, which cannot park: a few yields, cheap
/// when they are nearly there, then short sleeps. From the first sleep the worker is out of
/// the pool (`dirty_block`), so what is queued on it — the very processes waited for, which a
/// kill sent from here queues on this worker — runs elsewhere. It used to sleep in the pool,
/// and with every other worker held the wait ran to its bound with nothing done (KI-449).
#[derive(Default)]
struct PeerWait {
    yields: u32,
    out_of_pool: Option<crate::process::DirtyBlockGuard>,
}

impl PeerWait {
    fn pause(&mut self) {
        if self.yields < 64 {
            self.yields += 1;
            crate::process::yield_now();
            return;
        }
        self.out_of_pool
            .get_or_insert_with(crate::process::dirty_block);
        std::thread::sleep(std::time::Duration::from_micros(500));
    }
}

/// Hold the wholesale globals swap until no OTHER process has a module load in flight.
///
/// A load is `require-one`'s claim → define every binding → `provide` (+ release), and only
/// the registry writes in it are serialised against the swap (`registry_lock`, KI-89). A
/// swap landing between the defines and the `provide` discards the bindings and keeps the
/// feature record — KI-89's asymmetry: `*features*` says `math` is loaded, `math/max` is
/// unbound, and stays so for every process, because `require-one` trusts the record.
///
/// Before ADR-335 that window was reachable only from a straggler the runner had failed to
/// quiesce; with modules loading on FIRST USE any bystander can be mid-load at any time.
///
/// `*features-loading*` marks exactly that window (set at the claim, cleared after the
/// `provide`), so wait for it to empty. A load that STARTS after the swap reads the restored
/// table and is consistent; one that finishes before it is wiped whole — bindings and record
/// together. Our own claims cannot be present: this process's loads are synchronous and the
/// thunk has returned. Bounded, like the reap above, so a loader that has wedged cannot hang
/// the run; the same wait, [`PeerWait`].
///
/// What this does NOT cover, and what does: a module that a bystander legitimately
/// depends on being loaded INSIDE the window — by the isolated unit itself, say — is wiped
/// whole at the swap, and the bystander's next use finds it unbound. That is how the test
/// runner's driver died on `math/max` (one run in three of any file with an `:isolated`
/// unit): `math` was first used by an isolated unit, the driver's collect loop started
/// relying on it, the unit's restore removed it. The runner therefore `(:load …)`s its
/// entire dependency closure in `std/tool/test.blsp`'s header, before any isolate opens,
/// pinned by `crates/cli/tests/test_framework_closure.rs`.
fn wait_for_inflight_loads(heap: &Heap) {
    let marker = crate::core::value::intern(reg::FEATURES_LOADING);
    // A claim whose owner has died is not in flight — it is the stale marker
    // `%require-await` clears on the next require — so it must not hold the swap for
    // the whole bound on every isolate after a crashed loader.
    let inflight = |heap: &Heap| match heap.env_get(heap.global(), marker) {
        Some(Value::Map(id)) if heap.map_size(id) > 0 => {
            let live = crate::process::list_local_pids();
            heap.map_entries(id)
                .into_iter()
                .any(|(_, owner)| match owner {
                    Value::Pid { node, id } if crate::dist::is_local(node) => live.contains(&id),
                    _ => true, // a remote or unreadable owner: assume in flight
                })
        }
        _ => false,
    };
    if !inflight(heap) {
        return; // the common case: one global read
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut wait = PeerWait::default();
    while inflight(heap) {
        if std::time::Instant::now() >= deadline {
            if crate::diagnostics::debug_flags::scope_debug() {
                eprintln!(
                    "[scope] RESTORE by {} proceeding with a module load still in flight after 5s",
                    crate::process::self_pid()
                );
                if let Some(Value::Map(id)) = heap.env_get(heap.global(), marker) {
                    for (key, owner) in heap.map_entries(id) {
                        eprintln!(
                            "[scope]   in flight: {} owned by {}",
                            crate::syntax::printer::print(heap, key),
                            crate::syntax::printer::print(heap, owner)
                        );
                    }
                }
            }
            break;
        }
        wait.pause();
    }
}

/// `(%load-journal-open)` — mark this process as loading a module, so every global define and
/// registry update until the matching [`load_journal_close`] is journalled and replayed by any
/// `%isolate` restore that would otherwise discard it (KI-134, ADR-339). The prelude's
/// `%with-load-journal` pairs the two around a load, closing on a throw too: a leaked mark
/// would journal a test's own defs as if they were a module's, and they would then survive
/// their isolate.
pub(super) fn load_journal_open(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    heap.enter_journalled_load(false);
    Ok(Value::nil())
}

/// `(%load-journal-close published?)` — end the load [`load_journal_open`] began. ADR-344: a
/// completed load (`published?` true) is published whole; a throwing one is discarded, so a
/// broken module leaves no half-module behind.
pub(super) fn load_journal_close(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    if crate::eval::truthy(arg(args, 0)) {
        heap.publish_module_load();
    } else {
        heap.discard_module_load();
    }
    Ok(Value::nil())
}

/// `(%isolate thunk)` — call `thunk` (no args) with a *private copy* of the runtime's global
/// bindings: any `def` it makes is rolled back when it returns, except module loads, which
/// are replayed (KI-134, ADR-339). The test framework wraps each `:isolated` test in this.
/// Restores the bindings even if the thunk raises (the error then propagates).
///
/// It also reaps processes the thunk left running, so an orphan can't outlive the bindings
/// it was written against. **Blast radius: what the thunk spawned only**, identified by the
/// isolate-owner stamp every process inherits at spawn; bystanders are left alone.
///
/// **What this does NOT isolate.** Only the global *binding* table is snapshotted and rolled
/// back. The shared code slabs and the symbol interner still grow; a `defdyn` mark, a
/// `private` mark and a `sealed` mark made inside the thunk outlive its binding.
///
/// It is sound only with no other process mutating globals concurrently, which the runner
/// ensures by running isolated tests alone.
pub(super) fn isolate(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    isolate_impl(args, env, heap, true)
}

/// `(%isolate-discard-loads thunk)`: the same, and a module load inside the window is
/// rolled back too — a scratch world. See the registration for who needs this.
pub(super) fn isolate_discard_loads(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    isolate_impl(args, env, heap, false)
}

fn isolate_impl(args: &[Value], env: EnvId, heap: &mut Heap, replay_loads: bool) -> LispResult {
    let thunk = arg(args, 0);
    // `snapshot_globals`/`restore_globals` now bracket RUNTIME compaction themselves (the
    // snapshot holds off-graph RUNTIME handles a mid-thunk relocation would strand — KI-6),
    // so this reset+run+rollback is compaction-safe with no extra bookkeeping here.
    let saved = heap.snapshot_globals();
    // The global *binding* table is not the whole image. Two mark registries live beside
    // it — the runtime's `defdyn` set and its `defn-` private set — and neither is covered by `snapshot_globals`, so without this a mark made inside the thunk would
    // survive the rollback while its binding did not. That is not cosmetic: a leaked dynamic mark
    // leaves the name rebindable by `binding` and permanently exempt from the reserved-name
    // check (`heap::is_sealed` excludes dynamics). Snapshot both and put them back with the
    // bindings.
    // Both sets belong to THIS runtime (KI-224): a restore here cannot drop a mark another
    // runtime in the same OS process made meanwhile.
    let saved_dynamics = heap.dynamic_names();
    let saved_private = heap.private_names_snapshot();
    // Pids alive before the run, to tell apart the ones the thunk spawns.
    let before: std::collections::HashSet<u64> =
        crate::process::list_local_pids().into_iter().collect();
    // Stamp everything the thunk spawns — directly or transitively — with a token unique
    // to this isolate. `spawn` copies the spawner's current scope into the child's
    // `isolate_owner` *and* `isolate_scope`, so the whole subtree carries it from birth
    // and keeps it after any process above it dies. That durability is the entire point:
    // see the reap below.
    let scope = crate::process::next_isolate_token();
    let outer_scope = crate::process::set_self_isolate_scope(scope);
    let result = apply_engine(heap, thunk, &[], env);
    // Restore before the reap, so nothing spawned by the cleanup itself is stamped ours.
    crate::process::set_self_isolate_scope(outer_scope);
    // Reap processes the thunk spawned and left running, BEFORE the wholesale
    // global restore below. Otherwise an orphan still running the test's code (a
    // server it spawned but never stopped) looks up a global the test `def`'d,
    // finds it gone after the swap, and dies with a bogus `unbound symbol` (the
    // flaky-suite race). Kill the newcomers, then **yield** until they deregister
    // — `crate::process::yield_now`, NOT `std::thread::sleep`: this runs inside the
    // isolated unit's own green process, so a thread sleep would freeze its worker
    // and starve any orphan pinned to that same worker. Bounded so a wedged orphan
    // can't hang the run.
    //
    // **The kill set is what the THUNK spawned, by an ownership STAMP — not "alive after
    // minus alive before", and no longer by walking the `parent` chain.** The set
    // difference is not ownership: anything running concurrently — a helper the suite
    // spawned before the isolate, a service under test, a node connection — can spawn
    // during the thunk's run, and the difference swept those bystanders in and killed them.
    //
    // The ancestry walk that replaced it was correct but not total, and its gap is KI-89.
    // A chain that dead-ends at a process which has already exited (its registry entry, and
    // with it its own parent link, is gone) could not be proven ours, so an orphaned
    // GRANDCHILD whose middle process exited during the thunk was left running. That is not
    // a mere process leak: the orphan keeps executing against the globals we are about to
    // roll back, and a `require`-driven `defrecord` in it lands its `%record-register`
    // (locked, so it survives the swap) while the constructor `def` beside it goes to the
    // table the swap discards — a registered record id with no bound constructor, sticky
    // from the next snapshot on. It was observed exactly that way: seven ids written in one
    // burst by a grandchild, between two of the runner's restores.
    //
    // `isolate_owner` closes it. It is stamped at spawn from the spawner's current scope
    // and never mutated, so it survives every death above it and needs no live chain to
    // read. A bystander carries some other token (or none) and is still left alone, so the
    // blast radius above is unchanged — it is only the missing half that is added.
    let me = crate::process::self_pid();
    let spawned: std::collections::HashSet<u64> = crate::process::list_local_pids()
        .into_iter()
        // Never reap the CALLER: the root's mailbox registers lazily (its first
        // `receive`), so a root that had never received before this isolate ran
        // shows up as a "newcomer" — and the reap would exit-kill the very process
        // running the isolate. That kill was silently ignored for as long as
        // exit signals couldn't reach a natively-nested receive; now that they can
        // (Control::Killed), it would abort the whole run.
        .filter(|p| {
            !before.contains(p) && *p != me && crate::process::isolate_owner_of(*p) == scope
        })
        .collect();
    if !spawned.is_empty() {
        let kill = crate::process::Message::Keyword(crate::core::value::intern(
            crate::process::keywords::KILL,
        ));
        for &pid in &spawned {
            // Unlink the child from THIS isolate runner before killing it. A child the
            // thunk `spawn-link`ed is symmetrically linked to us, so a bare
            // `(exit pid :kill)` would propagate `:killed` back through the link and
            // kill the runner itself — even though we're only cleaning up leftovers.
            // Dropping the link first lets the reap take down any straggler (e.g. a
            // server whose async `(stop …)` hasn't finished dying yet) without taking us
            // with it. Best-effort + a no-op for an unlinked child. (Fixes a capture-mode
            // flake where the stop-vs-reap race left a linked server alive at reap; §8.4.)
            crate::process::unlink_self(pid);
            crate::process::exit(pid, kill.clone());
        }
        // The join must WAIT, not spin. `yield_now` is `std::thread::yield_now` — a hint
        // the OS is free to ignore — so the old `for _ in 0..10_000 { yield }` could burn
        // through in microseconds while a parked victim's kill still needed a scheduler
        // worker to process it, and the "join" returned with the corpses mid-death. On the
        // ROOT thread (where `brood --test` runs `:isolated` units) that was deterministic:
        // `tests/remote_spawn_test.blsp` failed 4/4 because the reaped `:remote-spawn`
        // server was still name-registered when the next test's `serve-spawns` checked —
        // it saw "already serving", declined to restart, and every spawn request went to
        // the corpse. So: yield briefly (cheap when the deaths are already processed),
        // then back off to real micro-sleeps under a wall-clock bound, off the pool so the
        // victims queued on this worker retire on others (`PeerWait`). The bound keeps a
        // wedged orphan from hanging the run.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut wait = PeerWait::default();
        loop {
            if !crate::process::list_local_pids()
                .into_iter()
                .any(|p| spawned.contains(&p))
            {
                break;
            }
            if std::time::Instant::now() >= deadline {
                break; // give up on a wedged orphan; the bound is the point
            }
            wait.pause();
        }
    }
    // DIAGNOSTIC (BROOD_SCOPE_DBG): what is still alive as we roll the globals back. Anything
    // here that is not an ancestor is a process about to see its bindings vanish — KI-89.
    if crate::diagnostics::debug_flags::scope_debug() {
        let mut ancestors = std::collections::HashSet::new();
        let mut cur = me;
        for _ in 0..10_000 {
            match crate::process::parent_of(cur) {
                Some(p) => {
                    ancestors.insert(p);
                    cur = p;
                }
                None => break,
            }
        }
        let survivors: Vec<String> = crate::process::list_local_pids()
            .into_iter()
            .filter(|p| *p != me && !ancestors.contains(p))
            .map(|p| {
                format!(
                    "{p}(scope={},parent={:?})",
                    crate::process::isolate_owner_of(p),
                    crate::process::parent_of(p)
                )
            })
            .collect();
        if !survivors.is_empty() {
            eprintln!(
                "[scope] RESTORE by {me} (scope={scope}) with {} live: {}",
                survivors.len(),
                survivors.join(" ")
            );
        }
    }
    wait_for_inflight_loads(heap);
    // The marks as they stand NOW, read before the restore: a module load the restore keeps
    // (ADR-339) made its `defn-`/`defdyn` marks live in here, and only here.
    let live_dynamics = heap.dynamic_names();
    let live_private = heap.private_names_snapshot();
    let kept = heap.restore_globals(saved, if replay_loads { None } else { Some(scope) }, scope);
    // Both registries are restored on the error path too — `result` is returned below
    // rather than `?`-propagated, so a throwing thunk rolls back exactly as a clean one
    // does. Replaces rather than unions, so a mark *added* inside the thunk is dropped —
    // EXCEPT for the names a kept module load bound: their marks travel with the binding,
    // or the module comes back with every private helper public and every dynamic var
    // plain (the surface audit read forty `defn-` helpers as undocumented public API).
    let (mut dynamics, mut private) = (saved_dynamics, saved_private);
    if !kept.is_empty() {
        let kept: std::collections::HashSet<_> = kept.into_iter().collect();
        dynamics.extend(live_dynamics.into_iter().filter(|s| kept.contains(s)));
        private.extend(live_private.into_iter().filter(|s| kept.contains(s)));
    }
    heap.restore_dynamic_names(dynamics);
    heap.restore_private_names(private);
    result
}

#[cfg(test)]
mod tests {
    use crate::Interp;

    /// A module's own source that does not parse — an unescaped `"` in a std docstring —
    /// names the MODULE's file, not the project file whose `require` was loading it: the error
    /// said `src/xrefgrep.blsp:36:7: … dispatch character` for a line of
    /// `std/editor/display.blsp` (ADR-740).
    #[test]
    fn a_parse_error_in_a_module_source_names_the_module() {
        let directory =
            std::env::temp_dir().join(format!("brood-module-parse-error-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let requiring = directory.join("requiring.blsp");
        let mut interp = Interp::new();
        for loader in ["%load-module-source", "%load-string"] {
            // the module's docstring ends at its inner `"`, and `#q` after it is no `#` form
            std::fs::write(
                &requiring,
                format!(
                    "(def before 1)\n({loader} \"(def x \\\"a \\\"#q\\\" b\\\")\" \"std/broken.blsp\")\n"
                ),
            )
            .unwrap();
            let error = interp
                .eval_str(&format!(
                    "(reflect/load {:?})",
                    requiring.display().to_string()
                ))
                .expect_err("the module's source does not parse");
            assert_eq!(
                error.file.as_deref(),
                Some("std/broken.blsp"),
                "{loader}: {}",
                error.located()
            );
            assert!(
                error.message().contains("dispatch character"),
                "{}",
                error.message()
            );
        }
        let _ = std::fs::remove_dir_all(&directory);
    }
}
