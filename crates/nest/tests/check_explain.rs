//! `nest check --explain` (ADR-1044): a finding about a type is followed by where its types come
//! from, and a check without it says what it said before.
mod support;

use std::path::Path;
use std::process::Command;
use support::temp_dir;

const SIZES: &str = "(defmodule sizes)\n\
    (defn half (size:int -> int) (- size 2))\n\
    (defn pick (flag) (if flag \"one\" \"two\"))\n";

const APP: &str = "(defmodule app (:use sizes))\n\
    (defn from-call ()\n\
      (let (name (pick true)\n\
            same name)\n\
        (half same)))\n\
    (defn from-parameter (name:string -> int)\n\
      (half name))\n\
    (defn from-branches (flag)\n\
      (half (if flag \"a\" :b)))\n\
    (defn from-shadow (size:int -> int)\n\
      (let (size (string/upper \"x\"))\n\
        (half size)))\n\
    (defn from-itself (text:string -> int)\n\
      (let (text text)\n\
        (half text)))\n\
    (defn answers (flag -> int)\n\
      (pick flag))\n";

fn check(project: &Path, arguments: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .arg("check")
        .args(arguments)
        .current_dir(project)
        .output()
        .expect("nest check");
    assert_eq!(
        out.status.code(),
        Some(1),
        "the findings are there either way"
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The findings alone: a check that builds an image says that too.
fn findings_of(report: &str) -> Vec<&str> {
    report
        .lines()
        .filter(|line| line.contains("warning:") || line.contains("error:"))
        .collect()
}

/// The lines under the finding whose own line has `marker`.
fn explanation(report: &str, marker: &str) -> Vec<String> {
    report
        .lines()
        .skip_while(|line| !line.contains(marker))
        .skip(1)
        .take_while(|line| line.starts_with("    "))
        .map(|line| line.trim().to_string())
        .collect()
}

#[test]
fn a_finding_says_where_its_types_come_from() {
    let tmp = temp_dir("check-explain");
    let project = tmp.path.join("app");
    std::fs::create_dir_all(project.join("src")).unwrap();
    for (name, body) in [
        (
            "project.blsp",
            "(project :name \"app\" :version \"0.1.0\")\n",
        ),
        ("src/sizes.blsp", SIZES),
        ("src/app.blsp", APP),
    ] {
        std::fs::write(project.join(name), body).unwrap();
    }

    let plain = check(&project, &[]);
    assert!(
        !plain.contains("\n    "),
        "nothing is added unasked: {plain}"
    );
    let explained = check(&project, &["--explain"]);
    let plainly = findings_of(&plain);
    assert_eq!(findings_of(&explained), plainly, "the same findings");

    let call = explanation(&explained, "(same)");
    assert!(
        call[0].starts_with("`app/sizes/half` takes int here: declared")
            && call[0].ends_with("sizes.blsp:2"),
        "{explained}"
    );
    assert_eq!(call[1], "`same` is bound to `name`", "{explained}");
    assert!(call[2].starts_with("`name` is bound to"), "{explained}");
    assert!(
        call[3].starts_with("`app/sizes/pick` answers")
            && call[3].contains("worked out from its body")
            && call[3].ends_with("sizes.blsp:3"),
        "{explained}"
    );

    let parameter = explanation(&explained, "(name)");
    assert!(
        parameter[1].contains("`name` is a parameter, declared; here it is string"),
        "{explained}"
    );
    let branches = explanation(&explained, "(if flag");
    assert_eq!(branches.len(), 3, "{explained}");
    assert!(branches[2].contains("`:b`"), "{explained}");
    // The inner name is bound to a value; the parameter it hides has no part in it.
    let shadow = explanation(&explained, "(size)");
    assert!(shadow[1].contains("string/upper"), "{explained}");
    assert!(shadow[2].contains("`string/upper` answers"), "{explained}");
    // A name bound to itself is the one outside, said once.
    let itself = explanation(&explained, "(text)");
    assert_eq!(itself[1], "`text` is bound to `text`", "{explained}");
    assert_eq!(itself[2], "the `text` outside is string", "{explained}");
    assert_eq!(itself.len(), 3, "{explained}");
    let result = explanation(&explained, "declared return type");
    assert!(result[0].contains("pick` answers"), "{explained}");

    // The plain verdict is not the explained one kept in a cache.
    assert_eq!(findings_of(&check(&project, &[])), plainly);
}
