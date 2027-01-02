//! The checker's and the macro expander's primitives: `%check*`, the file and source
//! signature readers, `reflect/macroexpand-1` and the form metadata table.
use super::args::{arg, expect_string};
use crate::core::heap::Heap;
use crate::core::value::{self, EnvId, Value};
use crate::error::{LispError, LispResult};
use crate::syntax::reader;
#[cfg(feature = "checker")]
use crate::types::check::{Finding, Lint};

/// Every primitive this file contributes: name, arity, signature, arglist, docstring.
pub(super) fn register(primitives: &mut super::Primitives) {
    use super::signature_types::*;
    use crate::core::value::Arity;
    use crate::types::Sig;
    // macros
    primitives.def(
        "reflect/macroexpand-1",
        Arity::exact(1),
        Sig::new(vec![any], any),
        &["form"],
        "Expand form by a single macro step.\n\n    (reflect/macroexpand-1 '(when ok (go)))   ;=> (if ok (do (go)) nil)",
        macroexpand_1,
    );
    // advisory type checker (the Ty lattice's first consumer; see docs/types.md)
    #[cfg(feature = "checker")]
    primitives.def(
        "%check",
        Arity::exact(1),
        Sig::new(vec![any], list_ty),
        &["form"],
        "Advisory type-check a quoted form: a list of warning strings, or nil. Never raises.",
        check_builtin,
    );
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-string-here",
        Arity::exact(1),
        Sig::new(vec![string], list_ty),
        &["src"],
        "Advisory type-check the source string `src` under THIS process's compile context — the namespace last opened and its imports, as `eval` would resolve it — returning `{:line :col :message}` maps like `%check-string-structured`; `()` when `src` does not parse. Forms that open a `(defmodule …)` of their own are checked under it instead.",
        check_string_here);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-file",
        Arity::range(1, 2),
        // 2nd arg (optional required-mods) is a list OR vector of module names — `any`
        // so a vector closure doesn't trip the arg-type lint on our own callers.
        Sig::with_rest(vec![string], any, list_ty),
        &["path", "&optional required-mods"],
        "Advisory type-check every top-level form in the file at path: a list of `path:line:col: warning: …` strings, or nil. Does not evaluate the file. `required-mods` is the file's transitive require-closure (module-name strings) — the KI-17 reachability set that flags a qualified `mod/name` whose module the file never requires; omit it (single-file / editor) to disable that lint.",
        check_file_builtin);
    #[cfg(feature = "checker")]
    primitives.def(
        "%file-signatures",
        Arity::exact(1),
        Sig::new(vec![string], list_ty),
        &["path"],
        "The signature the checker holds for every function the file at path defines: a list of `{:name :sig :declared? :informative?}` maps, `:sig` written in source syntax (`\"(int int -> int)\"`) and ready to paste into a `(sig …)`, or nil where the type names a runtime kind the grammar cannot write. `:declared?` marks the ones a `(sig …)` already states; `:informative?` marks the ones saying something an all-`any` arrow does not. Does not evaluate the file. The bulk counterpart of the editor's declare-sig action.",
        file_signatures_builtin);
    #[cfg(feature = "checker")]
    primitives.def(
        "%source-signatures",
        Arity::exact(1),
        Sig::new(vec![string], list_ty),
        &["src"],
        "`%file-signatures` for source TEXT rather than a file: the checker's signature for every function `src` defines, as `{:name :sig :declared? :informative?}` maps. `()` when `src` doesn't parse, so a live editor buffer never errors mid-edit. The question `%expr-type` cannot answer — a `(defn …)` form evaluates to its own name, so the type of its VALUE says nothing about the function.",
        source_signatures);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-file-structured",
        Arity::range(1, 2),
        Sig::with_rest(vec![string], any, list_ty),
        &["path", "&optional required-mods"],
        "Like check-file but returns a list of `{:file :line :col :category :message :text}` maps instead of GNU-format strings — for tools (the `nest mcp` `check` tool, editor diagnostics). `:category` is the finding's keyword (one of `%check-categories`), `:text` the GNU line check-file prints; `:line`/`:col` are absent for a finding with no position. `required-mods`: see check-file.",
        check_file_structured);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-categories",
        Arity::exact(0),
        Sig::new(vec![], list_ty),
        &[],
        "Every category a checker finding can carry, as a list of keywords in a stable order — the names `(check-allow :category …)` and a `(defmodule … (:check-allow :category …))` header clause accept, and the `:category` of a structured finding.",
        check_categories);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-file-deps",
        Arity::range(1, 2),
        Sig::with_rest(vec![string], any, any),
        &["path", "&optional required-mods"],
        "Incremental-cache check (ADR-119): returns [warnings dep-keys fingerprint] — the findings as `{:file :line :col :category :message :text}` maps (as check-file-structured), the set of global observations the check made, and a fingerprint of them against the current image. Store dep-keys+fingerprint; reuse warnings on a later run iff (check-deps-fp dep-keys) still matches and the file's mtime is unchanged. `required-mods`: see check-file.",
        check_file_deps);
    primitives.def(
        "%module-direct-requires",
        Arity::exact(1),
        Sig::new(vec![string], any),
        &["path"],
        "Parse the file at path (no eval) and return `{:module <name-or-nil> :requires [<module-name> …] :modules (<sym> …)}` — its own module name, the modules it directly `:use`s / `:use-internals` / `(require …)`s, and every `(defmodule …)` it opens in source order (ADR-223); also `:refs` and `:mentions` (the module prefixes its qualified references and tokens name) and `:defs` (every global its top-level def forms bind, qualified). The edge list `project.blsp` closes transitively into each file's check-file reachability set (KI-17); the module index (ADR-380) caches the whole answer per file.",
        module_direct_requires);
    primitives.def(
        "%check-walk-flags",
        Arity::exact(0),
        Sig::new(vec![], any),
        &[],
        "The names of the `BROOD_*` flags that change what a checker walk does — its verdict or its loads — as a vector of strings (`cli_support::WALK_FLAGS`). A cached verdict is reusable only under the same values of these, so `nest check`'s manifests key on them (ADR-382) exactly as `brood file`'s pre-flight verdict cache does (ADR-371); one list, so the two cannot disagree.",
        check_walk_flags,
    );
    primitives.def(
        "%check-strict?",
        Arity::exact(0),
        Sig::new(vec![], bool_ty),
        &[],
        "Is STRICT checking on for this process (`nest check --strict`, or BROOD_CHECK_STRICT=1)? A verdict depends on the mode that produced it, so the incremental check cache keys its manifest on this — without it a plain run's cached verdicts are reused by a strict one, and the strict gate silently reports less than it found.",
        check_strict,
    );
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-materialise-referenced!",
        Arity::exact(0),
        Sig::new(vec![], nil_ty),
        &[],
        "Load, to a fixpoint, every module a LOADED module's function bodies name with a qualified reference — the ADR-340 materialisation a check performs on demand, run once up front. `nest check` calls it after requiring the listed files' closures and before checking any file, so every file is checked against ONE heap state instead of whichever modules earlier checks happened to load (KI-137: a strict verdict on std/math.blsp flipped with the order files were checked in). Returns nil.",
        check_materialise_referenced,
    );
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-explain!",
        Arity::exact(1),
        Sig::new(vec![any], bool_ty),
        &["on?"],
        "Set whether a finding about a type comes with `:explanation`, lines that say where its types come from, for this process, and return the new value. The setter behind `nest check --explain` (ADR-1044).",
        check_explain_set,
    );
    primitives.def(
        "%check-strict!",
        Arity::exact(1),
        Sig::new(vec![any], bool_ty),
        &["on?"],
        "Set STRICT checking for this process and return the new value. The setter behind the Brood-implemented `nest check --strict` (ADR-322): the mode is a process-wide flag the checker reads, so the command line flips it before the first file is checked.",
        check_strict_set,
    );
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-deps-fp",
        Arity::exact(1),
        Sig::new(vec![any], string),
        &["dep-keys"],
        "Recompute the fingerprint of a file's dep-keys (from check-file-deps) against the current global image. The incremental check cache reuses a file's warnings iff this equals the stored fingerprint.",
        check_deps_fp);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-deps-fps",
        Arity::exact(1),
        Sig::new(vec![any], vec_ty),
        &["batch"],
        "The fingerprint of every dep-keys value in a list or vector, as a vector in the same order — what %check-deps-fp gives one at a time, with each observed global's fact rendered once for the whole batch.",
        check_deps_fps);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-deps-moved",
        Arity::exact(4),
        Sig::new(vec![any, any, any, any], vec_ty),
        &["batch", "modules", "names", "root"],
        "For each dep-keys value in `batch`, whether it observed something an edit's reload moved (ADR-968): a global of one of the reloaded `modules` or among the written `names`, a known-namespace prefix or export set under one of them, or a read file. `root` is the project root (`\"app/\"`, or nil) the modules are registered under, so a short spelling is matched too. A vector of booleans in `batch`'s order.",
        check_deps_moved);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-observed-modules",
        Arity::exact(1),
        Sig::new(vec![any], any),
        &["batch"],
        "The modules holding the globals, namespaces and export sets the dep-keys values in `batch` observed, as module-name strings, sorted (ADR-968): what a check loads before it stamps those verdicts, so their facts read as a fully loaded heap holds them.",
        check_observed_modules);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-registry-facts",
        Arity::exact(0),
        Sig::new(vec![], any),
        &[],
        "Each dispatch registry the checker observes, mapped to its fact (the project entries it holds, canonically rendered): what a check compares across a reload to learn whether a registry moved (ADR-968).",
        check_registry_facts);
    primitives.def(
        "%global-writes-watch!",
        Arity::exact(1),
        Sig::new(vec![any], nil_ty),
        &["on?"],
        "Start (true) or stop (false) recording which globals and declared signatures any process of this runtime writes, discarding an earlier record (ADR-968).",
        global_writes_watch);
    primitives.def(
        "%global-writes",
        Arity::exact(0),
        Sig::new(vec![], any),
        &[],
        "The names whose binding or declared signature was written since `%global-writes-watch!` began recording, as strings, sorted; empty when nothing records (ADR-968).",
        global_writes);
    #[cfg(feature = "checker")]
    primitives.def(
        "%check-string-structured",
        Arity::exact(1),
        Sig::new(vec![string], list_ty),
        &["src"],
        "Advisory type-check the source string `src`, returning a list of `{:line :col :category :message :text}` maps (1-based positions; `:text` names the source `<string>`), or `()` when `src` doesn't parse (e.g. incomplete input) — the string-source counterpart of check-file-structured, for live editor-buffer diagnostics.",
        check_string_structured);
    #[cfg(feature = "checker")]
    primitives.def(
        "%expr-type",
        Arity::exact(1),
        Sig::new(vec![string], string.union(nil_ty)),
        &["src"],
        "The type the advisory checker infers for the FIRST form in source string `src`, written the way a `sig` is (\"int\", \"(list any)\", \"(int -> int)\"), or nil when `src` doesn't parse or the checker has no opinion. reflect/type-signature answers this for a NAMED global; this answers it for an anonymous expression you just typed, which is what a REPL or a scratch/playground buffer has. Nil rather than an error on unparsable input, like %check-string-structured — both get read from a buffer that is mid-edit half the time.",
        expr_type);
    // `defn-`/`def-` emit it to record the defined name as module-private (ADR-146).
    primitives.def(
        "%register-meta",
        Arity::exact(2),
        Sig::new(vec![any, any], any),
        &["name", "clauses"],
        "Record a global's stability metadata (ADR-283) from a flat `:key value` list — `:since`/`:deprecated`/`:beta` take a version or reason string, `:use` a replacement symbol. The primitive behind the `(meta …)` form; unknown keys are ignored so a newer clause degrades on an older runtime. Cleared by any redefinition of the name, like privacy.",
        register_meta);
    primitives.def(
        "%meta-of",
        Arity::exact(1),
        Sig::new(vec![any], any),
        &["name"],
        "The stability metadata a `(meta …)` recorded for `name`, as `{:since :deprecated :use :beta}` with absent facts omitted — nil if none. `name` is resolved to the CURRENT namespace, exactly as a `def` head is, so pass a qualified symbol when asking from anywhere but the defining module.",
        meta_of);
}

// ---------- macros ----------

pub(super) fn macroexpand_1(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let (expanded, _) = crate::eval::macros::macroexpand_1(heap, arg(args, 0), env)?;
    Ok(expanded)
}
// `macroexpand` is now a Brood prelude fn over `macroexpand-1` (ADR-064).

/// `(check 'form)` — run the advisory type checker over `form` (macro-expanded
/// first, like the real compile pass) and return a list of warning strings, or
/// `nil` when nothing is provably wrong. Advisory only: it never raises.
#[cfg(feature = "checker")]
pub(super) fn check_builtin(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let root = heap.env_root(env);
    let _plain = crate::eval::macros::NoSourceRewrites::enter();
    let form = crate::eval::macros::macroexpand_all(heap, arg(args, 0), root)?;
    // …and resolved, as the compile pass does: the expansion's `/name` root escapes are
    // stripped, so the checker reads `(vector? x)` — the guard it narrows on — not `/vector?`.
    let form = crate::eval::macros::resolve(heap, form);
    let warnings = crate::types::check::check_form(heap, form);
    let mut out = Vec::with_capacity(warnings.len());
    for w in &warnings {
        out.push(heap.alloc_string(w));
    }
    Ok(heap.list(out))
}

/// `check_file_ext` over forms read from `path`, with `path` as the heap's current file
/// for the walk (restored after) — so the checker knows which file it is reading, as a
/// `load` of it would.
#[cfg(feature = "checker")]
fn check_file_at(
    heap: &mut Heap,
    path: &str,
    forms: &[Value],
    required: &[String],
) -> Vec<Finding> {
    let previous = heap.set_current_file(Some(path.to_string()));
    let findings = crate::types::check::check_file_ext_findings(heap, forms, required);
    heap.set_current_file(previous);
    findings
}

/// `(check-file path)` — run the advisory type checker over every top-level
/// form in the file at `path` and return a list of pre-formatted warning
/// strings (each `"path:line:col: warning: message"`), or `nil` if clean.
///
/// Reads but does **not** evaluate the file — same `check_file` walk the
/// `brood --check` CLI uses, with the file-globals accumulator threaded
/// across top-level forms. The whole-file-at-once shape is what lets `(defn
/// foo …)` at line 1 silence the unbound check on `(foo …)` at line 100. Used
/// by `(check)` in `std/tool/project.blsp` for the `nest test` / `nest run`
/// pre-flight.
#[cfg(feature = "checker")]
pub(super) fn check_file_builtin(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "reflect/check-file", arg(args, 0))?;
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!("reflect/check-file: cannot read {}: {}", path, e))
            .with_code(crate::error::error_codes::FILE_IO)
    })?;
    let forms = reader::read_all_positioned(heap, &src).map_err(|e| e.or_file(path.clone()))?;
    let just_forms: Vec<Value> = forms.into_iter().map(|(f, _)| f).collect();
    let required = required_mods_arg(heap, arg(args, 1));
    let findings = check_file_at(heap, &path, &just_forms, &required);
    let mut out = Vec::with_capacity(findings.len());
    for finding in &findings {
        let s = diagnostic_line(&path, finding);
        out.push(heap.alloc_string(&s));
    }
    Ok(heap.list(out))
}

/// `(file-signatures path)` — the signature the checker holds for every function the
/// file at `path` defines, as `{:name :sig :declared?}` maps where `:sig` is the type
/// written in **source syntax** (`"(int int -> int)"`), ready to paste into a `(sig …)`.
///
/// The bulk counterpart of the LSP's "declare sig" code action, and the reason both
/// exist: `sig` adoption across a 2800-definition standard library is the type system's
/// longest-standing backlog item, and doing it by hand means guessing what the checker
/// already knows. A signature it *cannot* write — one naming a runtime kind the grammar
/// has no word for — is reported with `:sig nil` rather than a wrong string.
///
/// Reads but does not evaluate, exactly like `check-file`.
#[cfg(feature = "checker")]
pub(super) fn file_signatures_builtin(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "reflect/file-signatures", arg(args, 0))?;
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!(
            "reflect/file-signatures: cannot read {}: {}",
            path, e
        ))
        .with_code(crate::error::error_codes::FILE_IO)
    })?;
    let forms = reader::read_all_positioned(heap, &src).map_err(|e| e.or_file(path.clone()))?;
    let just_forms: Vec<Value> = forms.into_iter().map(|(f, _)| f).collect();
    let signatures = crate::types::check::file_signatures(heap, &just_forms);
    Ok(signatures_of(heap, &signatures))
}

/// `(source-signatures src)` — [`file_signatures_builtin`] for source text that is not a
/// file. Same maps, same checker pass; `()` when `src` doesn't parse. The text is read
/// under the current compile context, as `eval` would read it: a form taken from inside
/// a module is typed through that module's definitions, not as root code.
///
/// The case a file cannot cover: an editor buffer mid-edit, or a single form a live
/// evaluator just ran. `%expr-type` answers for an *expression*, whose type is the type
/// of its value — but a `(defn …)` form evaluates to its own name, so asking it what the
/// FUNCTION is typed as has no answer to give. This does, for every definition in the
/// text, and shares one code path with the file variant so a buffer and the file it will
/// be saved as can never disagree.
#[cfg(feature = "checker")]
pub(super) fn source_signatures(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "reflect/source-signatures", arg(args, 0))?;
    let forms = match reader::read_all_positioned(heap, &src) {
        Ok(fs) => fs,
        // unparsable (e.g. mid-edit) — no signatures rather than an error, matching
        // `%check-string-structured` and `%expr-type`
        Err(_) => return Ok(heap.list(Vec::new())),
    };
    let just_forms: Vec<Value> = forms.into_iter().map(|(f, _)| f).collect();
    let signatures = crate::types::check::source_signatures_here(heap, &just_forms);
    Ok(signatures_of(heap, &signatures))
}

/// The `{:name :sig :declared? :informative?}` list both signature builtins return.
#[cfg(feature = "checker")]
fn signatures_of(heap: &mut Heap, signatures: &[crate::types::check::FnSignature]) -> Value {
    let mut out = Vec::with_capacity(signatures.len());
    for signature in signatures {
        let name = heap.alloc_string(&signature.name);
        let rendered = match signature.sig.to_source() {
            Some(text) => heap.alloc_string(&text),
            None => Value::Nil,
        };
        let entry = heap.map_from_pairs(vec![
            (Value::Keyword(value::intern("name")), name),
            (Value::Keyword(value::intern("sig")), rendered),
            (
                Value::Keyword(value::intern("declared?")),
                Value::Bool(signature.declared),
            ),
            // Whether the signature says anything a reader doesn't already have.
            // Decided here, on the types, because the rendered string cannot be
            // tested for it — `(string any -> any)` contains the text of the
            // uninformative `(any -> any)` and is not uninformative at all.
            (
                Value::Keyword(value::intern("informative?")),
                Value::Bool(
                    signature.sig.params.iter().any(|p| !p.is_any()) || !signature.sig.ret.is_any(),
                ),
            ),
        ]);
        out.push(entry);
    }
    heap.list(out)
}

/// `(%register-meta 'name (list :since "0.9.0" :deprecated "0.14.0" :use 'other :beta "why"))`
/// — record a global's stability metadata (ADR-283). The primitive behind the `(meta …)`
/// form, the same shape `%mark-private` and `%register-sig` have: a fact recorded against a
/// name at definition time, read back by the checker and the doc tooling.
///
/// Unknown keys are ignored rather than an error, so a newer `(meta …)` clause read by an
/// older runtime degrades to "records less" instead of failing the load.
pub(super) fn register_meta(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let Value::Sym(name) = arg(args, 0) else {
        return Err(LispError::type_err("%register-meta: name must be a symbol"));
    };
    // Qualify to the current namespace exactly as a `def` head is, via the same entry
    // `%register-sig` and `%mark-private` use. Without this the fact is keyed by the BARE
    // symbol while `env_define` clears the QUALIFIED one, so a redefinition inside a module
    // leaves the old `:deprecated` attached — which is the one rule this feature must not
    // get wrong, and which a test caught immediately.
    let name = crate::eval::macros::resolve_reference(heap, name);
    let items = list_or_vec_items(heap, arg(args, 1));
    let mut meta = crate::core::heap::NameMeta::default();
    for pair in items.chunks(2) {
        let (Some(&Value::Keyword(k)), Some(&v)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let text = |v: Value| match v.unpack() {
            value::ValueRef::Str(id) => Some(heap.string(id).to_string()),
            _ => None,
        };
        if crate::symbol_is!(k, "since") {
            meta.since = text(v);
        } else if crate::symbol_is!(k, "deprecated") {
            meta.deprecated = text(v);
        } else if crate::symbol_is!(k, "beta") {
            meta.beta = text(v);
        } else if crate::symbol_is!(k, "use")
            && let Value::Sym(s) = v
        {
            meta.use_instead = Some(s);
        }
    }
    heap.set_name_meta(name, meta);
    Ok(Value::Sym(name))
}

/// `(%meta-of 'name)` — the metadata a `(meta …)` recorded, as
/// `{:since :deprecated :use :beta}` with absent facts omitted, or nil for a name with none.
pub(super) fn meta_of(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let Value::Sym(name) = arg(args, 0) else {
        return Ok(Value::Nil);
    };
    // Same resolution as the register side, so `(%meta-of 'name)` inside a module finds
    // what `(meta name …)` there recorded.
    let name = crate::eval::macros::resolve_reference(heap, name);
    let Some(meta) = heap.name_meta(name) else {
        return Ok(Value::Nil);
    };
    let mut pairs: Vec<(Value, Value)> = Vec::new();
    for (key, text) in [
        ("since", &meta.since),
        ("deprecated", &meta.deprecated),
        ("beta", &meta.beta),
    ] {
        if let Some(t) = text {
            let v = heap.alloc_string(t);
            pairs.push((Value::Keyword(value::intern(key)), v));
        }
    }
    if let Some(s) = meta.use_instead {
        pairs.push((Value::Keyword(value::intern("use")), Value::Sym(s)));
    }
    Ok(heap.map_from_pairs(pairs))
}

/// A list-or-vector argument flattened to a `Vec<Value>`; empty for anything else.
/// One GNU-style diagnostic line. A budget the checker ran out of (B6, `checker gave
/// up: …`) is a NOTE about the check, not a finding about the code; the project checker
/// prints it as advisory and never gates on it (category `:gave-up`, ADR-698).
#[cfg(feature = "checker")]
fn diagnostic_line(path: &str, finding: &Finding) -> String {
    let kind = if finding.lint == Lint::GaveUp {
        "note"
    } else {
        "warning"
    };
    let message = &finding.message;
    match finding.pos {
        Some(p) => format!("{}:{}:{}: {kind}: {}", path, p.line, p.col, message),
        None => format!("{}: {kind}: {}", path, message),
    }
}

/// One finding as the structured builtins return it: `{:file :line :col :category
/// :message :text}` — `:file` only when `file` is given, `:line`/`:col` only when the
/// finding has a position, `:category` the [`Lint`]'s keyword, and `:text` the GNU line
/// [`diagnostic_line`] renders for `path`.
#[cfg(feature = "checker")]
fn finding_map(heap: &mut Heap, finding: &Finding, path: &str, file: Option<Value>) -> Value {
    let key = |name: &str| Value::keyword(value::intern(name));
    let mut entries: Vec<(Value, Value)> = Vec::with_capacity(6);
    if let Some(file) = file {
        entries.push((key("file"), file));
    }
    if let Some(p) = finding.pos {
        entries.push((key("line"), Value::int(p.line as i64)));
        entries.push((key("col"), Value::int(p.col as i64)));
    }
    entries.push((
        key("category"),
        Value::keyword(value::intern(finding.lint.name())),
    ));
    let message = heap.alloc_string(&finding.message);
    entries.push((key("message"), message));
    let text = heap.alloc_string(&diagnostic_line(path, finding));
    entries.push((key("text"), text));
    if !finding.explanation.is_empty() {
        let lines = finding
            .explanation
            .iter()
            .map(|line| heap.alloc_string(line))
            .collect();
        let lines = heap.alloc_vector(lines);
        entries.push((key("explanation"), lines));
    }
    heap.map_from_pairs(entries)
}

/// `(%check-categories)` — every checker finding category (`Lint::ALL`), as keywords in
/// a stable order.
#[cfg(feature = "checker")]
pub(super) fn check_categories(_args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let categories = Lint::ALL
        .iter()
        .map(|lint| Value::keyword(value::intern(lint.name())))
        .collect();
    Ok(heap.list(categories))
}

fn list_or_vec_items(heap: &Heap, v: Value) -> Vec<Value> {
    match v.unpack() {
        value::ValueRef::Vector(id) => heap.vector(id).to_vec(),
        _ => {
            let mut out = Vec::new();
            let mut cur = v;
            while let Value::Pair(p) = cur {
                let (h, t) = heap.pair(p);
                out.push(h);
                cur = t;
            }
            out
        }
    }
}

/// A `required-mods` argument (a list/vector of module-name strings or symbols) → a
/// `Vec<String>`. `nil` / absent → empty. Backs the optional KI-17 reachability set on
/// the `check-file*` builtins.
#[cfg(feature = "checker")]
fn required_mods_arg(heap: &Heap, v: Value) -> Vec<String> {
    list_or_vec_items(heap, v)
        .into_iter()
        .filter_map(|item| match item {
            Value::Str(id) => Some(heap.string(id).to_string()),
            Value::Sym(s) => Some(value::symbol_name(s)),
            _ => None,
        })
        .collect()
}

/// `(%module-direct-requires path)` — the file's own module name and the modules it
/// directly `:use`s / `(require 'M)`s, as `{:module <name-or-nil> :requires [<name> …]
/// :modules (…) :refs [<prefix> …]}`. `:refs` is every module prefix a free qualified
/// reference in the file names (`json/parse` → `"json"`), sorted, as written — the set
/// `project-preload!` loads before a check, kept in the module index so a warm check reads
/// it instead of re-parsing every file. `:mentions` is the wider, LEXICAL set: the prefix of
/// every qualified token anywhere in the text — code, quoted data, keywords, comments and the
/// insides of strings — which the project image's partial rebuild reads as "this file may
/// depend on that module" (ADR-419). Over-approximating costs a reload, never a stale value.
/// `:defs` is every global the file's top-level `def`-family forms bind, qualified, in source
/// order — the duplicate-def lint's input, read from the module index so a warm `nest run`
/// pre-flight parses no source file (ADR-779). `std/tool/project.blsp` builds the require graph from these and closes it transitively
/// into each file's `check-file` reachability set (KI-17). Reads, never evaluates.
pub(super) fn module_direct_requires(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "%module-direct-requires", arg(args, 0))?;
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!(
            "%module-direct-requires: cannot read {}: {}",
            path, e
        ))
        .with_code(crate::error::error_codes::FILE_IO)
    })?;
    let forms = reader::read_all_positioned(heap, &src).map_err(|e| e.or_file(path.clone()))?;
    let just_forms: Vec<Value> = forms.into_iter().map(|(f, _)| f).collect();
    let (own, deps) = crate::types::check::module_direct_requires(heap, &just_forms);
    // Every `(defmodule …)` the file opens, in source order (ADR-223) — the module index
    // (ADR-380) records these beside the requires, so one parse of a changed file answers
    // both the loader's and the checker's questions about it.
    let modules = crate::eval::macros::file_modules(heap, &just_forms);
    // The qualified references, from the same scope analysis `reflect/source-deps` runs:
    // a free global named `mod/name`, with locals and syntax already excluded.
    let refs: std::collections::BTreeSet<String> = {
        let root = crate::syntax::cst::parse(&src);
        let tree = crate::syntax::scope::analyze(&root, &src);
        root.forms()
            .flat_map(|form| crate::syntax::scope::global_refs_in(&tree, form, &src))
            .filter_map(|n| match n.rfind('/') {
                Some(i) if i > 0 => Some(n[..i].to_string()),
                _ => None,
            })
            .collect()
    };
    // No GC safepoint fires inside a single builtin, so these handles stay live without
    // rooting (same discipline as `check_file_structured`).
    let dep_vals: Vec<Value> = deps.iter().map(|d| heap.alloc_string(d)).collect();
    let requires_val = heap.alloc_vector(dep_vals);
    let module_val = match own {
        Some(n) => heap.alloc_string(&n),
        None => Value::Nil,
    };
    let modules_val = heap.list(modules.into_iter().map(Value::symbol).collect());
    let ref_vals: Vec<Value> = refs.iter().map(|r| heap.alloc_string(r)).collect();
    let refs_val = heap.alloc_vector(ref_vals);
    let mention_vals: Vec<Value> = qualified_mentions(&src)
        .iter()
        .map(|m| heap.alloc_string(m))
        .collect();
    let mentions_val = heap.alloc_vector(mention_vals);
    let def_vals: Vec<Value> = super::source::top_level_definitions(heap, &just_forms)
        .iter()
        .map(|definition| heap.alloc_string(&definition.qualified))
        .collect();
    let defs_val = heap.alloc_vector(def_vals);
    let module_kw = Value::keyword(value::intern("module"));
    let requires_kw = Value::keyword(value::intern("requires"));
    let modules_kw = Value::keyword(value::intern("modules"));
    let refs_kw = Value::keyword(value::intern("refs"));
    let mentions_kw = Value::keyword(value::intern("mentions"));
    let defs_kw = Value::keyword(value::intern("defs"));
    Ok(heap.map_from_pairs(vec![
        (module_kw, module_val),
        (requires_kw, requires_val),
        (modules_kw, modules_val),
        (refs_kw, refs_val),
        (mentions_kw, mentions_val),
        (defs_kw, defs_val),
    ]))
}

/// The module prefix of every qualified token in `src`, read lexically: the text is split on
/// whitespace and delimiters only, so a token inside a string, a quoted list, a keyword
/// (`:mod/id`, a record id) or a comment counts the same as one in code. `a/b/c` mentions
/// `a/b`. Deliberately wider than any parse: it is the dependency evidence the project
/// image's partial rebuild may not miss (ADR-419), and an extra prefix only costs a reload.
fn qualified_mentions(src: &str) -> std::collections::BTreeSet<String> {
    let delimiter = |c: char| c.is_whitespace() || "()[]{}\"';`,@~^\\".contains(c);
    src.split(delimiter)
        .filter_map(|token| {
            let token = token.trim_start_matches([':', '#']);
            match token.rfind('/') {
                Some(i) if i > 0 && !token[..i].ends_with('/') => Some(token[..i].to_string()),
                _ => None,
            }
        })
        .collect()
}

/// `(check-file-deps path)` — the incremental-cache counterpart of `check-file`
/// (ADR-119 Phase 2). Returns a 3-vector `[warnings dep-keys fingerprint]`:
///   - `warnings`: the findings as `{:file :line :col :category :message :text}` maps, the
///     shape `check-file-structured` returns (`:text` is the GNU line `check-file` prints),
///   - `dep-keys`: the serializable set of global observations the check made
///     (one opaque string) — store it, then re-fingerprint on a later run,
///   - `fingerprint`: a stamp of those observations against the CURRENT image; a
///     later run whose `(check-deps-fp dep-keys)` still equals this (and whose file
///     mtime is unchanged) may reuse `warnings` verbatim.
#[cfg(feature = "checker")]
pub(super) fn check_file_deps(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "reflect/check-file-deps", arg(args, 0))?;
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!(
            "reflect/check-file-deps: cannot read {}: {}",
            path, e
        ))
        .with_code(crate::error::error_codes::FILE_IO)
    })?;
    let forms = reader::read_all_positioned(heap, &src).map_err(|e| e.or_file(path.clone()))?;
    let just_forms: Vec<Value> = forms.into_iter().map(|(f, _)| f).collect();
    // check_file_with_deps may `eval` `(require …)` (a GC safepoint) internally, but
    // returns before we allocate the result — the allocations below don't hit a
    // safepoint, so `dep_keys`/`fp_val`/`warns` stay live without extra rooting
    // (same discipline as `check_file_builtin`).
    let required = required_mods_arg(heap, arg(args, 1));
    // `path` is the current file for the walk, as in `check_file_at`.
    let previous = heap.set_current_file(Some(path.clone()));
    let (findings, dep_keys) =
        crate::types::check::check_file_with_deps_ext_findings(heap, &just_forms, &required);
    heap.set_current_file(previous);
    let fp = crate::types::check::deps_fingerprint(heap, dep_keys);
    let fp_val = heap.alloc_string(&fp);
    let file_val = heap.alloc_string(&path);
    let mut warn_vals = Vec::with_capacity(findings.len());
    for finding in &findings {
        warn_vals.push(finding_map(heap, finding, &path, Some(file_val)));
    }
    let warns_list = heap.list(warn_vals);
    Ok(heap.alloc_vector(vec![warns_list, dep_keys, fp_val]))
}

/// `(check-deps-fp dep-keys)` — recompute the fingerprint of a file's `dep-keys`
/// (from `check-file-deps`) against the CURRENT global image. The incremental
/// cache reuses a file's warnings iff this equals the stored fingerprint (and the
/// file's mtime is unchanged). A pure read of the image — no allocation of Brood
/// values beyond the returned string.
#[cfg(feature = "checker")]
pub(super) fn check_deps_fp(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let dep_keys = arg(args, 0);
    let fp = crate::types::check::deps_fingerprint(heap, dep_keys);
    Ok(heap.alloc_string(&fp))
}

/// `(check-deps-fps batch)` — [`check_deps_fp`] of every dep-keys value in the list or
/// vector `batch`, as a vector in the same order. One call renders each observed global's
/// fact once for the whole batch: the reuse test of a warm `nest check` asks this for every
/// cached file, and the files of a project observe mostly the same globals.
#[cfg(feature = "checker")]
pub(super) fn check_deps_fps(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let batch = heap.seq_items(arg(args, 0)).map_err(|_| {
        LispError::runtime("reflect/check-deps-fps: expected a list or vector of dep-keys")
    })?;
    let stamps = crate::types::check::deps_fingerprints(heap, &batch);
    let values: Vec<Value> = stamps
        .iter()
        .map(|stamp| heap.alloc_string(stamp))
        .collect();
    Ok(heap.alloc_vector(values))
}

#[cfg(feature = "checker")]
/// The strings of a list or vector of strings, for the ADR-968 builtins.
fn string_items(heap: &Heap, who: &str, list: Value) -> Result<Vec<String>, LispError> {
    if matches!(list, Value::Nil) {
        return Ok(Vec::new());
    }
    heap.seq_items(list)
        .map_err(|_| LispError::runtime(format!("{who}: expected a list or vector of strings")))?
        .into_iter()
        .map(|item| match item {
            Value::Str(id) => Ok(heap.string(id).to_string()),
            _ => Err(LispError::runtime(format!("{who}: expected strings"))),
        })
        .collect()
}

/// `(%check-deps-moved batch modules names root)` — see its registration (ADR-968).
#[cfg(feature = "checker")]
pub(super) fn check_deps_moved(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let batch = heap.seq_items(arg(args, 0)).map_err(|_| {
        LispError::runtime("%check-deps-moved: expected a list or vector of dep-keys")
    })?;
    let modules = string_items(heap, "%check-deps-moved", arg(args, 1))?;
    let names = string_items(heap, "%check-deps-moved", arg(args, 2))?;
    let root = match arg(args, 3) {
        Value::Str(id) => Some(heap.string(id).to_string()),
        _ => None,
    };
    let answers = crate::types::check::deps_moved(heap, &batch, &modules, &names, root.as_deref());
    let values: Vec<Value> = answers.into_iter().map(Value::Bool).collect();
    Ok(heap.alloc_vector(values))
}

/// `(%check-observed-modules batch)` — see its registration (ADR-968).
#[cfg(feature = "checker")]
pub(super) fn check_observed_modules(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let batch = heap.seq_items(arg(args, 0)).map_err(|_| {
        LispError::runtime("%check-observed-modules: expected a list or vector of dep-keys")
    })?;
    let modules = crate::types::check::deps_observed_modules(heap, &batch);
    let values: Vec<Value> = modules
        .iter()
        .map(|module| heap.alloc_string(module))
        .collect();
    Ok(heap.list(values))
}

/// `(%check-registry-facts)` — see its registration (ADR-968).
#[cfg(feature = "checker")]
pub(super) fn check_registry_facts(_args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let facts = crate::types::check::registry_facts(heap);
    let mut pairs = Vec::with_capacity(facts.len());
    for (name, fact) in facts {
        let key = heap.alloc_string(&name);
        let value = heap.alloc_string(&fact);
        pairs.push((key, value));
    }
    Ok(heap.map_from_pairs(pairs))
}

/// `(%global-writes-watch! on?)` — see its registration (ADR-968).
pub(super) fn global_writes_watch(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    heap.watch_global_writes(crate::eval::truthy(arg(args, 0)));
    Ok(Value::Nil)
}

/// `(%global-writes)` — see its registration (ADR-968).
pub(super) fn global_writes(_args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let names: Vec<Value> = heap
        .global_writes()
        .into_iter()
        .map(|sym| heap.alloc_string(&value::symbol_name(sym)))
        .collect();
    Ok(heap.list(names))
}

/// `(check-strict?)` — is strict checking on for this process? The incremental check
/// cache reads it to key its manifest: a stored verdict is only reusable by a run in the
/// mode that produced it, and without the key a plain `nest check` poisons the cache for
/// the next `nest check --strict`, which then reports what the plain run found.
#[cfg(feature = "checker")]
pub(super) fn check_materialise_referenced(
    _args: &[Value],
    _env: EnvId,
    heap: &mut Heap,
) -> LispResult {
    crate::types::check::materialise_referenced_modules(heap);
    Ok(Value::Nil)
}

pub(super) fn check_walk_flags(_args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let names: Vec<Value> = crate::cli_support::WALK_FLAGS
        .iter()
        .map(|n| heap.alloc_string(n))
        .collect();
    Ok(heap.alloc_vector(names))
}

pub(super) fn check_strict(_args: &[Value], _env: EnvId, _heap: &mut Heap) -> LispResult {
    Ok(Value::Bool(crate::types::strict_checking()))
}

/// `(%check-explain! on?)`: the switch `nest check --explain` sets before the first file.
#[cfg(feature = "checker")]
pub(super) fn check_explain_set(args: &[Value], _env: EnvId, _heap: &mut Heap) -> LispResult {
    let on = crate::eval::truthy(arg(args, 0));
    crate::types::check::explain::set_explains(on);
    Ok(Value::Bool(on))
}

/// `(%check-strict! on?)` — set strict checking for this process (ADR-322). The setter the
/// Brood-implemented `nest check --strict` needs: the mode is a process-wide kernel flag read
/// by `check_file_mode`, not an argument, so the command line has to be able to flip it
/// before the first file is checked. Returns the new value.
pub(super) fn check_strict_set(args: &[Value], _env: EnvId, _heap: &mut Heap) -> LispResult {
    let on = crate::eval::truthy(arg(args, 0));
    crate::types::set_strict_checking(on);
    Ok(Value::Bool(on))
}

/// `(check-file-structured path)` — the data-shaped counterpart of
/// `check-file`. Returns a list of `{:file :line :col :category :message :text}` maps
/// (without `:line`/`:col` for warnings without a position — the advisory
/// checker doesn't carry spans through macroexpansion yet, ADR-024). Used
/// by the `nest mcp` `check` tool (step 1c-a) and any other consumer that
/// wants structured diagnostics rather than a GNU-line string to re-parse.
#[cfg(feature = "checker")]
pub(super) fn check_file_structured(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let path = expect_string(heap, "reflect/check-file-structured", arg(args, 0))?;
    let src = std::fs::read_to_string(&path).map_err(|e| {
        LispError::runtime(format!(
            "reflect/check-file-structured: cannot read {}: {}",
            path, e
        ))
        .with_code(crate::error::error_codes::FILE_IO)
    })?;
    let forms = reader::read_all_positioned(heap, &src).map_err(|e| e.or_file(path.clone()))?;
    let just_forms: Vec<Value> = forms.into_iter().map(|(f, _)| f).collect();
    let required = required_mods_arg(heap, arg(args, 1));
    let findings = check_file_at(heap, &path, &just_forms, &required);
    let file_val = heap.alloc_string(&path);
    let mut out = Vec::with_capacity(findings.len());
    for finding in &findings {
        out.push(finding_map(heap, finding, &path, Some(file_val)));
    }
    Ok(heap.list(out))
}

/// `(%expr-type src)` — the type the advisory checker infers for the FIRST form in
/// `src`, rendered the way a `sig` is written (`"int"`, `"(list any)"`,
/// `"(int -> int)"`), or nil when `src` doesn't parse or the checker has no opinion.
///
/// The checker computes this for every expression it walks in order to produce its
/// warnings; nothing could ask it for one. `%type-signature` answers the question for a
/// NAMED global, which leaves the case a REPL or a playground actually has — an anonymous
/// expression you just typed, whose name is nothing. Nil rather than an error for
/// unparsable input, matching `%check-string-structured`: both are read live, from a
/// buffer that is mid-edit half the time.
#[cfg(feature = "checker")]
pub(super) fn expr_type(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "reflect/expr-type", arg(args, 0))?;
    let forms = match reader::read_all_positioned(heap, &src) {
        Ok(fs) => fs,
        // unparsable (e.g. mid-edit) — no opinion rather than an error
        Err(_) => return Ok(Value::nil()),
    };
    let Some((form, _)) = forms.into_iter().next() else {
        return Ok(Value::nil());
    };
    // The checker reads expanded code: an unexpanded `match` is a call it knows nothing of.
    let root = heap.global();
    let Ok(form) = crate::eval::macros::macroexpand_all(heap, form, root) else {
        return Ok(Value::nil());
    };
    let form = crate::eval::macros::resolve(heap, form);
    match crate::types::check::expr_ty_of(heap, form) {
        Some(ty) => {
            let rendered = ty.to_source_or_display();
            Ok(heap.alloc_string(&rendered))
        }
        None => Ok(Value::nil()),
    }
}

/// `(check-string-structured src)` — the source-string counterpart of
/// `check-file-structured`: advisory type-check the Brood source string `src` and
/// return a list of `{:line :col :category :message :text}` maps (1-based positions; no
/// `:file`).
/// Returns `()` when `src` doesn't parse — e.g. incomplete input while an editor
/// buffer is mid-edit — so a live diagnostics loop never errors on an unbalanced
/// buffer; warnings reappear once it parses. Reuses the same checker as the file
/// variant (`types::check::check_file`).
#[cfg(feature = "checker")]
pub(super) fn check_string_structured(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "reflect/check-string-structured", arg(args, 0))?;
    check_string_as(heap, &src, false)
}

/// `%check-string-here`: [`check_string_structured`] under the CURRENT compile context —
/// what a REPL or an editor's eval-in-buffer wants, since that is how the form is about
/// to be resolved (`types::check::check_forms_here`).
#[cfg(feature = "checker")]
pub(super) fn check_string_here(args: &[Value], _env: EnvId, heap: &mut Heap) -> LispResult {
    let src = expect_string(heap, "reflect/check-string-here", arg(args, 0))?;
    check_string_as(heap, &src, true)
}

#[cfg(feature = "checker")]
fn check_string_as(heap: &mut Heap, src: &str, here: bool) -> LispResult {
    let forms = match reader::read_all_positioned(heap, src) {
        Ok(fs) => fs,
        // unparsable (e.g. mid-edit) — no diagnostics rather than an error
        Err(_) => return Ok(heap.list(Vec::new())),
    };
    let just_forms: Vec<Value> = forms.into_iter().map(|(f, _)| f).collect();
    let findings = if here {
        crate::types::check::check_forms_here_findings(heap, &just_forms)
    } else {
        crate::types::check::check_file_findings(heap, &just_forms)
    };
    // Source text has no path; its `:text` lines name it `<string>`.
    let mut out = Vec::with_capacity(findings.len());
    for finding in &findings {
        out.push(finding_map(heap, finding, "<string>", None));
    }
    Ok(heap.list(out))
}
