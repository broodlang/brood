//! A scope resolver over the tooling [`cst`](super::cst). Given a symbol
//! occurrence, it answers *"what does this name bind to here?"* — the engine
//! shared by go-to-definition, find-references, rename, "unbound" diagnostics,
//! and locals-in-scope completion (ADR-025 / `docs/lsp.md`). It analyses the
//! **un-expanded** CST, so it never sees through macros (the deliberate limit
//! `tooling.md` also accepts for runtime positions).
//!
//! - Globals: `def` / `defn` / `defmacro` names (global wherever they appear —
//!   `def` always defines in the global env).
//! - Locals: `fn` / `defn` / `defn-` / `defmacro` params (incl. `&optional`
//!   `(name default)` groups, `& rest`, and each arm of a multi-clause form over
//!   that arm alone), `let` binding names (sequential: a binder is visible from
//!   itself on, never in its own or an earlier init), and `letrec` names (every
//!   name in every init and the body).
//! - The pattern grammar at every site that takes it (ADR-021): parameters, `let`,
//!   `if-let` / `when-let`, `doseq` / `for`, `match` and `receive` clauses, `catch`.
//!
use std::collections::HashSet;

use crate::core::keywords as kw;
use crate::error::Span;
use crate::syntax::cst::{Node, NodeKind};
use crate::syntax::pattern::ListForm;

/// Whether a binding is global (a top-level `def`-family name) or a lexical
/// local (a parameter or `let` binding).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    Global,
    Local,
}

/// A name introduced somewhere in the document, with the span of its binder.
#[derive(Debug, Clone)]
pub struct Binding {
    pub name: String,
    /// The span of the binding occurrence (where go-to-definition lands).
    pub def: Span,
    pub kind: BindingKind,
}

/// What a symbol occurrence refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Bound in this document — a local or a top-level def. `def` is where
    /// go-to-definition lands.
    Defined { def: Span, kind: BindingKind },
    /// No binder in this document. It may still be a global/builtin (ask the
    /// runtime with `bound?`) or be genuinely unbound.
    Free,
    /// The offset isn't on a symbol (it's a literal, a list, trivia, …).
    NotASymbol,
}

struct ScopeNode {
    /// The source region this scope covers.
    span: Span,
    /// A region inside `span` the scope does NOT cover: a `let` binder's own init.
    /// `(let (x (+ x 1)) x)` binds `x` from the binder on, but its init still sees
    /// the OUTER `x` — the init sits between the binder and the body, so it needs a
    /// hole rather than a later start.
    hole: Option<Span>,
    parent: Option<usize>,
    bindings: Vec<Binding>,
}

/// The scopes of one document, ready to answer resolution queries. Build with
/// [`analyze`].
pub struct ScopeTree {
    scopes: Vec<ScopeNode>,
}

/// Build the scope tree for a parsed document.
pub fn analyze(root: &Node, src: &str) -> ScopeTree {
    let mut tree = ScopeTree {
        scopes: vec![ScopeNode {
            span: root.span,
            hole: None,
            parent: None,
            bindings: Vec::new(),
        }],
    };
    // Pass 1: every `def`-family name is global, wherever it appears.
    collect_globals(root, src, &mut tree.scopes[0].bindings);
    // Pass 2: nested lexical scopes for params and `let` bindings.
    build(root, src, 0, &mut tree);
    tree
}

impl ScopeTree {
    /// Resolve the symbol at byte `offset` against the document `root`/`src`.
    pub fn resolve_at(&self, root: &Node, src: &str, offset: u32) -> Resolution {
        match root.symbol_at(offset) {
            Some(n) => self.resolve(offset, n.text(src)),
            None => Resolution::NotASymbol,
        }
    }

    /// Resolve `name` as seen from byte `offset`. Walks inner→outer scopes.
    pub fn resolve(&self, offset: u32, name: &str) -> Resolution {
        let mut cur = Some(self.scope_at(offset));
        while let Some(i) = cur {
            if let Some(b) = self.scopes[i].bindings.iter().find(|b| b.name == name) {
                return Resolution::Defined {
                    def: b.def,
                    kind: b.kind,
                };
            }
            cur = self.scopes[i].parent;
        }
        Resolution::Free
    }

    /// Every name visible at `offset`, inner shadowing outer (for completion).
    pub fn names_in_scope(&self, offset: u32) -> Vec<&Binding> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = Some(self.scope_at(offset));
        while let Some(i) = cur {
            for b in &self.scopes[i].bindings {
                if seen.insert(b.name.as_str()) {
                    out.push(b);
                }
            }
            cur = self.scopes[i].parent;
        }
        out
    }

    /// Every occurrence (span) that resolves to the *same* binding as the symbol
    /// at `offset` — for find-references / document-highlight / rename. A local
    /// is naturally scoped (occurrences outside its scope resolve elsewhere); a
    /// free name matches its free occurrences across the document.
    pub fn references(&self, root: &Node, src: &str, offset: u32) -> Vec<Span> {
        let want = self.resolve_at(root, src, offset);
        let Some(name) = root.symbol_at(offset).map(|n| n.text(src)) else {
            return Vec::new();
        };
        if want == Resolution::NotASymbol {
            return Vec::new();
        }
        let mut syms = Vec::new();
        collect_symbols(root, &mut syms);
        syms.iter()
            .filter(|n| n.text(src) == name)
            .filter(|n| same_binding(self.resolve(n.span.start, name), want))
            .map(|n| n.span)
            .collect()
    }

    /// Every occurrence of `name` in this document that refers to the file's
    /// **global** binding (a top-level `def`) or is **free** (defined in another
    /// module) — i.e. every use of the cross-module global `name`, *excluding*
    /// any local that happens to share the spelling (those resolve to a `Local`
    /// binding and are skipped). The building block for **cross-file** references
    /// and rename: under the flat module model (ADR-019) a global is one binding
    /// everywhere, so the union of this over every project file is the global's
    /// full reference set. (Contrast [`references`], which keys off a cursor and
    /// stays within one binding in one document.)
    pub fn references_to_global(&self, root: &Node, src: &str, name: &str) -> Vec<Span> {
        let mut syms = Vec::new();
        collect_symbols(root, &mut syms);
        syms.iter()
            .filter(|n| n.text(src) == name)
            .filter(|n| {
                matches!(
                    self.resolve(n.span.start, name),
                    Resolution::Defined {
                        kind: BindingKind::Global,
                        ..
                    } | Resolution::Free
                )
            })
            .map(|n| n.span)
            .collect()
    }

    /// The innermost scope whose span contains `offset` (smallest containing).
    ///
    /// Invariant: on equal span lengths the **`<=` tie-break picks the
    /// last-pushed scope**, and `build`'s DFS pushes a parent before its
    /// children — so among scopes of identical span the most-recently-pushed is
    /// the innermost, which is the one we want. This is what makes shadowing
    /// resolve correctly when an inner binder shares its parent's span (e.g. a
    /// `let` whose body is the whole parent form): `resolve` walks parent links
    /// outward from here, so starting at the innermost equal-span scope means
    /// the inner binding is seen first. **Do not change `<=` to `<`** — that
    /// would stop at the outer scope and break shadowing.
    ///
    /// Deliberately O(n) over all scopes: simple, and an LSP document has few
    /// enough scopes that a linear scan beats maintaining an interval tree
    /// (ADR-011 — ship the simple shape until a real consumer needs faster).
    fn scope_at(&self, offset: u32) -> usize {
        let mut best = 0;
        let mut best_len = u32::MAX;
        for (i, s) in self.scopes.iter().enumerate() {
            if s.span.contains(offset) && !s.hole.is_some_and(|hole| hole.contains(offset)) {
                let len = s.span.end - s.span.start;
                if len <= best_len {
                    best = i;
                    best_len = len;
                }
            }
        }
        best
    }
}

fn same_binding(a: Resolution, b: Resolution) -> bool {
    match (a, b) {
        (Resolution::Defined { def: d1, .. }, Resolution::Defined { def: d2, .. }) => d1 == d2,
        (Resolution::Free, Resolution::Free) => true,
        _ => false,
    }
}

/// Pass 1: collect definition names into the global scope. Beyond the plain
/// `def`/`defn`/`defmacro`, this includes the definer *macros* whose name is also
/// at index 1 — `defrecord` (the name doubles as the constructor), `defability`
/// (the ability name), and `defdyn` (a dynamic var). Registering them means a use
/// of a record constructor / ability / dyn-var defined in *this* buffer resolves
/// as a document `Global` (not `Free`), so hover, signature help, same-file
/// goto-definition and find-references work on a buffer the server hasn't run. The
/// globals those macros *synthesize* (a record's `foo-<field>` accessors, an
/// ability's op dispatchers) still resolve `Free` — they aren't def heads here —
/// and reach their site through the runtime def-site table instead.
/// Every global `node`'s subtree binds — the `def`-family names introduced under it,
/// wherever they sit (a `def` nested in a macro body still defines globally). The
/// per-form half of [`analyze`], for a caller asking "what does THIS form define?"
/// rather than "what is in scope here?".
pub fn globals_in(node: &Node, src: &str) -> Vec<Binding> {
    let mut out = Vec::new();
    collect_globals(node, src, &mut out);
    out
}

/// Every symbol occurrence in `node`'s subtree that refers to a GLOBAL — one this
/// document defines, or one that is free here and so comes from elsewhere — with locals
/// excluded by the same scoping [`references_to_global`] uses. Resolution is against
/// `tree`, the whole document's scopes, since a local's binder may sit outside `node`.
///
/// Deliberately syntactic. A plain `'…` quote is skipped (its contents are data), but a
/// quasiquote's are not, and a name a macro introduces is invisible here — so a caller
/// using this to decide what to re-run should treat it as an over-approximation of uses
/// and no guarantee about macro-generated ones.
pub fn global_refs_in(tree: &ScopeTree, node: &Node, src: &str) -> Vec<String> {
    let mut syms = Vec::new();
    collect_symbols(node, &mut syms);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for n in syms {
        let name = n.text(src);
        if matches!(
            tree.resolve(n.span.start, name),
            Resolution::Defined {
                kind: BindingKind::Global,
                ..
            } | Resolution::Free
        ) && seen.insert(name.to_string())
        {
            out.push(name.to_string());
        }
    }
    out
}

fn collect_globals(node: &Node, src: &str, out: &mut Vec<Binding>) {
    if let Some(head) = node.head_symbol(src) {
        // The module-private variants belong here with the rest (ADR-146): `def-`/`defn-`
        // are macros over `def`, so they bind a global exactly as their public spellings do
        // — and most definitions in a real module are private.
        if matches!(
            head,
            kw::DEF
                | kw::DEF_PRIVATE
                | kw::DEFN
                | kw::DEFN_PRIVATE
                | kw::DEFMACRO
                | kw::DEFRECORD
                | kw::DEFABILITY
                | kw::DEFDYN
        ) && let Some(name) = node.forms().nth(1)
            && name.kind == NodeKind::Symbol
        {
            out.push(Binding {
                name: name.text(src).to_string(),
                def: name.span,
                kind: BindingKind::Global,
            });
        }
    }
    for c in &node.children {
        collect_globals(c, src, out);
    }
}

impl ScopeTree {
    /// Open a child scope of `parent` and return its id.
    fn open(
        &mut self,
        span: Span,
        hole: Option<Span>,
        parent: usize,
        bindings: Vec<Binding>,
    ) -> usize {
        let id = self.scopes.len();
        self.scopes.push(ScopeNode {
            span,
            hole,
            parent: Some(parent),
            bindings,
        });
        id
    }
}

/// Pass 2: descend, opening a child scope at each binding form.
fn build(node: &Node, src: &str, current: usize, tree: &mut ScopeTree) {
    let params_at = match node.head_symbol(src) {
        Some(kw::LET)
            if node
                .forms()
                .nth(1)
                .is_some_and(|name| name.kind == NodeKind::Symbol) =>
        {
            return build_named_let(node, src, current, tree);
        }
        Some(kw::LET | "if-let" | "when-let" | "doseq" | "for") => {
            return build_let(node, src, current, tree);
        }
        Some("match") => return build_clauses(node, src, 2, current, tree),
        Some("receive") => return build_clauses(node, src, 1, current, tree),
        Some("catch") => {
            let names = node
                .forms()
                .nth(1)
                .map_or_default(|pattern| pattern_binders(pattern, src));
            let scope = tree.open(node.span, None, current, names);
            for child in &node.children {
                build(child, src, scope, tree);
            }
            return;
        }
        // `letrec` makes every name visible in every init and in the body — one scope
        // over the whole form. (Without an arm here its names resolved Free, so renaming
        // a global `go` rewrote a local `letrec` `go` too.)
        Some(kw::LETREC) => {
            let scope = tree.open(node.span, None, current, let_names(node, src));
            for child in &node.children {
                build(child, src, scope, tree);
            }
            return;
        }
        Some(kw::FN) => 1,
        // defn/defn-/defmacro: name at index 1, param list at 2.
        //
        // `defn-` was missing here, and the symptom was not a missing feature but a WRONG
        // answer: with no scope opened, a private function's parameters resolved to whatever
        // global shares their spelling, so `references-to-global "n"` returned the `n`
        // parameter of `(defn- f (n) n)` — and rename, which writes those spans, would have
        // edited it. Most definitions in a real module are private (ADR-146).
        Some(kw::DEFN) | Some(kw::DEFN_PRIVATE) | Some(kw::DEFMACRO) => 2,
        _ => {
            for child in &node.children {
                build(child, src, current, tree);
            }
            return;
        }
    };
    // A multi-clause `fn`/`defn` — `((x) …) ((x y) …)` — binds each arm's params over
    // that arm alone. Read as one params list, only the first arm's names were bound
    // (and wrongly, over every arm), so a later arm's locals resolved as globals.
    if let Some(arms) = clause_arms(node, params_at) {
        for child in &node.children {
            if arms.iter().any(|arm| std::ptr::eq(*arm, child)) {
                let scope = tree.open(child.span, None, current, param_names(child, src, 0));
                for inner in &child.children {
                    build(inner, src, scope, tree);
                }
            } else {
                build(child, src, current, tree);
            }
        }
        return;
    }
    let scope = tree.open(node.span, None, current, param_names(node, src, params_at));
    for child in &node.children {
        build(child, src, scope, tree);
    }
}

/// `match` and `receive`: from form-index `first` on, each clause `(pattern body…)` binds its
/// pattern's names over that clause alone. Anything else there (`receive`'s `(after …)` has a
/// symbol head that binds nothing a body reads) is walked in the enclosing scope.
fn build_clauses(node: &Node, src: &str, first: usize, current: usize, tree: &mut ScopeTree) {
    let clauses: Vec<&Node> = node.forms().skip(first).collect();
    for child in &node.children {
        let clause = clauses
            .iter()
            .find(|clause| std::ptr::eq(**clause, child))
            .filter(|clause| {
                clause.kind == NodeKind::List && clause.head_symbol(src) != Some("after")
            });
        let Some(clause) = clause else {
            build(child, src, current, tree);
            continue;
        };
        let names = clause
            .forms()
            .next()
            .map_or_default(|pattern| pattern_binders(pattern, src));
        let scope = tree.open(clause.span, None, current, names);
        for inner in &clause.children {
            build(inner, src, scope, tree);
        }
    }
}

/// The names a pattern binds, one grammar at every binding site (`docs/language.md`
/// § Pattern matching). A bare symbol binds; a literal, a quoted symbol and a pin `^x` do not.
fn pattern_binders(pattern: &Node, src: &str) -> Vec<Binding> {
    let mut out = Vec::new();
    collect_pattern_binders(pattern, src, &mut out);
    out
}

fn collect_pattern_binders(pattern: &Node, src: &str, out: &mut Vec<Binding>) {
    match pattern.kind {
        NodeKind::Symbol => {
            let name = pattern.text(src);
            if !matches!(name, "_" | kw::AMP | kw::AMP_OPTIONAL) {
                out.push(Binding {
                    name: name.to_string(),
                    def: pattern.span,
                    kind: BindingKind::Local,
                });
            }
        }
        NodeKind::Vector => {
            for item in pattern.forms() {
                collect_pattern_binders(item, src, out);
            }
        }
        NodeKind::List => {
            let forms = pattern.forms();
            match ListForm::of_head(pattern.head_symbol(src)) {
                // `^x` and `'x` are their own node kinds here; written out, they bind nothing,
                // and neither does a form the compiler refuses
                ListForm::Quote | ListForm::Pin | ListForm::Not | ListForm::Unquote => {}
                ListForm::Or | ListForm::And | ListForm::Str => {
                    for item in forms.skip(1) {
                        collect_pattern_binders(item, src, out);
                    }
                }
                // `(record name {…})`: the name is a type's, the map is the pattern
                ListForm::Record => {
                    for item in forms.skip(2) {
                        collect_pattern_binders(item, src, out);
                    }
                }
                ListForm::Bytes => {
                    for segment in forms.skip(1) {
                        collect_segment_binder(segment, src, out);
                    }
                }
                ListForm::List => collect_sequence_binders(forms, src, out),
            }
        }
        NodeKind::Map => {
            let items: Vec<&Node> = pattern.forms().collect();
            for pair in items.chunks(2) {
                // `:or` holds defaults, which are values
                if let [key, value] = pair
                    && key.text(src) != ":or"
                {
                    collect_pattern_binders(value, src, out);
                }
            }
        }
        _ => {}
    }
}

/// A list pattern's elements: each is a pattern, except that after `&optional` a
/// `(pattern default)` slot binds its pattern and its default is an expression.
fn collect_sequence_binders<'t>(
    forms: impl Iterator<Item = &'t Node>,
    src: &str,
    out: &mut Vec<Binding>,
) {
    let mut optional = false;
    for item in forms {
        match item.kind {
            NodeKind::Symbol if item.text(src) == kw::AMP_OPTIONAL => optional = true,
            NodeKind::Symbol if item.text(src) == kw::AMP => optional = false,
            NodeKind::List if optional && item.forms().count() == 2 => {
                if let Some(slot) = item.forms().next() {
                    collect_pattern_binders(slot, src, out);
                }
            }
            _ => collect_pattern_binders(item, src, out),
        }
    }
}

/// One `bytes` segment: `x` binds a byte, `(x n)` and `(x :u16)` bind `x` (a symbol `n` is
/// an earlier binder, read), `& rest` binds the rest; a literal binds nothing.
fn collect_segment_binder(segment: &Node, src: &str, out: &mut Vec<Binding>) {
    match segment.kind {
        NodeKind::Symbol => collect_pattern_binders(segment, src, out),
        NodeKind::List => {
            if let Some(binder) = segment.forms().next()
                && binder.kind == NodeKind::Symbol
            {
                collect_pattern_binders(binder, src, out);
            }
        }
        _ => {}
    }
}

/// The clause arms of a multi-clause `fn`/`defn` whose first arm sits at form-index
/// `first`: every form from there on is a list whose own first form is a parameter
/// list (a list or vector). `None` for an ordinary single-params form — including
/// `(defn f ((h & t)) h)`, a single list-pattern param, since its body `h` is no arm.
/// A docstring ahead of the arms is stepped over.
fn clause_arms(node: &Node, first: usize) -> Option<Vec<&Node>> {
    let docstring = node
        .forms()
        .nth(first)
        .is_some_and(|form| form.kind == NodeKind::Str);
    let arms: Vec<&Node> = node.forms().skip(first + usize::from(docstring)).collect();
    let is_arm = |arm: &&Node| {
        arm.kind == NodeKind::List
            && arm
                .forms()
                .next()
                .is_some_and(|params| matches!(params.kind, NodeKind::List | NodeKind::Vector))
    };
    (!arms.is_empty() && arms.iter().all(is_arm)).then_some(arms)
}

/// A `let`: each binder is visible from ITSELF onward — over the later binders, their
/// inits and the body — but not inside its own init, and no earlier init sees it.
/// One scope over the whole form (as this was) resolved the init's `x` in
/// `(defn f (x) (let (x (+ x 1)) x))` to the inner binder and let `b` in
/// `(let (a b b 2) …)` capture the earlier init, so a rename rewrote the wrong
/// occurrences. Each binder opens a scope nested in the previous binder's, spanning
/// from the binder to the form's end with its own init cut out as a hole.
fn build_let(node: &Node, src: &str, current: usize, tree: &mut ScopeTree) {
    let bindings = node
        .forms()
        .nth(1)
        .filter(|list| matches!(list.kind, NodeKind::List | NodeKind::Vector));
    let mut scope = current;
    for child in &node.children {
        let Some(binding_list) = bindings.filter(|list| std::ptr::eq(*list, child)) else {
            // the head and trivia before the list see `current`; the body sees the
            // innermost binder's scope (still `current` before the list is reached)
            build(child, src, scope, tree);
            continue;
        };
        let items: Vec<&Node> = binding_list.forms().collect();
        for pair in items.chunks(2) {
            let target = pair[0];
            let init = pair.get(1).copied();
            if let Some(init) = init {
                build(init, src, scope, tree);
            }
            build(target, src, scope, tree);
            let binders = pattern_binders(target, src);
            if !binders.is_empty() {
                let span = Span::new(target.span.start as usize, node.span.end as usize);
                scope = tree.open(span, init.map(|init| init.span), scope, binders);
            }
        }
    }
}

/// `(let go (target init …) body…)` (ADR-1017): one scope over the form holds the loop's name
/// and its targets, and each init is outside it, in a scope of its own that sees `current`.
fn build_named_let(node: &Node, src: &str, current: usize, tree: &mut ScopeTree) {
    let list = node
        .forms()
        .nth(2)
        .filter(|list| matches!(list.kind, NodeKind::List | NodeKind::Vector));
    let items: Vec<&Node> = list.map_or_default(|list| list.forms().collect());
    let mut binders: Vec<Binding> = node
        .forms()
        .nth(1)
        .map_or_default(|name| pattern_binders(name, src));
    for target in items.iter().step_by(2) {
        binders.extend(pattern_binders(target, src));
    }
    let scope = tree.open(node.span, None, current, binders);
    for child in &node.children {
        if !list.is_some_and(|list| std::ptr::eq(list, child)) {
            build(child, src, scope, tree);
        }
    }
    for (position, item) in items.iter().enumerate() {
        if position % 2 == 0 {
            build(item, src, scope, tree);
        } else {
            let outside = tree.open(item.span, None, current, Vec::new());
            build(item, src, outside, tree);
        }
    }
}

/// The symbol names bound by a `let`/`letrec` binding list — names at even positions.
/// Non-symbol targets (patterns) are skipped (deferred).
fn let_names(node: &Node, src: &str) -> Vec<Binding> {
    let mut out = Vec::new();
    if let Some(binds) = node.forms().nth(1)
        && matches!(binds.kind, NodeKind::List | NodeKind::Vector)
    {
        for (i, item) in binds.forms().enumerate() {
            if i % 2 == 0 && item.kind == NodeKind::Symbol {
                out.push(Binding {
                    name: item.text(src).to_string(),
                    def: item.span,
                    kind: BindingKind::Local,
                });
            }
        }
    }
    out
}

/// The names bound by a parameter list at form-index `idx`. Skips the `&optional` / `&`
/// markers; for an `(name default)` optional group, binds `name`; a pattern binds what it
/// binds anywhere else ([`pattern_binders`]).
fn param_names(node: &Node, src: &str, idx: usize) -> Vec<Binding> {
    let mut out = Vec::new();
    let Some(params) = node.forms().nth(idx) else {
        return out;
    };
    if !matches!(params.kind, NodeKind::List | NodeKind::Vector) {
        return out;
    }
    // A typed parameter (ADR-420) binds the name before its colon, and its span is the
    // name's alone, so a rename keeps the type; `xs:` is typed by the form after it, and
    // `-> R` ends the binders.
    let binder = |n: &Node| {
        let t = n.text(src);
        match super::typed::split(t) {
            Some(typed) => {
                let name = typed.name();
                Binding {
                    name: name.to_string(),
                    def: crate::error::Span::new(
                        n.span.start as usize,
                        n.span.start as usize + name.len(),
                    ),
                    kind: BindingKind::Local,
                }
            }
            None => Binding {
                name: t.to_string(),
                def: n.span,
                kind: BindingKind::Local,
            },
        }
    };
    let mut skip_type_form = false;
    let mut optional = false;
    for item in params.forms() {
        if std::mem::take(&mut skip_type_form) {
            continue;
        }
        match item.kind {
            NodeKind::Symbol => {
                let t = item.text(src);
                if t == super::typed::ARROW {
                    break;
                }
                optional |= t == kw::AMP_OPTIONAL;
                if t != kw::AMP_OPTIONAL && t != kw::AMP {
                    skip_type_form = matches!(
                        super::typed::split(t),
                        Some(super::typed::TypedName::Next(_))
                    );
                    out.push(binder(item));
                }
            }
            // An `&optional` group `(name default)` — the binder is the head.
            NodeKind::List if optional => {
                if let Some(n) = item.forms().next()
                    && n.kind == NodeKind::Symbol
                {
                    out.push(binder(n));
                }
            }
            _ => collect_pattern_binders(item, src, &mut out),
        }
    }
    out
}

fn collect_symbols<'t>(node: &'t Node, out: &mut Vec<&'t Node>) {
    if node.kind == NodeKind::Symbol {
        out.push(node);
    }
    // A plain `'…` quote makes its contents *data*, not references: the module
    // name in `(require-one 'foo)`, a quoted literal `'(a b)`, a symbol passed as a
    // value `(get m 'k)`. Find-references and rename must not touch them — so
    // don't descend into a `Quote`. (Quasiquote is left alone: its unquoted
    // `~x` parts *are* live references, and untangling those wants unquote-depth
    // tracking we don't need yet — see docs/lsp.md §caveats.)
    if node.kind == NodeKind::Quote {
        return;
    }
    for c in &node.children {
        collect_symbols(c, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::cst;

    /// Resolve the symbol at the first occurrence of `needle` in `src`.
    fn resolve(src: &str, needle: &str) -> Resolution {
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let at = src.find(needle).unwrap() as u32;
        tree.resolve_at(&root, src, at)
    }

    #[test]
    fn top_level_def_resolves_globally() {
        let src = "(defn f (x) (f x))"; // the call `f` refers to the defn
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let call = src.rfind('f').unwrap() as u32; // the `f` in `(f x)`
        match tree.resolve_at(&root, src, call) {
            Resolution::Defined { kind, .. } => assert_eq!(kind, BindingKind::Global),
            r => panic!("expected Global, got {:?}", r),
        }
    }

    #[test]
    fn let_binding_is_local_and_scoped() {
        // `a` resolves inside the let body, but is Free after the let closes.
        let src = "(do (let (a 1) a) a)";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let inside = src.find("a) a").unwrap() as u32; // the `a` in the body
        let outside = src.rfind('a').unwrap() as u32; // the trailing `a`
        assert!(matches!(
            tree.resolve_at(&root, src, inside),
            Resolution::Defined {
                kind: BindingKind::Local,
                ..
            }
        ));
        assert_eq!(tree.resolve_at(&root, src, outside), Resolution::Free);
    }

    /// Typed parameters (ADR-420): `w:number` binds `w`, `xs:` is typed by the form after it,
    /// `-> R` ends the binders — and the binder's span is the NAME, so a rename keeps the type.
    #[test]
    fn typed_params_bind_their_names() {
        let src =
            "(defn f (w:number xs: (list int) &optional (g:string \"hi\") -> int) (list w xs g))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let body = src.rfind("(list").unwrap();
        for name in ["w", "xs", "g"] {
            let at = (body + src[body..].find(&format!(" {name}")).unwrap() + 1) as u32;
            match tree.resolve_at(&root, src, at) {
                Resolution::Defined {
                    kind: BindingKind::Local,
                    def,
                    ..
                } => assert_eq!(
                    &src[def.start as usize..def.end as usize],
                    name,
                    "{name}'s binder span is the name alone"
                ),
                other => panic!("{name} should be a local param, got {other:?}"),
            }
        }
    }

    #[test]
    fn fn_params_resolve_including_optional_and_rest() {
        let src = "(fn (a &optional (b 1) & cs) (list a b cs))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        for name in ["a", "b", "cs"] {
            // the occurrence inside the body `(list a b cs)`
            let body = src.find("list").unwrap();
            let at = (body + src[body..].find(name).unwrap()) as u32;
            assert!(
                matches!(
                    tree.resolve_at(&root, src, at),
                    Resolution::Defined {
                        kind: BindingKind::Local,
                        ..
                    }
                ),
                "{name} should be a local param"
            );
        }
    }

    /// How `name` resolves at its LAST occurrence in `src`, the body it is read in.
    fn resolves_local_at_last(src: &str, name: &str) -> bool {
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let at = src.rfind(name).unwrap() as u32;
        matches!(
            tree.resolve_at(&root, src, at),
            Resolution::Defined {
                kind: BindingKind::Local,
                ..
            }
        )
    }

    #[test]
    fn every_binding_site_takes_the_one_pattern_grammar() {
        for src in [
            "(defn g ({:keys [f]}) (f))",
            "(defn g ({:k f}) (f))",
            "(defn g ([a f]) (f))",
            "(defn g ((h & f)) (f))",
            "(let ({:keys [f]} m) (f))",
            "(let ((a f) xs) (f))",
            "(match x ((and f {:keys [k]}) (f)))",
            "(match x ((or [1 f] [2 f]) (f)))",
            "(match x ((record point {:x f}) (f)))",
            "(receive ([:ok f] (f)))",
            "(try 1 (catch f (f)))",
            "(when-let (f m) (f))",
            "(if-let ({:keys [f]} m) (f) 2)",
            "(doseq (f xs) (f))",
            "(for (a xs f ys) (f))",
            "(match x ((a &optional (f 1)) (f)))",
            "(match x ((bytes (f 2) & r) (f)))",
            "(match x ((bytes a & f) (f)))",
        ] {
            assert!(resolves_local_at_last(src, "f"), "{src}");
        }
    }

    #[test]
    fn a_pattern_binds_only_where_it_binds() {
        for src in [
            // a clause binds over itself, not the next one
            "(match x (f 1) (_ (f)))",
            // literal, pin and quoted symbol bind nothing
            "(match x (^f (f)))",
            "(match x ('f (f)))",
            // the init is read outside its binder
            "(doseq (a (f)) a)",
            // a default is a value, and `(record name …)` names a type
            "(defn g ({:keys [a] :or {a f}}) (f))",
            "(match x ((record f {:x a}) (f)))",
            "(receive (after 10 (f)))",
            // an `&optional` slot's default and a segment's size are read, not bound
            "(match x ((a &optional (b f)) (f)))",
            "(match x ((bytes (b f) & r) (f)))",
        ] {
            assert!(!resolves_local_at_last(src, "f"), "{src}");
        }
    }

    #[test]
    fn inner_binding_shadows_outer() {
        let src = "(defn f (x) (let (x 9) x))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let inner_x = src.rfind('x').unwrap() as u32; // the `x` in the let body
        let r = tree.resolve_at(&root, src, inner_x);
        // It must resolve to the let's `x` (the binder right before the body),
        // not the param `x`.
        let let_x = src.find("x 9").unwrap() as u32;
        assert_eq!(
            r,
            Resolution::Defined {
                def: Span::new(let_x as usize, let_x as usize + 1),
                kind: BindingKind::Local
            }
        );
    }

    /// The `Local` def span of the binding the symbol at byte `at` resolves to.
    fn local_def_at(src: &str, at: usize) -> Option<usize> {
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        match tree.resolve_at(&root, src, at as u32) {
            Resolution::Defined {
                def,
                kind: BindingKind::Local,
            } => Some(def.start as usize),
            _ => None,
        }
    }

    #[test]
    fn a_let_init_sees_the_outer_binding_not_its_own_binder() {
        // `(+ x 1)` is evaluated BEFORE the let's `x` exists: its `x` is the param.
        let src = "(defn f (x) (let (x (+ x 1)) x))";
        let param = src.find("x)").unwrap();
        let binder = src.find("x (+").unwrap();
        let init_x = src.find("x 1").unwrap();
        let body_x = src.rfind('x').unwrap();
        assert_eq!(
            local_def_at(src, init_x),
            Some(param),
            "init sees the param"
        );
        assert_eq!(local_def_at(src, body_x), Some(binder), "body sees the let");
        assert_eq!(
            local_def_at(src, binder),
            Some(binder),
            "a binder is itself"
        );
        // and a reference set never mixes the two
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        assert_eq!(tree.references(&root, src, binder as u32).len(), 2);
        assert_eq!(tree.references(&root, src, param as u32).len(), 2);
    }

    #[test]
    fn a_later_binder_does_not_capture_an_earlier_init() {
        // `(let (a b b 2) …)`: the first init `b` is the outer (free) `b`.
        let src = "(let (a b b 2) (+ a b))";
        let first_init = src.find("b b").unwrap();
        let second_binder = first_init + 2;
        let body_b = src.rfind('b').unwrap();
        assert_eq!(local_def_at(src, first_init), None, "the init's b is free");
        assert_eq!(local_def_at(src, body_b), Some(second_binder));
        // an earlier binder IS visible in a later init
        let chained = "(let (a 1 b (inc a)) b)";
        assert_eq!(
            local_def_at(chained, chained.find("a)").unwrap()),
            Some(chained.find("a 1").unwrap())
        );
    }

    #[test]
    fn letrec_names_are_local_in_every_init_and_the_body() {
        // Renaming a global `go` must not rewrite a local letrec `go`.
        let src = "(defn go () 1)\n(letrec (go (fn (n) (if (= n 0) 0 (go (dec n))))) (go 3))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        assert_eq!(tree.references_to_global(&root, src, "go").len(), 1);
        let binder = src.find("go (fn").unwrap();
        let recursive = src.find("go (dec").unwrap();
        assert_eq!(local_def_at(src, recursive), Some(binder));
    }

    #[test]
    fn a_named_let_binds_its_name_and_targets_but_not_in_its_inits() {
        let src = "(defn go (n) n)\n(let go (n (go 3) m n) (if (= n m) n (go (dec n) m)))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        // the definition and the call in the init, which is outside the loop
        assert_eq!(tree.references_to_global(&root, src, "go").len(), 2);
        let recursive = src.find("go (dec").unwrap();
        assert_eq!(
            local_def_at(src, recursive),
            Some(src.find("go (n (go").unwrap())
        );
        let body_use = src.find("n m) n").unwrap();
        assert_eq!(
            local_def_at(src, body_use),
            Some(src.find("n (go 3)").unwrap())
        );
    }

    #[test]
    fn each_clause_arm_binds_its_own_params() {
        // The second arm's `y` was Free: only the first arm's list was read as params.
        let src = "(def y 0)\n(defn f ((x) x) ((x y) (+ x y)))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        assert_eq!(tree.references_to_global(&root, src, "y").len(), 1);
        let second_x = src.find("x y)").unwrap();
        let body_x = src.find("x y))").unwrap();
        assert_eq!(local_def_at(src, body_x), Some(second_x));
        // the same for a multi-clause `fn`, and a single list-pattern param is no arm
        let anonymous = "(fn ((a) a) ((a b) b))";
        assert_eq!(
            local_def_at(anonymous, anonymous.rfind('b').unwrap()),
            Some(anonymous.find("b)").unwrap())
        );
        let pattern = "(defn f ((h & t)) h)";
        assert_eq!(
            local_def_at(pattern, pattern.rfind('h').unwrap()),
            Some(pattern.find("h &").unwrap())
        );
    }

    #[test]
    fn free_symbol_is_free() {
        // `+` isn't defined in this document → Free (a runtime global/builtin).
        assert_eq!(resolve("(+ 1 2)", "+"), Resolution::Free);
    }

    #[test]
    fn non_symbol_offset_is_not_a_symbol() {
        assert_eq!(resolve("(f 123)", "123"), Resolution::NotASymbol);
    }

    #[test]
    fn references_find_all_uses_of_a_global() {
        let src = "(defn f (x) x) (f 1) (f 2)";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let at = src.find("f (").unwrap() as u32; // the defn name (not the `f` in "defn")
        let refs = tree.references(&root, src, at);
        assert_eq!(refs.len(), 3, "the def name + two calls: {:?}", refs);
    }

    #[test]
    fn references_to_a_local_stay_in_scope() {
        // Two separate `x`s: the param's, and an unrelated outer `x` use.
        let src = "(defn f (x) (g x x)) x";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let param = src.find("x)").unwrap() as u32; // the param binder
        let refs = tree.references(&root, src, param);
        // binder + the two uses inside the body = 3; the trailing free `x` is excluded.
        assert_eq!(refs.len(), 3, "{:?}", refs);
    }

    #[test]
    fn references_to_global_collects_globals_and_frees_but_not_locals() {
        // `f` is a doc global; `g` is free (defined elsewhere); a `let`-bound `f`
        // in another form shadows the global and must be excluded.
        let src = "(defn f (x) (g x)) (f 1) (let (f 9) f)";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        // `f` as a global: the def name + the `(f 1)` call = 2. The `let`-bound
        // `f` (binder + body use) are Local → excluded.
        assert_eq!(tree.references_to_global(&root, src, "f").len(), 2);
        // `g` is free here: its single use.
        assert_eq!(tree.references_to_global(&root, src, "g").len(), 1);
    }

    #[test]
    fn references_exclude_quoted_symbols() {
        // `'foo` (a require module name and a quoted datum) are data, not
        // references to the global `foo` — renaming `foo` must not touch them.
        let src = "(defn foo (x) x) (require-one 'foo) (g 'foo) (foo 1)";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        // Only the def name and the `(foo 1)` call — the two `'foo`s are excluded.
        assert_eq!(tree.references_to_global(&root, src, "foo").len(), 2);
    }

    // `defn-` opened no scope, so a private function's PARAMETERS resolved to whatever
    // global shared their spelling — and the symptom was a wrong answer, not a missing one:
    // `references_to_global("n")` returned the `n` of `(defn- f (n) n)`, and rename writes
    // exactly those spans. Most definitions in a real module are private (ADR-146), so this
    // was most of a module.
    #[test]
    fn a_private_defns_parameters_are_local_like_a_public_ones() {
        let src = "(def n 1)\n(defn- f (n) n)";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let param = src.rfind('n').unwrap() as u32; // the `n` in the body
        match tree.resolve_at(&root, src, param) {
            Resolution::Defined { kind, .. } => assert_eq!(kind, BindingKind::Local),
            r => panic!("expected Local, got {r:?}"),
        }
        // …and so the global's reference set does not include them
        assert_eq!(tree.references_to_global(&root, src, "n").len(), 1);
    }

    #[test]
    fn a_private_def_binds_a_global_like_a_public_one() {
        for src in ["(def- k 1)", "(defn- k () 1)"] {
            let root = cst::parse(src);
            let bindings = globals_in(&root, src);
            let names: Vec<&str> = bindings.iter().map(|b| b.name.as_str()).collect();
            assert!(names.contains(&"k"), "{src}: {names:?}");
        }
    }

    #[test]
    fn global_refs_exclude_locals_and_keep_free_names() {
        let src = "(defn f (x) (inc x))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let refs = global_refs_in(&tree, &root, src);
        assert!(refs.contains(&"inc".to_string()), "{refs:?}");
        assert!(refs.contains(&"f".to_string()), "{refs:?}");
        // `x` is a parameter, not a use of any global `x`
        assert!(!refs.contains(&"x".to_string()), "{refs:?}");
    }

    #[test]
    fn names_in_scope_includes_locals_and_globals() {
        let src = "(defn f (x) (let (y 1) y))";
        let root = cst::parse(src);
        let tree = analyze(&root, src);
        let at = src.rfind('y').unwrap() as u32; // in the let body
        let names: Vec<&str> = tree
            .names_in_scope(at)
            .iter()
            .map(|b| b.name.as_str())
            .collect();
        for expected in ["y", "x", "f"] {
            assert!(
                names.contains(&expected),
                "{expected} should be in scope: {names:?}"
            );
        }
    }
}
