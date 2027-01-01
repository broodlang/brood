//! **A server whose protocol is stdin keeps it from the code it evaluates** (KI-511).
//!
//! `io/read-line` serves whoever asks. In a server that reads its requests from stdin, code it
//! evaluated that asked was handed the client's next request as its input, and the client waited
//! for an answer to it that never came. Such a server reads with `%read-own-line`; the in-image
//! suite has no stdin to hand out, so both halves are checked from here.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

mod support;
use support::script;

/// What `source` prints when it is given `first`, then `rest` (if there is any, a second after
/// the first line it prints: by then it is up, and busy with `first`), and then the end.
fn printed(tag: &str, source: &str, first: &[u8], rest: &[u8]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_brood"))
        .arg(script(tag, source))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn brood");
    let mut stdin = child.stdin.take().expect("stdin pipe");
    stdin.write_all(first).expect("write the first input");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
    let mut printed = String::new();
    if !rest.is_empty() {
        stdout.read_line(&mut printed).expect("read its first line");
        std::thread::sleep(std::time::Duration::from_secs(1));
        // A broken pipe here is a program that ended early, which its output says better.
        let _ = stdin.write_all(rest);
    }
    drop(stdin);
    stdout.read_to_string(&mut printed).expect("read the rest");
    let status = child.wait().expect("wait for brood");
    assert!(status.success(), "{status}: {printed}");
    printed
}

/// The owner reads on past a line that is no text; the others read the end, until it is gone.
#[test]
fn stdin_is_its_owners_until_the_owner_ends() {
    let source = r#"
(let (main (self)
      [owner ref] (spawn-monitor
                    (do (send main [:own (%read-own-line)])
                        (receive ([:go-on] nil))
                        (send main [:own (%read-own-line)])
                        (send main [:own (%read-own-line)]))))
  (receive ([:own line] (io/puts (str "owner " (pr-str line)))))
  (io/puts (str "other " (pr-str (io/read-line))))
  (send owner [:go-on])
  (receive ([:own line] (io/puts (str "owner " (pr-str line)))))
  (receive ([:own line] (io/puts (str "owner " (pr-str line)))))
  (receive ([:down ^ref _ _] nil))
  (io/puts (str "after " (pr-str (io/read-line)))))
"#;
    assert_eq!(
        printed("stdin-owner", source, b"one\n\xff\xfe\nthree\nfour\n", b""),
        "owner \"one\"\nother nil\nowner :not-text\nowner \"three\"\nafter \"four\"\n"
    );
}

/// The server asks for its next line before it evaluates, so the line there was to take is the
/// third, and only when it comes after the evaluated code has asked.
#[test]
fn the_eval_server_answers_the_request_after_one_that_reads_stdin() {
    let first = "{:id 1 :src \"(io/read-line)\" :timeout-ms 5000}\n";
    let rest = "{:id 2 :src \"(+ 1 1)\" :timeout-ms 5000}\n\
                {:id 3 :src \"(+ 2 2)\" :timeout-ms 5000}\n";
    let out = printed(
        "eval-server-stdin",
        "(eval-server/run)\n",
        first.as_bytes(),
        rest.as_bytes(),
    );
    let reply = |id: &str| {
        out.lines()
            .find(|line| line.contains(id))
            .unwrap_or_else(|| panic!("no reply with {id}:\n{out}"))
    };
    assert!(reply(":id 1").contains(":value \"nil\""), "{out}");
    assert!(reply(":id 2").contains(":value \"2\""), "{out}");
    assert!(reply(":id 3").contains(":value \"4\""), "{out}");
}
