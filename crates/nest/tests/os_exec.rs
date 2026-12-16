//! `os/exec` (ADR-980): the program takes the process over, so what started it sees the same
//! process print the program's output and end with its exit code.
#![cfg(unix)]

use std::process::{Command, Stdio};

#[test]
fn exec_takes_the_process_over() {
    let child = Command::new(env!("CARGO_BIN_EXE_nest"))
        .args([
            "eval",
            r#"(do (os/exec "sh" ["-c" "echo process $$; exit 7"]) (io/puts "unreached"))"#,
        ])
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn nest eval");
    let process = child.id();
    let output = child.wait_with_output().unwrap();
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(7), "{printed}");
    assert!(
        printed.contains(&format!("process {process}\n")),
        "{printed}"
    );
    assert!(!printed.contains("unreached"), "{printed}");
}
