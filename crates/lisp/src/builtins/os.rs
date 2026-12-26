//! OS, environment and subprocess primitives: environment variables, argv, the clock,
//! signal and interrupt traps, running a process and halting.
use super::args::{arg, expect_int, expect_string};
use super::bytes::flatten_iolist;
use crate::core::heap::Heap;
use crate::core::value::{self, EnvId, Value, kw};
use crate::error::{LispError, LispResult};
use crate::host::subprocess::StageSpec;

/// Every primitive this file contributes: name, arity, signature, arglist, docstring.
pub(super) fn register(primitives: &mut super::Primitives) {
    use super::signature_types::*;
    use crate::core::value::Arity;
    use crate::types::Sig;
    // system / environment
    primitives.def(
        "%getenv",
        Arity::exact(1),
        Sig::new(vec![string], string.union(nil_ty)),
        &["name"],
        "The value of environment variable name, or nil if unset.",
        getenv,
    );
    primitives.def(
        "%user-home",
        Arity::exact(1),
        Sig::new(vec![string], string.union(nil_ty)),
        &["name"],
        "The home directory of the user called name (the password database, so NSS users too), or nil when there is no such user. What a `~name/` path names.",
        user_home,
    );
    primitives.def(
        "%hostname",
        Arity::exact(0),
        Sig::nullary(string),
        &[],
        "This machine's short hostname (no domain). Used to qualify a node name as name@host.",
        hostname,
    );
    primitives.def(
        "%install-interrupt-handler",
        Arity::exact(0),
        Sig::nullary(bool_ty),
        &[],
        "Take over SIGINT so Ctrl-C records a request instead of terminating the runtime; returns true when installed (false with no Unix signals). Idempotent, and clears any pending request. Opt-in, so a script keeps dying on Ctrl-C: the REPL installs it, nothing else does.",
        install_interrupt_handler);
    primitives.def(
        "%restore-interrupt-handler",
        Arity::exact(0),
        Sig::nullary(bool_ty),
        &[],
        "Restore the default SIGINT disposition (Ctrl-C terminates again) and clear any pending request — the uninstall half of %install-interrupt-handler, so a transient REPL (pry) inside a script gives the script its Ctrl-C back. Returns true when restored.",
        restore_interrupt_handler);
    primitives.def(
        "%interrupt-taken?",
        Arity::exact(0),
        Sig::nullary(bool_ty),
        &[],
        "True if an interrupt arrived since the last call, clearing it (read-and-clear, so one Ctrl-C is acted on once). Poll this while a spawned evaluation runs and (exit pid :kill) it.",
        interrupt_taken);
    primitives.def(
        "%trap-signal",
        Arity::exact(2),
        Sig::new(vec![super::signature_types::kw, pid_or_nil], pid_or_nil),
        &["sig", "pid"],
        "Deliver signal sig (:term, :int or :hup) to local process pid as the message [:signal sig] instead of its default action; a nil pid restores the default. Returns the previous subscriber or nil. If the subscriber has exited when the signal arrives, the default action is restored and the signal re-raised, so a trap never leaves the runtime unkillable.",
        trap_signal);
    primitives.def(
        "%run-process",
        Arity::exact(2),
        Sig::new(vec![string, seq], int),
        &["prog", "args"],
        "Run external program prog with an args list, inheriting stdio; returns its exit code.",
        run_process,
    );
    primitives.def(
        "%exec",
        Arity::exact(2),
        Sig::new(vec![string, seq], nil_ty),
        &["prog", "args"],
        "Replace this process with program prog run with an args list: same pid, directory, environment and stdio. Never returns; raises when prog cannot be started.",
        exec,
    );
    primitives.def(
        "%env-all",
        Arity::exact(0),
        Sig::nullary(map_ty),
        &[],
        "All environment variables as a map of string→string.",
        env_all,
    );
    primitives.def(
        "%argv",
        Arity::exact(0),
        Sig::nullary(seq),
        &[],
        "Command-line arguments as a vector of strings (including argv[0]).",
        argv_builtin,
    );
    primitives.def(
        "%script-args",
        Arity::exact(0),
        Sig::nullary(seq),
        &[],
        "Arguments meant for this program, without the host CLI's own — everything after \
         `--` in `brood file.blsp -- a b`. For a bundled app (no host CLI), everything \
         after argv[0].",
        script_args_builtin,
    );
    primitives.def(
        "%os-type",
        Arity::exact(0),
        Sig::nullary(kw),
        &[],
        "The host OS as a keyword: :linux, :macos, or :windows.",
        os_type_builtin,
    );
    primitives.def(
        "%os-cmd",
        Arity::at_least(1),
        Sig::new(vec![string, seq, map_ty], map_ty),
        &["prog", "&", "args", "opts"],
        "Run prog (with optional args list and an opts map {:cwd :env :stdin :timeout-ms :raw-args}) to completion; returns {:stdout s :stderr s :exit n}, plus :timed-out true when the timeout ended the call. The timeout bounds the WHOLE call — a grandchild still holding the output pipes is killed with the child's process group.",
        os_cmd);
    primitives.def(
        "%os-pipeline",
        Arity::range(1, 2),
        Sig::with_rest(vec![seq], map_ty, map_ty),
        &["stages", "opts"],
        "Run stages (a list/vector; each an argument vector [\"prog\" \"arg\" …] or a map {:argv [...] :cwd :env :raw-args}) joined by OS pipes to completion — each stage's stdout the next one's stdin, the bytes never entering this process. opts as %os-cmd's: :cwd :env :raw-args every stage's defaults, :stdin the first stage's, :timeout-ms the whole pipeline's. Returns {:stdout s :stderr s :exit n :stages [{:exit n :stderr s} …]}, plus :timed-out true: :stdout the last stage's, :stderr every stage's in order, :exit bash's pipefail (the last stage that did not exit 0, -1 for a signal, else 0).",
        os_pipeline);
    primitives.def(
        "%halt",
        Arity::exact(1),
        Sig::new(vec![int], nil_ty),
        &["code"],
        "Terminate the process with exit code. Never returns.",
        halt_builtin,
    );
    // time
    primitives.def(
        "%now",
        Arity::exact(0),
        Sig::nullary(int),
        &[],
        "Wall-clock milliseconds since the Unix epoch.",
        now,
    );
    primitives.def(
        "%now-ns",
        Arity::exact(0),
        Sig::nullary(int),
        &[],
        "Wall-clock nanoseconds since the Unix epoch (finer-grained than now).",
        now_ns,
    );
}

/// `(%getenv name)` — the value of environment variable `name` as a string, or nil
/// if it is unset. Lets Brood locate things like the user config directory.
pub(super) fn getenv(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let name = expect_string(heap, "os/env", arg(args, 0))?;
    match std::env::var(&name) {
        Ok(val) => Ok(heap.alloc_string(&val)),
        Err(_) => Ok(Value::nil()),
    }
}

/// `(%user-home name)` — the home directory of the user called `name`, from the password
/// database (`getpwnam`, so an NSS/LDAP user resolves too), or nil when there is no such
/// user. The other half of `~`: `~/` is `$HOME`, `~name/` is this. The reentrant
/// `getpwnam_r` writes into a buffer of ours, so no lock is shared with `file/stat`'s
/// `getpwuid` (green processes run on several OS threads). Nil off unix.
pub(super) fn user_home(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let name = expect_string(heap, "%user-home", arg(args, 0))?;
    match lookup_user_home(&name) {
        Some(dir) => Ok(heap.alloc_string(&dir)),
        None => Ok(Value::nil()),
    }
}

#[cfg(unix)]
fn lookup_user_home(name: &str) -> Option<String> {
    let c_name = std::ffi::CString::new(name).ok()?;
    let mut buffer: Vec<libc::c_char> = vec![0; 1024];
    loop {
        // SAFETY: `passwd` is plain data (integers and raw pointers), so all-zero is a
        // valid value for `getpwnam_r` to overwrite.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `c_name` is NUL-terminated; `buffer.len()` is the length of `buffer`;
        // `getpwnam_r` fills `entry` with pointers into `buffer`, which outlives every read
        // of them below; `found` is null or `&mut entry`.
        let status = unsafe {
            libc::getpwnam_r(
                c_name.as_ptr(),
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        // the entry did not fit: try a bigger buffer, up to a bound no real entry reaches
        if status == libc::ERANGE && buffer.len() < (1 << 20) {
            buffer.resize(buffer.len() * 4, 0);
            continue;
        }
        if status != 0 || found.is_null() || entry.pw_dir.is_null() {
            return None;
        }
        // SAFETY: `pw_dir` is a NUL-terminated string inside `buffer`, still alive here.
        let dir = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
        return dir
            .to_str()
            .ok()
            .filter(|dir| !dir.is_empty())
            .map(|dir| dir.to_string());
    }
}

#[cfg(not(unix))]
fn lookup_user_home(_name: &str) -> Option<String> {
    None
}

/// `(hostname)` — this machine's short hostname (no domain), used to qualify a
/// node name as `name@host` (ADR-073). Reads `/proc/sys/kernel/hostname`,
/// falling back to `$HOSTNAME` then `"localhost"` — never errors, since a node
/// must always get *some* identity. Long/FQDN names are had by passing an
/// already-qualified name to `node-start` (`:foo@my.fqdn`), so we don't resolve
/// the FQDN here.
pub(super) fn hostname(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let h = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "localhost".to_string());
    Ok(heap.alloc_string(&h))
}

/// `(%env-all)` — all environment variables as a `{string → string}` map.
///
/// Non-UTF-8 names and values are **lossily decoded** (invalid bytes become U+FFFD)
/// rather than skipped, so a hostile or merely unusual environment still reports the
/// variable's presence. `std::env::vars()` would *panic* on such an entry, and a
/// panic on a scheduler worker is not a Brood error: `try`/`catch` cannot see it, the
/// worker dies, and the runtime hangs. `vars_os` is the only version of this that a
/// Brood program can survive.
pub(super) fn env_all(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let env: Vec<(String, String)> = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let pairs: Vec<(Value, Value)> = env
        .iter()
        .map(|(k, v)| (heap.alloc_string(k), heap.alloc_string(v)))
        .collect();
    Ok(heap.map_from_pairs(pairs))
}

/// `(%argv)` — command-line arguments as a vector of strings, including argv[0].
///
/// Lossy like `%env-all`, and for the same reason: `std::env::args()` panics on a
/// non-UTF-8 argument. The plain `brood`/`nest` CLIs happen to be shielded (clap's
/// `parse()` rejects non-UTF-8 argv before any Brood code runs), but a **bundled**
/// app (`nest release`, ADR-038) boots *before* clap and never runs it at all — so
/// this primitive cannot rely on someone else having validated argv.
pub(super) fn argv_builtin(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let vals: Vec<Value> = args.iter().map(|a| heap.alloc_string(a)).collect();
    Ok(heap.alloc_vector(vals))
}

/// The arguments a host CLI decided belong to the program, not to itself.
///
/// `brood file.blsp -- --verbose x` has to route `--verbose x` somewhere: they are not
/// files to run, and a script reading raw `%argv` would have to know where its host's
/// own arguments stop — i.e. reimplement the host's parser to find the `--`. The host
/// already knows, so it says.
///
/// Unset means nobody told us, which is the honest state for a **bundled** app
/// (`nest release`, ADR-038): it boots before any CLI parsing and owns its whole argv.
/// `script_args_builtin` falls back to everything after argv[0] there.
static SCRIPT_ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Record the arguments intended for the program being run, for `(%script-args)`.
///
/// Called once by a host CLI before it runs anything. Later calls are ignored rather
/// than an error: the value is a fact about this process's invocation, so the first
/// writer — the one that parsed the real argv — is the authority.
pub fn set_script_args(args: Vec<String>) {
    let _ = SCRIPT_ARGS.set(args);
}

/// `(%script-args)` — the arguments meant for this program, without the host CLI's own.
///
/// For `brood file.blsp -- a b` that is `["a" "b"]`. When no host recorded anything (a
/// bundled app, which boots before any CLI), it is everything after argv[0], so a bundled
/// program and a script see the same shape.
pub(super) fn script_args_builtin(_: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let args: Vec<String> = match SCRIPT_ARGS.get() {
        Some(recorded) => recorded.clone(),
        None => std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
    };
    let vals: Vec<Value> = args.iter().map(|a| heap.alloc_string(a)).collect();
    Ok(heap.alloc_vector(vals))
}

/// `(%os-type)` — the current OS as a keyword: `:linux`, `:macos`, or `:windows`.
pub(super) fn os_type_builtin(_: &[Value], _: EnvId, _heap: &mut Heap) -> LispResult {
    #[cfg(target_os = "linux")]
    return Ok(Value::keyword(value::intern("linux")));
    #[cfg(target_os = "macos")]
    return Ok(Value::keyword(value::intern("macos")));
    #[cfg(target_os = "windows")]
    return Ok(Value::keyword(value::intern("windows")));
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    return Ok(Value::keyword(value::intern("unknown")));
}

/// `(%os-cmd prog args opts)` — run `prog` with `args` (list or vector of strings) to
/// completion, capturing stdout and stderr: `{:stdout s :stderr s :exit n}`, plus
/// `:timed-out true` when a timeout ended it. `opts` (a map, or absent) takes:
///
/// - `:cwd` — the working directory, passed to the child so this process's cwd is never
///   touched and two calls in different directories cannot race (the alternative, `cd` in
///   a `sh -c` string, re-introduces a shell and its quoting purely to change directory).
/// - `:env` — `{"NAME" "value"}` added to the inherited environment; a nil value UNSETS
///   the name. What makes a non-interactive child possible: `GIT_TERMINAL_PROMPT=0` keeps
///   a background `git fetch` from asking for a password nobody can see.
/// - `:stdin` — a string or bytes (any iolist) written to the child's stdin, then EOF. Without it the child's
///   stdin is `/dev/null`, never ours.
/// - `:timeout-ms` — a deadline over the WHOLE call: the child exiting AND both output
///   pipes reaching end-of-file. Past it the child's process group is killed and the call
///   returns at once with the output read so far, `:timed-out true`, and `:exit` the
///   child's own status (`-1` when the kill ended it; its real code when it had already
///   exited and only a grandchild — `sleep` under `sh -c "sleep 9 &"`, `ssh` under `git` —
///   was still holding the pipes). The child runs in its own process group, so the kill
///   reaches such a grandchild too.
///
/// Every pipe is serviced together (one `poll` loop on Unix, a thread per pipe
/// elsewhere), so neither direction can fill and wedge the other: writing all of stdin
/// before reading any output deadlocks the moment the child emits more than one pipe
/// buffer (~64 KiB) while still being fed.
pub(super) fn os_cmd(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let prog = expect_string(heap, "%os-cmd", arg(args, 0))?;
    let mut argv = Vec::new();
    if args.len() > 1 && !matches!(arg(args, 1), Value::Nil) {
        for a in heap.seq_items(arg(args, 1))? {
            argv.push(expect_string(heap, "%os-cmd", a)?);
        }
    }
    let super::subprocesses::ChildOptions { cwd, env, raw_args } =
        super::subprocesses::child_options(heap, "os/cmd", arg(args, 2))?;
    let stage = StageSpec {
        prog,
        args: argv,
        cwd,
        env,
        raw_args,
    };
    let run = run_stages(heap, "os/cmd", "%os-cmd", vec![stage], arg(args, 2))?;
    let mut pairs = run.common_pairs(heap);
    if run.stop == Some(Stop::Deadline) {
        pairs.push((kw("timed-out"), Value::Bool(true)));
    }
    Ok(heap.map_from_pairs(pairs))
}

/// `(%os-pipeline stages opts)` — run `stages` joined by OS pipes to completion (ADR-696):
/// `os/cmd` for a pipeline. Each stage is an argument vector `["prog" "arg" …]` or a map
/// `{:argv [...] :cwd :env :raw-args}`; `opts` takes `os/cmd`'s options, its `:cwd` /
/// `:env` / `:raw-args` every stage's defaults, its `:stdin` the FIRST stage's, its
/// `:timeout-ms` the whole pipeline's. Returns `{:stdout s :stderr s :exit n :stages
/// [{:exit n :stderr s} …]}` (plus `:timed-out true`): `:stdout` the last stage's,
/// `:stderr` every stage's in order, `:exit` bash's `pipefail` (the last stage that did
/// not exit 0, else 0; `-1` for a signal), `:stages` each stage's own.
///
/// The bytes between stages pass from one child to the next through the pipe and never
/// enter this process: a pipeline moving gigabytes holds only what its last stage prints.
pub(super) fn os_pipeline(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let stages =
        super::subprocesses::pipeline_stages(heap, "os/pipeline", arg(args, 0), arg(args, 1))?;
    let run = run_stages(heap, "os/pipeline", "os/pipeline", stages, arg(args, 1))?;
    let mut pairs = run.common_pairs(heap);
    let stage_maps: Vec<Value> = run
        .statuses
        .iter()
        .zip(&run.stderrs)
        .map(|(status, stderr)| {
            let stderr = heap.alloc_string(&String::from_utf8_lossy(stderr));
            heap.map_from_pairs(vec![
                (kw("exit"), Value::int(status_code(status))),
                (kw("stderr"), stderr),
            ])
        })
        .collect();
    let stages_value = heap.alloc_vector(stage_maps);
    pairs.push((kw("stages"), stages_value));
    if run.stop == Some(Stop::Deadline) {
        pairs.push((kw("timed-out"), Value::Bool(true)));
    }
    Ok(heap.map_from_pairs(pairs))
}

/// What a finished (or stopped) run of stages left: each stage's status, the last stage's
/// stdout, each stage's stderr, and what stopped the call early, if anything did.
struct StagesRun {
    statuses: Vec<std::process::ExitStatus>,
    stdout: Vec<u8>,
    stderrs: Vec<Vec<u8>>,
    stop: Option<Stop>,
}

/// A status as the result map gives it: its exit code, or `-1` when a signal ended it.
fn status_code(status: &std::process::ExitStatus) -> i64 {
    status.code().unwrap_or(-1) as i64
}

impl StagesRun {
    /// `:stdout`, `:stderr` (every stage's, in order) and `:exit` (`pipefail` over the
    /// stages — for one stage, simply its code).
    fn common_pairs(&self, heap: &mut Heap) -> Vec<(Value, Value)> {
        let stdout = heap.alloc_string(&String::from_utf8_lossy(&self.stdout));
        let stderr = heap.alloc_string(&String::from_utf8_lossy(&self.stderrs.concat()));
        let codes: Vec<Option<i32>> = self
            .statuses
            .iter()
            .map(|status| Some(status_code(status) as i32))
            .collect();
        let exit = crate::host::subprocess::pipeline_code(&codes).unwrap_or(-1);
        vec![
            (kw("stdout"), stdout),
            (kw("stderr"), stderr),
            (kw("exit"), Value::int(exit as i64)),
        ]
    }
}

/// Run `stages` joined by pipes to completion under `opts`' `:stdin` and `:timeout-ms` —
/// the one runner `os/cmd` (a pipeline of one) and `os/pipeline` share. `native` names the
/// call in a responsive process's report (ADR-517), `who` prefixes its errors.
///
/// The children can run for as long as they like, and this worker runs nothing else until
/// they finish: it is marked dirty-blocked (ADR-100 §7.4) for the wait, so its queue is
/// moved to a live worker and a process woken meanwhile is not routed to it. Without this,
/// two `os/cmd` calls — or one beside a tree-walked `receive` — on a two-worker pool left
/// no worker to run anything else until a command returned (KI-280).
///
/// The children die with their caller: the wait checks the calling process's exit signal
/// between polls, and a killed caller kills every stage's group and dies itself, as it
/// would in a `receive` (ADR-514). Without it a cancelled task (`task/cancel`) left its
/// command running to the end on a worker nothing would read from again.
fn run_stages(
    heap: &mut Heap,
    native: &'static str,
    who: &str,
    stages: Vec<StageSpec>,
    opts: Value,
) -> Result<StagesRun, LispError> {
    use crate::host::subprocess::Stdio;
    // a responsive process is told it waited, or refused the wait (ADR-517)
    let blocking = crate::process::responsive::enter_blocking(heap, native, || {
        stages
            .iter()
            .map(|stage| crate::process::responsive::command_detail(&stage.prog, &stage.args))
            .collect::<Vec<_>>()
            .join(" | ")
    })?;
    let mut stdin_bytes: Option<Vec<u8>> = None;
    let mut timeout: Option<std::time::Duration> = None;
    if let Value::Map(opts) = opts {
        if let Some(v) = heap.map_get(opts, kw("stdin"))
            && !matches!(v, Value::Nil)
        {
            let mut bytes = Vec::new();
            flatten_iolist(heap, &format!("{native} :stdin"), v, &mut bytes)?;
            stdin_bytes = Some(bytes);
        }
        if let Some(v) = heap.map_get(opts, kw("timeout-ms"))
            && !matches!(v, Value::Nil)
        {
            let ms = expect_int(heap, &format!("{native} :timeout-ms"), v)?;
            timeout = Some(std::time::Duration::from_millis(ms.max(0) as u64));
        }
    }
    let fail = |e: std::io::Error| {
        LispError::runtime(format!("{who}: {e}"))
            .with_code(crate::error::error_codes::SUBPROCESS_FAILED)
    };
    let first_stdin = if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let run = {
        let _dirty = crate::process::dirty_block();
        let children = crate::host::subprocess::spawn_chain(&stages, first_stdin).map_err(fail)?;
        stages_collect(
            children,
            stdin_bytes,
            timeout,
            crate::process::capture_kill_pending,
        )
        .map_err(fail)?
    };
    if let Some(call) = blocking {
        call.report(heap);
    }
    if run.stop == Some(Stop::Killed) {
        return Err(LispError::kill_signal());
    }
    Ok(run)
}

/// Why a run of stages stopped waiting before its children finished, and killed them.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Stop {
    /// `:timeout-ms` ran out.
    Deadline,
    /// The calling process was sent an exit signal: the children die with it.
    Killed,
}

/// The longest one wait of a run runs before it looks for its caller's exit signal
/// again — how long a killed caller's children can outlive it.
#[cfg(unix)]
const KILL_CHECK: std::time::Duration = std::time::Duration::from_millis(20);

/// What, if anything, stops the wait now: the deadline passed, or `killed` says the caller
/// is dying.
fn os_cmd_stop(deadline: Option<std::time::Instant>, killed: fn() -> bool) -> Option<Stop> {
    if killed() {
        Some(Stop::Killed)
    } else if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
        Some(Stop::Deadline)
    } else {
        None
    }
}

/// Feed the first stage its stdin and read the last stage's stdout and every stage's
/// stderr in ONE `poll` loop bounded by the deadline and by `killed` (asked at least every
/// [`KILL_CHECK`]), so no helper thread exists to outlive the call: a grandchild that
/// keeps a pipe open past either is killed with its stage's group, and one that escaped
/// the group (`setsid`) only finds our ends closed. Every pipe is serviced together, so
/// neither direction can fill and wedge the other: writing all of stdin before reading any
/// output deadlocks the moment a child emits more than one pipe buffer (~64 KiB) while
/// still being fed.
///
/// Each child is reaped LAST. Until then its pid — the process-group id — cannot be
/// reused, so the `killpg` below can only ever reach a group we created.
#[cfg(unix)]
fn stages_collect(
    mut children: Vec<crate::host::subprocess::Child>,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<std::time::Duration>,
    killed: fn() -> bool,
) -> std::io::Result<StagesRun> {
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::AsRawFd;
    use std::time::Instant;
    fn set_nonblocking(fd: libc::c_int) {
        // SAFETY: fcntl on a pipe descriptor this function owns for its whole duration.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
    }
    /// Kill the group an unreaped child leads.
    fn kill_group(child: &crate::host::subprocess::Child) {
        // SAFETY: the child leads its own group (`spawn_chain`) and every caller has not
        // reaped it yet, so its pid, the group id, cannot have been reused.
        unsafe {
            libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
        }
    }
    let deadline = timeout.map(|limit| Instant::now() + limit);
    let stdin_bytes = stdin_bytes.unwrap_or_default();
    let mut stdin_written = 0usize;
    // An empty `:stdin` is EOF at once: dropping the pipe here closes it.
    let mut stdin_pipe = children[0].stdin.take().filter(|_| !stdin_bytes.is_empty());
    let mut stdout_pipe = children.last_mut().and_then(|child| child.stdout.take());
    let mut stderr_pipes: Vec<Option<crate::host::subprocess::ChildStderr>> = children
        .iter_mut()
        .map(|child| child.stderr.take())
        .collect();
    if let Some(pipe) = &stdin_pipe {
        set_nonblocking(pipe.as_raw_fd());
    }
    if let Some(pipe) = &stdout_pipe {
        set_nonblocking(pipe.as_raw_fd());
    }
    for pipe in stderr_pipes.iter().flatten() {
        set_nonblocking(pipe.as_raw_fd());
    }
    let mut stdout_bytes = Vec::new();
    let mut stderrs: Vec<Vec<u8>> = vec![Vec::new(); children.len()];
    let mut stop = None;
    let mut chunk = vec![0u8; 64 * 1024];
    // Read until the pipe would block; `None` it out at end-of-file or on an error.
    fn drain_ready<R: Read>(pipe: &mut Option<R>, into: &mut Vec<u8>, chunk: &mut [u8]) {
        while let Some(reader) = pipe.as_mut() {
            match reader.read(chunk) {
                Ok(0) => *pipe = None,
                Ok(count) => into.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(_) => *pipe = None,
            }
        }
    }
    while stdin_pipe.is_some() || stdout_pipe.is_some() || stderr_pipes.iter().any(Option::is_some)
    {
        stop = os_cmd_stop(deadline, killed);
        if stop.is_some() {
            break;
        }
        // Round up, so a sub-millisecond remainder sleeps rather than spins.
        let wait = deadline.map_or(KILL_CHECK, |deadline| {
            KILL_CHECK.min(deadline.saturating_duration_since(Instant::now()))
        });
        let wait_ms = (wait.as_millis() + 1) as libc::c_int;
        let mut descriptors = Vec::with_capacity(2 + stderr_pipes.len());
        if let Some(pipe) = &stdin_pipe {
            descriptors.push(libc::pollfd {
                fd: pipe.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            });
        }
        for fd in stdout_pipe
            .as_ref()
            .map(|pipe| pipe.as_raw_fd())
            .into_iter()
            .chain(stderr_pipes.iter().flatten().map(|pipe| pipe.as_raw_fd()))
        {
            descriptors.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
        }
        // SAFETY: `descriptors` is a live, correctly sized array of pollfd for the call.
        let ready = unsafe {
            libc::poll(
                descriptors.as_mut_ptr(),
                descriptors.len() as libc::nfds_t,
                wait_ms,
            )
        };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            for child in &mut children {
                kill_group(child);
                let _ = child.wait();
            }
            return Err(error);
        }
        if ready == 0 {
            continue; // the stop check at the top of the loop decides
        }
        for descriptor in &descriptors {
            if descriptor.revents == 0 {
                continue;
            }
            let fd = descriptor.fd;
            if stdin_pipe.as_ref().map(|pipe| pipe.as_raw_fd()) == Some(fd) {
                let writer = stdin_pipe.as_mut().expect("checked above");
                match writer.write(&stdin_bytes[stdin_written..]) {
                    Ok(count) => {
                        stdin_written += count;
                        if stdin_written == stdin_bytes.len() {
                            stdin_pipe = None; // EOF for the child
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            ErrorKind::WouldBlock | ErrorKind::Interrupted
                        ) => {}
                    // EPIPE from a child that exits early just ends the write
                    Err(_) => stdin_pipe = None,
                }
            } else if stdout_pipe.as_ref().map(|pipe| pipe.as_raw_fd()) == Some(fd) {
                drain_ready(&mut stdout_pipe, &mut stdout_bytes, &mut chunk);
            } else if let Some(index) = stderr_pipes
                .iter()
                .position(|pipe| pipe.as_ref().map(|pipe| pipe.as_raw_fd()) == Some(fd))
            {
                drain_ready(&mut stderr_pipes[index], &mut stderrs[index], &mut chunk);
            }
        }
    }
    // Close our ends before waiting: a child blocked writing to us must see EPIPE.
    drop(stdin_pipe);
    drop(stdout_pipe);
    drop(stderr_pipes);
    // The pipes are closed but the children may still run (each closed its own output):
    // they are waited for under the same two stops, polled, since a blocking `wait` would
    // hear neither.
    let mut statuses: Vec<Option<std::process::ExitStatus>> = vec![None; children.len()];
    loop {
        if stop.is_some() {
            for (child, status) in children.iter_mut().zip(statuses.iter_mut()) {
                if status.is_none() {
                    kill_group(child);
                    *status = Some(child.wait()?);
                }
            }
            break;
        }
        for (child, status) in children.iter_mut().zip(statuses.iter_mut()) {
            if status.is_none() {
                *status = child.try_wait()?;
            }
        }
        if statuses.iter().all(Option::is_some) {
            break;
        }
        stop = os_cmd_stop(deadline, killed);
        if stop.is_none() {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    Ok(StagesRun {
        statuses: statuses.into_iter().flatten().collect(),
        stdout: stdout_bytes,
        stderrs,
        stop,
    })
}

/// The portable fallback: a thread per pipe, the children killed at the deadline or when
/// `killed` says the caller is dying. On Windows every process a stage started goes with
/// it (a `ProcessTree` each); elsewhere off Unix a grandchild holding a pipe can still
/// outlast either.
#[cfg(not(unix))]
fn stages_collect(
    mut children: Vec<std::process::Child>,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<std::time::Duration>,
    killed: fn() -> bool,
) -> std::io::Result<StagesRun> {
    use std::io::{Read, Write};
    let trees: Vec<Option<crate::host::subprocess::ProcessTree>> = children
        .iter()
        .map(crate::host::subprocess::ProcessTree::of)
        .collect();
    let stop_children = |children: &mut [std::process::Child]| {
        for tree in trees.iter().flatten() {
            tree.terminate();
        }
        for child in children.iter_mut() {
            let _ = child.kill();
        }
    };
    // `Builder::spawn`, not `thread::spawn`: the OS can refuse a thread (KI-241), and the
    // children are already running, so a refusal kills and reaps them and is the error.
    let stdin_pipe = children[0].stdin.take();
    let stdout_pipe = children.last_mut().and_then(|child| child.stdout.take());
    let stderr_pipes: Vec<Option<std::process::ChildStderr>> = children
        .iter_mut()
        .map(|child| child.stderr.take())
        .collect();
    let started_threads = (|| {
        let writer = match (stdin_pipe, stdin_bytes) {
            (Some(mut pipe), Some(bytes)) => {
                Some(std::thread::Builder::new().spawn(move || {
                    // EPIPE from a child that exits early just ends the write
                    let _ = pipe.write_all(&bytes);
                })?)
            }
            _ => None,
        };
        let drain = |pipe: Option<Box<dyn Read + Send>>| {
            std::thread::Builder::new().spawn(move || {
                let mut buffer = Vec::new();
                if let Some(mut reader) = pipe {
                    let _ = reader.read_to_end(&mut buffer);
                }
                buffer
            })
        };
        let stdout_reader = drain(stdout_pipe.map(|pipe| Box::new(pipe) as Box<dyn Read + Send>))?;
        let stderr_readers = stderr_pipes
            .into_iter()
            .map(|pipe| drain(pipe.map(|pipe| Box::new(pipe) as Box<dyn Read + Send>)))
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok::<_, std::io::Error>((writer, stdout_reader, stderr_readers))
    })();
    let (writer, stdout_reader, stderr_readers) = match started_threads {
        Ok(threads) => threads,
        Err(error) => {
            stop_children(&mut children);
            for child in &mut children {
                let _ = child.wait();
            }
            return Err(error);
        }
    };
    let deadline = timeout.map(|limit| std::time::Instant::now() + limit);
    let mut stop = None;
    let mut statuses: Vec<Option<std::process::ExitStatus>> = vec![None; children.len()];
    loop {
        for (child, status) in children.iter_mut().zip(statuses.iter_mut()) {
            if status.is_none() {
                *status = child.try_wait()?;
            }
        }
        if statuses.iter().all(Option::is_some) {
            break;
        }
        stop = os_cmd_stop(deadline, killed);
        if stop.is_some() {
            stop_children(&mut children);
            for (child, status) in children.iter_mut().zip(statuses.iter_mut()) {
                if status.is_none() {
                    *status = Some(child.wait()?);
                }
            }
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let stdout_bytes = stdout_reader.join().unwrap_or_default();
    let stderrs = stderr_readers
        .into_iter()
        .map(|reader| reader.join().unwrap_or_default())
        .collect();
    Ok(StagesRun {
        statuses: statuses.into_iter().flatten().collect(),
        stdout: stdout_bytes,
        stderrs,
        stop,
    })
}

/// `(%halt code)` — terminate the process immediately with `code`, which must be a
/// POSIX exit status (0–255).
///
/// Anything outside that range is a **clean catchable error**, not a silent
/// truncation: `code as i32` turned `(%halt 4294967296)` into `exit(0)`, so a script
/// reporting failure reported success instead — the worst possible way for this to be
/// wrong, since every caller (CI, a shell, a supervisor) trusts the status.
pub(super) fn halt_builtin(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let code = expect_int(heap, "%halt", arg(args, 0))?;
    if !(0..=255).contains(&code) {
        return Err(
            LispError::runtime(format!("%halt: exit code {code} is out of range (0-255)"))
                .with_hint("a POSIX exit status is a single byte; pick a code in 0-255"),
        );
    }
    crate::cli_support::exit(code as i32);
}

// ---- interrupt (SIGINT) -----------------------------------------------------
// A REPL has to survive Ctrl-C. The default SIGINT disposition terminates the
// runtime, which at a prompt means losing the whole live image — every definition,
// every spawned process — in order to interrupt one runaway expression.
//
// Signal handling is mechanism Brood cannot express, so the kernel offers the
// smallest seam that makes it expressible and nothing more: a handler that only
// *records* that a request arrived, plus a read-and-clear accessor. Every policy
// question — who gets interrupted, what it costs, when to give up — stays in Brood
// (`std/tool/repl.blsp` runs each eval in a spawned process and `(exit pid :kill)`s
// it when the flag comes up), which is the whole point of ADR-006.
//
// Installed only on request, never by default: `brood script.blsp` must keep dying
// on Ctrl-C like any other Unix program, and a library embedding the interpreter
// must not have its host's signal disposition rewritten out from under it.

#[cfg(unix)]
static INTERRUPT_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The SIGINT handler. Runs on whichever scheduler thread the kernel picks, so it
/// does the only thing that is async-signal-safe: one relaxed atomic store. No
/// allocation, no locks, no I/O, no heap access.
#[cfg(unix)]
extern "C" fn brood_handle_sigint(_signum: libc::c_int) {
    INTERRUPT_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// `(%install-interrupt-handler)` — take over SIGINT so Ctrl-C sets a flag instead
/// of killing the runtime. Returns true when a handler was installed (false on a
/// platform without Unix signals, where the caller should keep its old behaviour).
/// Idempotent, and clears any pending flag so a stale interrupt can't fire into the
/// next thing that polls.
pub(super) fn install_interrupt_handler(_: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    #[cfg(unix)]
    {
        INTERRUPT_REQUESTED.store(false, std::sync::atomic::Ordering::Relaxed);
        // Via an explicit fn *pointer*: casting a fn *item* straight to an integer is
        // what `function_casts_as_integer` warns about.
        let handler: extern "C" fn(libc::c_int) = brood_handle_sigint;
        // SAFETY: the handler is a `'static` function that only does a relaxed atomic store,
        // which is async-signal-safe.
        unsafe {
            libc::signal(libc::SIGINT, handler as usize as libc::sighandler_t);
        }
        Ok(Value::boolean(true))
    }
    #[cfg(not(unix))]
    {
        Ok(Value::boolean(false))
    }
}

/// `(%restore-interrupt-handler)` — restore the default SIGINT disposition (Ctrl-C
/// terminates the runtime again) and clear any pending flag. The uninstall half of
/// `%install-interrupt-handler`, for a *transient* REPL inside a longer run — a
/// script that drops into `pry` must get its normal Ctrl-C back when the pry exits,
/// or every later Ctrl-C sets a flag nobody polls and the script becomes
/// uninterruptible. Returns true when restored (false with no Unix signals).
pub(super) fn restore_interrupt_handler(_: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    #[cfg(unix)]
    {
        // SAFETY: setting the default disposition installs no code of ours.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
        }
        INTERRUPT_REQUESTED.store(false, std::sync::atomic::Ordering::Relaxed);
        Ok(Value::boolean(true))
    }
    #[cfg(not(unix))]
    {
        Ok(Value::boolean(false))
    }
}

/// `(%interrupt-taken?)` — true if an interrupt has arrived since the last call,
/// **clearing** it. Read-and-clear (rather than a plain read plus a separate reset)
/// so two pollers can never both act on one Ctrl-C.
pub(super) fn interrupt_taken(_: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    #[cfg(unix)]
    {
        Ok(Value::boolean(
            INTERRUPT_REQUESTED.swap(false, std::sync::atomic::Ordering::Relaxed),
        ))
    }
    #[cfg(not(unix))]
    {
        Ok(Value::boolean(false))
    }
}

// A long-running program has to stop cleanly when its supervisor (systemd, a container
// runtime, a shell's `kill`) asks it to, and that request arrives as SIGTERM. The
// interrupt seam above is a flag a poller reads; a shutdown wants a MESSAGE, so the
// process that owns the shutdown can sit in `receive` like any other process (ADR-435).
//
// A signal handler can do almost nothing safely, and delivering to a mailbox locks. So
// the handler writes the signal number to a self-pipe — `write` is async-signal-safe —
// and one non-worker thread reads the pipe and delivers `[:signal sig]` to whoever
// trapped it (ADR-059's blocking-work-delivers-to-a-mailbox rule). Policy — what a
// shutdown stops, in what order — is Brood (`std/proc/application.blsp`).

/// The signals a Brood process may trap, by the keyword it names them with.
#[cfg(unix)]
const TRAPPABLE_SIGNALS: [(&str, libc::c_int); 5] = [
    ("term", libc::SIGTERM),
    ("int", libc::SIGINT),
    ("hup", libc::SIGHUP),
    // job control, for a full-screen terminal app that must give the terminal back before it
    // stops and repaint after it continues (ADR-586)
    ("tstp", libc::SIGTSTP),
    ("cont", libc::SIGCONT),
];

/// One trappable signal's trap.
#[cfg(unix)]
struct Trap {
    /// The pid its `[:signal sig]` goes to; 0 = not trapped.
    subscriber: u64,
    /// What the signal did before it was trapped — `SIG_DFL`, the `SIG_IGN` a `nohup`
    /// leaves on SIGHUP, the REPL's Ctrl-C handler — put back when the trap is lifted or
    /// its subscriber has exited.
    prior: Option<libc::sigaction>,
    /// Whether a signal has been handed to the subscriber since it trapped it.
    delivered: bool,
}

#[cfg(unix)]
impl Trap {
    /// Lift the trap: no subscriber, and the signal does what it did before.
    fn lift(&mut self, signum: libc::c_int) {
        self.subscriber = 0;
        if let Some(action) = self.prior.take() {
            // SAFETY: `action` is the `sigaction` the kernel returned when the trap was set,
            // so it names a disposition that was valid then; the old-action pointer is null.
            unsafe {
                libc::sigaction(signum, &action, std::ptr::null_mut());
            }
        }
    }
}

/// Each trappable signal's trap, by its index in [`TRAPPABLE_SIGNALS`]. The handler never
/// reads it (it only writes the pipe), so a lock is safe, and it orders a trap against the
/// reader thread lifting one.
#[cfg(unix)]
static SIGNAL_TRAPS: std::sync::Mutex<[Trap; 5]> = std::sync::Mutex::new(
    [const {
        Trap {
            subscriber: 0,
            prior: None,
            delivered: false,
        }
    }; 5],
);

#[cfg(unix)]
fn signal_traps() -> std::sync::MutexGuard<'static, [Trap; 5]> {
    SIGNAL_TRAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The self-pipe's write end, or -1 before the first trap.
#[cfg(unix)]
static SIGNAL_PIPE_WRITE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// The pipe and its reader thread, made once; an error says why the OS refused either.
#[cfg(unix)]
static SIGNAL_PIPE: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

/// The handler for a trapped signal: one `write` of the signal number, nothing else.
#[cfg(unix)]
extern "C" fn brood_forward_signal(signum: libc::c_int) {
    let fd = SIGNAL_PIPE_WRITE.load(std::sync::atomic::Ordering::Relaxed);
    if fd >= 0 {
        let byte = signum as u8;
        // SAFETY: `write` is async-signal-safe; one byte from a live stack local. The write
        // end is never closed once published, so `fd` is still the pipe.
        unsafe {
            libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

/// Create the self-pipe and start the thread that turns its bytes into messages.
#[cfg(unix)]
fn start_signal_pipe() -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let mut fds = [0 as libc::c_int; 2];
    // `pipe` then `FD_CLOEXEC`, not `pipe2`: macOS has no `pipe2`. The window between the
    // two only lets a child spawned at that instant inherit two idle descriptors.
    // SAFETY: `pipe` writes two descriptors into `fds`, a live array of two.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    for fd in fds {
        // SAFETY: `fd` is a descriptor `pipe` just returned, owned here.
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    let [read_fd, write_fd] = fds;
    let reader = crate::process::reserve_io_thread("brood-signals").map_err(|e| e.to_string())?;
    SIGNAL_PIPE_WRITE.store(write_fd, Ordering::Relaxed);
    reader.run(move || {
        loop {
            let mut byte = 0u8;
            // SAFETY: reads at most one byte into a live stack local; `read_fd` is the pipe's
            // read end, owned by this thread and never closed.
            let read = unsafe { libc::read(read_fd, &mut byte as *mut u8 as *mut libc::c_void, 1) };
            if read < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            if read <= 0 {
                return;
            }
            let signum = byte as libc::c_int;
            let Some(index) = TRAPPABLE_SIGNALS.iter().position(|(_, s)| *s == signum) else {
                continue;
            };
            let mut traps = signal_traps();
            let subscriber = traps[index].subscriber;
            // A SECOND SIGTERM or SIGHUP while trapped is the default action: the first was
            // handed over and the program has not ended — a wedged loop, a hook that hangs —
            // and whoever sent it again means it (ADR-586). Ctrl-C and job control repeat.
            let escalate =
                traps[index].delivered && matches!(TRAPPABLE_SIGNALS[index].0, "term" | "hup");
            if subscriber != 0 && crate::process::is_alive(subscriber) && !escalate {
                traps[index].delivered = true;
                crate::process::deliver(
                    subscriber,
                    crate::process::Message::Vector(vec![
                        crate::process::Message::Keyword(value::intern("signal")),
                        crate::process::Message::Keyword(value::intern(TRAPPABLE_SIGNALS[index].0)),
                    ]),
                );
            } else {
                // Nobody is left to act on it (or it is a repeated SIGTERM / SIGHUP): the
                // signal does what it did before it was
                // trapped, so a dead subscriber cannot make the runtime unkillable.
                traps[index].lift(signum);
                drop(traps);
                // SAFETY: `raise` has no memory preconditions; the disposition it triggers is
                // the prior one `lift` just restored.
                unsafe {
                    libc::raise(signum);
                }
            }
        }
    });
    Ok(())
}

/// `(%trap-signal sig pid)` — route signal `sig` to local process `pid` as `[:signal sig]`,
/// or give it back what it did before the trap when `pid` is nil. Returns the previous
/// subscriber.
pub(super) fn trap_signal(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    #[cfg(unix)]
    {
        let name = match arg(args, 0) {
            Value::Keyword(s) => value::symbol_name(s),
            other => {
                return Err(LispError::wrong_type(
                    heap,
                    "%trap-signal",
                    "a signal keyword",
                    other,
                ));
            }
        };
        let Some(index) = TRAPPABLE_SIGNALS
            .iter()
            .position(|(n, _)| *n == name.as_str())
        else {
            return Err(LispError::runtime(format!(
                "%trap-signal: cannot trap :{name} (expected :term, :int, :hup, :tstp or :cont)"
            )));
        };
        let subscriber = match arg(args, 1) {
            Value::Nil => 0,
            Value::Pid { node, id } if crate::dist::is_local(node) => id,
            other => {
                return Err(LispError::wrong_type(
                    heap,
                    "%trap-signal",
                    "a local pid or nil",
                    other,
                ));
            }
        };
        let signum = TRAPPABLE_SIGNALS[index].1;
        if subscriber != 0 {
            SIGNAL_PIPE
                .get_or_init(start_signal_pipe)
                .clone()
                .map_err(|why| {
                    LispError::runtime(format!("%trap-signal: no signal pipe: {why}"))
                })?;
        }
        let mut traps = signal_traps();
        let trap = &mut traps[index];
        let previous = trap.subscriber;
        if subscriber == 0 {
            trap.lift(signum);
        } else {
            trap.subscriber = subscriber;
            trap.delivered = false;
            // Installed on every trap (something may have replaced the handler since), but
            // the disposition to restore is the one from before the FIRST trap.
            // SAFETY: `sigaction` is plain data, so zeroed structs are valid; the handler is
            // a `'static` function that only calls the async-signal-safe `write`; both
            // pointers are live locals for the call.
            unsafe {
                let handler: extern "C" fn(libc::c_int) = brood_forward_signal;
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handler as usize as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                let mut replaced: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signum, &action, &mut replaced) == 0 && trap.prior.is_none() {
                    trap.prior = Some(replaced);
                }
            }
        }
        Ok(if previous == 0 {
            Value::nil()
        } else {
            crate::process::pid_value(previous)
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (args, heap);
        Err(LispError::runtime(
            "%trap-signal: this platform has no Unix signals",
        ))
    }
}

/// `(run-process prog args)` — run external program `prog` with `args` (a list or
/// vector of strings), inheriting stdout/stderr, and return its exit code as an integer
/// (-1 if killed by a signal). The Emacs `call-process` analogue: the general
/// subprocess mechanism (used by the project scaffolder's `git init`).
///
/// **stdin is `/dev/null`, deliberately** (KI-97). `Command::status()` inherits all three
/// streams, and an inherited stdin is an unbounded, *uncatchable* block on a scheduler
/// worker: a child that reads it — `git` hitting a credential prompt is the realistic
/// case, and `std/tool/workspace.blsp` runs `git` across sibling repos — waits forever on
/// a terminal nobody is typing at. The scheduler cannot preempt a thread parked in a
/// syscall (ADR-059), so a handful of those wedge the whole ~nproc pool, and no timeout
/// or `try` can recover them. With `/dev/null` the child reads EOF and fails fast, which
/// is a diagnosable error instead of a hung runtime.
///
/// This also matches the analogue rather than departing from it: Emacs `call-process`
/// takes an INFILE and uses `/dev/null` when it is nil. A genuinely interactive child
/// needs a different primitive (one that does not run on a worker), not this one.
pub(super) fn run_process(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let prog = expect_string(heap, "os/run-process", arg(args, 0))?;
    let argv = string_arguments(heap, "os/run-process", arg(args, 1))?;
    // a responsive process is told it waited, or refused the wait (ADR-517)
    let blocking = crate::process::responsive::enter_blocking(heap, "run-process", || {
        crate::process::responsive::command_detail(&prog, &argv)
    })?;
    let status = {
        // The child holds this worker until it ends: out of the pool meanwhile, so what is
        // queued behind it runs elsewhere (KI-450).
        let _out_of_pool = crate::process::dirty_block();
        crate::host::subprocess::program::command(&prog, None, &[]).and_then(|mut command| {
            let status = command
                .args(&argv)
                .stdin(std::process::Stdio::null())
                .status();
            // An executable file with no `#!` line is a shell script: `std` starts this child
            // with `posix_spawn`, which answers ENOEXEC where `execvp` ran it as `/bin/sh
            // FILE ARGUMENTS…`; so that is done here (as `launch` does for a pipe child).
            #[cfg(unix)]
            if let Err(error) = &status
                && error.raw_os_error() == Some(libc::ENOEXEC)
            {
                return std::process::Command::new("/bin/sh")
                    .arg(command.get_program())
                    .args(&argv)
                    .stdin(std::process::Stdio::null())
                    .status();
            }
            status
        })
    };
    if let Some(call) = blocking {
        call.report(heap);
    }
    match status {
        Ok(status) => Ok(Value::int(status.code().unwrap_or(-1) as i64)),
        Err(error) => Err(not_started("os/run-process", &prog, &error)),
    }
}

/// The items of `list` as a program's arguments; `who` names the caller in the error.
fn string_arguments(heap: &Heap, who: &str, list: Value) -> Result<Vec<String>, LispError> {
    heap.seq_items(list)?
        .into_iter()
        .map(|item| match item {
            Value::Str(id) => Ok(heap.string(id).to_string()),
            _ => Err(LispError::type_err(format!(
                "{who}: arguments must be strings"
            ))),
        })
        .collect()
}

/// The error for a program that could not be started.
fn not_started(who: &str, prog: &str, error: &std::io::Error) -> LispError {
    LispError::runtime(format!("{who}: {prog}: {error}"))
        .with_code(crate::error::error_codes::SUBPROCESS_FAILED)
        .with_hint("check that the program is on PATH and the args are well-formed")
}

/// `(%exec prog args)` — replace this process with `prog` (`os/exec`, ADR-980). Returns only by
/// raising. Windows has no exec: there the program runs as a child, and this process ends with
/// its exit code.
pub(super) fn exec(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let prog = expect_string(heap, "os/exec", arg(args, 0))?;
    let argv = string_arguments(heap, "os/exec", arg(args, 1))?;
    let mut command = crate::host::subprocess::program::command(&prog, None, &[])
        .map_err(|error| not_started("os/exec", &prog, &error))?;
    command.args(&argv);
    use std::io::Write;
    // Output still buffered here would be lost with this process's memory.
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(not_started("os/exec", &prog, &command.exec()))
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => Err(not_started("os/exec", &prog, &error)),
    }
}

// ---------- time ----------

/// `(%now)` — wall-clock milliseconds since the Unix epoch, as an integer.
/// Subtract two readings to measure elapsed time (see `std/tool/test.blsp`).
pub(super) fn now(_: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    let ms = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Ok(Value::int(ms))
}

/// `(now-ns)` — wall-clock nanoseconds since the Unix epoch, as an integer.
/// The fine-grained partner to `now`; subtract two readings to time sub-
/// millisecond work that `now`'s resolution would round to zero. (i64
/// nanoseconds since 1970 stays in range until the year 2262.)
pub(super) fn now_ns(_: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    let ns = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    Ok(Value::int(ns))
}
