//! `nest deploy NAME` (ADR-1025): a running program takes the project's changed files once they
//! pass the check, its servers keeping their state, and takes nothing otherwise.
mod support;

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use support::temp_dir;

/// The running program, killed when the test ends however it ends.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn nest(home: &Path, project: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nest"));
    command
        .current_dir(project)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_RUNTIME_DIR", home);
    command
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The counter's state, written by the program to `state` ten times a second.
fn wait_for_state(project: &Path, wanted: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut seen = String::new();
    while Instant::now() < deadline {
        seen = std::fs::read_to_string(project.join("state")).unwrap_or_default();
        if seen == wanted {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the program's state never read {wanted:?}; last {seen:?}");
}

const APP: &str = "(defmodule app (:use counter))\n\
    (defn- report-loop (server)\n\
      (file/spit \"state\" (pr-str (gen/call server :value)))\n\
      (proc/sleep 100)\n\
      (report-loop server))\n\
    (defn main () (report-loop (gen/start counter 7)))\n";

const BEFORE: &str = "(defmodule counter)\n\
    (gen/defserver counter (total) (query :value total))\n";

const AFTER: &str = "(defmodule counter)\n\
    (gen/defserver counter (state)\n\
      (query :value (get state :total))\n\
      (code-change old {:total old}))\n";

fn project_in(tmp: &Path) -> std::path::PathBuf {
    let project = tmp.join("app");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let files = [
        (
            "project.blsp",
            "(project :name \"app\" :version \"0.1.0\" :main app)\n",
        ),
        ("src/app.blsp", APP),
        ("src/counter.blsp", BEFORE),
    ];
    for (name, body) in files {
        std::fs::write(project.join(name), body).unwrap();
    }
    project
}

/// What a deploy cannot load is named, where it used to say that the program was current: the
/// manifest, a module of a `:path` dependency, a module that is gone.
#[test]
fn what_only_a_restart_takes_is_named() {
    let tmp = temp_dir("deploy-restart");
    let project = project_in(&tmp.path);
    let library = tmp.path.join("lib");
    std::fs::create_dir_all(library.join("src")).unwrap();
    std::fs::write(
        library.join("project.blsp"),
        "(project :name \"lib\" :version \"0.1.0\")\n",
    )
    .unwrap();
    std::fs::write(
        library.join("src/helper.blsp"),
        "(defmodule helper)\n(defn one () 1)\n",
    )
    .unwrap();
    let manifest = "(project :name \"app\" :version \"0.1.0\" :main app\n  \
                    :dependencies [[lib :path \"../lib\"]])\n";
    std::fs::write(project.join("project.blsp"), manifest).unwrap();
    std::fs::write(
        project.join("src/spare.blsp"),
        "(defmodule spare)\n(defn two () 2)\n",
    )
    .unwrap();
    let deploy = || {
        let out = nest(&tmp.path, &project)
            .args(["deploy", "shop"])
            .output()
            .expect("nest deploy");
        assert!(out.status.success(), "{}", text(&out));
        text(&out)
    };
    let _program = Program(
        nest(&tmp.path, &project)
            .args(["run", "--name", "shop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("nest run"),
    );
    wait_for_state(&project, "7");
    let same = deploy();
    assert!(same.contains("already runs"), "{same}");
    assert!(!same.contains("restart"), "{same}");

    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(
        library.join("src/helper.blsp"),
        "(defmodule helper)\n(defn one () 11)\n",
    )
    .unwrap();
    let dependency = deploy();
    assert!(dependency.contains("restart shop"), "{dependency}");
    assert!(dependency.contains("helper.blsp"), "{dependency}");
    assert!(!dependency.contains("already runs"), "{dependency}");
    assert!(!dependency.contains("project.blsp"), "{dependency}");

    // With a source to load as well, both are said.
    std::fs::write(project.join("project.blsp"), format!("{manifest}\n")).unwrap();
    std::fs::remove_file(project.join("src/spare.blsp")).unwrap();
    std::fs::write(project.join("src/counter.blsp"), AFTER).unwrap();
    let all = deploy();
    assert!(all.contains("1 file(s) loaded"), "{all}");
    for named in ["helper.blsp", "project.blsp", "spare.blsp (deleted)"] {
        assert!(all.contains(named), "{named}: {all}");
    }
}

#[test]
fn a_running_program_takes_only_what_passed_the_check() {
    let tmp = temp_dir("deploy");
    let project = project_in(&tmp.path);
    let source = |name: &str, body: &str| {
        std::fs::write(project.join("src").join(name), body).unwrap();
    };

    let deploy = || {
        nest(&tmp.path, &project)
            .args(["deploy", "shop"])
            .output()
            .expect("nest deploy")
    };
    let nobody = deploy();
    assert_eq!(nobody.status.code(), Some(1), "{}", text(&nobody));
    assert!(
        text(&nobody).contains("cannot reach shop"),
        "{}",
        text(&nobody)
    );

    let _program = Program(
        nest(&tmp.path, &project)
            .args(["run", "--name", "shop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("nest run"),
    );
    wait_for_state(&project, "7");

    let same = deploy();
    assert!(same.status.success(), "{}", text(&same));
    assert!(text(&same).contains("already runs"), "{}", text(&same));

    // A warning: nothing is loaded, though the program would have taken the file.
    source(
        "counter.blsp",
        "(defmodule counter)\n\
         (gen/defserver counter (total) (query :value (no-such-name total)))\n",
    );
    let refused = deploy();
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert!(
        text(&refused).contains("not deployed"),
        "{}",
        text(&refused)
    );
    std::fs::remove_file(project.join("state")).unwrap();
    wait_for_state(&project, "7");

    // The state changes shape and the same server goes on.
    source("counter.blsp", AFTER);
    let deployed = deploy();
    assert!(deployed.status.success(), "{}", text(&deployed));
    assert!(
        text(&deployed).contains("1 server(s) on the new code"),
        "{}",
        text(&deployed)
    );
    std::fs::remove_file(project.join("state")).unwrap();
    wait_for_state(&project, "7");

    // A module that was not there when the program started.
    source("later.blsp", "(defmodule later)\n(defn answer () 42)\n");
    source(
        "counter.blsp",
        &AFTER.replace("(get state :total)", "(later/answer)"),
    );
    let added = deploy();
    assert!(added.status.success(), "{}", text(&added));
    wait_for_state(&project, "42");

    // A function new in one file, and referred to by its bare name in another (KI-504).
    source(
        "later.blsp",
        "(defmodule later)\n(defn answer () 42)\n(defn next-answer () 43)\n",
    );
    source(
        "counter.blsp",
        &AFTER
            .replace("(defmodule counter)", "(defmodule counter (:use later))")
            .replace("(get state :total)", "(next-answer)"),
    );
    let referred = deploy();
    assert!(referred.status.success(), "{}", text(&referred));
    wait_for_state(&project, "43");

    // The new code runs and the state that could not be changed is kept: said, and exit 1.
    source(
        "counter.blsp",
        &AFTER.replace("{:total old}", "(error \"cannot change\")"),
    );
    let raised = deploy();
    assert_eq!(raised.status.code(), Some(1), "{}", text(&raised));
    assert!(text(&raised).contains("cannot change"), "{}", text(&raised));
    wait_for_state(&project, "7");
}

/// ADR-1043: the last deploy is taken back, files and servers, and the files on disk stay.
#[test]
fn a_deploy_is_taken_back() {
    let tmp = temp_dir("deploy-undo");
    let project = project_in(&tmp.path);
    let source = |name: &str, body: &str| {
        std::fs::write(project.join("src").join(name), body).unwrap();
    };
    let deploy = |rest: &[&str]| {
        nest(&tmp.path, &project)
            .args(["deploy", "shop"])
            .args(rest)
            .output()
            .expect("nest deploy")
    };
    let _program = Program(
        nest(&tmp.path, &project)
            .args(["run", "--name", "shop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("nest run"),
    );
    wait_for_state(&project, "7");
    let none = deploy(&["--undo"]);
    assert_eq!(none.status.code(), Some(1), "{}", text(&none));
    assert!(text(&none).contains("no deploy"), "{}", text(&none));

    // No way back is declared: refused, and the program goes on in the new code.
    let mapped = AFTER.replace(
        "(get state :total)",
        "[:new (get state :total) (later/one)]",
    );
    source("later.blsp", "(defmodule later)\n(defn one () 1)\n");
    source("counter.blsp", &mapped);
    assert!(deploy(&[]).status.success());
    wait_for_state(&project, "[:new 7 1]");
    let refused = deploy(&["--undo"]);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert!(text(&refused).contains("downgrade"), "{}", text(&refused));
    std::fs::remove_file(project.join("state")).unwrap();
    wait_for_state(&project, "[:new 7 1]");

    // That deploy brought the clause's file along; this one changes the shape again, with it.
    let twice = "(defmodule counter)\n\
        (gen/defserver counter (state)\n\
          (query :value [:twice state])\n\
          (code-change old [(get old :total)])\n\
          (downgrade new {:total (first new)}))\n";
    source("counter.blsp", twice);
    source("third.blsp", "(defmodule third)\n(defn three () 3)\n");
    assert!(deploy(&[]).status.success());
    wait_for_state(&project, "[:twice [7]]");
    let undone = deploy(&["--undo"]);
    assert!(undone.status.success(), "{}", text(&undone));
    assert!(text(&undone).contains("2 file(s)"), "{}", text(&undone));
    assert!(text(&undone).contains("1 server(s)"), "{}", text(&undone));
    wait_for_state(&project, "[:new 7 1]");
    assert_eq!(
        std::fs::read_to_string(project.join("src/counter.blsp")).unwrap(),
        twice
    );

    // Once: then the same files are there to deploy, and to take back, again.
    let again = deploy(&["--undo"]);
    assert_eq!(again.status.code(), Some(1), "{}", text(&again));
    let deployed = deploy(&[]);
    assert!(deployed.status.success(), "{}", text(&deployed));
    assert!(text(&deployed).contains("2 file(s)"), "{}", text(&deployed));
    wait_for_state(&project, "[:twice [7]]");
    assert!(deploy(&["--undo"]).status.success());
    wait_for_state(&project, "[:new 7 1]");
}

/// KI-470: a save under `--watch src`, of a file whose definer is written `gen/defserver`, said
/// "reloaded" and either changed nothing or took the running server's own name away.
#[test]
fn a_watched_save_reaches_a_running_server() {
    let tmp = temp_dir("watched-save");
    let project = project_in(&tmp.path);
    let _program = Program(
        nest(&tmp.path, &project)
            .args(["run", "--watch", "src"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("nest run"),
    );
    wait_for_state(&project, "7");
    // the watcher compares modification times, which may be whole ticks apart
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(
        project.join("src/counter.blsp"),
        AFTER.replace("(get state :total)", "[:new (get state :total)]"),
    )
    .unwrap();
    wait_for_state(&project, "[:new 7]");
}
