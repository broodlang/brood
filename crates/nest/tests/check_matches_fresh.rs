//! What `nest check` says after an edit is what it says of the same files with nothing cached
//! (KI-425), and what `nest check --watch` says after the save (ADR-980).
//!
//! A cached verdict is kept while nothing it observed moved, and an edit is applied by reloading
//! part of the project. Both are right only if every fact is observed and everything the old text
//! declared is taken back, so each edit below removes, moves or re-declares ONE thing another
//! file's verdict rests on, and its answer is compared with a check of a copy that has no cache
//! and no image. `told` is a piece of what the fresh check must print (or must not), so a step
//! whose edit changed nothing cannot pass.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod support;
use support::temp_dir;

const TOOL: &str = r#"(defmodule tool)
(defmacro twice (form) `(do ~form ~form))
(defn- helper () 1)
(defn run () (twice (helper)))
(defn size (text) (count text))
(sig size (string -> int))
(defn old-way () 1)
(meta old-way :deprecated "0.1.0" :use 'run)
(defability Shape "s" (area (shape)))
(type-alias width int)
"#;
const MAIN: &str = r#"(defmodule main (:use tool))
(defn uses-old () (old-way))
(defn uses-size () (size "a"))
(defn uses-run () (run))
(defrecord box (side))
(impl Shape box (area (shape) 3))
(defn wide (w:tool/width -> int) w)
(defn total () (+ 1 (area (box 2))))
"#;
const OTHER: &str = "(defmodule other (:alias main))\n(defn add () (+ 1 (main/uses-run)))\n";

const SIZE_SIG: &str = "(sig size (string -> int))\n";
const META: &str = "(meta old-way :deprecated \"0.1.0\" :use 'run)\n";
const WIDTH: &str = "(type-alias width int)\n";

enum Told {
    Says(&'static str),
    Not(&'static str),
}
use Told::{Not, Says};

/// `(what, file, its new text or None to delete it, what a fresh check says)`.
type Step = (&'static str, &'static str, Option<String>, Told);

/// The steps, in runs that each start from the project as [`start_project`] writes it: one run
/// of them all is close to what a slow machine allows a test.
#[derive(Clone, Copy)]
enum Run {
    Declared,
    Signed,
    Defined,
    Files,
}

fn steps(run: Run) -> Vec<Step> {
    let tool = "src/tool.blsp";
    let main = "src/main.blsp";
    let other = "src/other.blsp";
    let set = |text: String| Some(text);
    let without = |part: &str| {
        assert!(TOOL.contains(part), "{part}");
        Some(TOOL.replace(part, ""))
    };
    let after = |text: &str, more: &str| Some(format!("{text}{more}"));
    let declared = vec![
        (
            "a name loses its deprecation",
            tool,
            without(META),
            Not("deprecated since"),
        ),
        (
            "and is deprecated again",
            tool,
            set(TOOL.into()),
            Says("deprecated since 0.1.0"),
        ),
        (
            "and becomes a beta",
            tool,
            set(TOOL.replace(":deprecated \"0.1.0\" :use 'run", ":beta \"may change\"")),
            Says("may change"),
        ),
        (
            "a sig its caller breaks",
            tool,
            set(TOOL.replace("(string -> int)", "(int -> int)")),
            Says("main.blsp:3"),
        ),
        (
            "that sig removed",
            tool,
            without(SIZE_SIG),
            Not("main.blsp:3"),
        ),
        (
            "a type another module names moves",
            tool,
            set(TOOL.replace(WIDTH, "(type-alias width string)\n")),
            Says("main/wide: declared"),
        ),
        ("and is gone", tool, without(WIDTH), Says("width")),
        ("and is back", tool, set(TOOL.into()), Not("width")),
        (
            "a type named bare",
            other,
            set("(defmodule other (:use tool))\n(defn same (w:width -> string) w)\n".into()),
            Says("other/same: declared"),
        ),
        (
            "moves",
            tool,
            set(TOOL.replace(WIDTH, "(type-alias width string)\n")),
            Not("other/same: declared"),
        ),
        (
            "a type named in full",
            other,
            set("(defmodule other)\n(defn same (w:wd/tool/width -> int) w)\n".into()),
            Says("other/same: declared"),
        ),
        (
            "is back as it was",
            tool,
            set(TOOL.into()),
            Not("other/same: declared"),
        ),
        (
            "and moves",
            tool,
            set(TOOL.replace(WIDTH, "(type-alias width string)\n")),
            Says("other/same: declared"),
        ),
        (
            "everything is back",
            tool,
            set(TOOL.into()),
            Not("other/same: declared"),
        ),
    ];
    let signed = vec![
        (
            "another module declares a sig over a name that had none",
            other,
            after(OTHER, "(sig main/uses-run (-> string))\n"),
            Says("main/uses-run: declared"),
        ),
        (
            "and takes it back",
            other,
            set(OTHER.into()),
            Not("main/uses-run: declared"),
        ),
        (
            "one over a name with its own",
            other,
            after(OTHER, "(sig tool/size (int -> int))\n"),
            Says("main.blsp:3"),
        ),
        (
            "that name's owner is edited under it",
            tool,
            after(TOOL, ";; edited\n"),
            Says("main.blsp:3"),
        ),
        (
            "and the name's own is in force again",
            other,
            set(OTHER.into()),
            Not("main.blsp:3"),
        ),
    ];
    let defined = vec![
        (
            "a function is removed",
            tool,
            without("(defn run () (twice (helper)))\n"),
            Says("run"),
        ),
        ("and is back", tool, set(TOOL.into()), Not("unbound")),
        (
            "a record and its impl are removed",
            main,
            set(MAIN.replace(
                "(defrecord box (side))\n(impl Shape box (area (shape) 3))\n",
                "",
            )),
            Says("main.blsp:6"),
        ),
        ("and are back", main, set(MAIN.into()), Not("main.blsp:6")),
        (
            "a macro changes under its caller",
            tool,
            set(TOOL.replace("(do ~form ~form)", "(do ~form (nope ~form))")),
            Says("nope"),
        ),
        ("the macro is back", tool, set(TOOL.into()), Not("nope")),
    ];
    let files = vec![
        (
            "a source file is new",
            "src/extra.blsp",
            Some("(defmodule extra)\n(defn bad () (+ 1 \"a\"))\n".into()),
            Says("extra.blsp:2"),
        ),
        ("and deleted", "src/extra.blsp", None, Not("extra.blsp")),
        // `other` loads before `zed`, whose names have no privacy on record yet: it is the check
        // that finds the form that does not compile.
        (
            "a module is new",
            "src/zed.blsp",
            Some("(defmodule zed)\n(defn inner (items) (count items))\n".into()),
            Not("private"),
        ),
        (
            "and is called",
            other,
            after(OTHER, "(defn peek () (zed/inner []))\n"),
            Not("private"),
        ),
        // Its verdict is stamped once more, with `zed` loaded: the fact that moves next is the
        // privacy alone.
        (
            "something else is edited",
            main,
            after(MAIN, ";; edited\n"),
            Not("private"),
        ),
        (
            "what is called turns private",
            "src/zed.blsp",
            Some("(defmodule zed)\n(defn- inner (items) (count items))\n".into()),
            Says("is module-private to"),
        ),
        (
            "and public again",
            "src/zed.blsp",
            Some("(defmodule zed)\n(defn inner (items) (count items))\n".into()),
            Not("is module-private to"),
        ),
        (
            "a type loses its only declarer",
            tool,
            without(WIDTH),
            Says("width"),
        ),
        (
            "a new file declares one of that name",
            "src/extra.blsp",
            Some("(defmodule extra)\n(type-alias width int)\n".into()),
            Says("width"),
        ),
        (
            "a bare name finds it",
            other,
            set("(defmodule other (:use extra))\n(defn same (w:width -> string) w)\n".into()),
            Says("other/same: declared"),
        ),
        (
            "until that file goes",
            "src/extra.blsp",
            None,
            Not("other/same: declared"),
        ),
        (
            "the module is itself again",
            other,
            set(OTHER.into()),
            Not("other.blsp"),
        ),
        ("the type is back", tool, set(TOOL.into()), Not("width")),
        (
            "the manifest allows a category",
            "project.blsp",
            Some("(project :name wd :check {:allow [:deprecated]})\n".into()),
            Not("deprecated since"),
        ),
    ];
    match run {
        Run::Declared => declared,
        Run::Signed => signed,
        Run::Defined => defined,
        Run::Files => files,
    }
}

/// As an editor saves: the new text appears whole.
fn save(dir: &Path, file: &str, text: Option<&str>) {
    let path = dir.join(file);
    match text {
        Some(text) => {
            let partial = dir.join(format!("{file}.partial"));
            std::fs::write(&partial, text).unwrap();
            std::fs::rename(partial, path).unwrap();
        }
        None => std::fs::remove_file(path).unwrap(),
    }
}

fn start_project(dir: &Path) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    save(dir, "project.blsp", Some("(project :name wd)\n"));
    save(dir, "src/tool.blsp", Some(TOOL));
    save(dir, "src/main.blsp", Some(MAIN));
    save(dir, "src/other.blsp", Some(OTHER));
}

fn check(dir: &Path, cached: bool) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nest"));
    command.arg("check").current_dir(dir);
    if !cached {
        command.env("BROOD_NO_CHECK_CACHE", "1");
    }
    let output = command.output().expect("spawn nest check");
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The diagnostics in `output`, sorted, the project's directory taken off each.
fn diagnostics(output: &str, dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = output
        .lines()
        .filter(|line| {
            [": warning: ", ": error: ", ": note: ", " error: "]
                .iter()
                .any(|mark| line.contains(mark))
        })
        .map(|line| line.replace(&format!("{}/", dir.display()), ""))
        .collect();
    found.sort();
    found
}

/// A check of a copy of `dir` that has nothing to reuse.
fn fresh(dir: &Path) -> Vec<String> {
    let copy = temp_dir("check-fresh");
    std::fs::create_dir_all(copy.path.join("src")).unwrap();
    std::fs::copy(dir.join("project.blsp"), copy.path.join("project.blsp")).unwrap();
    for entry in std::fs::read_dir(dir.join("src")).unwrap() {
        let path: PathBuf = entry.unwrap().path();
        std::fs::copy(&path, copy.path.join("src").join(path.file_name().unwrap())).unwrap();
    }
    diagnostics(&check(&copy.path, false), &copy.path)
}

/// Make each edit in turn; `answer` is what the checker under test printed after it. Every step
/// that went wrong is reported, as one wrong answer says little about which fact was missed.
fn compare_after_each_edit(
    dir: &Path,
    run: Run,
    mut answer: impl FnMut(&Path, &dyn Fn()) -> String,
) {
    let mut wrong = Vec::new();
    for (what, file, text, told) in steps(run) {
        let output = answer(dir, &|| save(dir, file, text.as_deref()));
        let (found, expected) = (diagnostics(&output, dir), fresh(dir));
        let joined = expected.join("\n  ");
        match told {
            Says(part) if !joined.contains(part) => {
                wrong.push(format!(
                    "{what}: the fresh check lacks `{part}`:\n  {joined}"
                ));
            }
            Not(part) if joined.contains(part) => {
                wrong.push(format!("{what}: the fresh check has `{part}`:\n  {joined}"));
            }
            _ => {}
        }
        // Reaching a private is a load error where the module it is in was loaded first, and a
        // finding where it was not: which, a reload and a build may differ on.
        let private = |lines: &[String]| {
            lines
                .iter()
                .any(|line| line.contains("is module-private to"))
        };
        if found != expected && !(private(&found) && private(&expected)) {
            let found = found.join("\n  ");
            wrong.push(format!(
                "{what}: after the edit:\n  {found}\nfrom nothing:\n  {joined}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

fn check_after_each_edit(run: Run) {
    let project = temp_dir("check-after-edit");
    start_project(&project.path);
    check(&project.path, true);
    compare_after_each_edit(&project.path, run, |dir, edit| {
        edit();
        check(dir, true)
    });
}

#[test]
fn a_check_after_a_declaration_moves_says_what_a_fresh_one_does() {
    check_after_each_edit(Run::Declared);
}

#[test]
fn a_check_after_another_modules_sig_moves_says_what_a_fresh_one_does() {
    check_after_each_edit(Run::Signed);
}

#[test]
fn a_check_after_a_definition_moves_says_what_a_fresh_one_does() {
    check_after_each_edit(Run::Defined);
}

#[test]
fn a_check_after_a_file_comes_or_goes_says_what_a_fresh_one_does() {
    check_after_each_edit(Run::Files);
}

struct Watch {
    child: Child,
    printed: Arc<Mutex<String>>,
}

impl Watch {
    fn start(dir: &Path) -> Watch {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nest"))
            .args(["check", "--watch"])
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn nest check --watch");
        let printed = Arc::new(Mutex::new(String::new()));
        let streams: [Box<dyn Read + Send>; 2] = [
            Box::new(child.stdout.take().unwrap()),
            Box::new(child.stderr.take().unwrap()),
        ];
        for stream in streams {
            let printed = printed.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let mut text = printed.lock().unwrap();
                    text.push_str(&line);
                    text.push('\n');
                }
            });
        }
        Watch { child, printed }
    }

    fn mark(&self) -> usize {
        self.printed.lock().unwrap().len()
    }

    /// What was printed from byte `from` until the watcher waited for the next save. Findings
    /// come on stdout and the closing lines on stderr, through two threads: once the banner is
    /// in, the rest is given until nothing new has come for a moment.
    fn answer(&self, from: usize) -> String {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut ended_at = None;
        loop {
            let tail = self.printed.lock().unwrap()[from..].to_string();
            if tail.contains("save to check again") {
                if ended_at == Some(tail.len()) {
                    return tail;
                }
                ended_at = Some(tail.len());
            }
            assert!(Instant::now() < deadline, "no answer within 60 s:\n{tail}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn watch_each_edit(run: Run) {
    let project = temp_dir("check-watch");
    start_project(&project.path);
    let watch = Watch::start(&project.path);
    watch.answer(0);
    compare_after_each_edit(&project.path, run, |_, edit| {
        let from = watch.mark();
        edit();
        watch.answer(from)
    });
}

#[test]
fn a_watched_check_says_what_a_fresh_one_does_when_a_declaration_moves() {
    watch_each_edit(Run::Declared);
}

#[test]
fn a_watched_check_says_what_a_fresh_one_does_when_another_modules_sig_moves() {
    watch_each_edit(Run::Signed);
}

#[test]
fn a_watched_check_says_what_a_fresh_one_does_when_a_definition_moves() {
    watch_each_edit(Run::Defined);
}

#[test]
fn a_watched_check_says_what_a_fresh_one_does_when_a_file_comes_or_goes() {
    watch_each_edit(Run::Files);
}

/// The state most edits pass through: reported without touching the loaded project, so the save
/// that repairs it is answered as the text before it was, and by the same loaded project.
#[test]
fn a_watched_check_survives_a_file_that_does_not_read_and_one_that_does_not_load() {
    let project = temp_dir("check-watch-broken");
    let dir = &project.path;
    start_project(dir);
    let watch = Watch::start(dir);
    let first = diagnostics(&watch.answer(0), dir);

    let from = watch.mark();
    save(dir, "src/tool.blsp", Some(&format!("{TOOL}(defn broken (")));
    let unread = watch.answer(from);
    assert!(unread.contains("tool.blsp:"), "names the file:\n{unread}");
    assert!(!unread.contains("gating"), "and checks nothing:\n{unread}");

    let from = watch.mark();
    save(dir, "src/tool.blsp", Some(TOOL));
    let repaired = watch.answer(from);
    assert_eq!(diagnostics(&repaired, dir), first, "{repaired}");
    assert!(!repaired.contains("Built"), "no restart:\n{repaired}");

    let from = watch.mark();
    save(
        dir,
        "src/tool.blsp",
        Some(&format!("{TOOL}(error \"stop here\")\n")),
    );
    let unloaded = watch.answer(from);
    assert!(unloaded.contains("stop here"), "{unloaded}");

    let from = watch.mark();
    save(dir, "src/tool.blsp", Some(TOOL));
    let repaired = watch.answer(from);
    assert_eq!(diagnostics(&repaired, dir), first, "{repaired}");
}
