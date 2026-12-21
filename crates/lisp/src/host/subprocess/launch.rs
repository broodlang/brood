//! Linux's way to start a pipe child: `posix_spawn`, which never copies this process.
//!
//! `std::process::Command` starts a child with `posix_spawn` only while nothing has to run
//! between `fork` and `exec`. Every pipe child here needs two things done there — a session
//! of its own (`setsid`) and the default disposition of SIGINT and SIGQUIT — and the only
//! stable way to ask `Command` for either is `pre_exec`, which makes it `fork`. A `fork`
//! copies the caller's page tables, with its address space locked against every other
//! thread meanwhile, and write-protects every page it has: 22 ms for a runtime holding
//! 1.9 GB, during which its other threads stall on their next page fault. A program that
//! asked another one something every second (a player's song, the speakers' volume)
//! stalled all of its processes every second for it.
//!
//! glibc's and musl's `posix_spawn` start the child sharing this process's memory until it
//! `exec`s (`CLONE_VM | CLONE_VFORK`), so its cost does not grow with the runtime, and both
//! take the session and the signal dispositions as spawn attributes. [`Command`] and
//! [`Child`] are `std::process`'s, as far as this runtime uses them, over that call. A pty
//! child still forks ([`super::spawn_pty`]): it must take its terminal between the two.
//!
//! **Every child started here leads a new session and has the default SIGINT, SIGQUIT and
//! SIGPIPE, and nothing blocked** — what [`super::new_session`] and
//! [`super::reset_inherited_signals`] give a `std` command elsewhere, and what `std` itself
//! does about SIGPIPE and the signal mask.

use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::io::{PipeReader, PipeWriter};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;

/// The writing end of a child's stdin.
pub type ChildStdin = PipeWriter;
/// The reading end of a child's stdout.
pub type ChildStdout = PipeReader;
/// The reading end of a child's stderr.
pub type ChildStderr = PipeReader;

/// What one of a child's three standard streams is.
pub enum Stdio {
    /// This process's own.
    Inherit,
    /// The null device.
    Null,
    /// A new pipe, whose other end the [`Child`] holds.
    Piped,
    /// This descriptor: the reading end of the pipe an earlier stage writes.
    Descriptor(OwnedFd),
}

impl Stdio {
    pub fn piped() -> Stdio {
        Stdio::Piped
    }

    pub fn null() -> Stdio {
        Stdio::Null
    }
}

impl From<PipeReader> for Stdio {
    fn from(reader: PipeReader) -> Stdio {
        Stdio::Descriptor(OwnedFd::from(reader))
    }
}

/// A program to start, with its arguments, its changes to the inherited environment, its
/// working directory and its three standard streams.
pub struct Command {
    program: OsString,
    /// `argv`, its first the name the child is told it runs as.
    arguments: Vec<OsString>,
    /// In the order given: a value to set, or `None` to remove the variable.
    environment: Vec<(OsString, Option<OsString>)>,
    directory: Option<OsString>,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
}

impl Command {
    /// A command running the file at `program`, which is not looked for on `PATH`: give
    /// it the path [`super::program::resolve`] found.
    pub fn new(program: impl AsRef<Path>) -> Command {
        let program = program.as_ref().as_os_str().to_os_string();
        Command {
            arguments: vec![program.clone()],
            program,
            environment: Vec::new(),
            directory: None,
            stdin: Stdio::Inherit,
            stdout: Stdio::Inherit,
            stderr: Stdio::Inherit,
        }
    }

    /// The name the child sees as its `argv[0]`.
    pub fn arg0(&mut self, name: impl AsRef<OsStr>) -> &mut Command {
        self.arguments[0] = name.as_ref().to_os_string();
        self
    }

    pub fn args<Argument: AsRef<OsStr>>(
        &mut self,
        arguments: impl IntoIterator<Item = Argument>,
    ) -> &mut Command {
        self.arguments.extend(
            arguments
                .into_iter()
                .map(|argument| argument.as_ref().to_os_string()),
        );
        self
    }

    pub fn env(&mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Command {
        self.environment.push((
            name.as_ref().to_os_string(),
            Some(value.as_ref().to_os_string()),
        ));
        self
    }

    pub fn env_remove(&mut self, name: impl AsRef<OsStr>) -> &mut Command {
        self.environment.push((name.as_ref().to_os_string(), None));
        self
    }

    pub fn current_dir(&mut self, directory: impl AsRef<Path>) -> &mut Command {
        self.directory = Some(directory.as_ref().as_os_str().to_os_string());
        self
    }

    pub fn stdin(&mut self, stdin: Stdio) -> &mut Command {
        self.stdin = stdin;
        self
    }

    pub fn stdout(&mut self, stdout: Stdio) -> &mut Command {
        self.stdout = stdout;
        self
    }

    pub fn stderr(&mut self, stderr: Stdio) -> &mut Command {
        self.stderr = stderr;
        self
    }

    /// Start the child. A stream given as a descriptor is handed over: it leaves this
    /// process here, whether the child started or not, so a reader of that pipe sees its
    /// end once the child is gone.
    pub fn spawn(&mut self) -> std::io::Result<Child> {
        let program = c_string(&self.program)?;
        let arguments = c_strings(self.arguments.iter().map(OsString::as_os_str))?;
        let environment = c_strings(self.child_environment().iter().map(OsString::as_os_str))?;
        let directory = self.directory.as_deref().map(c_string).transpose()?;

        let (child_stdin, stdin) = child_input(std::mem::replace(&mut self.stdin, Stdio::Inherit))?;
        let (child_stdout, stdout) =
            child_output(std::mem::replace(&mut self.stdout, Stdio::Inherit))?;
        let (child_stderr, stderr) =
            child_output(std::mem::replace(&mut self.stderr, Stdio::Inherit))?;

        let mut actions = FileActions::new()?;
        for (descriptor, target) in [
            (&child_stdin, libc::STDIN_FILENO),
            (&child_stdout, libc::STDOUT_FILENO),
            (&child_stderr, libc::STDERR_FILENO),
        ] {
            if let Some(descriptor) = descriptor {
                actions.duplicate(descriptor, target)?;
            }
        }
        if let Some(directory) = &directory {
            actions.change_directory(directory)?;
        }
        let attributes = Attributes::own_session_default_signals()?;

        let environment_pointers = pointers(&environment);
        let start = |program: &CString, arguments: &[CString]| {
            let argument_pointers = pointers(arguments);
            let mut process: libc::pid_t = 0;
            // SAFETY: `program` and every string behind the two pointer arrays are live,
            // NUL-terminated C strings, and both arrays end in a null pointer; the file
            // actions and the attributes are initialised and live for the call; `process`
            // is a live out-parameter.
            let code = unsafe {
                libc::posix_spawn(
                    &mut process,
                    program.as_ptr(),
                    &actions.actions,
                    &attributes.attributes,
                    argument_pointers.as_ptr(),
                    environment_pointers.as_ptr(),
                )
            };
            if code == 0 { Ok(process) } else { Err(code) }
        };
        // An executable file the kernel cannot run (no `#!` line, no ELF header) is a shell
        // script: run it as `/bin/sh FILE ARGUMENTS…`, as `execvp` does and as `Command`
        // did before this module. `posix_spawn` itself does not (glibc dropped that).
        let process = match start(&program, &arguments) {
            Err(libc::ENOEXEC) => {
                let shell = c_string(OsStr::new("/bin/sh"))?;
                let mut through_shell = vec![shell.clone(), program.clone()];
                through_shell.extend(arguments.iter().skip(1).cloned());
                start(&shell, &through_shell)
            }
            started => started,
        }
        .map_err(std::io::Error::from_raw_os_error)?;
        // The child's ends (`child_stdin`, …) close as this returns: it has its own.
        Ok(Child {
            process,
            status: None,
            stdin,
            stdout,
            stderr,
        })
    }

    /// The child's whole environment, each entry `NAME=value`: this process's, with the
    /// command's changes applied in the order they were given. With no changes (most
    /// children) it is this process's as it stands, with no map built to apply none.
    fn child_environment(&self) -> Vec<OsString> {
        let entry = |(name, value): (OsString, OsString)| {
            let mut entry = name;
            entry.push("=");
            entry.push(value);
            entry
        };
        if self.environment.is_empty() {
            return std::env::vars_os().map(entry).collect();
        }
        let mut variables: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
        for (name, value) in &self.environment {
            match value {
                Some(value) => variables.insert(name.clone(), value.clone()),
                None => variables.remove(name),
            };
        }
        variables.into_iter().map(entry).collect()
    }
}

/// `text` as a C string; an interior NUL is refused as `std` refuses it.
fn c_string(text: &OsStr) -> std::io::Result<CString> {
    CString::new(text.as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "nul byte found in provided data",
        )
    })
}

fn c_strings<'text>(texts: impl Iterator<Item = &'text OsStr>) -> std::io::Result<Vec<CString>> {
    texts.map(c_string).collect()
}

/// The null-terminated pointer array `posix_spawn` reads `strings` through.
fn pointers(strings: &[CString]) -> Vec<*mut libc::c_char> {
    strings
        .iter()
        .map(|string| string.as_ptr().cast_mut())
        .chain(std::iter::once(std::ptr::null_mut()))
        .collect()
}

/// The null device, open for reading and writing.
fn null_device() -> std::io::Result<OwnedFd> {
    let device = std::fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    Ok(OwnedFd::from(device))
}

/// For a stream the child READS: the descriptor it gets (none: it inherits ours) and the
/// writing end kept here, for a pipe.
fn child_input(stream: Stdio) -> std::io::Result<(Option<OwnedFd>, Option<ChildStdin>)> {
    Ok(match stream {
        Stdio::Inherit => (None, None),
        Stdio::Null => (Some(null_device()?), None),
        Stdio::Piped => {
            let (reader, writer) = std::io::pipe()?;
            (Some(OwnedFd::from(reader)), Some(writer))
        }
        Stdio::Descriptor(descriptor) => (Some(descriptor), None),
    })
}

/// For a stream the child WRITES: the descriptor it gets (none: it inherits ours) and the
/// reading end kept here, for a pipe.
fn child_output(stream: Stdio) -> std::io::Result<(Option<OwnedFd>, Option<ChildStdout>)> {
    Ok(match stream {
        Stdio::Inherit => (None, None),
        Stdio::Null => (Some(null_device()?), None),
        Stdio::Piped => {
            let (reader, writer) = std::io::pipe()?;
            (Some(OwnedFd::from(writer)), Some(reader))
        }
        Stdio::Descriptor(descriptor) => (Some(descriptor), None),
    })
}

/// A `posix_spawn_file_actions_t`, destroyed on drop: what the child does to its
/// descriptors and its working directory before it runs the program.
struct FileActions {
    actions: libc::posix_spawn_file_actions_t,
    /// Copies of descriptors that had to be moved out of the standard three, kept open
    /// until the child has started.
    moved: Vec<OwnedFd>,
}

impl FileActions {
    fn new() -> std::io::Result<FileActions> {
        // SAFETY: zeroed storage is what `posix_spawn_file_actions_init` initialises.
        let mut actions: libc::posix_spawn_file_actions_t = unsafe { std::mem::zeroed() };
        // SAFETY: `actions` is live storage for the object.
        check(unsafe { libc::posix_spawn_file_actions_init(&mut actions) })?;
        Ok(FileActions {
            actions,
            moved: Vec::new(),
        })
    }

    /// Have the child's descriptor `target` (one of its standard three) be `descriptor`.
    ///
    /// Every descriptor of ours closes on `exec`, and a `dup2` onto the same number would
    /// leave that flag set: with one of our own standard three closed, a new pipe can be
    /// given its number. Such a descriptor is copied above the three first, so each `dup2`
    /// is onto a different number and none overwrites a source still to be used.
    fn duplicate(&mut self, descriptor: &OwnedFd, target: libc::c_int) -> std::io::Result<()> {
        let mut source = descriptor.as_raw_fd();
        if source <= libc::STDERR_FILENO {
            // SAFETY: `source` is an open descriptor we own; F_DUPFD_CLOEXEC answers a new
            // one, at or above 3, which the `OwnedFd` below takes sole ownership of.
            let copy = unsafe { libc::fcntl(source, libc::F_DUPFD_CLOEXEC, 3) };
            if copy < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: `copy` was just opened by the call above and nothing else holds it.
            let copy = unsafe { OwnedFd::from_raw_fd(copy) };
            source = copy.as_raw_fd();
            self.moved.push(copy);
        }
        // SAFETY: `self.actions` is initialised; the two numbers are plain integers.
        check(unsafe { libc::posix_spawn_file_actions_adddup2(&mut self.actions, source, target) })
    }

    fn change_directory(&mut self, directory: &CString) -> std::io::Result<()> {
        // SAFETY: `self.actions` is initialised and `directory` is a live C string, which
        // the call copies.
        check(unsafe {
            libc::posix_spawn_file_actions_addchdir_np(&mut self.actions, directory.as_ptr())
        })
    }
}

impl Drop for FileActions {
    fn drop(&mut self) {
        // SAFETY: initialised in `new`, destroyed once, here.
        unsafe {
            libc::posix_spawn_file_actions_destroy(&mut self.actions);
        }
    }
}

/// A `posix_spawnattr_t`, destroyed on drop.
struct Attributes {
    attributes: libc::posix_spawnattr_t,
}

impl Attributes {
    /// The attributes of every child started here: the leader of a new session, with
    /// SIGINT, SIGQUIT and SIGPIPE at their defaults and no signal blocked.
    ///
    /// The session makes it the leader of its own process group, so a `killpg` on its pid
    /// ends it and all it started, and leaves it no controlling terminal: a child that
    /// opens `/dev/tty` to ask for a password fails at once instead of writing over a
    /// full-screen program and stopping on SIGTTIN. An IGNORED signal survives `exec`, and
    /// a runtime started in the background (`cmd &`, `nohup`) ignores SIGINT and SIGQUIT:
    /// its children must still be interruptible. This runtime ignores SIGPIPE, and a
    /// child expects to die of it.
    fn own_session_default_signals() -> std::io::Result<Attributes> {
        // SAFETY: zeroed storage is what `posix_spawnattr_init` initialises.
        let mut attributes: libc::posix_spawnattr_t = unsafe { std::mem::zeroed() };
        // SAFETY: `attributes` is live storage for the object.
        check(unsafe { libc::posix_spawnattr_init(&mut attributes) })?;
        let mut attributes = Attributes { attributes };
        // SAFETY: zeroed is valid storage for a `sigset_t`, which `sigemptyset` initialises
        // before anything reads it.
        let mut blocked: libc::sigset_t = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        let mut defaults: libc::sigset_t = unsafe { std::mem::zeroed() };
        // SAFETY: both sets are live storage; the signal numbers are valid, so the calls
        // cannot fail. The attribute calls read the sets, which are initialised by then.
        unsafe {
            libc::sigemptyset(&mut blocked);
            libc::sigemptyset(&mut defaults);
            libc::sigaddset(&mut defaults, libc::SIGINT);
            libc::sigaddset(&mut defaults, libc::SIGQUIT);
            libc::sigaddset(&mut defaults, libc::SIGPIPE);
            check(libc::posix_spawnattr_setsigmask(
                &mut attributes.attributes,
                &blocked,
            ))?;
            check(libc::posix_spawnattr_setsigdefault(
                &mut attributes.attributes,
                &defaults,
            ))?;
            // (`POSIX_SPAWN_SETSID` is a `c_short`, as the flags parameter is; the other two
            // are `c_int`s that fit one)
            check(libc::posix_spawnattr_setflags(
                &mut attributes.attributes,
                libc::POSIX_SPAWN_SETSID
                    | libc::POSIX_SPAWN_SETSIGDEF as libc::c_short
                    | libc::POSIX_SPAWN_SETSIGMASK as libc::c_short,
            ))?;
        }
        Ok(attributes)
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: initialised in `own_session_default_signals`, destroyed once, here.
        unsafe {
            libc::posix_spawnattr_destroy(&mut self.attributes);
        }
    }
}

/// The `posix_spawn` family answers an error NUMBER, not -1 with `errno`.
fn check(code: libc::c_int) -> std::io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(code))
    }
}

/// A started child: its process and our ends of the streams it was given as pipes. As with
/// `std::process::Child`, dropping it neither stops nor reaps the child.
pub struct Child {
    process: libc::pid_t,
    /// Its exit status, once [`Child::wait`] or [`Child::try_wait`] has reaped it; its
    /// pid may name another process from then on.
    status: Option<ExitStatus>,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

impl Child {
    /// The OS process id, which is also its session's and its process group's.
    pub fn id(&self) -> u32 {
        self.process as u32
    }

    /// Kill the child (SIGKILL); nothing for one already reaped.
    pub fn kill(&mut self) -> std::io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        // SAFETY: the child is not reaped (checked above), so its pid is still its own.
        if unsafe { libc::kill(self.process, libc::SIGKILL) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// Wait for the child to exit and reap it. Its stdin, if still held, is closed first,
    /// so a child reading it to the end is not waited for forever.
    pub fn wait(&mut self) -> std::io::Result<ExitStatus> {
        drop(self.stdin.take());
        self.reap(0)
            .map(|status| status.expect("a blocking wait answers a status"))
    }

    /// The child's status if it has exited, reaping it; `None` while it runs.
    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.reap(libc::WNOHANG)
    }

    fn reap(&mut self, options: libc::c_int) -> std::io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        loop {
            let mut raw_status: libc::c_int = 0;
            // SAFETY: the child is not reaped (checked above), so its pid is still its
            // own; `raw_status` is a live out-parameter.
            let waited = unsafe { libc::waitpid(self.process, &mut raw_status, options) };
            if waited == self.process {
                let status = ExitStatus::from_raw(raw_status);
                self.status = Some(status);
                return Ok(Some(status));
            }
            if waited == 0 {
                return Ok(None); // WNOHANG, and it still runs
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// What `command` wrote to its stdout, and its exit status.
    fn output(command: &mut Command) -> (String, ExitStatus) {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the command starts");
        let mut text = String::new();
        child
            .stdout
            .take()
            .expect("a piped stdout")
            .read_to_string(&mut text)
            .expect("its output reads");
        (text, child.wait().expect("it is reaped"))
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_child_leads_a_session_of_its_own_with_no_terminal() {
        // `cat` is the shell's child or the shell itself (an `exec`ed last command):
        // either way its session (field 6) is the pid `posix_spawn` answered, not ours,
        // and it has no controlling terminal (field 7, 0).
        let (text, _) = output(&mut shell("echo $$; cat /proc/self/stat"));
        let leader = text.lines().next().expect("the shell's pid").to_string();
        let after_name = text.rsplit_once(')').expect("a stat line").1;
        let fields: Vec<&str> = after_name.split_whitespace().collect();
        assert_eq!(fields[6 - 3], leader, "its session is the child's own");
        assert_eq!(fields[7 - 3], "0", "it has no controlling terminal");
    }

    /// A runtime started with SIGINT/SIGQUIT ignored (a script's `cmd &`, `nohup`) must
    /// not pass that on: a child it spawns has to be interruptible. The control, started
    /// by `std` with nothing reset, shows the inheritance is real.
    #[test]
    fn a_child_does_not_inherit_ignored_interrupts() {
        fn ignored_mask(status: &str) -> u64 {
            let line = status
                .lines()
                .find(|line| line.starts_with("SigIgn"))
                .expect("a SigIgn line");
            let hex = line.split_whitespace().nth(1).expect("a mask");
            u64::from_str_radix(hex, 16).expect("a hex mask")
        }
        let interrupt = 1u64 << (libc::SIGINT - 1);
        let quit = 1u64 << (libc::SIGQUIT - 1);
        let pipe = 1u64 << (libc::SIGPIPE - 1);
        // SAFETY: this test process is its own (nextest runs each test in a process).
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_IGN);
            libc::signal(libc::SIGQUIT, libc::SIG_IGN);
        }
        let control = std::process::Command::new("cat")
            .arg("/proc/self/status")
            .output()
            .expect("cat runs");
        let inherited = ignored_mask(&String::from_utf8_lossy(&control.stdout));
        assert_eq!(
            inherited & (interrupt | quit),
            interrupt | quit,
            "control: ignores are inherited"
        );
        let (status, _) = output(&mut shell("cat /proc/self/status"));
        assert_eq!(
            ignored_mask(&status) & (interrupt | quit | pipe),
            0,
            "the child must get default SIGINT, SIGQUIT and SIGPIPE"
        );
    }

    #[test]
    fn a_child_gets_its_arguments_its_name_its_environment_and_its_directory() {
        // (cargo gives every test run both of its variables: one is taken away from the child,
        // the other shows that what is not taken away is inherited)
        let package = std::env::var("CARGO_PKG_NAME").expect("cargo names the package to a test");
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let mut command = shell(
            "echo \"$0|$1|$LAUNCH_TEST_SET|${CARGO_MANIFEST_DIR-unset}|$CARGO_PKG_NAME|$PWD\"",
        );
        command
            .arg0("a-name")
            .args(["an argument"])
            .env("LAUNCH_TEST_SET", "first")
            .env("LAUNCH_TEST_SET", "set last")
            .env_remove("CARGO_MANIFEST_DIR")
            .current_dir("/");
        let (text, status) = output(&mut command);
        // (`sh -c SCRIPT NAME ARGUMENT`: the shell's `$0` is the first argument after the
        // script, so `arg0` shows in what the kernel says the process runs as instead)
        assert_eq!(
            text.trim_end(),
            format!("an argument||set last|unset|{package}|/")
        );
        assert!(status.success());
        let mut named = Command::new("/bin/sh");
        named.arg0("a-name").args(["-c", "cat /proc/$$/cmdline"]);
        let (line, _) = output(&mut named);
        assert!(
            line.starts_with("a-name\0"),
            "argv[0] is the name given: {line:?}"
        );
    }

    #[test]
    fn a_child_reads_its_piped_stdin_and_its_exit_code_is_told() {
        let mut child = shell("cat; cat >&2; exit 7")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the shell starts");
        child
            .stdin
            .take()
            .expect("a piped stdin")
            .write_all(b"through the pipe")
            .expect("its stdin takes it");
        let mut heard = String::new();
        child
            .stdout
            .take()
            .expect("a piped stdout")
            .read_to_string(&mut heard)
            .expect("its output reads");
        assert_eq!(heard, "through the pipe");
        assert_eq!(child.wait().expect("it is reaped").code(), Some(7));
        // reaped: asking again answers the same and signals nothing
        assert_eq!(
            child
                .try_wait()
                .expect("still known")
                .and_then(|status| status.code()),
            Some(7)
        );
        child.kill().expect("a reaped child is not signalled");
    }

    #[test]
    fn a_running_child_is_not_reaped_until_it_is_killed() {
        let mut child = shell("sleep 30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the shell starts");
        assert!(child.try_wait().expect("it can be asked").is_none());
        child.kill().expect("it is killed");
        let status = child.wait().expect("it is reaped");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_eq!(status.code(), None);
    }

    #[test]
    fn one_childs_output_is_the_next_ones_input() {
        let mut first = shell("echo passed on")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the first starts");
        let between = first.stdout.take().expect("a piped stdout");
        let mut second = Command::new("/bin/cat");
        second.stdin(Stdio::from(between));
        let (text, status) = {
            let mut child = second.stdout(Stdio::piped()).spawn().expect("cat starts");
            let mut text = String::new();
            child
                .stdout
                .take()
                .expect("a piped stdout")
                .read_to_string(&mut text)
                .expect("its output reads");
            (text, child.wait().expect("it is reaped"))
        };
        assert_eq!(text, "passed on\n");
        assert!(status.success());
        assert!(first.wait().expect("it is reaped").success());
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error_and_no_child() {
        let error = Command::new("/brood-surely/no-such-program")
            .spawn()
            .err()
            .expect("nothing to start");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        let error = Command::new("/bin/sh")
            .args(["a\0b"])
            .spawn()
            .err()
            .expect("an argument with a NUL");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    /// An executable file with no `#!` line runs as a shell script, as it did under `execvp`
    /// (and `std`'s `Command`): the kernel refuses it (ENOEXEC) and `posix_spawn` passes that
    /// on, so it is run again as `/bin/sh FILE ARGUMENTS…`. A file that may not be run at all
    /// is still an error.
    #[test]
    fn an_executable_file_with_no_interpreter_line_runs_as_a_shell_script() {
        use std::os::unix::fs::PermissionsExt;
        let folder =
            std::env::temp_dir().join(format!("brood-launch-script-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a scratch folder");
        let script = folder.join("no-interpreter-line");
        std::fs::write(&script, "echo \"$0|$1|$2|$LAUNCH_SCRIPT_SET\"\nexit 3\n")
            .expect("the script is written");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("it is made executable");
        let mut command = Command::new(&script);
        command
            .args(["one", "two words"])
            .env("LAUNCH_SCRIPT_SET", "set");
        let (text, status) = output(&mut command);
        assert_eq!(
            text.trim_end(),
            format!("{}|one|two words|set", script.display())
        );
        assert_eq!(status.code(), Some(3), "its exit code is the script's");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644))
            .expect("it is made not executable");
        let error = Command::new(&script)
            .spawn()
            .err()
            .expect("a file that may not be run is not run");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(&folder).expect("the scratch folder goes");
    }

    /// A command that changes nothing in the environment hands the child this process's
    /// whole environment.
    #[test]
    fn a_child_with_no_changes_inherits_the_whole_environment() {
        let mut command = shell("env");
        let (text, status) = output(&mut command);
        assert!(status.success());
        let mut heard: Vec<&str> = text.lines().collect();
        heard.sort_unstable();
        // (the shell adds a few of its own — PWD, SHLVL, `_` — so ours must all be among them)
        for (name, value) in std::env::vars() {
            if ["PWD", "SHLVL", "_", "OLDPWD"].contains(&name.as_str()) || value.contains('\n') {
                continue;
            }
            let line = format!("{name}={value}");
            assert!(
                heard.binary_search(&line.as_str()).is_ok(),
                "the child did not get {line:?}"
            );
        }
    }

    /// The reason this module exists: starting a child must not cost more as the runtime
    /// holds more memory. `fork` copies the caller's page tables, and `/proc/self/stat`'s
    /// minor-fault count shows it: every page written after a `fork` faults once more.
    #[test]
    fn starting_a_child_does_not_write_protect_this_process() {
        fn minor_faults() -> u64 {
            let stat = std::fs::read_to_string("/proc/self/stat").expect("our stat");
            let after_name = stat.rsplit_once(')').expect("a stat line").1;
            after_name
                .split_whitespace()
                .nth(10 - 3)
                .expect("minflt")
                .parse()
                .expect("a count")
        }
        const PAGE: usize = 4096;
        const PAGES: usize = 16 * 1024;
        // Small pages, whatever the machine's setting: a huge page would be one fault for
        // 512 of these, and a fork would hide in the noise.
        // SAFETY: an anonymous private mapping of our own, never unmapped (the test
        // process ends); the advice only names that mapping.
        let held = unsafe {
            let mapping = libc::mmap(
                std::ptr::null_mut(),
                PAGE * PAGES,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(mapping, libc::MAP_FAILED, "the pages are mapped");
            libc::madvise(mapping, PAGE * PAGES, libc::MADV_NOHUGEPAGE);
            std::slice::from_raw_parts_mut(mapping.cast::<u8>(), PAGE * PAGES)
        };
        let touch = |held: &mut [u8]| {
            for page in 0..PAGES {
                held[page * PAGE] = held[page * PAGE].wrapping_add(1);
            }
        };
        touch(held);
        // The control: `std` with a `pre_exec` hook forks, and every page then faults.
        let before = minor_faults();
        let mut forked = std::process::Command::new("/bin/sh");
        forked.args(["-c", "true"]);
        // SAFETY: the hook does nothing; it is there to make `std` fork.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut forked, || Ok(()));
        }
        assert!(forked.status().expect("the shell runs").success());
        touch(held);
        let faults = minor_faults() - before;
        assert!(
            faults > (PAGES / 2) as u64,
            "control: a fork write-protects the pages, yet writing them took {faults} faults"
        );
        let before = minor_faults();
        let (_, status) = output(&mut shell("true"));
        assert!(status.success());
        touch(held);
        let faults = minor_faults() - before;
        assert!(
            faults < (PAGES / 4) as u64,
            "writing {PAGES} pages after starting a child took {faults} page faults: it was forked"
        );
    }
}
