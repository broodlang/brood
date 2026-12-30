//! Liveness detection: one shared OS thread probes every link on a fixed
//! cadence, declaring a link **down** (and tearing it down via `Shutdown::Both`)
//! when it's been silent past [`DOWN_AFTER`].
//!
//! Pulled out of the connection lifecycle so the timing constants and the
//! "single thread, started lazily" detail aren't tangled with the dial /
//! accept / register code. Inbound frames refresh `last_seen` directly from
//! the reader thread (which lives in `dist::mod`) — this module only reads
//! that timestamp.

use std::io;
use std::net::Shutdown;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::Duration;

use super::wire::{Frame, encode_payload};
use super::{NODES, now_millis};

/// How often the (single, shared) heartbeat thread wakes up to inspect each link.
/// A `Ping` is only sent to a link that has been idle for at least this long —
/// an active link that is already exchanging frames never receives a gratuitous probe.
pub(super) const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);

/// A link with no inbound frame (data, `Ping`, or `Pong`) for this long is
/// declared **down**: we `shutdown` its socket, which tears it down and fires
/// `[:nodedown name]` to its watchers. Several heartbeat intervals, so a single
/// dropped probe doesn't flap a healthy link.
const DOWN_AFTER: Duration = Duration::from_secs(6);

static HEARTBEAT_STARTED: AtomicBool = AtomicBool::new(false);

/// Start the single shared heartbeat thread, on the first established link. `establish`
/// calls this for every link; once the thread runs, the calls are no-ops.
///
/// Not a `Once`: the OS can refuse the thread (`EAGAIN` under a thread or task limit), and
/// a panic inside `call_once` would poison it, failing every later link. A refusal
/// releases the claim instead, so the next link tries again.
pub(super) fn ensure_heartbeat() {
    if HEARTBEAT_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let started = std::thread::Builder::new()
        .name("dist-heartbeat".into())
        // Re-spawn on panic so a single bad iteration doesn't silently stop
        // liveness detection for the rest of the process lifetime.
        .spawn(|| {
            loop {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(heartbeat_loop));
                eprintln!("dist: heartbeat thread panicked; restarting");
                std::thread::sleep(HEARTBEAT_INTERVAL);
            }
        });
    if let Err(error) = started {
        HEARTBEAT_STARTED.store(false, Ordering::Release);
        eprintln!(
            "dist: cannot start the heartbeat thread ({error}); a dead peer goes unnoticed until the next link starts one"
        );
    }
}

/// Since when this node has been watching its links, after a sleep from `slept_at` to `now`.
/// A sleep that took a whole interval too long means the node itself was stopped (a paused
/// container or virtual machine, a `SIGSTOP`). What a peer sent meanwhile is unread, and one
/// stopped along with it sent nothing, so the watch starts again: the silence so far is no
/// evidence, and a peer that is really gone is found one [`DOWN_AFTER`] later.
fn watched_since(watching_since: u64, slept_at: u64, now: u64) -> u64 {
    let stopped = now.saturating_sub(slept_at) >= 2 * HEARTBEAT_INTERVAL.as_millis() as u64;
    if stopped { now } else { watching_since }
}

/// On each tick, inspect every link. Three tiers by silence duration:
///
/// * `elapsed > DOWN_AFTER` — link is dead; `shutdown` it (reader calls `drop_link`
///   → `[:nodedown]`).
/// * `HEARTBEAT_INTERVAL < elapsed ≤ DOWN_AFTER` — link has been idle for at least
///   one interval; send a `Ping` so the peer's `Pong` refreshes `last_seen`.
/// * `elapsed ≤ HEARTBEAT_INTERVAL` — received a frame within the last interval;
///   the link is clearly active, skip the probe.
///
/// Only silence this node was running to hear counts ([`watched_since`]).
///
/// The idle gate is the key safety property: a high-traffic link whose bounded
/// writer queue is momentarily full would otherwise hit `try_send` failure on a
/// gratuitous `Ping` and be torn down, mistaking backpressure for a dead peer.
fn heartbeat_loop() {
    // One shared Ping payload for every link, every tick: each send is an
    // `Arc::clone` (atomic incr), not a `Vec` copy. The payload is plaintext; each
    // link's writer seals it with that direction's next nonce (ADR-089), so the
    // same shared buffer yields distinct ciphertext per link — no nonce reuse.
    let ping: Arc<Vec<u8>> = match encode_payload(&Frame::Ping) {
        Ok(b) => Arc::new(b),
        Err(e) => {
            // The Ping frame has no variable-width fields, so this can't fail
            // in practice; if it ever does, abort the loop cleanly rather than
            // panic — `ensure_heartbeat`'s restart machinery will re-enter.
            eprintln!("dist: cannot encode Ping: {}", io::Error::other(e));
            return;
        }
    };
    let down_after_ms = DOWN_AFTER.as_millis() as u64;
    let idle_after_ms = HEARTBEAT_INTERVAL.as_millis() as u64;
    let mut watching_since = now_millis();
    loop {
        let slept_at = now_millis();
        std::thread::sleep(HEARTBEAT_INTERVAL);
        let now = now_millis();
        watching_since = watched_since(watching_since, slept_at, now);
        // Snapshot under the lock, then act without holding it (shutdown/send can block).
        // (sock, tx, last_seen_millis) per link.
        type LinkSnapshot = (Arc<super::Stream>, SyncSender<super::Outbound>, u64);
        let links: Vec<LinkSnapshot> = {
            let nodes = crate::core::sync::read(&NODES);
            nodes
                .values()
                .map(|c| {
                    (
                        Arc::clone(&c.sock),
                        c.tx.clone(),
                        c.last_seen.load(Ordering::Acquire),
                    )
                })
                .collect()
        };
        for (sock, tx, last) in links {
            let elapsed = now.saturating_sub(last);
            if now.saturating_sub(last.max(watching_since)) >= down_after_ms {
                // Silent for DOWN_AFTER or longer → declare dead.
                let _ = sock.shutdown(Shutdown::Both);
            } else if elapsed > idle_after_ms {
                // Idle for at least one interval → probe.
                match tx.try_send(Arc::clone(&ping).into()) {
                    Ok(()) => {}
                    // Writer thread is gone — link is already dead.
                    Err(TrySendError::Disconnected(_)) => {
                        let _ = sock.shutdown(Shutdown::Both);
                    }
                    // Queue is full: the writer is alive but stalled behind TCP
                    // flow-control (peer slow to drain). This is backpressure, not
                    // death — the same condition the idle gate protects against for
                    // active links. Skip the probe; DOWN_AFTER will catch a genuinely
                    // wedged peer once the silence window expires.
                    Err(TrySendError::Full(_)) => {}
                }
            }
            // else: received a frame within the last interval — active link, skip probe.
        }
    }
}
