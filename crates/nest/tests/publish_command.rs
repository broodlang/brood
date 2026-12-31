//! `nest publish --bump`, run against a registry of the test's own. What it bumps it commits,
//! and a release cannot be taken back, so it commits nothing it is not about to publish (KI-503).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

mod support;
use support::{TempDir, temp_dir};

/// `command` in `dir`, with a home and a git identity of the test's own: whether it succeeded,
/// and its stdout then stderr.
fn run(dir: &Path, command: &mut Command) -> (bool, String) {
    let out = command
        .current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.invalid")
        .env("GIT_COMMITTER_NAME", "tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.invalid")
        .stdin(Stdio::null())
        .output()
        .expect("run the command");
    let text = [out.stdout, out.stderr].map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    (out.status.success(), text.concat())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let (ok, text) = run(dir, Command::new("git").args(args));
    assert!(ok, "git {args:?}: {text}");
    text
}

/// `nest publish --bump LEVEL REGISTRY` in `dir`, with `token` for the registry.
fn publish(dir: &Path, level: &str, registry: &str, token: &str) -> (bool, String) {
    run(
        dir,
        Command::new(env!("CARGO_BIN_EXE_nest"))
            .args(["publish", "--bump", level, registry])
            .env("HIVE_TOKEN", token),
    )
}

/// A committed project `parcel` at 0.1.0.
fn project(tag: &str) -> TempDir {
    let dir = temp_dir(tag);
    fs::create_dir_all(dir.path.join("src")).expect("make src/");
    fs::write(
        dir.path.join("project.blsp"),
        "(project :name \"parcel\" :version \"0.1.0\")\n",
    )
    .expect("write the manifest");
    fs::write(dir.path.join("src/parcel.blsp"), "(defmodule parcel)\n").expect("write a module");
    git(&dir.path, &["init", "-q"]);
    git(&dir.path, &["add", "project.blsp", "src"]);
    git(&dir.path, &["commit", "-q", "-m", "first"]);
    dir
}

/// Nothing was bumped and nothing committed.
fn assert_untouched(dir: &Path) {
    let manifest = fs::read_to_string(dir.join("project.blsp")).expect("the manifest");
    assert!(manifest.contains("0.1.0"), "{manifest}");
    assert_eq!(git(dir, &["log", "--format=%s"]), "first\n");
}

// A port nothing listens on: a publish that got that far would say it cannot reach it.
const NOWHERE: &str = "http://127.0.0.1:1";

/// The retry, with the token, would have bumped it a second time and skipped a version.
#[test]
fn a_publish_that_is_refused_does_not_bump_first() {
    let dir = project("publish-refused");
    let (ok, text) = publish(&dir.path, "patch", NOWHERE, "");
    assert!(!ok, "{text}");
    assert!(text.contains("publishing needs an auth token"), "{text}");
    assert_untouched(&dir.path);
}

#[test]
fn an_unknown_level_is_refused_and_not_taken_for_a_patch() {
    let dir = project("publish-level");
    let (ok, text) = publish(&dir.path, "pacth", NOWHERE, "token");
    assert!(!ok, "{text}");
    assert!(
        text.contains("cannot bump by 'pacth' (expected patch, minor or major)"),
        "{text}"
    );
    assert_untouched(&dir.path);
}

#[test]
fn the_release_commit_holds_the_bump_and_nothing_else_that_is_staged() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let registry = format!("http://{}", listener.local_addr().expect("its address"));
    // One request, answered as the registry answers a release it took.
    let served = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("a request");
        let mut reader = BufReader::new(stream);
        let (mut head, mut length) = (String::new(), 0);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("a header");
            if line.trim().is_empty() {
                break;
            }
            if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().expect("a length");
            }
            head += &line;
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).expect("the tarball");
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .expect("answer");
        head
    });

    let dir = project("publish-staged");
    fs::write(dir.path.join("notes.txt"), "for later\n").expect("write a file");
    git(&dir.path, &["add", "notes.txt"]);
    let (ok, text) = publish(&dir.path, "minor", &registry, "token");
    assert!(ok, "{text}");
    assert!(text.contains("published parcel 0.2.0"), "{text}");
    let head = served.join().expect("the registry");
    assert!(head.starts_with("POST /api/v1/publish "), "{head}");
    assert_eq!(
        git(&dir.path, &["show", "--format=%s", "--name-only", "HEAD"]),
        "release: v0.2.0\n\nproject.blsp\n"
    );
    // still staged, for the user to commit
    assert_eq!(
        git(&dir.path, &["diff", "--cached", "--name-only"]),
        "notes.txt\n"
    );
}
