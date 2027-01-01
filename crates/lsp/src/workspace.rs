//! Whole-project (cross-file) references and rename, **namespace-aware** (ADR-065
//! §6). The symbol at the cursor is first resolved — against its file's namespace
//! and `(:use …)` imports — to a single qualified global (`observer/observe`);
//! then every project file is scanned for occurrences that resolve to *that same*
//! global. So a bare `observe` counts only in a file whose namespace/imports make
//! it `observer/observe` (a different ns's `observe` is left alone — rename is
//! sound), and a qualified `observer/observe` token matches exactly. This is the
//! static, CST-level reference model ADR-031 keeps (definitions go image-based;
//! references stay source occurrences — macro-generated refs have no faithful
//! spans), now filtered by qualified identity instead of bare text.
//!
//! A **local** never reaches here — the caller routes locals to the single-file
//! [`references`](crate::references) / [`rename`](crate::rename) path. With no
//! project bootstrapped (a bare buffer), the file set degrades to just the open
//! document, so the feature still works, single-file.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use brood::Interp;
use brood::syntax::cst::{Node, NodeKind};
use brood::syntax::scope::{global_refs_in, globals_in};
use lsp_types::{Location, Range, TextEdit, Uri, WorkspaceEdit};

use crate::Documents;
use crate::{Analysis, Document};
use brood::introspect;

/// The symbol name at `offset`, if the cursor is on one.
pub fn symbol_at<'s>(root: &Node, text: &'s str, offset: u32) -> Option<&'s str> {
    root.symbol_at(offset).map(|n| n.text(text))
}

/// The short (unqualified) tail of a possibly-qualified name: `observer/observe`
/// → `observe`; `map` → `map`.
fn short_name(qualified: &str) -> &str {
    qualified.rsplit('/').next().unwrap_or(qualified)
}

/// One cross-file occurrence: where it is, and the `ns/` its *token* was written with
/// (empty for a bare one) — rename keeps that prefix.
struct Ref {
    uri: Uri,
    range: Range,
    prefix: String,
}

/// Resolve `name` (at the cursor in `current`) to its qualified global, then
/// collect every project occurrence that resolves to the **same** global:
/// every token, bare or qualified, that its own file's namespace and imports resolve to
/// `target`. Deduped by (file, range). A qualified token is resolved too, not compared: in
/// a named project `target` is `proj/shapes/area`, and what a file says is `shapes/area`
/// (ADR-070, KI-510).
fn collect(interp: &mut Interp, docs: &Documents, current: &Uri, name: &str) -> (String, Vec<Ref>) {
    let cur_text = docs
        .get(current)
        .map_or_default(|document| document.text.clone());
    let target = introspect::resolve_in_source(interp, &cur_text, name);
    let short = short_name(&target).to_string();

    let mut out: Vec<Ref> = Vec::new();
    let mut seen = HashSet::new();
    for source in project_sources(interp, docs, current) {
        let uri = source.uri().clone();
        let text = source.text().to_string();
        // Reuse an open document's cached analysis (CST + scope tree + line
        // index); parse only disk-only files, which carry no cache.
        let parsed;
        let analysis = match source.analysis() {
            Some(a) => a,
            None => {
                parsed = crate::analyze(&text);
                &parsed
            }
        };
        let (root, tree, index) = (&analysis.cst, &analysis.scope, &analysis.line_index);
        // A same-named def in an unrelated namespace resolves elsewhere and is skipped.
        for spelled in global_refs_in(tree, root, &text) {
            if short_name(&spelled) != short
                || introspect::resolve_in_source(interp, &text, &spelled) != target
            {
                continue;
            }
            let prefix = spelled.strip_suffix(short.as_str()).unwrap_or("");
            for span in tree.references_to_global(root, &text, &spelled) {
                let range = index.range(&text, span);
                if seen.insert((uri.clone(), range.start, range.end)) {
                    out.push(Ref {
                        uri: uri.clone(),
                        range,
                        prefix: prefix.to_string(),
                    });
                }
            }
        }
    }
    (target, out)
}

/// Every cross-file reference to the symbol `name` at the cursor in `current`,
/// namespace-resolved and deduped by location.
pub fn references(
    interp: &mut Interp,
    docs: &Documents,
    current: &Uri,
    name: &str,
) -> Vec<Location> {
    collect(interp, docs, current, name)
        .1
        .into_iter()
        .map(|r| Location::new(r.uri, r.range))
        .collect()
}

/// Can the project rename the global `name` at the cursor in `current`? Not one Brood ships
/// or a dependency defines: the definition would keep its name, and every edited use would
/// then name nothing. A name nobody defines yet may be renamed.
pub fn renameable(interp: &mut Interp, docs: &Documents, current: &Uri, name: &str) -> bool {
    let cur_text = docs
        .get(current)
        .map_or_default(|document| document.text.clone());
    let target = introspect::resolve_in_source(interp, &cur_text, name);
    let short = short_name(&target).to_string();
    let mut files = HashSet::new();
    for source in project_sources(interp, docs, current) {
        files.extend(crate::uri_to_path(source.uri()));
        let text = source.text();
        let parsed;
        let root = match source.analysis() {
            Some(analysis) => &analysis.cst,
            None => {
                parsed = crate::analyze(text);
                &parsed.cst
            }
        };
        if globals_in(root, text).iter().any(|def| def.name == short)
            && introspect::resolve_in_source(interp, text, &short) == target
        {
            return true;
        }
    }
    if introspect::ships_with_brood(interp, &target) {
        return false;
    }
    // What a macro defines (a record's accessor, an ability's operation) has no definition to
    // find above; the image says which file it came from.
    let canonical = |path: &PathBuf| path.canonicalize().unwrap_or_else(|_| path.clone());
    introspect::source_location(interp, &target).is_none_or(|site| {
        let site = canonical(&PathBuf::from(site.file));
        files.iter().any(|file| canonical(file) == site)
    })
}

/// A project-wide, namespace-aware rename `name` → `new_name`. A qualified
/// occurrence keeps its namespace prefix (`observer/observe` → `observer/<new>`);
/// a bare occurrence becomes the bare `<new>`. `None` if `new_name` isn't a valid
/// bare Brood symbol, the name is not the project's ([`renameable`]), or there's nothing to
/// rename.
pub fn rename(
    interp: &mut Interp,
    docs: &Documents,
    current: &Uri,
    name: &str,
    new_name: &str,
) -> Option<WorkspaceEdit> {
    if !crate::rename::is_valid_symbol(new_name) || !renameable(interp, docs, current, name) {
        return None;
    }
    let (target, refs) = collect(interp, docs, current, name);
    if refs.is_empty() {
        return None;
    }
    let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    let push_edit = |r: Ref, new_bare: &str, changes: &mut HashMap<Uri, Vec<TextEdit>>| {
        let new_text = format!("{}{new_bare}", r.prefix);
        changes.entry(r.uri).or_default().push(TextEdit {
            range: r.range,
            new_text,
        });
    };
    for r in refs {
        push_edit(r, new_name, &mut changes);
    }
    // Cascade: renaming a record constructor must also rename its `foo-<field>`
    // accessors, which the `defrecord` macro synthesizes from the record name. Miss
    // them and they dangle — the re-expanded record defines `bar-<field>` while every
    // `foo-<field>` call site still points at a name that no longer exists. An ability
    // rename needs no cascade: its op names are independent of the ability name.
    let short = short_name(&target).to_string();
    for field in record_fields(interp, docs, current, &target) {
        let accessor_old = format!("{short}-{field}");
        let accessor_new = format!("{new_name}-{field}");
        let (_, accessor_refs) = collect(interp, docs, current, &accessor_old);
        for r in accessor_refs {
            push_edit(r, &accessor_new, &mut changes);
        }
    }
    Some(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}

/// The field names of the record whose constructor global is `target`, found by
/// locating its `(defrecord … (fields …))` form among the project sources — but
/// only in a file that resolves the bare name back to `target`, so two same-named
/// records in different namespaces don't cross wires. Empty when `target` isn't a
/// record (a plain fn or an ability), which makes the accessor cascade a no-op.
fn record_fields(
    interp: &mut Interp,
    docs: &Documents,
    current: &Uri,
    target: &str,
) -> Vec<String> {
    let short = short_name(target);
    for source in project_sources(interp, docs, current) {
        let text = source.text().to_string();
        if introspect::resolve_in_source(interp, &text, short) != target {
            continue;
        }
        let parsed;
        let root = match source.analysis() {
            Some(a) => &a.cst,
            None => {
                parsed = crate::analyze(&text);
                &parsed.cst
            }
        };
        for form in root.forms() {
            if form.head_symbol(&text) != Some("defrecord") {
                continue;
            }
            if form
                .forms()
                .nth(1)
                .is_some_and(|n| n.kind == NodeKind::Symbol && n.text(&text) == short)
            {
                return field_names(form, &text);
            }
        }
    }
    Vec::new()
}

/// The field names from a `(defrecord name (f1 f2 (f3 type) …))` field list at
/// index 2. A field is a bare symbol, or a `(name type)` list for a typed field —
/// either way the accessor is named after the leading symbol (`name`).
fn field_names(defrecord: &Node, src: &str) -> Vec<String> {
    let Some(fields) = defrecord.forms().nth(2) else {
        return Vec::new();
    };
    if !matches!(fields.kind, NodeKind::List | NodeKind::Vector) {
        return Vec::new();
    }
    fields
        .forms()
        .filter_map(|f| match f.kind {
            NodeKind::Symbol => Some(f.text(src).to_string()),
            NodeKind::List => f
                .forms()
                .next()
                .filter(|n| n.kind == NodeKind::Symbol)
                .map(|n| n.text(src).to_string()),
            _ => None,
        })
        .collect()
}

/// One searchable source file. An **open** document carries a borrow of its
/// [`Document`] so callers can reuse its cached [`Analysis`] (CST + scope tree +
/// line index) instead of re-parsing — only a **disk-only** file is parsed fresh
/// (it has no cache). Either way [`text`](Self::text) yields the bytes to search.
pub(crate) enum Source<'a> {
    Open { uri: Uri, doc: &'a Document },
    Disk { uri: Uri, text: String },
}

impl<'a> Source<'a> {
    /// The document's URI.
    pub(crate) fn uri(&self) -> &Uri {
        match self {
            Source::Open { uri, .. } | Source::Disk { uri, .. } => uri,
        }
    }
    /// The source text to search.
    pub(crate) fn text(&self) -> &str {
        match self {
            Source::Open { doc, .. } => &doc.text,
            Source::Disk { text, .. } => text,
        }
    }
    /// The cached [`Analysis`] for an open document; `None` for a disk-only file
    /// (the caller parses it itself). Lets a request skip the re-parse on every
    /// open buffer it walks.
    pub(crate) fn analysis(&self) -> Option<&Analysis> {
        match self {
            Source::Open { doc, .. } => Some(&doc.analysis),
            Source::Disk { .. } => None,
        }
    }
}

/// The shared core of [`project_sources`] / [`all_sources`]: walk the project's
/// files (deduped by decoded filesystem path), preferring an open buffer over
/// its on-disk copy and falling back to disk for unopened files, then let the
/// caller append whatever open documents the project set didn't already cover.
///
/// The open-document overlay and the dedup are keyed by the **decoded filesystem
/// path**, not the URI string: an editor's URI and our `path_to_uri` can differ
/// in percent-encoding for the same file (hex case, which bytes get escaped), and
/// matching on the raw URI would then miss the unsaved buffer *and* list the file
/// twice — which for rename would emit double edits.
///
/// `extra` receives the `seen` path set (already populated with the project files)
/// plus the `docs`, and pushes any further open documents onto `out`.
fn sources<'a>(
    interp: &mut Interp,
    docs: &'a Documents,
    extra: impl FnOnce(&mut HashSet<PathBuf>, &mut Vec<Source<'a>>),
) -> Vec<Source<'a>> {
    // Open buffers indexed by their decoded path → the open `Document` (so the
    // cached `Analysis` is reachable, not just the text).
    let open: HashMap<PathBuf, &Document> = docs
        .iter()
        .filter_map(|(u, d)| Some((crate::uri_to_path(u)?, d)))
        .collect();

    let mut out: Vec<Source> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for path in introspect::project_files(interp) {
        let pb = PathBuf::from(&path);
        if !seen.insert(pb.clone()) {
            continue;
        }
        let Some(uri) = crate::path_to_uri(&path) else {
            continue;
        };
        if let Some(&doc) = open.get(&pb) {
            out.push(Source::Open { uri, doc });
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            out.push(Source::Disk { uri, text });
        }
    }
    extra(&mut seen, &mut out);
    out
}

/// Every project file plus the open `current` document, preferring an open
/// document's in-memory text (and cached analysis) over the on-disk copy. The
/// open `current` document is always included, even if it's outside the project
/// (a scratch buffer), so its own occurrences aren't missed.
fn project_sources<'a>(interp: &mut Interp, docs: &'a Documents, current: &Uri) -> Vec<Source<'a>> {
    sources(interp, docs, |seen, out| {
        // Ensure the open `current` document is covered (a scratch buffer outside
        // the project, or a path the project list spelled differently). Matches
        // the original: a `current` with no decoded path is *not* added here.
        if let Some(cur_path) = crate::uri_to_path(current)
            && seen.insert(cur_path)
            && let Some(doc) = docs.get(current)
        {
            out.push(Source::Open {
                uri: current.clone(),
                doc,
            });
        }
    })
}

/// *Every* searchable source: the project files unioned with every open
/// document — so a scratch buffer outside any project is searched too. Unlike
/// [`project_sources`], there is no "current" document: workspace-wide features
/// (symbol search) aren't anchored to one open file.
pub(crate) fn all_sources<'a>(interp: &mut Interp, docs: &'a Documents) -> Vec<Source<'a>> {
    sources(interp, docs, |seen, out| {
        // Any open document not already covered by the project set (a file:// path
        // outside the project, or a non-`file:` scratch URI).
        for (uri, doc) in docs {
            // A `file:` path already in the project set is skipped; a non-`file:`
            // scratch URI (no path) is always included.
            if let Some(p) = crate::uri_to_path(uri)
                && !seen.insert(p)
            {
                continue;
            }
            out.push(Source::Open {
                uri: uri.clone(),
                doc,
            });
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Document, Documents};

    #[test]
    fn references_reach_a_project_file_no_editor_has_open() {
        // Only a.blsp is open, so b.blsp's call can come from nowhere but the project's
        // file list (KI-371: that list was silently empty, and every open-buffer test
        // still passed).
        let dir = std::env::temp_dir().join(format!("brood_ns_refs_{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(dir.join("project.blsp"), "(project :name foo)\n").unwrap();
        let a_path = src.join("a.blsp");
        std::fs::write(&a_path, "(defmodule a)\n(defn greet (x) x)\n").unwrap();
        std::fs::write(src.join("b.blsp"), "(defmodule b (:use a))\n(greet 1)\n").unwrap();

        let mut interp = Interp::new();
        introspect::load_tooling_image(&mut interp, &dir.display().to_string()).ok();

        let a_src = std::fs::read_to_string(&a_path).unwrap();
        let uri_a = crate::path_to_uri(&a_path.display().to_string()).unwrap();
        let uri_b = crate::path_to_uri(&src.join("b.blsp").display().to_string()).unwrap();
        let mut docs = Documents::new();
        docs.insert(uri_a.clone(), Document::new(a_src, 1));

        let found = references(&mut interp, &docs, &uri_a, "greet");
        assert!(
            found.iter().any(|l| l.uri == uri_b),
            "the call in unopened b.blsp must be found; got {found:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rename_is_namespace_sound_across_files() {
        // Two namespaces each define `observe`. Renaming `a`'s must touch only
        // a.blsp — never `b`'s unrelated `observe` (the §6 "rename is sound" promise).
        let dir = std::env::temp_dir().join(format!("brood_ns_rename_{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(dir.join("project.blsp"), "(project :name foo)\n").unwrap();
        std::fs::write(
            src.join("a.blsp"),
            "(defmodule a)\n(defn observe (x) x)\n(observe 1)\n",
        )
        .unwrap();
        std::fs::write(
            src.join("b.blsp"),
            "(defmodule b)\n(defn observe (y) y)\n(observe 2)\n",
        )
        .unwrap();

        let mut interp = Interp::new();
        introspect::load_tooling_image(&mut interp, &dir.display().to_string()).ok();

        let a_path = src.join("a.blsp");
        let a_src = std::fs::read_to_string(&a_path).unwrap();
        let uri_a = crate::path_to_uri(&a_path.display().to_string()).unwrap();
        let uri_b = crate::path_to_uri(&src.join("b.blsp").display().to_string()).unwrap();
        let mut docs = Documents::new();
        docs.insert(uri_a.clone(), Document::new(a_src, 1));

        let edit = rename(&mut interp, &docs, &uri_a, "observe", "watch")
            .expect("rename a's observe → watch");
        let changes = edit.changes.unwrap();
        assert!(
            changes.get(&uri_a).map(|v| v.len()).unwrap_or(0) >= 2,
            "a.blsp should rename observe's def + its call"
        );
        assert!(
            !changes.contains_key(&uri_b),
            "b.blsp's unrelated observe must NOT be renamed; touched: {:?}",
            changes.keys().map(|u| u.as_str()).collect::<Vec<_>>()
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// What a rename from `cursor` (a file and a name in it) writes, per file, in order.
    fn renamed(
        label: &str,
        files: &[(&str, &str)],
        cursor: (&str, &str),
        new_name: &str,
    ) -> Option<Vec<(String, Vec<String>)>> {
        let dir = std::env::temp_dir().join(format!("brood_{label}_{}", std::process::id()));
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut interp = Interp::new();
        introspect::load_tooling_image(&mut interp, &dir.display().to_string()).ok();
        let uri_of = |path: &str| crate::path_to_uri(&dir.join(path).display().to_string());
        let uri = uri_of(cursor.0).unwrap();
        let text = std::fs::read_to_string(dir.join(cursor.0)).unwrap();
        let mut docs = Documents::new();
        docs.insert(uri.clone(), Document::new(text, 1));
        let edit = rename(&mut interp, &docs, &uri, cursor.1, new_name);
        let out = edit.map(|edit| {
            let changes = edit.changes.unwrap();
            let mut out: Vec<(String, Vec<String>)> = files
                .iter()
                .filter_map(|(path, _)| {
                    let mut edits = changes.get(&uri_of(path)?)?.clone();
                    edits.sort_by_key(|edit| (edit.range.start.line, edit.range.start.character));
                    let texts = edits.into_iter().map(|edit| edit.new_text).collect();
                    Some(((*path).to_string(), texts))
                })
                .collect();
            out.sort();
            out
        });
        std::fs::remove_dir_all(&dir).ok();
        out
    }

    const SHAPES: [(&str, &str); 4] = [
        ("project.blsp", "(project :name \"geo\")\n"),
        (
            "src/land.blsp",
            "(defmodule land)\n(defn area (plots) plots)\n(area 1)\n",
        ),
        (
            "src/shapes.blsp",
            "(defmodule shapes)\n(defn area (wide high) (* wide high))\n(area 1 2)\n",
        ),
        (
            "src/use.blsp",
            "(defmodule use-both (:use shapes))\n(area 1 2)\n(shapes/area 3 4)\n(land/area 5)\n\
             (defn show (x) (io/puts (map inc x)))\n",
        ),
    ];

    /// In a named project the global is `geo/shapes/area`; a file writes `shapes/area`.
    /// Left out, that call names nothing once the definition is renamed.
    #[test]
    fn rename_reaches_the_qualified_uses_in_a_named_project() {
        let want = Some(vec![
            (
                "src/shapes.blsp".to_string(),
                vec!["surface".to_string(), "surface".to_string()],
            ),
            (
                "src/use.blsp".to_string(),
                vec!["surface".to_string(), "shapes/surface".to_string()],
            ),
        ]);
        for (label, cursor) in [
            ("qual_def", ("src/shapes.blsp", "area")),
            ("qual_bare", ("src/use.blsp", "area")),
            ("qual_full", ("src/use.blsp", "shapes/area")),
        ] {
            assert_eq!(renamed(label, &SHAPES, cursor, "surface"), want, "{label}");
        }
    }

    /// Renaming what the project does not define edits the uses and leaves the definition.
    #[test]
    fn rename_refuses_a_name_the_project_does_not_define() {
        for (label, name) in [
            ("std_module", "io/puts"),
            ("std_prelude", "map"),
            ("std_builtin", "inc"),
        ] {
            assert_eq!(
                renamed(label, &SHAPES, ("src/use.blsp", name), "renamed"),
                None,
                "{name}"
            );
        }
    }

    /// Nor what a dependency defines; the project's own accessor, which a macro defines and no
    /// `def` names, still is its own.
    #[test]
    fn rename_tells_a_dependency_from_what_a_macro_here_defines() {
        let files = [
            (
                "app/project.blsp",
                "(project :name \"app\" :dependencies [[lib :path \"../lib\"]])\n",
            ),
            (
                "app/src/app.blsp",
                "(defmodule app (:use lib))\n(defrecord point (x y))\n(point-x (point 1 2))\n(lend 1)\n",
            ),
            ("lib/project.blsp", "(project :name \"lib\")\n"),
            ("lib/src/lib.blsp", "(defmodule lib)\n(defn lend (x) x)\n"),
        ];
        let dir = std::env::temp_dir().join(format!("brood_dep_{}", std::process::id()));
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut interp = Interp::new();
        introspect::load_tooling_image(&mut interp, &dir.join("app").display().to_string()).ok();
        let uri = crate::path_to_uri(&dir.join("app/src/app.blsp").display().to_string()).unwrap();
        let mut docs = Documents::new();
        docs.insert(uri.clone(), Document::new(files[1].1.to_string(), 1));
        let lend = introspect::resolve_in_source(&mut interp, files[1].1, "lend");
        assert!(
            introspect::source_location(&mut interp, &lend).is_some(),
            "test premise: the dependency is loaded, as {lend}"
        );
        assert!(!renameable(&mut interp, &docs, &uri, "lend"));
        assert!(renameable(&mut interp, &docs, &uri, "point-x"));
        assert!(renameable(&mut interp, &docs, &uri, "not-written-yet"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rename_of_a_record_cascades_to_its_accessors() {
        // Renaming record `point` → `coord` must also rewrite the `point-x` /
        // `point-y` accessors the `defrecord` macro synthesizes — else they dangle
        // after the record re-expands as `coord-x`/`coord-y` (the P0 fix).
        let dir = std::env::temp_dir().join(format!("brood_rec_rename_{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(dir.join("project.blsp"), "(project :name foo)\n").unwrap();
        std::fs::write(
            src.join("a.blsp"),
            "(defmodule a)\n(defrecord point (x y))\n(defn mag (p) (+ (point-x p) (point-y p)))\n(point 1 2)\n",
        )
        .unwrap();

        let mut interp = Interp::new();
        introspect::load_tooling_image(&mut interp, &dir.display().to_string()).ok();

        let a_path = src.join("a.blsp");
        let a_src = std::fs::read_to_string(&a_path).unwrap();
        let uri_a = crate::path_to_uri(&a_path.display().to_string()).unwrap();
        let mut docs = Documents::new();
        docs.insert(uri_a.clone(), Document::new(a_src, 1));

        let edit =
            rename(&mut interp, &docs, &uri_a, "point", "coord").expect("rename point → coord");
        let edits = edit.changes.unwrap();
        let new_texts: Vec<&str> = edits[&uri_a].iter().map(|e| e.new_text.as_str()).collect();
        // record name (defrecord) + constructor call → coord
        assert!(
            new_texts.iter().filter(|t| **t == "coord").count() >= 2,
            "record name + ctor call renamed: {new_texts:?}"
        );
        // both accessors cascade
        assert!(
            new_texts.contains(&"coord-x"),
            "point-x accessor cascaded: {new_texts:?}"
        );
        assert!(
            new_texts.contains(&"coord-y"),
            "point-y accessor cascaded: {new_texts:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
