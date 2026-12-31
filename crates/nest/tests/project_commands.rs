//! `nest docs`, `native build`, `profile`, `dap` and `test --cover-branches`, each run as a
//! user runs it. Their modules have tests of their own; what those cannot see is the command:
//! what it reads before it calls the module, what it writes, and its exit status (KI-499).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

mod support;
use support::{TempDir, nest, temp_dir};

const SHOP: &str = "(defmodule shop \"The <shop> & its prices.\")

(defn size (amount)
  \"Big or small.\"
  (if (> amount 10) :big :small))

(defn spin (left sum)
  (if (= left 0) sum (spin (- left 1) (+ sum left))))

(defn main () (spin 10000000 0))

(defn boom () (error \"boom happened\"))
";

const ONE_EDGE: &str = "(defmodule shop-test (:use test) (:use shop))
(describe \"shop\" (test \"size\" (assert= (size 20) :big)))
";

const BOTH_EDGES: &str = "(defmodule shop-test (:use test) (:use shop))
(describe \"shop\"
  (test \"size\" (assert= (size 20) :big) (assert= (size 1) :small) (assert= (spin 2 0) 3)))
";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a parent")).expect("make the directory");
    fs::write(path, text).expect("write a file");
}

/// A project in `shop/`, with `options` in its manifest.
fn project(tag: &str, options: &str) -> TempDir {
    let dir = temp_dir(tag);
    write(
        &dir.path.join("shop/project.blsp"),
        &format!("(project :name \"shop\" :version \"0.1.0\" {options})\n"),
    );
    write(&dir.path.join("shop/src/shop.blsp"), SHOP);
    write(&dir.path.join("shop/tests/shop_test.blsp"), ONE_EDGE);
    dir
}

/// `shop` with a `:path` dependency `util`, whose one function `shop` calls.
fn project_with_util(tag: &str) -> TempDir {
    let dir = project(tag, ":dependencies [[util :path \"../util\"]]");
    write(
        &dir.path.join("util/project.blsp"),
        "(project :name \"util\" :version \"0.1.0\")\n",
    );
    write(
        &dir.path.join("util/src/util.blsp"),
        "(defmodule util \"Helpers of the shop.\")\n\n(defn twice (amount) \"Double it.\" (* amount 2))\n",
    );
    dir
}

#[test]
fn doc_prints_a_module_of_the_project_of_a_dependency_and_of_the_library() {
    let dir = project_with_util("doc");
    let root = dir.path.join("shop");
    for (module, says) in [
        ("shop", "Big or small."),
        ("util", "Double it."),
        ("string", "# module string"),
    ] {
        let (text, ok) = nest(&root, &["doc", module]);
        assert!(ok && text.contains(says), "{module}: {text}");
    }
    let (text, ok) = nest(&root, &["doc", "absent"]);
    assert!(
        !ok && text.contains("cannot find module 'absent'"),
        "{text}"
    );

    // The library's own docs do not wait for a project that does not load.
    write(&root.join("src/shop.blsp"), "(defmodule shop");
    let (text, ok) = nest(&root, &["doc", "string"]);
    assert!(ok && text.contains("# module string"), "{text}");
}

#[test]
fn update_refuses_a_name_that_is_no_dependency() {
    let dir = project_with_util("update");
    let root = dir.path.join("shop");
    let (text, ok) = nest(&root, &["update", "util"]);
    assert!(ok && text.contains("updated util"), "{text}");
    let (text, ok) = nest(&root, &["update", "util", "absent"]);
    assert!(!ok, "{text}");
    assert!(text.contains("absent is not a dependency"), "{text}");
    assert!(!text.contains("updated"), "{text}");
}

#[test]
fn doctest_names_a_file_it_cannot_read() {
    let dir = project("doctest", "");
    let root = dir.path.join("shop");
    for file in ["absent.md", "absent.blsp"] {
        let (text, ok) = nest(&root, &["doctest", file]);
        assert!(!ok, "{text}");
        assert!(
            text.contains(&format!("nest doctest: cannot read {file}")),
            "{text}"
        );
        assert!(!text.contains("    at "), "a trace: {text}");
    }
}

#[test]
fn docs_writes_the_site_where_it_is_told() {
    let dir = project("docs", "");
    let root = dir.path.join("shop");
    for (args, site) in [
        (vec!["docs"], "doc"),
        (vec!["docs", "--out", "site"], "site"),
    ] {
        let (text, ok) = nest(&root, &args);
        assert!(ok, "{text}");
        let page = fs::read_to_string(root.join(site).join("index.html")).expect("index.html");
        assert!(page.contains("The &lt;shop&gt; &amp; its prices."));
        assert!(page.contains("Big or small."));
        let model = fs::read_to_string(root.join(site).join("model.json")).expect("model.json");
        assert!(model.contains("\"shop\""), "{model}");
    }
}

#[test]
fn cover_branches_counts_a_branch_once_both_edges_ran() {
    let dir = project("branches", "");
    let root = dir.path.join("shop");
    let (text, ok) = nest(&root, &["test", "--cover-branches"]);
    assert!(ok, "{text}");
    assert!(
        text.contains("branch coverage: 0% of 2 branches fully covered"),
        "{text}"
    );
    assert!(text.contains("5:7  else-branch never taken"), "{text}");

    let (text, ok) = nest(&root, &["test", "--cover-branches", "--cover-min", "90"]);
    assert!(!ok, "{text}");
    assert!(text.contains("below the required minimum 90%"), "{text}");

    write(&root.join("tests/shop_test.blsp"), BOTH_EDGES);
    let (text, ok) = nest(&root, &["test", "--cover-branches", "--cover-min", "90"]);
    assert!(ok, "{text}");
    assert!(
        text.contains("branch coverage: 100% of 2 branches fully covered"),
        "{text}"
    );
}

#[test]
fn profile_writes_the_stacks_and_reports_what_it_could_not_run() {
    let dir = project("profile", "");
    let root = dir.path.join("shop");
    let run = |args: &[&str]| nest(&root, &[&["profile", "src/shop.blsp"], args].concat());

    let (text, ok) = run(&["--out", "shop.folded"]);
    assert!(ok, "{text}");
    let folded = fs::read_to_string(root.join("shop.folded")).expect("the folded stacks");
    assert!(folded.contains("shop/spin "), "{folded}\n{text}");

    let (text, ok) = run(&["--function", "absent"]);
    assert!(!ok, "a function that is not there was profiled: {text}");
    assert!(text.contains("no function shop/absent"), "{text}");

    let (text, ok) = run(&["--function", "boom"]);
    assert!(!ok, "{text}");
    assert!(text.contains("boom happened"), "{text}");
}

#[cfg(unix)]
#[test]
fn native_build_builds_a_path_dependency_in_its_own_directory() {
    let build = ":native-build [\"cp\" \"source.txt\" \"built.txt\"]";
    for key in [":dependencies", ":dev-dependencies"] {
        let dir = project(
            "native",
            &format!("{key} [[kernels :path \"../kernels\"]] :native-from [kernels]"),
        );
        let kernels = dir.path.join("kernels");
        write(
            &kernels.join("project.blsp"),
            &format!("(project :name \"kernels\" :version \"0.1.0\" {build})\n"),
        );
        write(&kernels.join("source.txt"), "source");
        let root = dir.path.join("shop");

        let (text, ok) = nest(&root, &["native", "build", "other"]);
        assert!(
            !ok && text.contains("other may not run native code"),
            "{text}"
        );
        assert!(!kernels.join("built.txt").exists());

        let (text, ok) = nest(&root, &["native", "build"]);
        assert!(ok, "{key}: {text}");
        assert!(text.contains("Built kernels"), "{text}");
        let built = fs::read_to_string(kernels.join("built.txt")).expect("built.txt");
        assert_eq!(built, "source");
    }
}

/// A `:path` dependency that a dependency brings is in no manifest of the project's own; the
/// lock is what says where it sits.
#[cfg(unix)]
#[test]
fn native_build_builds_a_path_dependency_of_a_dependency() {
    let dir = project(
        "native-deep",
        ":dependencies [[engine :path \"../engine\"]] :native-from [kernels]",
    );
    write(
        &dir.path.join("engine/project.blsp"),
        "(project :name \"engine\" :version \"0.1.0\" :dependencies [[kernels :path \"../kernels\"]])\n",
    );
    write(
        &dir.path.join("engine/src/engine.blsp"),
        "(defmodule engine \"E.\")\n",
    );
    let kernels = dir.path.join("kernels");
    write(
        &kernels.join("project.blsp"),
        "(project :name \"kernels\" :version \"0.1.0\" :native-build [\"cp\" \"source.txt\" \"built.txt\"])\n",
    );
    write(&kernels.join("source.txt"), "source");
    write(
        &kernels.join("src/kernels.blsp"),
        "(defmodule kernels \"K.\")\n",
    );
    let root = dir.path.join("shop");

    // Before a fetch there is no lock, and fetching is the right advice.
    let (text, ok) = nest(&root, &["native", "build"]);
    assert!(!ok && text.contains("run `nest fetch` first"), "{text}");

    let (text, ok) = nest(&root, &["fetch"]);
    assert!(ok, "{text}");
    let (text, ok) = nest(&root, &["native", "build"]);
    assert!(ok, "{text}");
    let built = fs::read_to_string(kernels.join("built.txt")).expect("built.txt");
    assert_eq!(built, "source");
}

/// Killed on drop, so a failed assertion leaves no server behind.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn dap_says_its_port_and_answers_there() {
    let dir = project("dap", "");
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_nest"))
            .current_dir(dir.path.join("shop"))
            .arg("dap")
            .stdout(Stdio::piped())
            .spawn()
            .expect("run nest dap"),
    );
    let mut line = String::new();
    BufReader::new(server.0.stdout.take().expect("its stdout"))
        .read_line(&mut line)
        .expect("read the port");
    let address = line
        .trim()
        .strip_prefix("dap: listening on ")
        .unwrap_or_else(|| panic!("no address in {line:?}"));

    let mut stream = TcpStream::connect(address).expect("connect to the port it named");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set a timeout");
    let body = r#"{"seq":1,"type":"request","command":"initialize","arguments":{}}"#;
    write!(stream, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("send initialize");
    let mut answer = String::new();
    let mut chunk = [0; 4096];
    while !answer.contains("supportsFunctionBreakpoints") {
        let count = stream.read(&mut chunk).expect("an answer");
        assert!(count > 0, "closed after {answer:?}");
        answer.push_str(&String::from_utf8_lossy(&chunk[..count]));
    }
    assert!(answer.starts_with("Content-Length: "), "{answer}");
}
