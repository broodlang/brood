//! **A terminal that goes away is told to the process reading it** (KI-460).
//!
//! `term/forward-input` reads the terminal on a thread of its own. When the terminal hung up
//! with no SIGHUP to this process — it is not of the terminal's session, as here — the thread
//! returned and nobody was told: a loop waiting for its next key waited forever.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A pseudo-terminal: the terminal's end, and the end a program has as its stdin. The first is
/// not inherited, so dropping it here hangs the terminal up.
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

#[test]
fn a_terminal_that_hangs_up_is_told_to_the_reader() {
    let script = std::env::temp_dir().join(format!("brood-hangup-{}.blsp", std::process::id()));
    std::fs::write(
        &script,
        "(term/forward-input (self))\n\
         (io/puts \"reading\")\n\
         (defn read-on ()\n\
           (let (input (receive (message message) (after 20000 :silent)))\n\
             (io/puts (pr-str input))\n\
             (when (not (or (= input :silent) (vector? input))) (read-on))))\n\
         (read-on)\n",
    )
    .expect("write the script");
    let (terminal, program) = pseudo_terminal();
    let mut child = Command::new(env!("CARGO_BIN_EXE_brood"))
        .arg(&script)
        .stdin(Stdio::from(program))
        .stdout(Stdio::piped())
        .spawn()
        .expect("run brood");
    let mut output = child.stdout.take().expect("piped stdout");
    let mut said = String::new();
    let mut wait_for = |wanted: &str, said: &mut String| {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut byte = [0u8; 1];
        while !said.contains(wanted) && Instant::now() < deadline {
            match output.read(&mut byte) {
                Ok(1) => said.push(byte[0] as char),
                _ => break,
            }
        }
        assert!(said.contains(wanted), "no {wanted:?} in {said:?}");
    };
    wait_for("reading", &mut said);
    // a key first: the forwarder is reading this terminal (which waits for the newline)
    let mut terminal = std::fs::File::from(terminal);
    terminal.write_all(b"k\n").expect("type a key");
    wait_for("\"k\"", &mut said);
    drop(terminal);
    wait_for("display-lost", &mut said);
    child.wait().expect("brood ends");
    std::fs::remove_file(&script).ok();
}
