//! **A deep recursion ends on one core too** (KI-508).
//!
//! A recursion of plain integers is compiled to a worker that recurses on the native stack. When
//! that runs out, the function moves to the code that recurses on the heap, and is compiled again.
//! The compiler thread answered with the code it had already made, the worker: each further level
//! was then one more dive to the end of the native stack. With cores to spare the interpreter went
//! on while the compiler answered and was often done first; on one core it never was.
#![cfg(target_os = "linux")]

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// It takes 0.3 s; with the worker handed back it had not ended after 20 s.
const LIMIT: Duration = Duration::from_secs(60);

#[test]
fn a_deep_integer_recursion_finishes_on_one_core() {
    let script = std::env::temp_dir().join(format!("brood-one-core-{}.blsp", std::process::id()));
    std::fs::write(
        &script,
        "(defn levels (n) (if (= n 0) 0 (+ 1 (levels (- n 1)))))\n\
         (io/puts (levels 2000000))\n",
    )
    .expect("write the script");
    let mut command = Command::new(env!("CARGO_BIN_EXE_brood"));
    command.arg(&script).stdout(Stdio::piped());
    // SAFETY: the closure runs in the forked child and only makes two system calls.
    unsafe {
        command.pre_exec(|| {
            let mut cores: libc::cpu_set_t = std::mem::zeroed();
            let size = std::mem::size_of::<libc::cpu_set_t>();
            if libc::sched_getaffinity(0, size, &mut cores) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let allowed =
                (0..libc::CPU_SETSIZE as usize).find(|core| libc::CPU_ISSET(*core, &cores));
            let mut one: libc::cpu_set_t = std::mem::zeroed();
            libc::CPU_SET(allowed.unwrap_or(0), &mut one);
            if libc::sched_setaffinity(0, size, &one) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().expect("run brood");
    let started = Instant::now();
    while child.try_wait().expect("look at brood").is_none() {
        if started.elapsed() > LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&script);
            panic!("2 000 000 levels were not done in {LIMIT:?} on one core");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().expect("its output");
    let _ = std::fs::remove_file(&script);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "2000000\n");
}
