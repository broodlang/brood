//! `BROOD_LEVERS=1` prints what each optimisation lever did as one `[levers] …` line on
//! stderr at exit, so a measuring script can read a program's levers without changing it —
//! the positive control that shows an A/B's two sides really differ (KI-435). Without the
//! variable nothing is printed.

use std::process::Command;

fn run(levers: Option<&str>) -> String {
    let dir = std::env::temp_dir().join(format!("brood-levers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("levers.blsp");
    std::fs::write(
        &program,
        "(defmodule levers-report)\n\
         (defn total (n) (fold (range n) 0 (fn (acc i) (+ acc i))))\n\
         (io/puts (total 10))\n",
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_brood"));
    command
        .arg(&program)
        .current_dir(&dir)
        .env_remove("BROOD_LEVERS");
    if let Some(value) = levers {
        command.env("BROOD_LEVERS", value);
    }
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "45");
    let _ = std::fs::remove_dir_all(&dir);
    String::from_utf8_lossy_owned(out.stderr)
}

#[test]
fn the_levers_line_names_every_lever_and_counts_the_rewrite() {
    let stderr = run(Some("1"));
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|l| l.starts_with("[levers] "))
        .collect();
    assert_eq!(lines.len(), 1, "one levers line at exit:\n{stderr}");
    for name in [
        "rewrite/pipeline-fuse=",
        "rewrite/tally=",
        "rewrite/range-loop=",
        "jit/compiled=",
        "jit/codegen-panicked=0",
    ] {
        assert!(lines[0].contains(name), "no {name} in {}", lines[0]);
    }
    let range_loops: u64 = lines[0]
        .split_whitespace()
        .find_map(|part| part.strip_prefix("rewrite/range-loop="))
        .and_then(|n| n.parse().ok())
        .expect("a count");
    assert!(
        range_loops >= 1,
        "the program's fold was rewritten: {}",
        lines[0]
    );
}

#[test]
fn without_the_variable_nothing_is_printed() {
    for value in [None, Some("0")] {
        let stderr = run(value);
        assert!(
            !stderr.contains("[levers]"),
            "BROOD_LEVERS={value:?} printed:\n{stderr}"
        );
    }
}
