//! A project's modules are keyed under its name (`uip/helpers`, ADR-070) while its files spell
//! them short. The unused-import lint compared the two spellings, so it never reported a `:use`
//! of the project's own module: bedit had 69 it did not see.

use std::process::Command;

#[test]
fn an_unused_import_of_the_projects_own_module_is_reported() {
    let root = std::env::temp_dir().join(format!("nest-unused-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
    write("project.blsp", "(project\n  :name uip\n  :main main)\n");
    write(
        "src/helpers.blsp",
        "(defmodule helpers)\n\n(defn twice (value) (* 2 value))\n",
    );
    write(
        "src/other.blsp",
        "(defmodule other)\n\n(defn thrice (value) (* 3 value))\n",
    );
    write(
        "src/spelled.blsp",
        "(defmodule spelled)\n\n(defn four-times (value) (* 4 value))\n",
    );
    write(
        "src/declared.blsp",
        "(defmodule declared)\n\n(defn six-times (value) (* 6 value))\n",
    );
    write(
        "src/loaded.blsp",
        "(defmodule loaded)\n\n(defn five-times (value) (* 5 value))\n",
    );
    // `helpers` is called bare, `spelled` by its short qualified name, `declared` only in a
    // signature given for its function, `loaded` is only loaded; `other` is imported and
    // never said.
    write(
        "src/main.blsp",
        "(defmodule main\n  (:use helpers)\n  (:use other)\n  (:use spelled)\n  (:use declared)\n  (:load loaded))\n\n\
         (sig declared/six-times (int -> int))\n\
         (defn main () (io/puts (+ (twice 2) (spelled/four-times 1))))\n",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_nest"))
        .current_dir(&root)
        .arg("check")
        .env("XDG_CACHE_HOME", root.join(".xdg-cache"))
        .env("BROOD_NO_CHECK_CACHE", "1")
        .output()
        .expect("run nest");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let unused: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("unused :use import"))
        .collect();
    assert_eq!(unused.len(), 1, "{text}");
    assert!(
        unused[0].ends_with("unused :use import: other  [unused-import]"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
