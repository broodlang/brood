//! `nest observe --connect` and `nest attach` at a real terminal: a node that cannot be
//! reached is one line saying why, and the terminal is only put back when it was taken.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const COOKIE: &str = "the-cookie-of-this-test";

/// The terminal's end, and the end a program has as its stdin and stdout.
fn pseudo_terminal() -> (OwnedFd, OwnedFd) {
    let (mut terminal, mut program) = (0, 0);
    // SAFETY: two live ints to write the descriptors to; the null arguments are optional.
    let opened = unsafe {
        libc::openpty(
            &mut terminal,
            &mut program,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: `openpty` just returned both, and nothing else owns them.
    let ends = unsafe {
        (
            OwnedFd::from_raw_fd(terminal),
            OwnedFd::from_raw_fd(program),
        )
    };
    // SAFETY: a descriptor this function owns.
    let kept = unsafe { libc::fcntl(ends.0.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    assert_eq!(kept, 0);
    ends
}

/// A directory where nodes meet by name, with the default cookie, and the node started in it.
struct Home {
    dir: PathBuf,
    node: Option<Child>,
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Some(node) = &mut self.node {
            let _ = node.kill();
            let _ = node.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Home {
    // Directly under /tmp: a socket's path has to fit in about 100 bytes.
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(format!("/tmp/nest-link-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("make the home");
        Home { dir, node: None }
    }

    fn nest(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nest"));
        command
            .current_dir(&self.dir)
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env_remove("BROOD_COOKIE")
            .args(args);
        command
    }

    /// Start a node called `name` that serves nothing, and wait until it listens.
    fn start_node(&mut self, name: &str) {
        let source = format!(
            "(do (node/start \"{name}\" nil \"{COOKIE}\") (io/puts \"listening\") (receive (:never nil)))"
        );
        let mut node = self
            .nest(&["eval", &source])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the node");
        let mut line = String::new();
        BufReader::new(node.stdout.take().expect("its stdout"))
            .read_line(&mut line)
            .expect("read its first line");
        self.node = Some(node);
        assert_eq!(line, "listening\n");
    }

    /// Run `args` with a terminal as stdin and stdout: the exit code, what the terminal
    /// was sent, and stderr.
    fn at_a_terminal(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let (terminal, program) = pseudo_terminal();
        let mut command = self.nest(args);
        command
            .stdin(Stdio::from(program.try_clone().expect("its stdin")))
            .stdout(Stdio::from(program))
            .stderr(Stdio::piped());
        let child = command.spawn().expect("run nest");
        // the parent's copies of the program's end, so the read below ends with the program
        drop(command);
        let out = child.wait_with_output().expect("wait for nest");
        let mut shown = Vec::new();
        // Linux answers EIO, not an end of file, once the program's end is closed.
        let _ = fs::File::from(terminal).read_to_end(&mut shown);
        (
            out.status.code(),
            String::from_utf8_lossy(&shown).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn assert_cannot_reach(&self, args: &[&str], why: &str) {
        let (code, shown, err) = self.at_a_terminal(args);
        assert_eq!(code, Some(1), "{args:?}: {err}");
        let line = format!("nest {}: cannot reach ", args[0]);
        let said: Vec<&str> = err.lines().filter(|said| said.starts_with(&line)).collect();
        assert_eq!(said.len(), 1, "{args:?}: {err}");
        assert!(said[0].contains(why), "{args:?}: {err}");
        assert!(!err.contains("    at "), "{args:?} left a trace: {err}");
        assert_eq!(shown, "", "{args:?} wrote to a terminal it never took");
    }
}

#[test]
fn a_node_that_cannot_be_reached_is_one_line() {
    let mut home = Home::new("refused");
    let nobody = "no node of that name runs on this machine";
    home.assert_cannot_reach(&["attach", "nobody"], nobody);
    home.assert_cannot_reach(&["observe", "--connect", "nobody"], nobody);
    home.assert_cannot_reach(&["attach", "app@127.0.0.1:1"], "onnection refused");
    home.assert_cannot_reach(&["attach", "app@here"], "name@host:port");

    home.start_node("served");
    let other = "another-cookie-entirely";
    let refused = "the node refused our cookie";
    home.assert_cannot_reach(&["attach", "served", "--cookie", other], refused);
    home.assert_cannot_reach(
        &["observe", "--connect", "served", "--cookie", other],
        refused,
    );
}

/// Both printed the codes that leave a full-screen view, which moves the cursor at a terminal
/// and is rubbish in a pipe.
#[test]
fn help_writes_no_terminal_codes() {
    let home = Home::new("help");
    for command in ["observe", "attach"] {
        let (code, shown, err) = home.at_a_terminal(&[command, "--help"]);
        assert_eq!(code, Some(0), "{err}");
        assert!(shown.contains("Usage: nest"), "{shown}");
        assert!(!shown.contains('\x1b'), "{shown:?}");
        let out = home.nest(&[command]).output().expect("run nest");
        assert!(!out.stdout.contains(&0x1b), "{command} without a terminal");
    }
}
