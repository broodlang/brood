//! `brood-lsp --version` answers. It served whatever it was given, so by hand it sat waiting for
//! an editor. An editor's own arguments must still start the server.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The server, killed when the test ends however it ends.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `brood-lsp ARGUMENTS`, its stdin held open as an editor (or a terminal) holds it.
fn start(arguments: &[&str]) -> Server {
    Server(
        Command::new(env!("CARGO_BIN_EXE_brood-lsp"))
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start brood-lsp"),
    )
}

/// What it printed, once it has ended by itself.
fn printed(arguments: &[&str]) -> String {
    let mut server = start(arguments);
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = server.0.try_wait().expect("its status") {
            break status;
        }
        assert!(Instant::now() < deadline, "{arguments:?}: it did not end");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{arguments:?}: {status}");
    let mut text = String::new();
    let mut stdout = server.0.stdout.take().expect("its stdout");
    stdout.read_to_string(&mut text).expect("read it");
    text
}

#[test]
fn version_and_help_are_printed_and_it_ends() {
    for flag in ["--version", "-V"] {
        let text = printed(&[flag]);
        assert!(
            text.starts_with(&format!("brood-lsp {}", env!("CARGO_PKG_VERSION"))),
            "{text}"
        );
    }
    for flag in ["--help", "-h"] {
        assert!(printed(&[flag]).contains("Usage: brood-lsp"));
    }
}

#[test]
fn an_editors_arguments_start_the_server() {
    let mut server = start(&["--stdio", "--clientProcessId=1", "--unheard-of"]);
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
    let mut stdin = server.0.stdin.take().expect("its stdin");
    write!(stdin, "Content-Length: {}\r\n\r\n{request}", request.len()).expect("ask");
    stdin.flush().expect("ask");
    // The answer's first bytes: a server that printed or ended instead gives others, or none.
    let mut head = [0; 16];
    let mut stdout = server.0.stdout.take().expect("its stdout");
    stdout.read_exact(&mut head).expect("an answer");
    assert_eq!(&head, b"Content-Length: ");
}
