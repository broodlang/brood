//! End-to-end distributed-node test: two real `brood` runtimes (separate OS
//! processes) connect over loopback TCP and message each other.
//!
//! Proves the full slice-1 path: node naming + cookie handshake (`node/start` /
//! `connect`), bootstrapping a peer by registered name (`{:name :node}`), and —
//! the payoff — addressing the **remote pid** the peer replies with directly,
//! location-transparently. Symbols/pids cross the wire by name and re-intern on
//! the far side (separate interners).

use std::io::Read;
use std::net::TcpStream;
use std::time::{Duration, Instant};

mod support;
use support::*;

#[test]
fn two_nodes_connect_and_message() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Node A: register an `:echo` server that replies `[:pong (self)]` to whoever
    // sends it `[:hi from]` or `[:ping from]`. Loops forever (the harness kills it).
    let server = format!(
        r#"
(proc/register :echo (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:hi from]   (do (send from [:pong (self)]) (serve)))
    ([:ping from] (do (send from [:pong (self)]) (serve)))
    (_ (serve))))
(serve)
"#
    );

    // Node B: connect to A, reach `:echo` by registered name, then address the
    // remote pid it replies with *directly* (location transparency).
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :echo :node :a@127.0.0.1}} [:hi (self)])
(def remote (receive ([:pong p] p) (after 30000 (throw "no reply by name"))))
(when (not (pid? remote)) (throw "reply was not a pid"))
(send remote [:ping (self)])
(receive ([:pong _] (io/puts "ROUNDTRIP-OK")) (after 30000 (throw "no reply by pid")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    // Tear the server down regardless of the assertion outcome.
    let _ = a.kill();
    let _ = a.wait(); // reap, so the test doesn't leave a zombie
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("ROUNDTRIP-OK"),
        "client failed.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// A record crosses a node link as a record (ADR-542): the far runtime gets the same kind,
/// with its id re-interned by name, `=` to one it builds itself, and echoes it back intact.
/// Before protocol v12 the wire codec had no record tag.
#[test]
fn a_record_crosses_a_node_link_as_a_record() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-rec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();
    let server = format!(
        r#"
(defrecord point (x y))
(proc/register :rec (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:rec from r] (do (send from [:back (record? r) (record-id r) (= r (point 1 2)) r]) (serve)))
    (_ (serve))))
(serve)
"#
    );
    let client = format!(
        r#"
(defrecord point (x y))
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :rec :node :a@127.0.0.1}} [:rec (self) (point 1 2)])
(receive
  ([:back is-record id same r]
    (do (when (not (and is-record (= id :point) same (record? r) (= r (point 1 2))))
          (throw (str "record mangled in transit: " (pr-str [is-record id same r]))))
        (io/puts "RECORD-OK")))
  (after 30000 (throw "no reply")))
"#
    );
    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("RECORD-OK"),
        "client failed.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// A large bytes value sent again and again crosses a link whole once and by digest after
/// (ADR-695) — what a thin client's frames holding a picture are. Three sends of one value
/// and one of another, each echoed back (so both directions dedup), all arrive intact.
#[test]
fn a_large_bytes_value_sent_repeatedly_arrives_intact_every_time() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-bytes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();
    let server = format!(
        r#"
(proc/register :mirror (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:bytes from b] (do (send from [:back b]) (serve)))
    (_ (serve))))
(serve)
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(def page (bytes/append (string/repeat "picture!" 8000)))
(def other (bytes/append (string/repeat "another." 9000)))
(defn round (b)
  (send {{:name :mirror :node :a@127.0.0.1}} [:bytes (self) b])
  (receive
    ([:back got] (when (not (= got b)) (throw "bytes mangled in transit")))
    (after 30000 (throw "no reply"))))
(round page)
(round page)
(round other)
(round page)
(io/puts "SHARED-BYTES-OK")
"#
    );
    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("SHARED-BYTES-OK"),
        "client failed.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// A **clean** peer exit (process returns → OS closes the socket) fires
/// `[:nodedown]` on the survivor **promptly** — via the reader's socket-EOF path,
/// not the ~6s heartbeat timeout — and drops the peer from `(node/list)`.
///
/// Regression guard for a misdiagnosed report ("clean disconnects are not detected
/// until heartbeat timeout"): in fact the kernel has detected clean close since
/// the reader's `drop_link`-on-EOF landed (2026-05-28). The survivor's
/// `(after 5000 …)` cap is *below* the 6s heartbeat window, so reaching the
/// `[:nodedown]` clause proves close-detection rather than heartbeat liveness.
/// (The dialer-watches-acceptor direction; the symmetric case works the same.)
#[test]
fn clean_peer_exit_fires_nodedown_promptly() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-nodedown-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Node B: come up, **wait until A has actually linked in** (not a blind timer —
    // under load A's startup can outlast any fixed sleep, which would close B's
    // listener before A connects and flake with ECONNREFUSED), give A a beat to
    // finish `node/monitor`, then *return* — a clean exit that closes the socket
    // (the `/quit` path, not a `kill`). Same `wait-link` coordination the
    // `node/disconnect` test below uses.
    let quitter = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(defn wait-link () (if (empty? (node/list)) (do (proc/sleep 25) (wait-link)) (first (node/list))))
(wait-link)
(proc/sleep 200)
"#
    );

    // Node A: connect, monitor B by the authoritative name `connect` returns, then
    // wait for `[:nodedown]`. B exits ~1.5s in; nodedown must arrive well under the
    // 5s cap (which is itself under the 6s heartbeat) — and `(node/list)` must prune.
    let watcher = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(def peer (node/connect "b@127.0.0.1:{port_b}"))
(node/monitor peer)
(receive
  ([:nodedown p]
    (if (empty? (node/list))
      (io/puts "NODEDOWN-OK " p)
      (io/puts "NODEDOWN-BUT-NODES-NOT-PRUNED " (node/list))))
  (after 5000 (io/puts "TIMEOUT-no-nodedown " (node/list))))
"#
    );

    let mut b = spawn_brood(&dir, "quitter.blsp", &quitter);
    wait_until_listening(port_b);
    let a = spawn_brood(&dir, "watcher.blsp", &watcher);

    let out = a.wait_with_output().expect("watcher finished");
    let _ = b.kill(); // already exited cleanly; reap defensively
    // B's own output on the failure path: A exiting early (rather than on its 5 s guard) means
    // `connect` or `node/start` failed, and whether B was healthy is then the first question.
    let b_err = b
        .wait_with_output()
        .map_or_default(|output| String::from_utf8_lossy_owned(output.stderr));
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("NODEDOWN-OK"),
        "expected prompt nodedown + pruned (node/list) on a clean peer exit.\n\
         --- A stdout ---\n{stdout}\n--- A stderr ---\n{stderr}\n--- B stderr ---\n{b_err}"
    );
}

/// `(node/disconnect name)` tears the link down *deliberately* while **both** nodes
/// stay up — the capability a clean process-exit can't provide (a server dropping
/// one client, or a node leaving a cluster). The dialer disconnects; it sees
/// `[:nodedown]` + a pruned `(node/list)` synchronously, and the *acceptor* — still
/// running, blocked in `receive` — sees its own `[:nodedown]` via socket EOF.
/// (connect-test had to hand-roll an app-level
/// `[:bye]` for want of this.)
#[test]
fn disconnect_drops_a_peer_link_while_both_nodes_stay_up() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-disconnect-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Node B: come up and *stay* up — monitor whoever links in, then block in
    // `receive` awaiting its `[:nodedown]`. It never exits on its own; only A's
    // `node/disconnect` ends the link, so reaching the `B-NODEDOWN` clause proves the
    // socket was closed deliberately (not by B exiting).
    let server = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(defn wait-link () (if (empty? (node/list)) (do (proc/sleep 50) (wait-link)) (first (node/list))))
(node/monitor (wait-link))
(receive
  ([:nodedown p] (io/puts "B-NODEDOWN " p " " (node/list)))
  (after 5000 (io/puts "B-TIMEOUT " (node/list))))
"#
    );

    // Node A: connect, monitor B, give B a moment to notice + monitor us back,
    // then `node/disconnect`. Assert the return value, the local nodedown, the pruned
    // list, and that disconnecting an unknown node is a no-op returning false.
    let client = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(def peer (node/connect "b@127.0.0.1:{port_b}"))
(node/monitor peer)
(proc/sleep 400)
(if (node/disconnect peer) (io/puts "RETURNED-TRUE") (io/puts "RETURNED-FALSE"))
(receive
  ([:nodedown p] (if (empty? (node/list)) (io/puts "A-NODEDOWN-OK " p) (io/puts "A-NODES-NOT-PRUNED " (node/list))))
  (after 5000 (io/puts "A-TIMEOUT " (node/list))))
(if (node/disconnect :ghost@nowhere) (io/puts "GHOST-TRUE") (io/puts "GHOST-FALSE"))
"#
    );

    let b = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_b);
    let a = spawn_brood(&dir, "client.blsp", &client);

    let out = a.wait_with_output().expect("client finished");
    let b_out = b.wait_with_output().expect("server finished");
    let _ = std::fs::remove_dir_all(&dir);

    let a_stdout = String::from_utf8_lossy(&out.stdout);
    let a_stderr = String::from_utf8_lossy(&out.stderr);
    let b_stdout = String::from_utf8_lossy(&b_out.stdout);
    assert!(
        out.status.success()
            && a_stdout.contains("RETURNED-TRUE")
            && a_stdout.contains("A-NODEDOWN-OK")
            && a_stdout.contains("GHOST-FALSE"),
        "client side of disconnect.\n--- a stdout ---\n{a_stdout}\n--- a stderr ---\n{a_stderr}"
    );
    assert!(
        b_stdout.contains("B-NODEDOWN"),
        "the still-running peer must see its own nodedown via socket EOF.\n--- b stdout ---\n{b_stdout}"
    );
}

/// Wait until a Unix socket file appears (the peer's listener is bound), or panic
/// after ~20s — the name-addressed analogue of [`wait_until_listening`].
fn wait_until_socket(path: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if path.exists() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("node socket never appeared at {}", path.display());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Two local nodes connect **by name** over a Unix-domain socket — no port, no
/// explicit cookie. Proves the name-addressed transport + the auto-generated
/// shared cookie file end-to-end (ADR-068): both children share one sandboxed
/// `$HOME`, so `(node/cookie)` mints the secret once and the second reads it back.
#[test]
fn two_unix_nodes_connect_by_name_and_message() {
    let home = std::env::temp_dir().join(format!("brood-unix-{}", std::process::id()));
    let run = home.join("run");
    let cfg = home.join(".config");
    std::fs::create_dir_all(&run).unwrap();
    let env: Vec<(&str, &str)> = vec![
        ("HOME", home.to_str().unwrap()),
        ("XDG_CONFIG_HOME", cfg.to_str().unwrap()),
        ("XDG_RUNTIME_DIR", run.to_str().unwrap()),
    ];

    let server = r#"
(proc/register :echo (self))
(node/start :ua)
(defn serve ()
  (receive
    ([:hi from] (do (send from [:pong (self)]) (serve)))
    (_ (serve))))
(serve)
"#;
    let client = r#"
(node/start :ub)
;; connect returns the peer's authoritative name@host (ADR-073) — address by it.
(def peer (node/connect "ua"))
(send {:name :echo :node peer} [:hi (self)])
(def remote (receive ([:pong p] p) (after 30000 (throw "no reply by name"))))
(when (not (pid? remote)) (throw "reply was not a pid"))
(send remote [:hi (self)])
(receive ([:pong _] (io/puts "UNIX-ROUNDTRIP-OK")) (after 30000 (throw "no reply by pid")))
"#;

    let mut a = spawn_brood_env(&home, "userver.blsp", server, &env);
    wait_until_socket(&run.join("brood").join("ua.sock"));
    let b = spawn_brood_env(&home, "uclient.blsp", client, &env);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&home);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("UNIX-ROUNDTRIP-OK"),
        "unix client failed.\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// A mismatched cookie is rejected over the Unix transport: the HMAC handshake
/// fails (the same `PermissionDenied` path as TCP) and `connect` raises. Each
/// side pins a distinct `$BROOD_COOKIE`, so the file fallback is bypassed.
#[test]
fn wrong_cookie_rejected_over_unix() {
    let home = std::env::temp_dir().join(format!("brood-unix-bad-{}", std::process::id()));
    let run = home.join("run");
    std::fs::create_dir_all(&run).unwrap();
    let run_s = run.to_str().unwrap();
    let home_s = home.to_str().unwrap();
    let env_a: Vec<(&str, &str)> = vec![
        ("XDG_RUNTIME_DIR", run_s),
        ("HOME", home_s),
        ("BROOD_COOKIE", "alpha-cookie-test-16+"),
    ];
    let env_b: Vec<(&str, &str)> = vec![
        ("XDG_RUNTIME_DIR", run_s),
        ("HOME", home_s),
        ("BROOD_COOKIE", "beta-cookie-test-16+"),
    ];

    let server = r#"
(proc/register :echo (self))
(node/start :uc)
(defn serve () (receive (_ (serve))))
(serve)
"#;
    // A wrong cookie → handshake MAC mismatch → connect raises → we print REJECTED.
    let client = r#"
(node/start :ud)
(try (do (node/connect "uc") (io/puts "UNEXPECTED-CONNECT"))
     (catch _ (io/puts "REJECTED")))
"#;

    let mut a = spawn_brood_env(&home, "bserver.blsp", server, &env_a);
    wait_until_socket(&run.join("brood").join("uc.sock"));
    let b = spawn_brood_env(&home, "bclient.blsp", client, &env_b);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&home);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("REJECTED") && !stdout.contains("UNEXPECTED-CONNECT"),
        "wrong cookie should have been rejected.\n--- stdout ---\n{stdout}"
    );
}

/// The cookie file is auto-generated once (mode `0600`) and reused: two runs in
/// the same sandboxed `$HOME` print the *same* secret (ADR-068).
#[test]
fn cookie_file_autogen_and_reuse() {
    let home = std::env::temp_dir().join(format!("brood-cookie-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let cfg = home.join(".config");
    let env: Vec<(&str, &str)> = vec![
        ("HOME", home.to_str().unwrap()),
        ("XDG_CONFIG_HOME", cfg.to_str().unwrap()),
    ];
    let prog = "(io/puts (node/cookie))";

    let first = spawn_brood_env(&home, "c1.blsp", prog, &env)
        .wait_with_output()
        .unwrap();
    let second = spawn_brood_env(&home, "c2.blsp", prog, &env)
        .wait_with_output()
        .unwrap();
    let s1 = String::from_utf8_lossy(&first.stdout).trim().to_string();
    let s2 = String::from_utf8_lossy(&second.stdout).trim().to_string();

    let cookie_path = home.join(".config").join("brood").join("cookie");
    let permissions = std::fs::metadata(&cookie_path)
        .expect("cookie file exists")
        .permissions();
    let _ = std::fs::remove_dir_all(&home);

    assert_eq!(s1.len(), 64, "cookie should be 32 bytes hex");
    assert_eq!(s1, s2, "second run must reuse the persisted cookie");
    // Owner-only is a Unix mode. Windows has ACLs instead, and the file sits in the
    // per-user profile, so there it is enough that it exists.
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&permissions) & 0o777,
        0o600,
        "cookie file must be owner-only"
    );
    #[cfg(not(unix))]
    let _ = permissions;
}

/// Cross-node closure shipping (ADR-033, the wire codec's `M_CLOSURE` path).
/// The client ships a `(fn (x) (* x n))` to a remote worker, with `n` a free
/// local captured from the surrounding `let`. The worker applies it and sends
/// the result back. Proves the full closure-as-data path end-to-end:
///   - the closure's body forms cross the wire as `Message::List(...)`
///     (S-expressions = data),
///   - the captured local `n` rides along in `captured`,
///   - the closure's free globals (`*`) re-resolve on the receiver against
///     *its* prelude — the module must be loaded on both nodes,
///   - the receiver `f` is called via apply, the result `(* 14 3) = 42`
///     comes back to the client via the pid carried in the request.
#[test]
fn lambda_ships_across_nodes_and_runs() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-fn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Worker on A: receive `[:run f x reply]`, apply `(f x)`, send the result back.
    let server = format!(
        r#"
(proc/register :worker (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:run f x reply] (do (send reply [:result (f x)]) (serve)))
    (_ (serve))))
(serve)
"#
    );

    // Client on B: build a closure capturing `n`, ship it, expect (* 14 3) = 42.
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(let (n 3)
  (send {{:name :worker :node :a@127.0.0.1}} [:run (fn (x) (* x n)) 14 (self)]))
(receive
  ([:result r] (if (= r 42)
                 (io/puts "CROSS-NODE-LAMBDA-OK")
                 (throw (str "expected 42, got " r))))
  (after 30000 (throw "no reply")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("CROSS-NODE-LAMBDA-OK"),
        "client failed.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// Source positions ride along with a closure across the wire. The client
/// ships a closure whose body contains a *quoted* list literal at a known
/// line; the remote evaluates `(form-pos quoted-list)` on its own heap and
/// sends the `[line col]` back. The position the client gets back must be
/// the position from the **client's source**, not nil — proving that
/// `Message::List`'s optional `Pos` trailer survived encoding, the receiver's
/// `from_message` re-stamped it on the rebuilt pair via `heap.set_form_pos`,
/// and `(form-pos …)` could find it on the receiver's heap.
#[test]
fn source_positions_survive_a_cross_node_send() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-pos-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(proc/register :probe (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:run f reply] (do (send reply [:pos (f)]) (serve)))
    (_ (serve))))
(serve)
"#
    );

    // Client: send a closure whose body inspects a quoted list literal. The
    // literal's position was stamped by *our* reader; on the receiver, after
    // round-tripping through the wire, `(form-pos …)` must still return our
    // line/col. The list sits on **line 7** of the rendered source — the
    // leading `r#"\n` is line 1, the four explanatory lines + the `let`
    // header take us through line 6, the `(send …)` line is 7.
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(let (me (self))
  ;; The next line is line 7 in this file — the quoted literal whose position
  ;; must survive across the wire and reach the receiver's `form-pos`.
  (send {{:name :probe :node :a@127.0.0.1}} [:run (fn () (reflect/form-pos '(positioned-marker))) me]))
(receive
  ([:pos p] (io/puts (str "GOT: " p)))
  (after 30000 (throw "no reply from probe")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "client did not finish cleanly.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
    // The literal sits on line 7 of `client.blsp`. If positions crossed the
    // wire the receiver returns `[7 col]`; otherwise `nil`.
    assert!(
        stdout.contains("GOT: [7 "),
        "expected `[7 col]` from the remote (the client-side line of the quoted list survived the wire), got:\n{stdout}"
    );
}

/// A shipped closure's **namespaced** references resolve on the receiver (KI-55).
///
/// Auto-require (ADR-227/229) fires when a form is *compiled*, and a closure that
/// crosses the wire arrives already expanded and resolved — so nothing on the receiver
/// ever infers `math`/`json` from the body, and before this the call died with a bare
/// `unbound symbol: math/sqrt`. The sender now names the modules its body references
/// (`ClosureMsg::modules`, encoded in the `M_CLOSURE` record) and the receiver weaves a
/// `(if (bound? 'probe) nil (require-one 'module))` guard into the rebuilt body for each
/// one it lacks, so the load happens at the closure's own call site.
///
/// Node A deliberately loads **neither** module: it starts, registers, and parks. Two
/// modules in one body, so the dedup/multi path is exercised too, and the quoted
/// `'math/not-a-real-name` proves quoted data does *not* drag a module along (it would
/// otherwise be indistinguishable from a reference).
#[test]
fn a_shipped_closure_requires_its_modules_on_the_receiver() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-mods-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // A: no `require`, no qualified reference of its own — a node that has never heard
    // of `csv` or `json`. It asserts that before the closure arrives. (`encoding` was the
    // probe until `path/temp` started naming it, which puts it on a source boot's chain.)
    //
    // NOT `math`, which this test used until 2026-08-27: `string` reaches `math/max` and
    // `math/->fixed`, so anything that formats a string pulls `math` onto the boot chain and
    // the guard below fired on every run. That is a legitimate module edge, not a bug — but
    // it makes `math` useless as a "node A has never heard of this" probe. The guards are
    // what caught it, which is the reason to keep them: without them the test would still
    // have passed while proving nothing.
    let server = format!(
        r#"
(when (bound? 'csv/encode) (throw "node A already had csv loaded — the test proves nothing"))
(when (bound? 'json/encode) (throw "node A already had json loaded — the test proves nothing"))
(proc/register :calc (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:run f x reply] (do (send reply [:result (f x)]) (serve)))
    (_ (serve))))
(serve)
"#
    );

    // B: ship a closure whose body calls into two modules B has (and A does not).
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :calc :node :a@127.0.0.1}}
  [:run (fn (x) (str (csv/encode [[(str x) "a,b"]]) " " (json/encode {{:q (quote math/not-a-real-name)}}))) 144 (self)])
(receive
  ([:result r] (io/puts (str "GOT: " r)))
  (after 30000 (throw "no reply from calc")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "client did not finish cleanly.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
    assert!(
        stdout.contains(r#"GOT: 144,"a,b" {"q":"math/not-a-real-name"}"#),
        "expected the remote to run the closure against modules it loaded on demand, got:\n\
         --- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// `(node/spawn node expr)` ships a thunk to a peer, where a `:remote-spawn`
/// server (lazily started on first call) `(spawn)`s it locally. End-to-end:
/// the client triggers a remote spawn that captures the client's pid, the
/// spawned process runs on A, sends the client a `[:hello-from-a]` message,
/// the client receives it. Proves the convenience macro and its on-demand
/// server bootstrap.
#[test]
fn remote_spawn_runs_a_thunk_on_a_peer() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-rspawn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Server: enable remote-spawn here (the receiver opts in), then park.
    let server = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(node/serve-spawns)
;; Park forever; the harness kills us.
(receive (after 10000 nil))
"#
    );

    // Client: captures its own pid, asks A to spawn a thunk that messages back.
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(let (me (self))
  (node/spawn :a@127.0.0.1 (send me [:hello-from-a (node/name)])))
(receive
  ([:hello-from-a from] (if (= from :a@127.0.0.1)
                          (io/puts "REMOTE-SPAWN-OK")
                          (throw (str "spawned on wrong node: " from))))
  (after 30000 (throw "no reply from remote-spawn")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("REMOTE-SPAWN-OK"),
        "client failed.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// Distributed pid monitor: A registers a worker pid, B `(monitor)`s it, A's
/// worker exits cleanly, B receives `[:down mref pid reason]` on its mailbox.
/// Verifies the full cross-node monitor path: the `Frame::Monitor` register
/// on A's side reuses the same `add_monitor` core the local monitor uses; A's
/// `deregister` fires the `Remote` watcher; the `[:down …]` rides back as a
/// dedicated `Frame::Down` (KI-96) and lands in B's mailbox.
#[test]
fn cross_node_pid_monitor_fires_down() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-mon-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Server on A: a `:work-bootstrap` registered name that, on `[:hello from]`,
    // spawns a worker which (a) replies its own pid back, (b) parks until it
    // gets `:stop`. The bootstrap step is how the client gets a remote pid to
    // pass to `monitor` — monitors take a pid, not a name.
    let server = format!(
        r#"
(defn worker (parent)
  (do (send parent [:my-pid (self)])
      (receive (:stop nil) (_ nil))))
(proc/register :work-bootstrap (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive
  ([:hello from] (spawn (worker from)))
  (after 10000 nil))
;; Park to keep the link alive past the monitor + down delivery.
(receive (after 10000 nil))
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :work-bootstrap :node :a@127.0.0.1}} [:hello (self)])
(def remote-pid (receive ([:my-pid p] p) (after 30000 (throw "no pid reply"))))
(def m (monitor remote-pid))
(send remote-pid :stop)
(receive
  ([:down mref pid reason]
    (if (and (= mref m) (pid? pid))
      (io/puts "DOWN-OK")
      (throw (str "wrong down: " mref " " pid " " reason))))
  (after 30000 (throw "no :down message")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("DOWN-OK"),
        "client failed.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{stderr}\n--- server stderr ---\n{a_err}"
    );
}

/// Net-split fires a `:noconnection` on a remote monitor. B monitors A's
/// worker, A dies (the test kills it), B's pending remote monitor fires
/// `[:down mref pid :noconnection]` via `handle_node_down`. Proves the
/// sender-side `PENDING_REMOTE` table is wired and dropped on node-down —
/// without it, B's watcher would silently never hear about A's disappearance.
#[test]
fn remote_monitor_fires_noconnection_on_node_down() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-noconn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Server on A: spawns a worker, sends its pid back to the requesting
    // client, then parks. The whole runtime gets killed externally — that's
    // the "node down" trigger.
    let server = format!(
        r#"
(defn worker (parent)
  (do (send parent [:my-pid (self)])
      (receive (after 60000 nil))))
(proc/register :work-bootstrap (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive
  ([:hello from] (spawn (worker from)))
  (after 10000 nil))
(receive (after 60000 nil))
"#
    );

    // Client: get the remote pid, monitor it, kill A, expect :noconnection.
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :work-bootstrap :node :a@127.0.0.1}} [:hello (self)])
(def remote-pid (receive ([:my-pid p] p) (after 30000 (throw "no pid reply"))))
(def m (monitor remote-pid))
;; Tell the parent harness we're armed; the harness will kill A. We can't
;; kill A from inside the language, so we wait a beat and the harness sends
;; SIGKILL to A externally.
(io/puts "ARMED")
(receive
  ([:down mref pid reason]
    (if (and (= mref m) (= reason :noconnection))
      (io/puts "NOCONNECTION-OK")
      (throw (str "wrong down on netsplit: mref=" mref " reason=" reason))))
  (after 10000 (throw "no :noconnection within 10s")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let mut b = spawn_brood(&dir, "client.blsp", &client);

    // Wait for the client to print ARMED (its monitor is in place), then
    // kill A. We read B's stdout line-by-line to detect the marker.
    let mut b_stdout = b.stdout.take().expect("client stdout");
    let mut buf = Vec::new();
    let mut armed = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !armed {
        let mut chunk = [0u8; 256];
        match b_stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&buf).contains("ARMED") {
                    armed = true;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        armed,
        "client never reached ARMED — monitor wasn't set up. partial stdout:\n{}",
        String::from_utf8_lossy(&buf)
    );

    // Trigger the net-split.
    let _ = a.kill();
    let _ = a.wait();

    // Drain the rest of B's stdout (it should print NOCONNECTION-OK).
    let _ = b_stdout.read_to_end(&mut buf);
    let status = b.wait().expect("client finished");
    let mut b_err = String::new();
    if let Some(mut e) = b.stderr.take() {
        let _ = e.read_to_string(&mut b_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&buf);
    assert!(
        status.success() && stdout.contains("NOCONNECTION-OK"),
        "client did not see :noconnection.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{b_err}"
    );
}

/// KI-96: a delivered remote monitor is a *finished* one-shot. B monitors A's
/// worker, the worker dies, B receives the DOWN — then the link to A drops.
/// Pre-fix, B's `PENDING_REMOTE` entry survived its own DOWN (the DOWN arrived
/// as an ordinary send, so nothing retired the entry), and `handle_node_down`
/// fired a second `[:down mref … :noconnection]` for a monitor that had already
/// delivered — breaking the one-shot guarantee a ref-pinned `gen/call` receive
/// relies on. Post-fix the DOWN rides a dedicated `Frame::Down` that retires
/// the entry on delivery, so after `[:nodedown]` no further `[:down]` may carry
/// that mref.
#[test]
fn a_delivered_remote_monitor_does_not_fire_again_on_node_down() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-dupdown-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Server on A: spawns a worker that dies on `:stop`; the node itself parks
    // until the harness kills it (the node-down trigger).
    let server = format!(
        r#"
(defn worker (parent)
  (do (send parent [:my-pid (self)])
      (receive (:stop nil) (after 60000 nil))))
(proc/register :work-bootstrap (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive
  ([:hello from] (spawn (worker from)))
  (after 60000 nil))
(receive (after 60000 nil))
"#
    );

    // Client: monitor the worker, let it die, receive the DOWN, then have the
    // harness kill A and assert the node-down does NOT replay the mref.
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(def peer (node/connect "a@127.0.0.1:{port_a}"))
(node/monitor peer)
(send {{:name :work-bootstrap :node :a@127.0.0.1}} [:hello (self)])
(def remote-pid (receive ([:my-pid p] p) (after 30000 (throw "no pid reply"))))
(def m (monitor remote-pid))
(send remote-pid :stop)
(receive
  ([:down mref pid reason]
    (if (= mref m) nil (throw (str "wrong first down: " mref " " reason))))
  (after 30000 (throw "no first :down")))
;; The one-shot has delivered. Tell the harness to kill A (node down).
(io/puts "ARMED")
(receive
  ([:nodedown _] nil)
  (after 15000 (throw "no :nodedown after A was killed")))
;; Pre-fix, the duplicate DOWN is enqueued by the same node-down sweep that
;; just delivered [:nodedown] — a short bounded wait is enough to catch it.
(receive
  ([:down mref _ reason]
    (if (= mref m)
      (io/puts "SECOND-DOWN-BUG " reason)
      (io/puts "UNEXPECTED-DOWN " mref " " reason)))
  (after 2000 (io/puts "NO-DUP-DOWN-OK")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let mut b = spawn_brood(&dir, "client.blsp", &client);

    // Wait for the client to print ARMED (first DOWN received), then kill A.
    let mut b_stdout = b.stdout.take().expect("client stdout");
    let mut buf = Vec::new();
    let mut armed = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !armed {
        let mut chunk = [0u8; 256];
        match b_stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&buf).contains("ARMED") {
                    armed = true;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        armed,
        "client never reached ARMED — the first DOWN never delivered. partial stdout:\n{}",
        String::from_utf8_lossy(&buf)
    );

    // Trigger the node-down.
    let _ = a.kill();
    let _ = a.wait();

    let _ = b_stdout.read_to_end(&mut buf);
    let status = b.wait().expect("client finished");
    let mut b_err = String::new();
    if let Some(mut e) = b.stderr.take() {
        let _ = e.read_to_string(&mut b_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&buf);
    assert!(
        status.success() && stdout.contains("NO-DUP-DOWN-OK"),
        "a completed monitor's mref fired again on node-down (KI-96).\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{b_err}"
    );
}

/// `reconnect` keeps a peer link alive across restarts. Start A1, B
/// watches it and sends a probe; kill A1; restart A2 on the same port/name;
/// B's watcher reconnects and a second probe round-trips. Pure Brood policy
/// on top of `connect` + `node/monitor`; no Rust changes — this test guards
/// the policy code in `std/net/reconnect.blsp` (which superseded the
/// prelude's `ensure-link`, 2026-07-18).
#[test]
fn ensure_link_reconnects_across_a_node_restart() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-rec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Both A1 and A2 use the same `:a` name + port + cookie — they're "the
    // same node" coming back up after a crash, from the link's point of view.
    let server_src = format!(
        r#"
(proc/register :probe (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:ping from] (do (send from [:pong (self)]) (serve)))
    (_ (serve))))
(serve)
"#
    );

    // B: ensure the link, ping once, kill A externally, wait for reconnect
    // (we just keep retrying the ping with a small timeout until it succeeds
    // a second time — `ensure-link` will reconnect under us).
    let client_src = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(reconnect/watch "a@127.0.0.1:{port_a}" {{:min-ms 200 :max-ms 400}})
;; Wait for the watcher's initial connect (it is asynchronous, unlike the old
;; ensure-link) before the first probe.
(defn wait-link () (if (empty? (node/list)) (do (proc/sleep 25) (wait-link)) nil))
(wait-link)
;; First probe — proves the initial link came up.
(send {{:name :probe :node :a@127.0.0.1}} [:ping (self)])
(receive ([:pong _] (io/puts "FIRST-OK")) (after 30000 (throw "no first pong")))
;; Tell the harness we're ready for the restart.
(io/puts "ARMED")
;; Now retry the second ping until something answers — the harness will
;; bounce A1 → A2 in between. The watcher re-`connect`s on :nodedown.
(defn try-second (n)
  (when (= n 0) (throw "no second pong after retries"))
  (send {{:name :probe :node :a@127.0.0.1}} [:ping (self)])
  (receive
    ([:pong _] (io/puts "SECOND-OK"))
    (after 500 (try-second (- n 1)))))
(try-second 40)
"#
    );

    // Bring A1 up.
    let mut a1 = spawn_brood(&dir, "server.blsp", &server_src);
    wait_until_listening(port_a);

    // Start B, get to ARMED.
    let mut b = spawn_brood(&dir, "client.blsp", &client_src);
    let mut b_stdout = b.stdout.take().expect("client stdout");
    let mut buf = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let mut chunk = [0u8; 256];
        match b_stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&buf).contains("ARMED") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        String::from_utf8_lossy(&buf).contains("ARMED"),
        "client never reached ARMED. partial stdout:\n{}",
        String::from_utf8_lossy(&buf)
    );

    // Kill A1, give the OS a moment to free the port, then bring A2 up
    // (same name + port). We may have to retry the bind a couple of times
    // because TIME_WAIT can still hold the address briefly.
    let _ = a1.kill();
    let _ = a1.wait();
    let mut a2 = None;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(100));
        if TcpStream::connect(("127.0.0.1", port_a)).is_err() {
            // Port is free; try to bind A2 to it.
            a2 = Some(spawn_brood(&dir, "server.blsp", &server_src));
            break;
        }
    }
    let mut a2 = a2.expect("could not free port for A2");
    wait_until_listening(port_a);

    // Drain B and assert.
    let _ = b_stdout.read_to_end(&mut buf);
    let status = b.wait().expect("client finished");
    let mut b_err = String::new();
    if let Some(mut e) = b.stderr.take() {
        let _ = e.read_to_string(&mut b_err);
    }
    let _ = a2.kill();
    let _ = a2.wait();
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&buf);
    assert!(
        status.success() && stdout.contains("FIRST-OK") && stdout.contains("SECOND-OK"),
        "client did not reconnect across the restart.\n--- client stdout ---\n{stdout}\n--- client stderr ---\n{b_err}"
    );
}

/// A non-brood peer that doesn't speak the v2 protocol must be rejected at
/// the magic-prefix step, before any frame parsing. We connect a plain
/// `TcpStream`, write garbage bytes, and expect the server to disconnect us
/// (read on the stream eventually errors / returns 0). Guards the
/// `PROTOCOL_MAGIC` gate in `handshake`.
#[test]
fn non_brood_peer_is_rejected_at_magic_prefix() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-magic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let server = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive (after 5000 nil))
"#
    );
    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);

    // Speak HTTP instead of brood-v2. The server reads our 4 magic bytes,
    // compares to b"BRD\x02", finds "GET ", aborts. We then try to read; the
    // server has already shut the socket, so we hit EOF.
    let mut s = TcpStream::connect(("127.0.0.1", port_a)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    use std::io::Write as _;
    let _ = s.write_all(b"GET / HTTP/1.1\r\n\r\n");
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    // EOF (n == 0) or a very small reply — either way, no valid handshake
    // proceeded. The server's stderr should not be empty (it logs the
    // mismatch via the `dist: incoming connection failed: …` path).
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        n == 0 || n < 8,
        "server should have closed the socket after the bad magic; read {} bytes",
        n
    );
}

/// A bad cookie must be rejected: B cannot reach A's `:echo`, so the by-name
/// send is silently dropped and B times out (no delivery, no
/// error at the sender).
#[test]
fn mismatched_cookie_is_rejected() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(proc/register :echo (self))
(node/start :a "127.0.0.1:{port_a}" "right-cookie-test-16+")
(defn serve () (receive ([:hi from] (do (send from [:pong (self)]) (serve))) (_ (serve))))
(serve)
"#
    );
    // Wrong cookie → the handshake fails, so `connect` errors and no link forms.
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "wrong-cookie-test-16+")
(io/puts (try (do (node/connect "a@127.0.0.1:{port_a}") "UNEXPECTED-CONNECTED")
              (catch e "REJECTED-AS-EXPECTED")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    // Best-effort connect from B; it may error out on the bad cookie — that's fine,
    // we still then attempt the (dropped) by-name send below in the same program.
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait(); // reap, so the test doesn't leave a zombie
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("REJECTED-AS-EXPECTED") && !stdout.contains("UNEXPECTED-CONNECTED"),
        "expected the bad-cookie handshake to be rejected.\n--- stdout ---\n{stdout}"
    );
}

/// An `:echo` server that replies `[:welcome]` to `[:hi from]`, and exits cleanly
/// on `[:bye from]` (its main process returns → the OS process exits → the link's
/// socket closes). Shared by the de-dup and node-down tests.
///
/// `:echo` is registered BEFORE the node listens: the client starts the moment the port
/// accepts, and a `[:hi]` that lands between the listen and the register is dropped (a
/// message to an unregistered name is silent by design, ADR-232) — the client then waits
/// its full 30 s for a welcome that never comes. Seen once in a full-suite run
/// (2026-09-17, `duplicate_connect_is_deduplicated`); registering first closes that
/// window by construction. Every inline server in this file does the same since 2026-09-23 —
/// the KI-154 fix reached only this helper, and `dual_listen_serves_tcp_and_unix_at_once`
/// then failed the same way (`no pong over tcp`).
fn echo_server_src(port: u16) -> String {
    format!(
        r#"
(proc/register :echo (self))
(node/start :a "127.0.0.1:{port}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:hi from]  (do (send from [:welcome]) (serve)))
    ([:bye _]    :exiting)               ; return → the runtime exits
    (_ (serve))))
(serve)
"#
    )
}

/// Connecting to the same peer twice yields **one** link, not two — the second
/// `connect` reuses the existing one. Messaging still works.
#[test]
fn duplicate_connect_is_deduplicated() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-dup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(node/connect "a@127.0.0.1:{port_a}")          ; second connect — should reuse, not add
(send {{:name :echo :node :a@127.0.0.1}} [:hi (self)])
(receive ([:welcome] :ok) (after 30000 (throw "no welcome")))
(io/puts (str "NODES=" (node/list)))           ; expect exactly (:a@127.0.0.1)
(send {{:name :echo :node :a@127.0.0.1}} [:bye (self)])
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &echo_server_src(port_a));
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    // Reap with the output, so a failure can show what the SERVER said — a `[:hi]` that
    // arrived before `:echo` was registered is dropped with a warning only the server prints
    // (ADR-232), and the client's `no welcome` alone cannot tell that from a dead link.
    let server = a.wait_with_output().expect("server reaped");
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("NODES=(:a@127.0.0.1)"),
        "expected a single deduplicated link.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}\n\
         --- server stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&server.stderr)
    );
}

/// **Cluster mesh (ADR-088): connecting to a shared hub transitively connects
/// the spokes.** Three nodes A, B, C; A and C each `connect` only to the hub B.
/// Neither A nor C ever dials the other — yet A must end up linked to C (and
/// vice versa), because B gossips its peer table and they auto-dial. This is the
/// reported bug ("A B and C running; A↔B and C↔B, but A could not see C").
#[test]
fn cluster_mesh_connects_peers_transitively() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-mesh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();
    let port_c = free_port();

    // The hub B: just an idle node. The mesh logic lives in the kernel, so B
    // needs no application code to relay peers.
    let hub = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(defn idle () (do (proc/sleep 1000) (idle)))
(idle)
"#
    );

    // C: connect only to the hub, then idle (and stay reachable for A's mesh dial).
    let spoke_c = format!(
        r#"
(node/start :c "127.0.0.1:{port_c}" "secret-test-cookie-16+")
(node/connect "b@127.0.0.1:{port_b}")
(defn idle () (do (proc/sleep 1000) (idle)))
(idle)
"#
    );

    // A: connect only to the hub, then wait to *see* C appear in (node/list) — proof
    // the mesh dialed C without A ever naming it. Poll up to ~15s.
    let spoke_a = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(node/connect "b@127.0.0.1:{port_b}")
(defn wait-sees (n)
  (cond
    (includes? (node/list) :c@127.0.0.1) (io/puts (str "A-SEES-C nodes=" (node/list)))
    (<= n 0)                       (io/puts (str "A-MISSED-C nodes=" (node/list)))
    else                           (do (proc/sleep 100) (wait-sees (- n 1)))))
(wait-sees 150)
"#
    );

    let mut b = spawn_brood(&dir, "hub.blsp", &hub);
    wait_until_listening(port_b);
    let mut c = spawn_brood(&dir, "spoke_c.blsp", &spoke_c);
    wait_until_listening(port_c); // A's mesh dial needs C's listener up
    let a = spawn_brood(&dir, "spoke_a.blsp", &spoke_a);

    let out = a.wait_with_output().expect("spoke A finished");
    let _ = b.kill();
    let _ = b.wait();
    let _ = c.kill();
    let _ = c.wait();
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("A-SEES-C"),
        "A connected only to hub B but never saw spoke C — mesh gossip failed.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The mesh is opt-out: `BROOD_NO_MESH=1` keeps links strictly point-to-point, so
/// A (connected only to hub B) must *not* discover spoke C. Guards against the
/// kill switch silently doing nothing.
#[test]
fn no_mesh_env_keeps_links_point_to_point() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-nomesh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();
    let port_c = free_port();

    let hub = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(defn idle () (do (proc/sleep 1000) (idle)))
(idle)
"#
    );
    let spoke_c = format!(
        r#"
(node/start :c "127.0.0.1:{port_c}" "secret-test-cookie-16+")
(node/connect "b@127.0.0.1:{port_b}")
(defn idle () (do (proc/sleep 1000) (idle)))
(idle)
"#
    );
    // A waits a beat to give any (disabled) gossip time to *not* happen, then
    // reports its node list. C must be absent.
    let spoke_a = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(node/connect "b@127.0.0.1:{port_b}")
(proc/sleep 2000)
(io/puts (str "A-NODES=" (node/list)))
"#
    );

    let env = &[("BROOD_NO_MESH", "1")];
    let mut b = spawn_brood_env(&dir, "hub.blsp", &hub, env);
    wait_until_listening(port_b);
    let mut c = spawn_brood_env(&dir, "spoke_c.blsp", &spoke_c, env);
    wait_until_listening(port_c);
    let a = spawn_brood_env(&dir, "spoke_a.blsp", &spoke_a, env);

    let out = a.wait_with_output().expect("spoke A finished");
    let _ = b.kill();
    let _ = b.wait();
    let _ = c.kill();
    let _ = c.wait();
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("A-NODES=") && !stdout.contains(":c@127.0.0.1"),
        "with BROOD_NO_MESH=1, A must NOT discover C transitively.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `connect` to our own node name is refused up-front (no self-dial loop).
#[test]
fn connect_to_self_refused() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-self-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();

    let src = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(io/puts (try (do (node/connect "a@127.0.0.1:{port_a}") "UNEXPECTED-CONNECTED")
              (catch e "REFUSED-AS-EXPECTED")))
"#
    );
    let p = spawn_brood(&dir, "self.blsp", &src);
    let out = p.wait_with_output().expect("finished");
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("REFUSED-AS-EXPECTED") && !stdout.contains("UNEXPECTED-CONNECTED"),
        "expected self-connect to be refused.\n--- stdout ---\n{stdout}"
    );
}

/// `(node/monitor :ghost)` for a node we've never linked to fires `[:nodedown]`
/// immediately.
#[test]
fn monitor_unconnected_node_fires_immediately() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-ghost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_b = free_port();

    let src = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/monitor :ghost)
(receive ([:nodedown :ghost] (io/puts "IMMEDIATE-NODEDOWN"))
         (after 5000 (throw "monitor-node did not fire immediately")))
"#
    );
    let p = spawn_brood(&dir, "ghost.blsp", &src);
    let out = p.wait_with_output().expect("finished");
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("IMMEDIATE-NODEDOWN"),
        "expected an immediate [:nodedown] for an unconnected node.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `(node/monitor :a)` delivers `[:nodedown :a]` when the link to `:a` drops. The
/// client establishes the link (proven by a `:welcome` round-trip, after which the
/// monitor is registered), asks `:a` to exit, and must then receive the nodedown.
#[test]
fn node_down_is_detected() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-down-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(node/monitor :a)
(send {{:name :echo :node :a@127.0.0.1}} [:hi (self)])
(receive ([:welcome] :ok) (after 30000 (throw "no welcome")))   ; link + monitor are up
(send {{:name :echo :node :a@127.0.0.1}} [:bye (self)])                  ; make :a exit
(receive ([:nodedown _] (io/puts "NODEDOWN-OK"))
         (after 10000 (throw "no nodedown")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &echo_server_src(port_a));
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait(); // reap, so the test doesn't leave a zombie
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("NODEDOWN-OK"),
        "expected a [:nodedown :a] after the peer exited.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Cross-node **links** (ADR-067): node B links a worker on node A and traps
/// exits; when the worker crashes, A propagates a `Frame::Exit` over the link and
/// B receives `[:EXIT <remote-pid> [:error …]]`. Exercises `Frame::Link` (B→A,
/// recording A's reverse half) + `Frame::Exit` (A→B, link death) + trap delivery
/// carrying a *remote* pid.
#[test]
fn remote_link_death_delivers_exit_to_a_trapping_peer() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-link-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    // A: a worker (a *spawned child*, so the node survives its death) that
    // reports its pid on :whoami and crashes on :die-now; main parks to keep the
    // node up so the link `Frame::Exit` is delivered over a live connection.
    let server = format!(
        r#"
(defn worker-loop ()
  (receive
    ([:whoami from] (do (send from [:iam (self)]) (worker-loop)))
    ([:die-now] (error "boom"))
    (_ (worker-loop))))
(proc/register :worker (spawn (worker-loop)))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive (:never :x))
"#
    );
    // B: obtain the worker's remote pid, link it (trapping), make it crash, expect [:EXIT].
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(proc/trap-exit true)
(send {{:name :worker :node :a@127.0.0.1}} [:whoami (self)])
(def w (receive ([:iam p] p) (after 30000 (throw "no whoami"))))
(when (not (pid? w)) (throw "whoami reply was not a pid"))
(link w)                                  ; cross-node link (Frame::Link → A records its half)
(send w [:die-now])                       ; ordered after the link on this connection
(receive ([:EXIT ^w [:error _]] (io/puts "REMOTE-LINK-EXIT-OK"))
         ([:EXIT ^w r] (throw (str "unexpected EXIT reason " r)))
         (after 30000 (throw "no remote [:EXIT]")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("REMOTE-LINK-EXIT-OK"),
        "expected [:EXIT remote [:error …]] from a crashed linked remote worker.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Cross-node **`(exit remote-pid :kill)`** (ADR-067): node B terminates a worker
/// on node A directly. B also `monitor`s it, so the resulting death comes back as
/// `[:down … :kill]`. Exercises the non-link `Frame::Exit` (B→A → `scheduler::exit`).
#[test]
fn remote_exit_kills_a_worker() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-rexit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(defn worker-loop ()
  (receive
    ([:whoami from] (do (send from [:iam (self)]) (worker-loop)))
    (_ (worker-loop))))    ; parks; only an external exit can stop it
(proc/register :worker (spawn (worker-loop)))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive (:never :x))      ; main parks so the node outlives the worker's kill
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :worker :node :a@127.0.0.1}} [:whoami (self)])
(def w (receive ([:iam p] p) (after 30000 (throw "no whoami"))))
(def m (monitor w))
(exit w :kill)                            ; remote kill (non-link Frame::Exit)
(receive ([:down ^m ^w _] (io/puts "REMOTE-EXIT-KILL-OK"))
         (after 30000 (throw "remote worker did not die")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("REMOTE-EXIT-KILL-OK"),
        "expected a remote (exit w :kill) to kill the worker and fire [:down].\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// End-to-end **cross-node supervision** (ADR-067, the #1 payoff): a supervisor on
/// node B supervises a worker on node A, and restarts it when it crashes — all
/// over the distributed link. The supervisor (inlined here rather than using
/// bundled `supervisor`) does a roundtrip
/// to A's `:factory` to obtain the remote worker's pid (since `node/spawn` is
/// fire-and-forget), `monitor`s that remote pid, so the remote crash arrives as a
/// `[:down …]` and triggers a restart that spins up a fresh worker.
#[test]
fn supervisor_restarts_a_remote_child() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-sup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    // A: a factory that makes workers on demand and replies with their pids. Each
    // worker announces `[:up (self)]` to the observer it's given, then crashes on :die.
    let server = format!(
        r#"
(defn worker-loop (obs)
  (do (send obs [:up (self)])
      (receive (:die (error "boom")) (_ (worker-loop obs)))))
(defn factory ()
  (receive
    ([:make reply obs] (do (send reply [:made (spawn (worker-loop obs))]) (factory)))
    (_ (factory))))
(proc/register :factory (spawn (factory)))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive (:never :x))
"#
    );
    // B: supervise a remote child. `:start` asks A's factory for a worker pid and
    // returns it; the supervisor links it. Crash it; expect a fresh incarnation.
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(def me (self))
;; this test inlines the equivalent userland one-for-one respawn over `monitor`
;; (rather than pulling in bundled `supervisor`) — the remote worker
;; crashes, its monitor fires `[:down …]`, and we start a fresh incarnation.
(defn start-child ()
  (do (send {{:name :factory :node :a@127.0.0.1}} [:make (self) me])
      (receive ([:made p] p) (after 30000 (throw "no :made")))))
(defn supervise (child)
  (do (monitor child)
      (receive ([:down _ _ _] (supervise (start-child))))))
(spawn (supervise (start-child)))
(def w1 (receive ([:up p] p) (after 6000 (throw "no first :up"))))
(send w1 :die)                              ; crash the remote worker
(def w2 (receive ([:up p] p) (after 6000 (throw "no restart :up"))))
(if (not (= w1 w2)) (io/puts "CROSS-NODE-SUP-OK") (throw "restart reused the pid"))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("CROSS-NODE-SUP-OK"),
        "expected a supervisor on B to restart a crashed remote child on A.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Node names are qualified to `name@host` (ADR-073): a TCP node takes the host
/// from its listen address (so peers can derive the same name from the dial
/// address), and pids print with that qualified node. Single process — no peer.
#[test]
fn node_name_is_qualified_with_host() {
    let dir = std::env::temp_dir().join(format!("brood-dist-qual-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prog = r#"
(node/start :a "127.0.0.1:0")
(io/puts (str "NODE=" (node/name)))
(io/puts (str "SELF=" (self)))
"#;
    let out = spawn_brood(&dir, "qual.blsp", prog)
        .wait_with_output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("NODE=:a@127.0.0.1"),
        "node name should be qualified name@host; got:\n{stdout}"
    );
    assert!(
        stdout.contains("a@127.0.0.1/"),
        "a pid should print with the qualified node name; got:\n{stdout}"
    );
}

/// `(node/spawn-sync node expr)` (ADR-067 residual) runs `expr` on a peer and
/// **returns the child's pid** — a remote pid carrying the peer's `name@host`.
/// Proves the request/reply roundtrip and that the returned pid is usable
/// (the child messages back through a captured local).
#[test]
fn remote_spawn_sync_returns_a_usable_remote_pid() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-rss-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(node/serve-spawns)
(receive (:never :x))
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(let (me (self))
  (def child (node/spawn-sync :a@127.0.0.1 (send me [:ran (self) (* 6 7)]))))
(when (not (pid? child)) (throw "remote-spawn-sync did not return a pid"))
(receive
  ([:ran on val] (if (= val 42)
                   (io/puts (str "REMOTE-SPAWN-SYNC-OK child=" child " ran-on=" on))
                   (throw (str "wrong value " val))))
  (after 30000 (throw "remote child never ran")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("REMOTE-SPAWN-SYNC-OK"),
        "remote-spawn-sync should return the child pid and the child should run.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **`gen/call` across nodes** — the request/reply framework over the dist wire, by pid:
/// a reply carrying a BigInt, Decimal and Ratio comes back exact (each crosses as its
/// canonical text and is re-parsed on the far heap); a call that crashes the remote server
/// raises promptly with the server's reason — the thrown map, as a `catch` there would have
/// bound it — through the cross-node monitor `gen/call` holds; and a call to the dead pid
/// raises `:noproc` rather than waiting out its deadline. Then the same by registered name
/// (`{:name :node}`, resolved by the peer for the monitor `gen/call` holds), plus a monitor of
/// an unregistered remote name (`:noproc`), a demonitored one (silent) and one on a node
/// that is not connected (`:noconnection`).
#[test]
fn gen_call_round_trips_across_nodes_by_pid_and_by_name() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-gencall-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(gen/defserver ledger (total)
  (call [:add x] (let (t (+ total x)) [[t (type-of t)] t]))
  (call :crash (throw {{:kind :ledger-crash :total total}})))
(gen/start ledger 0 {{:name :ledger}})
(gen/start ledger 0 {{:name :ledger2}})
(defn directory () (receive ([:where who] (send who [:ledger-at (proc/whereis :ledger)]) (directory))))
(proc/register :directory (spawn (directory)))
(receive (:never :x))
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :directory :node :a@127.0.0.1}} [:where (self)])
(def server (receive ([:ledger-at p] p) (after 30000 (throw "no reply from the directory"))))
(defn expect (label got want)
  (when (not (= got want)) (throw (str label ": got " (pr-str got) ", want " (pr-str want)))))
(expect "decimal" (gen/call server [:add 1.10M]) [1.10M :decimal])
(expect "ratio" (gen/call server [:add 1/3]) [43/30 :ratio])
(expect "bignum" (gen/call server [:add 340282366920938463463374607431768211457])
        [(+ 43/30 340282366920938463463374607431768211457) :ratio])
(def watch (monitor server))
(def crashed (try (gen/call server :crash) (catch e (error-message e))))
(when (not (includes? crashed "died"))
  (throw (str "the crashing call did not raise: " crashed)))
(def reason (receive ([:down ^watch _ r] r) (after 30000 :no-down)))
(expect "reason kind" (:kind (second reason)) :ledger-crash)
(expect "reason payload" (:total (second reason)) (+ 43/30 340282366920938463463374607431768211457))
(def gone (try (gen/call-timeout server [:add 1] 20000) (catch e (error-message e))))
(when (not (includes? gone ":noproc"))
  (throw (str "a call to the dead server did not raise :noproc: " gone)))
;; By registered name: the peer resolves a name address for the monitor `gen/call` holds.
(def named {{:name :ledger2 :node :a@127.0.0.1}})
(expect "by name" (gen/call named [:add 1/2]) [1/2 :ratio])
(def named-crash (try (gen/call named :crash) (catch e (error-message e))))
(when (not (includes? named-crash ":ledger-crash"))
  (throw (str "a call by name did not report the crash: " named-crash)))
(def named-gone (try (gen/call-timeout named [:add 1] 20000) (catch e (error-message e))))
(when (not (includes? named-gone ":noproc"))
  (throw (str "a call by name to a dead server did not raise :noproc: " named-gone)))
(def nobody (monitor {{:name :nobody :node :a@127.0.0.1}}))
(expect "unregistered name" (receive ([:down ^nobody _ r] r) (after 30000 :no-down)) :noproc)
(def dropped (monitor {{:name :directory :node :a@127.0.0.1}}))
(demonitor dropped)
(expect "demonitored" (receive ([:down ^dropped _ r] r) (after 300 :quiet)) :quiet)
(def unreachable (monitor {{:name :directory :node :c@127.0.0.1}}))
(expect "unreachable node" (receive ([:down ^unreachable _ r] r) (after 30000 :no-down)) :noconnection)
(io/puts "GEN-CALL-ACROSS-NODES-OK")
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("GEN-CALL-ACROSS-NODES-OK"),
        "cross-node gen/call failed.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **Dual-listen** (ADR-074): one node serves *both* a TCP endpoint and a local
/// Unix socket via `node-also-listen`. A client reaches the same node — same
/// authoritative `name@host`, same registered `:echo` — over each transport.
/// Needs a shared `$HOME`/`$XDG_*` (for the cookie + the Unix socket dir) *and* a
/// TCP port, so it uses `spawn_brood_env` + `free_port` together.
#[test]
fn dual_listen_serves_tcp_and_unix_at_once() {
    let _g = port_lock();
    let home = std::env::temp_dir().join(format!("brood-dual-{}", std::process::id()));
    let run = home.join("run");
    let cfg = home.join(".config");
    std::fs::create_dir_all(&run).unwrap();
    let port = free_port();
    let env: Vec<(&str, &str)> = vec![
        ("HOME", home.to_str().unwrap()),
        ("XDG_CONFIG_HOME", cfg.to_str().unwrap()),
        ("XDG_RUNTIME_DIR", run.to_str().unwrap()),
    ];

    // Explicit `:ed@127.0.0.1` so the TCP dial host matches the node's identity.
    let server = format!(
        r#"
(proc/register :echo (self))
(node/start :ed@127.0.0.1 "127.0.0.1:{port}")
(node/also-listen)                       ; + the local Unix socket "ed"
(defn serve () (receive ([:hi from] (do (send from [:pong (self)]) (serve))) (_ (serve))))
(serve)
"#
    );
    let client = format!(
        r#"
(node/start :cli)
(defn tc (f n) (try (f) (catch e (if (> n 0) (do (proc/sleep 100) (tc f (- n 1))) (throw e)))))
(def via-tcp  (tc (fn () (node/connect "ed@127.0.0.1:{port}")) 50))
(def via-unix (tc (fn () (node/connect "ed")) 50))
(when (not (= via-tcp via-unix)) (throw (str "transports gave different nodes: " via-tcp " vs " via-unix)))
(send {{:name :echo :node via-tcp}}  [:hi (self)])
(receive ([:pong _] :ok) (after 30000 (throw "no pong over tcp")))
(send {{:name :echo :node via-unix}} [:hi (self)])
(receive ([:pong _] :ok) (after 30000 (throw "no pong over unix")))
(io/puts "DUAL-LISTEN-OK")
"#
    );

    let mut a = spawn_brood_env(&home, "dserver.blsp", &server, &env);
    wait_until_listening(port);
    let b = spawn_brood_env(&home, "dclient.blsp", &client, &env);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    // The server's stderr is where ADR-232's drop warning would name a `[:hi]` that arrived
    // before `:echo` existed (KI-154's window, which this server had until 2026-09-23).
    let server = a.wait_with_output().expect("server reaped");
    let _ = std::fs::remove_dir_all(&home);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("DUAL-LISTEN-OK"),
        "one node should be reachable over both TCP and the local Unix socket.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}\n--- server stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&server.stderr)
    );
}

/// `(node/monitor name)` is **persistent**: after a peer dies (first
/// `[:nodedown]`), reconnects, and dies again, the *same* monitor — registered
/// once — fires a second `[:nodedown]` without needing a second `node/monitor`
/// call. This exercises the "always register, then check liveness" path in
/// `monitor_node` rather than the old "skip registration when peer is down" path.
#[test]
fn monitor_node_fires_on_every_reconnect_cycle() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-mon-persist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let server_src = format!(
        r#"
(proc/register :probe (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:ping from] (do (send from [:pong]) (serve)))
    (_ (serve))))
(serve)
"#
    );

    // B registers ONE monitor, proves the link is up, then waits for a nodedown
    // (harness kills A1). It then reconnects to A2 and signals "RECONNECTED".
    // The harness kills A2; B must receive a second nodedown from the original
    // single monitor registration — no second `node/monitor` call needed.
    let client_src = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(node/monitor :a)   ; register once — must survive across reconnect cycles
(send {{:name :probe :node :a@127.0.0.1}} [:ping (self)])
(receive ([:pong] :ok) (after 10000 (throw "no first pong")))
(io/puts "ARMED")
; Wait for the first nodedown (harness kills A1 after ARMED).
(receive ([:nodedown _] (io/puts "FIRST-NODEDOWN"))
         (after 15000 (throw "no first nodedown")))
; Reconnect to A2 (harness restarted A on the same port). Retry until it's up.
(defn retry-connect (n)
  (when (= n 0) (throw "reconnect to A2 failed after retries"))
  (try (node/connect "a@127.0.0.1:{port_a}")
    (catch _ (do (proc/sleep 100) (retry-connect (- n 1))))))
(retry-connect 60)
(send {{:name :probe :node :a@127.0.0.1}} [:ping (self)])
(receive ([:pong] :ok) (after 10000 (throw "no second pong")))
(io/puts "RECONNECTED")
; Wait for the second nodedown (harness kills A2 after RECONNECTED).
; The original monitor — registered before the first down — must fire again.
(receive ([:nodedown _] (io/puts "SECOND-NODEDOWN"))
         (after 15000 (throw "no second nodedown from persistent monitor")))
"#
    );

    let mut a1 = spawn_brood(&dir, "server.blsp", &server_src);
    wait_until_listening(port_a);
    let mut b = spawn_brood(&dir, "client.blsp", &client_src);
    let mut b_stdout = b.stdout.take().expect("b stdout");

    // Read until ARMED.
    let mut buf = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline {
        let mut chunk = [0u8; 256];
        match b_stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&buf).contains("ARMED") {
                    break;
                }
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&buf).contains("ARMED"),
        "client never signalled ARMED.\n{}",
        String::from_utf8_lossy(&buf)
    );

    // Kill A1, wait for port to free, bring A2 up on the same port.
    let _ = a1.kill();
    let _ = a1.wait();
    let mut a2 = None;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if TcpStream::connect(("127.0.0.1", port_a)).is_err() {
            a2 = Some(spawn_brood(&dir, "server.blsp", &server_src));
            break;
        }
    }
    let mut a2 = a2.expect("port never freed for A2");
    wait_until_listening(port_a);

    // Read until RECONNECTED.
    let reconnect_deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < reconnect_deadline {
        let mut chunk = [0u8; 256];
        match b_stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&buf).contains("RECONNECTED") {
                    break;
                }
            }
        }
    }

    // Kill A2; B should now receive the second [:nodedown :a].
    let _ = a2.kill();
    let _ = a2.wait();

    let _ = b_stdout.read_to_end(&mut buf);
    let status = b.wait().expect("client finished");
    let mut b_err = String::new();
    if let Some(mut e) = b.stderr.take() {
        let _ = e.read_to_string(&mut b_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&buf);
    assert!(
        status.success()
            && stdout.contains("FIRST-NODEDOWN")
            && stdout.contains("RECONNECTED")
            && stdout.contains("SECOND-NODEDOWN"),
        "monitor_node must fire on every down, not just the first.\n\
         --- client stdout ---\n{stdout}\n--- client stderr ---\n{b_err}"
    );
}

/// `(node/demonitor name)` cancels a node monitor: after calling it, the process
/// must NOT receive `[:nodedown name]` when the peer subsequently goes down.
#[test]
fn demonitor_node_stops_future_deliveries() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-demon-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    // Client: connect, monitor, demonitor, signal DEMONITORED, then assert
    // no nodedown arrives within a generous window. The `:stop` message lets
    // the harness terminate B cleanly without having to kill it.
    let client_src = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(def peer (node/connect "a@127.0.0.1:{port_a}"))
(node/monitor peer)
(node/demonitor peer)
(io/puts "DEMONITORED")
; Give the harness time to kill A, then wait for a nodedown that must NOT arrive.
(receive
  ([:nodedown _] (throw "demonitor-node did not cancel the monitor"))
  (after 4000 (io/puts "NO-NODEDOWN-OK")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &echo_server_src(port_a));
    wait_until_listening(port_a);
    let mut b = spawn_brood(&dir, "client.blsp", &client_src);
    let mut b_stdout = b.stdout.take().expect("b stdout");

    // Wait for B to print DEMONITORED, then kill A.
    let mut buf = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let mut chunk = [0u8; 256];
        match b_stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&buf).contains("DEMONITORED") {
                    break;
                }
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&buf).contains("DEMONITORED"),
        "client never printed DEMONITORED.\n{}",
        String::from_utf8_lossy(&buf)
    );

    // Kill A now that B has demonitored. B's receive should time out cleanly.
    let _ = a.kill();
    let _ = a.wait();

    let _ = b_stdout.read_to_end(&mut buf);
    let status = b.wait().expect("client finished");
    let mut b_err = String::new();
    if let Some(mut e) = b.stderr.take() {
        let _ = e.read_to_string(&mut b_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&buf);
    assert!(
        status.success() && stdout.contains("NO-NODEDOWN-OK"),
        "demonitor-node must suppress [:nodedown] delivery.\n\
         --- client stdout ---\n{stdout}\n--- client stderr ---\n{b_err}"
    );
}

/// The user's scenario: a hub B with TWO peers (C and D). A late
/// joiner that `connect`s to B *only* must transitively dial BOTH C and D — not
/// just one. Guards against gossip that propagates a single peer but not the full
/// peer set.
#[test]
fn cluster_mesh_late_joiner_reaches_all_hub_peers() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-mesh2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (port_a, port_b, port_c, port_d) = (free_port(), free_port(), free_port(), free_port());

    let hub = format!(
        "(node/start :b \"127.0.0.1:{port_b}\" \"secret-test-cookie-16+\")\n\
         (defn idle () (do (proc/sleep 1000) (idle))) (idle)\n"
    );
    let mk_spoke = |name: &str, port: u16| {
        format!(
            "(node/start :{name} \"127.0.0.1:{port}\" \"secret-test-cookie-16+\")\n\
             (node/connect \"b@127.0.0.1:{port_b}\")\n\
             (defn idle () (do (proc/sleep 1000) (idle))) (idle)\n"
        )
    };
    let spoke_c = mk_spoke("c", port_c);
    let spoke_d = mk_spoke("d", port_d);
    // A connects to B only, then must see BOTH C and D appear without ever naming them.
    let spoke_a = format!(
        "(node/start :a \"127.0.0.1:{port_a}\" \"secret-test-cookie-16+\")\n\
         (node/connect \"b@127.0.0.1:{port_b}\")\n\
         (defn wait-all (n)\n\
            (cond (and (includes? (node/list) :c@127.0.0.1) (includes? (node/list) :d@127.0.0.1))\n\
                    (io/puts (str \"A-SEES-ALL nodes=\" (node/list)))\n\
                  (<= n 0) (io/puts (str \"A-MISSED nodes=\" (node/list)))\n\
                  else (do (proc/sleep 100) (wait-all (- n 1)))))\n\
         (wait-all 200)\n"
    );

    let mut b = spawn_brood(&dir, "hub.blsp", &hub);
    wait_until_listening(port_b);
    let mut c = spawn_brood(&dir, "spoke_c.blsp", &spoke_c);
    wait_until_listening(port_c);
    let mut d = spawn_brood(&dir, "spoke_d.blsp", &spoke_d);
    wait_until_listening(port_d);
    let a = spawn_brood(&dir, "spoke_a.blsp", &spoke_a);

    let out = a.wait_with_output().expect("spoke A finished");
    for ch in [&mut b, &mut c, &mut d] {
        let _ = ch.kill();
        let _ = ch.wait();
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("A-SEES-ALL"),
        "A connected only to hub B (which had peers C and D) but did not reach BOTH.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Full-mesh convergence from a CHAIN: a->b, b->c, c->d (each node names only its
/// predecessor). The gossip must close the mesh transitively so EVERY node ends up
/// connected to the other three. Each node writes "FULL" to its own result file
/// once `(count (node/list))` reaches 3; the harness asserts all four converged.
#[test]
fn cluster_mesh_converges_to_full_mesh_from_a_chain() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-fullmesh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (pa, pb, pc, pd) = (free_port(), free_port(), free_port(), free_port());
    let res = |n: &str| dir.join(format!("{n}.result")).display().to_string();

    // node `name` listens on `port`, connects to `peer_port` (0 = none = the tail),
    // then polls until it sees all 3 peers and records FULL.
    let mk = |name: &str, port: u16, peer_port: u16| {
        let connect = if peer_port == 0 {
            String::new()
        } else {
            format!("(node/connect \"x@127.0.0.1:{peer_port}\")\n")
        };
        format!(
            "(node/start :{name} \"127.0.0.1:{port}\" \"secret-test-cookie-16+\")\n\
             {connect}\
             (defn watch (n)\n\
                (cond (= 3 (count (node/list))) (file/spit \"{r}\" \"FULL\")\n\
                      (<= n 0) (file/spit \"{r}\" (str \"PARTIAL \" (count (node/list))))\n\
                      else (do (proc/sleep 100) (watch (- n 1)))))\n\
             (watch 250)\n\
             (defn idle () (do (proc/sleep 1000) (idle))) (idle)\n",
            r = res(name)
        )
    };
    // Note: connect target name is "x" but resolves by address; the real names are a/b/c/d.
    // start tail first so each predecessor's connect target is listening.
    let mut d = spawn_brood(&dir, "d.blsp", &mk("d", pd, 0));
    wait_until_listening(pd);
    let mut c = spawn_brood(&dir, "c.blsp", &mk("c", pc, pd));
    wait_until_listening(pc);
    let mut b = spawn_brood(&dir, "b.blsp", &mk("b", pb, pc));
    wait_until_listening(pb);
    let mut a = spawn_brood(&dir, "a.blsp", &mk("a", pa, pb));
    wait_until_listening(pa);

    // poll the four result files up to ~25s for all to say FULL
    let mut full = [false; 4];
    for _ in 0..250 {
        for (i, n) in ["a", "b", "c", "d"].iter().enumerate() {
            if let Ok(s) = std::fs::read_to_string(dir.join(format!("{n}.result"))) {
                full[i] = s.contains("FULL");
            }
        }
        if full.iter().all(|&x| x) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut reports = String::new();
    for n in ["a", "b", "c", "d"] {
        reports.push_str(&format!(
            "{n}: {}\n",
            std::fs::read_to_string(dir.join(format!("{n}.result")))
                .unwrap_or_else(|_| "<none>".into())
        ));
    }
    for ch in [&mut a, &mut b, &mut c, &mut d] {
        let _ = ch.kill();
        let _ = ch.wait();
    }
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        full.iter().all(|&x| x),
        "mesh did not fully converge from a chain — every node should see 3 peers.\n{reports}"
    );
}

/// Adversarial mesh: a hub plus FOUR spokes all started back-to-back, each dialing
/// the hub at ~the same instant. This maximises the race on the gossip path — four
/// concurrent dials to the hub, then a storm of spoke<->spoke dials (6 links) that
/// the connector tie-break (§1) and the PENDING_DIALS dedup must resolve without a
/// crash or a duplicate link. Every one of the 5 nodes must end up seeing 4 peers.
#[test]
fn cluster_mesh_simultaneous_joins_converge() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-simul-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let hub_port = free_port();
    let spoke_ports: Vec<u16> = (0..4).map(|_| free_port()).collect();
    let res = |n: &str| dir.join(format!("{n}.result")).display().to_string();

    // hub first: just listens + watches for the full mesh (4 peers).
    let hub_src = format!(
        "(node/start :h \"127.0.0.1:{hub_port}\" \"secret-test-cookie-16+\")\n\
         (defn watch (n)\n\
            (cond (= 4 (count (node/list))) (file/spit \"{r}\" \"FULL\")\n\
                  (<= n 0) (file/spit \"{r}\" (str \"PARTIAL \" (count (node/list))))\n\
                  else (do (proc/sleep 100) (watch (- n 1)))))\n\
         (watch 250)\n\
         (defn idle () (do (proc/sleep 1000) (idle))) (idle)\n",
        r = res("h")
    );
    let mut hub = spawn_brood(&dir, "h.blsp", &hub_src);
    wait_until_listening(hub_port);
    // four spokes started back-to-back, all dialing the hub
    let mut spokes: Vec<BroodChild> = Vec::new();
    for (i, &p) in spoke_ports.iter().enumerate() {
        let name = format!("s{i}");
        let src = format!(
            "(node/start :{name} \"127.0.0.1:{p}\" \"secret-test-cookie-16+\")\n\
             (node/connect \"x@127.0.0.1:{hub_port}\")\n\
             (defn watch (n)\n\
                (cond (= 4 (count (node/list))) (file/spit \"{r}\" \"FULL\")\n\
                      (<= n 0) (file/spit \"{r}\" (str \"PARTIAL \" (count (node/list))))\n\
                      else (do (proc/sleep 100) (watch (- n 1)))))\n\
             (watch 250)\n\
             (defn idle () (do (proc/sleep 1000) (idle))) (idle)\n",
            r = res(&name)
        );
        spokes.push(spawn_brood(&dir, &format!("{name}.blsp"), &src));
    }

    let names: Vec<String> = std::iter::once("h".to_string())
        .chain((0..4).map(|i| format!("s{i}")))
        .collect();
    let mut full = vec![false; names.len()];
    for _ in 0..250 {
        for (i, n) in names.iter().enumerate() {
            if let Ok(s) = std::fs::read_to_string(dir.join(format!("{n}.result"))) {
                full[i] = s.contains("FULL");
            }
        }
        if full.iter().all(|&x| x) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut reports = String::new();
    for n in &names {
        reports.push_str(&format!(
            "{n}: {}\n",
            std::fs::read_to_string(dir.join(format!("{n}.result")))
                .unwrap_or_else(|_| "<none>".into())
        ));
    }
    let _ = hub.kill();
    let _ = hub.wait();
    for ch in &mut spokes {
        let _ = ch.kill();
        let _ = ch.wait();
    }
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        full.iter().all(|&x| x),
        "simultaneous joins did not converge to a full 5-node mesh.\n{reports}"
    );
}

/// The dist self-healing slice (survey gap #5): `reconnect`'s watcher heals a
/// fallen link. A watches B; B exits (nodedown fires, subscriber notified); the
/// harness restarts B on the same port; the watcher's backoff `connect` retries
/// land, the subscriber gets `[:nodeup]`, and a `send` to B works again —
/// end-to-end recovery with no manual `connect`. Also exercises the opt-in
/// `(proc/flag :send-errors true)` seam: while B is down, a send raises the
/// catchable E0060 noconnection error instead of silently dropping.
#[test]
fn reconnect_watcher_heals_a_fallen_link() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-reconnect-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // Node B, round 1: come up, wait until A links in, then exit cleanly
    // (closes the listener → A sees [:nodedown]).
    let b_round1 = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(defn wait-link () (if (empty? (node/list)) (do (proc/sleep 25) (wait-link)) (first (node/list))))
(wait-link)
(proc/sleep 300)
"#
    );

    // Node B, round 2: same identity + port; echo one ping so A can prove the
    // healed link routes messages.
    //
    // ORDERING IS LOAD-BEARING (KI-36): `register` must precede `node/start`. A pings
    // `{:name :echo}` the instant it sees `[:nodeup]`, and by then it has already set
    // `send-errors` back to nil — so a ping that arrives before the name exists is
    // *silently dropped*, and A then waits out its 20 s pong deadline for a reply that was
    // never queued. Opening the listener first means the peer can reach this node during
    // the spawn+register gap, which is exactly the window that widens under suite load.
    // Registering first closes it: the name is live before anyone can connect. Verified by
    // sabotage — a 3 s delay between `node/start` and `register` fails 100% of the time
    // with `TIMEOUT-no-pong`, and passes with this ordering even with that delay retained.
    // Do not "simplify" this back into node-start-first order; a longer deadline cannot fix
    // a dropped message.
    let b_round2 = format!(
        r#"
(let (echoer (spawn (receive ([:ping from] (send from [:pong])))))
  (proc/register :echo echoer)
  (node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
  (proc/sleep 30000))
"#
    );

    // Node A: watch B via reconnect (fast backoff for the test), subscribe,
    // then narrate the down → noconnection-send → up → message-flows sequence.
    let watcher = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(def spec "b@127.0.0.1:{port_b}")
(reconnect/watch spec {{:min-ms 100 :max-ms 400}})
(reconnect/subscribe spec)
(receive
  ([:nodedown _] (io/puts "NODEDOWN-OK"))
  (after 15000 (io/puts "TIMEOUT-no-nodedown")))
;; while down: an opted-in send raises catchable noconnection instead of dropping
(proc/flag :send-errors true)
(io/puts
  (try (do (send {{:name :echo :node (keyword spec)}} [:ping (self)]) "SEND-DID-NOT-RAISE")
    (catch e (if (= (get e :code) "E0060") "NOCONNECTION-OK" (get e :message)))))
(proc/flag :send-errors nil)
(receive
  ([:nodeup up]
    (io/puts "NODEUP-OK")
    ;; the healed link routes: ping B's echoer by registered name
    (send {{:name :echo :node up}} [:ping (self)])
    (receive
      ([:pong] (io/puts "PONG-OK"))
      (after 20000 (io/puts "TIMEOUT-no-pong"))))
  ;; Liveness deadlines, not latency assertions: what this test proves is that the watcher
  ;; heals the link at all. It runs under `make test`, i.e. on a machine saturated by dozens
  ;; of other test processes, where B's restart and A's next backoff attempt can both slip.
  ;; 20 s was not enough there (KI-27) while being ample solo — an unhelpful combination.
  ;; Kept so nodeup + pong together stay well inside nextest's 2 min per-test cap: past that
  ;; the process is killed and you lose the diagnostic these branches exist to print.
  (after 45000 (io/puts "TIMEOUT-no-nodeup")))
"#
    );

    let b1 = spawn_brood(&dir, "b1.blsp", &b_round1);
    wait_until_listening(port_b);
    let a = spawn_brood(&dir, "a.blsp", &watcher);

    // B round 1 exits on its own once A links in. Reap it, then bring B back on
    // the same port for the watcher's retries to find.
    let _ = b1.wait_with_output();
    // Give A a beat to observe the down + run the noconnection send before B
    // returns (the backoff retries tolerate any gap here).
    std::thread::sleep(Duration::from_millis(400));
    let mut b2 = spawn_brood(&dir, "b2.blsp", &b_round2);
    // Assert B2 is actually listening rather than assuming it. Without this the test could
    // not tell "the watcher failed to heal" (the thing under test) from "B never came back"
    // (a harness problem): both surfaced only as A's `[:nodeup]` deadline expiring 20 s
    // later, which is exactly how KI-27 presented.
    wait_until_listening(port_b);

    let out = a.wait_with_output().expect("watcher finished");
    let _ = b2.kill();
    let b2_out = b2.wait_with_output().ok();
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    // B2's own output on the failure path: if the healed link never formed, whether B2 was
    // healthy is the first question, and it used to be unanswerable after the fact.
    let b2_err = b2_out.map_or_default(|output| String::from_utf8_lossy_owned(output.stderr));
    for expect in ["NODEDOWN-OK", "NOCONNECTION-OK", "NODEUP-OK", "PONG-OK"] {
        assert!(
            out.status.success() && stdout.contains(expect),
            "reconnect healing: missing {expect}.\n--- A stdout ---\n{stdout}\n\
             --- A stderr ---\n{stderr}\n--- B2 stderr ---\n{b2_err}"
        );
    }
}

/// KI-27 regression: a test node's port must never come from the kernel's **ephemeral** range.
///
/// The old `free_port` used `bind("127.0.0.1:0")`-and-drop, which draws from exactly the range
/// outbound connections are assigned from — so an unrelated process could be handed the port a
/// node was about to bind, and the node's bind failed with `EADDRINUSE`. That reproduced only
/// under a full `make test` and presented as a 20 s `[:nodeup]` timeout in the reconnect test.
///
/// This asserts the property that makes the collision impossible rather than trying to race it:
/// every allocated port sits below `ip_local_port_range`'s floor, so the kernel never hands it
/// out on its own.
#[test]
fn allocated_ports_are_outside_the_kernel_ephemeral_range() {
    let floor: u16 = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(32768);

    // Deliberately modest: this test shares its process (and so its port slice) with every
    // other test in the file under plain `cargo test`, and draining the slice would push them
    // into reusing ports.
    let mut seen = std::collections::HashSet::new();
    for _ in 0..40 {
        let port = free_port();
        assert!(
            port < floor,
            "free_port() returned {port}, inside the ephemeral range (math/floor {floor}) — an \
             unrelated process's client socket can take it before the node binds (KI-27)"
        );
        assert!(
            port >= 1024,
            "free_port() returned a privileged port {port}"
        );
        assert!(seen.insert(port), "free_port() handed out {port} twice");
    }
}

/// KI-36's structural fix: a message addressed to a **registered name no process holds** is
/// still dropped — deliberately unchanged — but the node that drops it now
/// *says so*, once per name.
///
/// Why this test exists at all. `send` is fire-and-forget, so the sender has already moved on
/// and cannot be told; the receiving node is the only party that knows the message died, and it
/// used to say nothing to anyone. That silence is what made KI-36 cost twelve days and three
/// sightings: a node opened its dist listener before registering the name its peer would
/// immediately address, and the only available symptom was a 20 s deadline expiring with no
/// information. This asserts the line that would have named it in one.
///
/// Covers **both** drop sites (inbound-from-a-peer and local), the **dedup** (a repeated send
/// warns once, so a hot loop cannot flood), and the **opt-out** — the last of which is what
/// gives the other assertions teeth: the same program with `BROOD_NO_DROP_WARN=1` must print
/// nothing, so a warning that fired unconditionally regardless of the code under test would
/// fail here.
#[test]
fn a_dropped_send_to_an_unregistered_name_warns_once() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-dropwarn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    // B holds no `:ghost`, so A's ghost sends land in the hole under test. It holds `:echo`
    // only so A can tell when B has handled them: a link delivers in order, and the drop
    // warning is printed as the frame is routed, so the pong to a ping sent AFTER the ghost
    // sends means the warning is already on B's stderr. B serves until the harness kills
    // it — it used to `(sleep 6000)`, and a loaded box booted A for longer than that, so A
    // dialled a node that had already exited: `connect: Connection refused` (KI-239).
    let b_src = format!(
        r#"
(proc/register :echo (self))
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(defn serve ()
  (receive
    ([:ping from] (do (send from :pong) (serve)))
    (_ (serve))))
(serve)
"#
    );
    // A addresses a name nobody holds: twice remotely (to prove the dedup) and once locally
    // (the second drop site, inside `route`).
    let a_src = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(def peer (node/connect "b@127.0.0.1:{port_b}"))
(send {{:name :ghost :node peer}} [:x])
(send {{:name :ghost :node peer}} [:x])
;; Address the LOCAL node by its authoritative `name@host` (ADR-073) — a bare `:a` is
;; not this node's name, so it would take the unknown-*node* path instead of the
;; unregistered-*name* path this half of the test is about.
(send {{:name :localghost :node (node/name)}} [:x])
(send {{:name :echo :node peer}} [:ping (self)])
(receive (:pong nil) (after 30000 (throw "B never answered the ping")))
(io/puts "A-DONE")
"#
    );

    let run = |quiet: bool| -> (String, String) {
        let env: Vec<(&str, &str)> = if quiet {
            vec![("BROOD_NO_DROP_WARN", "1")]
        } else {
            vec![]
        };
        let mut b = spawn_brood_env(&dir, "dw_b.blsp", &b_src, &env);
        wait_until_listening(port_b);
        let a = spawn_brood_env(&dir, "dw_a.blsp", &a_src, &env);
        let a_out = a.wait_with_output().expect("A finished");
        let _ = b.kill();
        let b_out = b.wait_with_output().ok();
        let a_err = String::from_utf8_lossy_owned(a_out.stderr);
        let b_err = b_out.map_or_default(|output| String::from_utf8_lossy_owned(output.stderr));
        (a_err, b_err)
    };

    // --- armed (the default) ---
    let (a_err, b_err) = run(false);
    let inbound = b_err
        .matches("dropped inbound message for unregistered name :ghost")
        .count();
    assert_eq!(
        inbound, 1,
        "B should warn exactly once for the repeated inbound send (dedup).\n\
         --- B stderr ---\n{b_err}\n--- A stderr ---\n{a_err}"
    );
    assert!(
        a_err.contains("dropped local message for unregistered name :localghost"),
        "A should warn for the local unregistered name.\n--- A stderr ---\n{a_err}"
    );

    // --- opt-out: same program, silenced. This is what proves the assertions above have teeth.
    let (a_quiet, b_quiet) = run(true);
    assert!(
        !b_quiet.contains("unregistered name") && !a_quiet.contains("unregistered name"),
        "BROOD_NO_DROP_WARN=1 must silence both sites.\n\
         --- B stderr ---\n{b_quiet}\n--- A stderr ---\n{a_quiet}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// KI-99's mechanism class, pinned: two test processes running at the same instant must
/// never draw from the same port slice, because both start at offset 0 of theirs and would
/// be handed the SAME first port. Under nextest the slot number is unique among concurrent
/// tests; the pid is only the fallback for plain `cargo test`. Sabotage: make `port_slice`
/// ignore the slot (use the pid) and the first assertion fails.
#[test]
fn concurrent_nextest_slots_never_share_a_port_slice() {
    let slices = 162u16; // SPAN / SLICE in `free_port`
    // Two pids exactly `slices` apart collide on the pid fallback — the KI-99 shape…
    assert_eq!(
        support::port_slice(None, 1000, slices),
        support::port_slice(None, 1000 + slices as u32, slices),
        "the pid fallback CAN collide (that is the point of the slot)"
    );
    // …and the slot separates them regardless of pid.
    assert_ne!(
        support::port_slice(Some(0), 1000, slices),
        support::port_slice(Some(1), 1000 + slices as u32, slices)
    );
    // Every slot below the slice count is its own slice.
    let mut seen = std::collections::HashSet::new();
    for slot in 0..slices as u32 {
        assert!(seen.insert(support::port_slice(Some(slot), 4242, slices)));
    }
}

/// Forward every byte of `from` to `to` until `from` ends — then, unlike a real
/// connection, leave `to` OPEN and silently drain it. The far node never sees a FIN:
/// the shape of a host that vanished (power loss, a dropped network) rather than a
/// process that exited.
fn forward_then_vanish(mut from: TcpStream, mut to: TcpStream) {
    let _ = std::io::copy(&mut from, &mut to);
    let _ = std::io::copy(&mut to, &mut std::io::sink());
}

/// Lines of a child's stdout, each stamped with when it was read, on a channel — so a
/// test can wait for one node's output while driving others.
fn stamped_lines(
    stdout: std::process::ChildStdout,
) -> std::sync::mpsc::Receiver<(Instant, String)> {
    use std::io::BufRead;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if sender.send((Instant::now(), line)).is_err() {
                break;
            }
        }
    });
    receiver
}

/// Wait up to `budget` for a line containing `marker`, collecting everything read
/// into `seen` (for the failure message). Returns when it arrived.
fn await_line(
    lines: &std::sync::mpsc::Receiver<(Instant, String)>,
    marker: &str,
    budget: Duration,
    seen: &mut Vec<String>,
) -> Option<Instant> {
    let deadline = Instant::now() + budget;
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        let (at, line) = lines.recv_timeout(left).ok()?;
        let found = line.contains(marker);
        seen.push(line);
        if found {
            return Some(at);
        }
    }
}

/// **A restarted peer reconnects at once** — it does not wait out the heartbeat.
///
/// P (the first life) links to S through a relay that, when P is killed, keeps S's end of
/// the connection open: P's host "vanished" without a FIN, so S still holds a link to a
/// process that no longer exists, and only its heartbeat would notice — `DOWN_AFTER`
/// (6 s) after the last frame. P comes back under the SAME name and dials S directly.
/// Before the handshake carried an incarnation, S saw a second link from the same
/// connector, called it a duplicate and shut the NEW one down: the restarted P's
/// `node/connect` returned and was immediately followed by `[:nodedown]`, on every retry,
/// until S's heartbeat expired the corpse. Now S replaces the old life's link — and the
/// old life's watchers on S get their node-down then: a `node/monitor` its `[:nodedown]`
/// and a pid monitor on the old P its `:noconnection`.
#[test]
fn a_restarted_peer_reconnects_without_waiting_for_the_heartbeat() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-restart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_s = free_port();
    let port_relay = free_port();
    let port_p1 = free_port();
    let port_p2 = free_port();

    // S: a `:watcher` that, told about the first life's pid, monitors it AND the node,
    // then reports both downs; and an `:echo` for the second life to ping. Names are
    // registered before `node/start` so nothing can reach S before they exist (KI-36).
    let server = format!(
        r#"
(defn watch-downs (n)
  (when (> n 0)
    (receive
      ([:nodedown _] (do (io/puts "OLD-LIFE-NODEDOWN") (watch-downs (dec n))))
      ([:down _ _ reason] (do (io/puts (str "OLD-LIFE-DOWN " reason)) (watch-downs (dec n)))))))
(defn watcher ()
  (receive
    ([:hello from]
      (do (monitor from)
          (node/monitor (first (node/list)))
          (io/puts "WATCHING")
          (watch-downs 2)))))
(proc/register :watcher (spawn (watcher)))
(proc/register :echo (self))
(node/start :s "127.0.0.1:{port_s}" "secret-test-cookie-16+")
(defn serve () (receive ([:ping from] (do (send from [:pong]) (serve))) (_ (serve))))
(serve)
"#
    );
    let first_life = format!(
        r#"
(node/start :p@127.0.0.1 "127.0.0.1:{port_p1}" "secret-test-cookie-16+")
(def s (node/connect "s@127.0.0.1:{port_relay}"))
(send {{:name :watcher :node s}} [:hello (self)])
(defn idle () (do (proc/sleep 1000) (idle)))
(idle)
"#
    );
    let second_life = format!(
        r#"
(node/start :p@127.0.0.1 "127.0.0.1:{port_p2}" "secret-test-cookie-16+")
(def s (node/connect "s@127.0.0.1:{port_s}"))
(node/monitor s)
(send {{:name :echo :node s}} [:ping (self)])
(receive
  ([:pong] :ok)
  ([:nodedown _] (throw "[:nodedown] right after connecting: S refused the restarted peer's link"))
  (after 3000 (throw "no pong over the restarted peer's link")))
(receive
  ([:nodedown _] (throw "the restarted peer's link dropped after connecting"))
  (after 500 :ok))
(io/puts "SECOND-LIFE-OK")
"#
    );

    let relay = std::net::TcpListener::bind(("127.0.0.1", port_relay)).expect("bind relay");
    let mut s = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_s);
    let s_lines = stamped_lines(s.stdout.take().expect("S stdout"));
    // The relay: one connection, P1 → S. The S-side stream is also held here so it
    // outlives both copy threads — S must keep seeing an open, silent connection.
    let held = std::thread::spawn(move || {
        let (first_life_end, _) = relay.accept().expect("relay accept");
        let server_end = TcpStream::connect(("127.0.0.1", port_s)).expect("relay dial S");
        let (inbound, outbound) = (
            first_life_end.try_clone().unwrap(),
            server_end.try_clone().unwrap(),
        );
        std::thread::spawn(move || forward_then_vanish(inbound, outbound));
        let (inbound, outbound) = (server_end.try_clone().unwrap(), first_life_end);
        std::thread::spawn(move || {
            let mut inbound = inbound;
            let mut outbound = outbound;
            let _ = std::io::copy(&mut inbound, &mut outbound);
            // P1 is gone: keep reading S's side so its writes never back up.
            let _ = std::io::copy(&mut inbound, &mut std::io::sink());
        });
        server_end
    });
    let mut p1 = spawn_brood(&dir, "first.blsp", &first_life);

    let mut seen = Vec::new();
    let watching = await_line(&s_lines, "WATCHING", Duration::from_secs(30), &mut seen);
    assert!(
        watching.is_some(),
        "S never started watching the first life.\n--- S stdout ---\n{}",
        seen.join("\n")
    );
    let _server_end_held_open = held.join().expect("relay thread");

    // The first life vanishes. SIGKILL closes ITS socket, but the relay keeps S's open.
    let _ = p1.kill();
    let _ = p1.wait();
    let killed = Instant::now();
    let p2 = spawn_brood(&dir, "second.blsp", &second_life);
    let p2_out = p2.wait_with_output().expect("second life finished");
    let p2_done = Instant::now();
    // Both downs, in either order: each wait collects every line it reads into `seen`.
    let nodedown = await_line(
        &s_lines,
        "OLD-LIFE-NODEDOWN",
        Duration::from_secs(10),
        &mut seen,
    );
    if !seen.iter().any(|line| line.contains("OLD-LIFE-DOWN")) {
        let _ = await_line(
            &s_lines,
            "OLD-LIFE-DOWN",
            Duration::from_secs(10),
            &mut seen,
        );
    }
    let _ = s.kill();
    let s_out = s.wait_with_output().ok();
    let _ = std::fs::remove_dir_all(&dir);

    let p2_stdout = String::from_utf8_lossy(&p2_out.stdout);
    let report = format!(
        "\n--- second life stdout ---\n{p2_stdout}\n--- second life stderr ---\n{}\n\
         --- S stdout ---\n{}\n--- S stderr ---\n{}",
        String::from_utf8_lossy(&p2_out.stderr),
        seen.join("\n"),
        s_out.map_or_default(|output| String::from_utf8_lossy_owned(output.stderr))
    );
    assert!(
        p2_out.status.success() && p2_stdout.contains("SECOND-LIFE-OK"),
        "the restarted peer could not reconnect while S held its old life's link{report}"
    );
    assert!(
        seen.iter()
            .any(|line| line.contains("OLD-LIFE-DOWN") && line.contains("noconnection")),
        "a pid monitor on the old life must get :noconnection{report}"
    );
    // The node-down of the old life fires when the new life links, not when the heartbeat
    // gets round to it: by the time the second life has finished (plus slack for the
    // printing process), S has already said so.
    let nodedown = nodedown.unwrap_or_else(|| panic!("no [:nodedown] for the old life{report}"));
    assert!(
        nodedown <= p2_done + Duration::from_secs(1),
        "the old life's [:nodedown] came {:?} after the kill, {:?} after the second life \
         had already linked and finished — the heartbeat's timing, not the reconnect's{report}",
        nodedown - killed,
        nodedown.saturating_duration_since(p2_done)
    );
}

/// **A second `node/connect` to a live peer leaves its link alone**, however it is spelled.
///
/// The peer is `ed@127.0.0.1`, listening on TCP and on its local Unix socket. The client
/// links over TCP, sets up a node monitor and a pid monitor, then connects again by the
/// bare name `"ed"` (twice). That spelling claims `ed@<this host>` and reaches a different
/// address, so nothing short of a handshake can tell it is the same node: the dial
/// happens, and the handshake then sees a second link from the same connector to the SAME
/// life of the peer. Tearing the live link down for it would fire `:noconnection` to every
/// monitor and kill every non-trapping linked process — so it must lose, and nobody may
/// hear about it. (The repeat over the same address is answered without dialing at all.)
#[test]
fn a_bare_name_connect_to_a_live_peer_does_not_disturb_its_link() {
    let _g = port_lock();
    let home = std::env::temp_dir().join(format!("brood-bare-reconnect-{}", std::process::id()));
    let run = home.join("run");
    let config = home.join(".config");
    std::fs::create_dir_all(&run).unwrap();
    let port = free_port();
    let env: Vec<(&str, &str)> = vec![
        ("HOME", home.to_str().unwrap()),
        ("XDG_CONFIG_HOME", config.to_str().unwrap()),
        ("XDG_RUNTIME_DIR", run.to_str().unwrap()),
    ];
    let server = format!(
        r#"
(defn worker () (receive (:stop nil) (_ (worker))))
(defn serve ()
  (receive
    ([:hello from] (do (send from [:pid (spawn (worker))]) (serve)))
    ([:ping from] (do (send from [:pong]) (serve)))
    (_ (serve))))
(proc/register :echo (self))
(node/start :ed@127.0.0.1 "127.0.0.1:{port}")
(node/also-listen)
(serve)
"#
    );
    let client = format!(
        r#"
(node/start :cli)
(defn tc (f n) (try (f) (catch e (if (> n 0) (do (proc/sleep 100) (tc f (- n 1))) (throw e)))))
(def ed (tc (fn () (node/connect "ed@127.0.0.1:{port}")) 50))
(send {{:name :echo :node ed}} [:hello (self)])
(def worker (receive ([:pid p] p) (after 30000 (throw "no worker pid"))))
(monitor worker)
(node/monitor ed)
(def again (tc (fn () (node/connect "ed")) 50))
(def thrice (node/connect "ed"))
(when (not (and (= again ed) (= thrice ed)))
  (throw (str "connects named different nodes: " ed " " again " " thrice)))
(receive
  ([:nodedown n] (throw (str "a second connect to a live peer fired [:nodedown " n "]")))
  ([:down _ _ reason] (throw (str "a second connect to a live peer fired a monitor DOWN: " reason)))
  (after 1500 :ok))
(when (not (= (node/list) (list ed))) (throw (str "expected exactly one link, got " (node/list))))
(send {{:name :echo :node ed}} [:ping (self)])
(receive ([:pong] :ok) (after 30000 (throw "no pong after the second connect")))
(io/puts "SECOND-CONNECT-OK")
"#
    );

    let mut server_child = spawn_brood_env(&home, "bserver.blsp", &server, &env);
    wait_until_listening(port);
    let client_child = spawn_brood_env(&home, "bclient.blsp", &client, &env);
    let out = client_child.wait_with_output().expect("client finished");
    let _ = server_child.kill();
    let server_out = server_child.wait_with_output().expect("server reaped");
    let _ = std::fs::remove_dir_all(&home);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("SECOND-CONNECT-OK"),
        "a second connect to a live peer disturbed its link.\n--- stdout ---\n{stdout}\n\
         --- stderr ---\n{}\n--- server stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&server_out.stderr)
    );
}

/// A GUEST link (ADR-415): the host grants a second cookie scoped to `:echo`, naming the
/// guest "alice". The guest reaches `:echo` and the pid `:echo` answered from, and is told
/// who it is by the grant — but a message to `:secret`, a remote spawn, and a message
/// carrying a closure are all dropped on the host, which never runs or receives them.
#[test]
fn a_guest_link_reaches_what_it_was_given_and_ships_no_code() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-guest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(proc/register :echo (self))
(proc/register :secret (spawn (fn () (receive (_ (io/puts "SECRET-REACHED"))))))
(node/start :a "127.0.0.1:{port_a}" "full-node-cookie-16+")
(node/serve-spawns)
(node/grant-guest "guest-cookie-0123456789" {{:names [:echo] :as "alice"}})
(defn serve ()
  (receive
    ([:hi from] (do (send from [:pong (self) (node/peer-grant from) (node/list) from]) (serve)))
    ([:ping from] (do (send from [:pong-by-pid]) (serve)))
    ([:run f reply] (do (send reply [:ran (f)]) (serve)))
    (_ (serve))))
(serve)
"#
    );

    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "guest-cookie-0123456789")
(node/connect "a@127.0.0.1:{port_a}")
(send {{:name :echo :node :a@127.0.0.1}} [:hi (self)])
(def reply (receive ([:pong p grant ns me] [p grant ns me]) (after 30000 (throw "no reply by name"))))
(io/puts (str "AS=" (:as (second reply))))
(io/puts (str "CLAIMED=" (:claimed (second reply))))
(io/puts (str "HOSTNODES=" (nth reply 2)))
(io/puts (str "SELF-BACK=" (= (nth reply 3) (self))))
(send {{:name :secret :node :a@127.0.0.1}} [:x])
(node/spawn :a@127.0.0.1 (io/puts "SPAWNED"))
(send (first reply) [:run (fn () 42) (self)])
(receive ([:ran _] (io/puts "CLOSURE-RAN")) (after 1500 (io/puts "CLOSURE-DROPPED")))
(send (first reply) [:ping (self)])
(receive ([:pong-by-pid] (io/puts "PID-OK")) (after 30000 (throw "no reply by pid")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);

    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_out = String::new();
    if let Some(mut o) = a.stdout.take() {
        let _ = o.read_to_string(&mut a_out);
    }
    let mut a_err = String::new();
    if let Some(mut e) = a.stderr.take() {
        let _ = e.read_to_string(&mut a_err);
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let report = format!(
        "--- guest stdout ---\n{stdout}\n--- guest stderr ---\n{stderr}\n--- host stdout ---\n{a_out}\n--- host stderr ---\n{a_err}"
    );
    assert!(out.status.success(), "guest failed.\n{report}");
    assert!(
        stdout.contains("AS=alice"),
        "the grant names the guest.\n{report}"
    );
    // ADR-425: the host knows the guest by a name it minted, never the `b@…` it claimed,
    // and its pids cross the link in each side's own spelling — the client's own pid,
    // echoed back by the host, is still its own.
    let line = |prefix: &str| {
        stdout
            .lines()
            .find(|l| l.starts_with(prefix))
            .unwrap_or("")
            .to_string()
    };
    assert!(
        line("HOSTNODES=").contains("guest~"),
        "the host registers a guest under a name it minted.\n{report}"
    );
    assert!(
        line("CLAIMED=").contains("b@127.0.0.1"),
        "peer-grant tells the host what the guest called itself.\n{report}"
    );
    assert!(
        line("SELF-BACK=").contains("true"),
        "a guest's own pid comes back to it as its own.\n{report}"
    );
    assert!(
        stdout.contains("CLOSURE-DROPPED"),
        "a closure must not reach the host.\n{report}"
    );
    assert!(
        stdout.contains("PID-OK"),
        "a pid the guest was sent is reachable.\n{report}"
    );
    assert!(
        !a_out.contains("SECRET-REACHED"),
        "a name outside the grant is unreachable.\n{report}"
    );
    assert!(
        !a_out.contains("SPAWNED"),
        "a guest cannot spawn on the host.\n{report}"
    );
}

/// A wire quit key (ADR-491) is a vector matched on any lane, so a GUEST link (ADR-415)
/// that can reach a loop's pid could stop its turn with `[:key :ctrl-g]`. It must not: a key
/// from another node interrupts only when it comes from the client the loop serves
/// (`proc/set-quit-key`'s `from`) or from a full peer. Here the guest reaches `:ui` by its
/// grant: its C-g leaves a turn with no `from` to run to its ceiling, and stops one whose
/// `from` is the guest's own pid.
#[test]
fn a_guest_link_stops_a_turn_only_as_the_loops_own_client() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-guest-quit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "full-node-cookie-16+")
(node/grant-guest "guest-cookie-0123456789" {{:names [:ui] :as "alice"}})
(defn spin (n) (spin (inc n)))
(defn turn (label from)
  (proc/set-quit-key [:key :ctrl-g] 0 from)
  (let (r (proc/interruptible 3000 (fn () (spin 0))))
    (io/puts (str label "=" (if (= (:message (second r)) "quit") "QUIT" "CEILING")))))
(defn ui ()
  (let (client (receive ([:hi from] from)))
    (do (send client [:go 1])
        (turn "OPEN" nil)
        (send client [:go 2])
        (turn "SERVED" client)
        (send client [:done]))))
(proc/register :ui (spawn (ui)))
(receive (_ nil))
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "guest-cookie-0123456789")
(node/connect "a@127.0.0.1:{port_a}")
(def ui {{:name :ui :node :a@127.0.0.1}})
(send ui [:hi (self)])
(receive ([:go 1] nil) (after 30000 (throw "no first turn")))
(proc/sleep 300)
(send ui [:key :ctrl-g true])
(receive ([:go 2] nil) (after 30000 (throw "no second turn")))
(proc/sleep 300)
(send ui [:key :ctrl-g true])
(receive ([:done] (io/puts "DONE")) (after 30000 (throw "no end")))
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let mut a_out = String::new();
    if let Some(mut o) = a.stdout.take() {
        let _ = o.read_to_string(&mut a_out);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let report = format!(
        "--- guest stdout ---\n{}\n--- guest stderr ---\n{}\n--- host stdout ---\n{a_out}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "guest failed.\n{report}");
    assert!(
        a_out.contains("OPEN=CEILING"),
        "a guest's C-g stopped a turn that is not its own.\n{report}"
    );
    assert!(
        a_out.contains("SERVED=QUIT"),
        "the loop's own client could not stop its turn.\n{report}"
    );
}

/// Mailbox lanes cross a node link (ADR-492): a `proc/send-priority` from a peer is
/// taken by `proc/take-priority` ahead of the plain messages the same peer sent before
/// it, and a `proc/send-latest` from a peer supersedes the queued message with its key,
/// queueing at the back as a local one does — by pid and by `{:name :node}` address.
/// The inbox waits in a selective receive for `[:go …]`, so everything else the client
/// sent before it is queued when it looks.
#[test]
fn mailbox_lanes_cross_a_node_link() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-lanes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();

    let server = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn drain (acc) (receive (m (drain (conj acc m))) (after 0 acc)))
(defn inbox ()
  (receive ([:hello from] (send from [:inbox (self)])))
  (receive ([:go from] (let (urgent (proc/take-priority)
                             rest (drain []))
                         (send from [:seen urgent rest])))))
(proc/register :inbox (spawn (inbox)))
(receive (:never :x))
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(def by-name {{:name :inbox :node :a@127.0.0.1}})
(send by-name [:hello (self)])
(def inbox (receive ([:inbox p] p) (after 30000 (throw "no reply from the inbox"))))
(send inbox [:plain 1])
(proc/send-latest inbox :view [:view 1])
(send by-name [:plain 2])
(proc/send-priority by-name [:urgent 1])
(proc/send-latest by-name :view [:view 2])
(send inbox [:plain 3])
(send inbox [:go (self)])
(def seen (receive ([:seen urgent rest] [urgent rest]) (after 30000 :no-reply)))
(def want [[[:urgent 1]] [[:plain 1] [:plain 2] [:view 2] [:plain 3]]])
(when (not (= seen want))
  (throw (str "lanes did not cross the link: got " (pr-str seen) ", want " (pr-str want))))
(io/puts "LANES-ACROSS-NODES-OK")
"#
    );

    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("LANES-ACROSS-NODES-OK"),
        "cross-node lanes failed.\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Nodes of different minors do not link, whichever dials, and the dialer's `node/connect`
/// raises naming both versions (ADR-673 §3, ADR-699). The other minor is said with
/// `BROOD_DIST_VERSION`; the claim `0.0` is one no real build has.
fn another_minor_is_refused(other_dials: bool) {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!(
        "brood-dist-minor-{}-{}",
        other_dials,
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();
    let server = format!(
        r#"
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(receive (:never :x))
"#
    );
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(io/puts (try (do (node/connect "a@127.0.0.1:{port_a}") "UNEXPECTED-CONNECT")
              (catch e (str "REFUSED: " (error-message e)))))
"#
    );
    let other: &[(&str, &str)] = &[("BROOD_DIST_VERSION", "0.0")];
    let (server_env, client_env) = if other_dials {
        (&[][..], other)
    } else {
        (other, &[][..])
    };
    let mut a = spawn_brood_env(&dir, "server.blsp", &server, server_env);
    wait_until_listening(port_a);
    let b = spawn_brood_env(&dir, "client.blsp", &client, client_env);
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let ours = brood::VERSION
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".");
    assert!(
        stdout.contains("REFUSED: ")
            && stdout.contains("Brood 0.0")
            && stdout.contains(&format!("Brood {ours}"))
            && stdout.contains("one major.minor"),
        "another minor must be refused, naming both versions (other dials: {other_dials}).\n--- stdout ---\n{stdout}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_node_of_another_minor_dialing_is_refused_naming_both_versions() {
    another_minor_is_refused(true);
}

#[test]
fn dialing_a_node_of_another_minor_is_refused_naming_both_versions() {
    another_minor_is_refused(false);
}

/// Two nodes stopped together, as in a paused container or virtual machine, for longer than
/// the silence that declares a peer dead: neither heard the other because neither ran, and
/// the link is healthy when they go on.
#[cfg(unix)]
#[test]
fn a_link_outlives_a_pause_of_both_its_nodes() {
    let _g = port_lock();
    let dir = std::env::temp_dir().join(format!("brood-dist-pause-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port_a = free_port();
    let port_b = free_port();
    let server = format!(
        r#"
(proc/register :echo (self))
(node/start :a "127.0.0.1:{port_a}" "secret-test-cookie-16+")
(defn serve () (receive ([:hi from] (do (send from :hello) (serve))) (_ (serve))))
(serve)
"#
    );
    let ready = dir.join("ready");
    let client = format!(
        r#"
(node/start :b "127.0.0.1:{port_b}" "secret-test-cookie-16+")
(node/connect "a@127.0.0.1:{port_a}")
(node/monitor :a@127.0.0.1)
(file/spit "{}" "ready")
(receive ([:nodedown _] (throw "the link was declared down")) (after 20000 nil))
(send {{:name :echo :node :a@127.0.0.1}} [:hi (self)])
(receive (:hello (io/puts "LINK-OK")) (after 10000 (throw "no answer over the link")))
"#,
        ready.display()
    );
    let mut a = spawn_brood(&dir, "server.blsp", &server);
    wait_until_listening(port_a);
    let b = spawn_brood(&dir, "client.blsp", &client);
    let asked = Instant::now();
    while !ready.exists() && asked.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let signal = |name: &str| {
        let sent = std::process::Command::new("kill")
            .args([name, &a.id().to_string(), &b.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success(), "both nodes are there to be signalled");
    };
    signal("-STOP");
    std::thread::sleep(Duration::from_secs(9));
    signal("-CONT");
    let out = b.wait_with_output().expect("client finished");
    let _ = a.kill();
    let _ = a.wait();
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("LINK-OK"),
        "client failed.\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
}
