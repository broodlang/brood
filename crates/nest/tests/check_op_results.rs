//! What a call of an ability's op returns: the result of the impl it runs (ADR-1045).

use std::path::{Path, PathBuf};
use std::process::Command;

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nest-op-results-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("project.blsp"), "(project :name demo :main use)\n").unwrap();
    for (file, text) in files {
        std::fs::write(dir.join("src").join(file), text).unwrap();
    }
    dir
}

fn check(dir: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_nest"))
        .arg("check")
        .current_dir(dir)
        .output()
        .expect("spawn nest");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const SHAPES: &str = r#"(defmodule shapes)
(defrecord circle (r))
(defrecord square (side:int))
(defability Shape (area (self) :-> number) (label (self)) (kind (self) :-> (or string keyword)))
(impl Shape circle (area (c) 3.14) (label (c) "circle") (kind (c) "round"))
(impl Shape square (area (s) (* (get s :side) (get s :side))) (label (s) :square) (kind (s) :angled))
(impl Shape :default (area (s) 0) (label (s) nil) (kind (s) "none"))
(defability Join :dispatch [0 1] (join (one other)))
(impl Join [circle square] (join (one other) "both"))
(impl Join [square circle] (join (one other) :both))
"#;

/// The findings of `body`, a module that uses `shapes`.
fn found(name: &str, body: &str) -> String {
    let dir = project(
        name,
        &[
            ("shapes.blsp", SHAPES),
            (
                "use.blsp",
                &format!("(defmodule use (:use shapes))\n{body}\n(defn main () nil)\n"),
            ),
        ],
    );
    let said = check(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    said
}

#[test]
fn a_call_has_the_type_of_the_impl_it_runs() {
    let said = found(
        "wrong",
        "(defn undeclared () (string/upper (label (square 2))))\n\
         (defn narrower () (bit/and (area (circle 2)) 1))\n\
         (defn either (flag) (math/abs (label (if flag (circle 1) (square 2)))))\n\
         (defn several () (string/upper (join (square 1) (circle 2))))",
    );
    for expected in [
        "expects string, got :square",
        "expects int, got float",
        "expects number, got :square | \"circle\"",
        "expects string, got :both",
    ] {
        assert!(said.contains(expected), "{expected}: {said}");
    }
    assert_eq!(said.matches("warning:").count(), 4, "{said}");
}

#[test]
fn a_call_that_fits_its_impl_is_not_warned_about() {
    // `kind` is declared wider than either impl; an unknown argument, a kind with only the
    // `:default`, and a name shadowing the op say nothing.
    let said = found(
        "right",
        "(defn words () [(string/upper (label (circle 2))) (string/upper (kind (circle 2)))])\n\
         (defn bits () (bit/and (area (square 2)) 1))\n\
         (defn both () (string/upper (join (circle 1) (square 2))))\n\
         (defn any-shape (shape) (string/upper (label shape)))\n\
         (defn other () (string/upper (label 7)))\n\
         (defn shadowed (label) (string/upper (label (square 2))))",
    );
    assert!(!said.contains("warning:"), "{said}");
}

/// A file's verdict rests on the body of an impl in another: it is kept while that stands, and
/// not when it changed.
#[test]
fn a_verdict_follows_the_body_of_an_impl_in_another_file() {
    let dir = project(
        "edited",
        &[
            ("shapes.blsp", SHAPES),
            (
                "use.blsp",
                "(defmodule use (:use shapes))\n\
                 (defn words () (string/upper (label (circle 2))))\n\
                 (defn main () nil)\n",
            ),
        ],
    );
    assert!(!check(&dir).contains("warning:"));
    let edited = SHAPES.replace("(label (c) \"circle\")", "(label (c) :circle)");
    std::fs::write(dir.join("src/shapes.blsp"), edited).unwrap();
    let said = check(&dir);
    assert!(said.contains("expects string, got :circle"), "{said}");
    std::fs::write(dir.join("src/shapes.blsp"), SHAPES).unwrap();
    let said = check(&dir);
    assert!(!said.contains("warning:"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another module's impl of the same kind, which the application's own may outrank: the
/// declared type is all that is said.
#[test]
fn an_impl_another_module_also_gives_says_nothing() {
    let dir = project(
        "contested",
        &[
            ("shapes.blsp", SHAPES),
            (
                "use.blsp",
                "(defmodule use (:use shapes))\n\
                 (impl Shape shapes/square (area (s) 1) (label (s) :mine) (kind (s) :mine))\n\
                 (defn words () (string/upper (label (square 2))))\n\
                 (defn main () nil)\n",
            ),
        ],
    );
    let said = check(&dir);
    assert!(!said.contains("expects string, got"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}
