//! A dependency keeps its modules in folders under its `src/`, as a project does.
//!
//! A project's own modules are loaded from its whole `src/` tree, but a dependency's module
//! named by its short name was found by the `<name>.blsp` probe of the load path alone, and
//! the load path holds the dependency's `src/`, not its folders. So a library could not sort
//! its modules into folders (b3d, 187 of them in one) without every user of it answering
//! `unbound symbol`. The dependency's modules are registered with their files as it is
//! resolved, folders walked; the loader asks that registry when the probe finds nothing.

mod support;
use support::{nest, temp_dir};

fn write(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_dependencys_module_in_a_folder_is_found_by_its_short_name() {
    let tmp = temp_dir("depfolders");
    let kit = tmp.path.join("kit");
    write(
        &kit.join("project.blsp"),
        "(project :name \"kit\" :version \"0.1.0\")\n",
    );
    write(
        &kit.join("src/things/kit-thing.blsp"),
        "(defmodule kit-thing \"A thing in a folder.\")\n(defn seven () 7)\n",
    );
    // (one that uses its neighbour in the folder, itself a folder deeper)
    write(
        &kit.join("src/things/more/kit-other.blsp"),
        "(defmodule kit-other \"Another, a folder deeper.\")\n(defn eight () (+ 1 (kit-thing/seven)))\n",
    );
    let app = tmp.path.join("app");
    write(
        &app.join("project.blsp"),
        "(project :name \"app\" :version \"0.1.0\" :dependencies [[kit :path \"../kit\"]])\n",
    );
    write(
        &app.join("src/app.blsp"),
        "(defmodule app \"Uses them.\")\n(defn sum () (+ (kit-thing/seven) (kit-other/eight)))\n",
    );
    write(
        &app.join("tests/app_test.blsp"),
        "(defmodule app-test (:use test))\n(deftest the-folders-are-found (assert= 15 (app/sum)))\n",
    );

    let (out, ok) = nest(&app, &["test"]);
    assert!(
        ok && out.contains("1 passed"),
        "a dependency's modules in folders must load:\n{out}"
    );
    // The checker sees into them as well: a name one of them lacks is still reported.
    write(
        &app.join("src/app.blsp"),
        "(defmodule app \"Uses them.\")\n(defn sum () (+ (kit-thing/seven) (kit-other/nine)))\n",
    );
    let (out, _) = nest(&app, &["check"]);
    assert!(
        out.contains("kit-other/nine") && !out.contains("kit-thing/seven"),
        "the checker reads a dependency's folders:\n{out}"
    );
}
