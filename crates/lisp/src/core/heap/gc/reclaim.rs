//! Reclaiming a collection's dead source space off the collector's pause.
//!
//! A minor collection ends by dropping the nursery it copied out of, which frees every object
//! that didn't survive one by one: each dead vector's, string's and map's own buffer. In a
//! 60 fps game that was most of each minor's pause (womanblend's course, 2026-12-03: the copy
//! 0.4 ms, the drop 1.3 ms at the median and 2.1 at p90). None of it needs the heap: the
//! space is unreachable once the survivors are copied and the roots rewritten. So it goes to
//! one reclaimer thread, which frees it while the program runs on.
//!
//! What must still happen in the pause: the dead vectors' references to shared append buffers
//! (`VecStore::Shared`) are released, so a survivor over such a buffer knows at once that it
//! holds it alone and its next `conj` goes in place (ADR-511), exactly as when the whole
//! space was dropped inline. Everything else in a slab is owned by it alone.
//!
//! The thread costs each process ~66 MB of address space once, at its first collection: glibc's
//! 64 MB malloc arena for a new thread (reserved, not resident; Rust's thread start calls glibc
//! malloc) and its 2 MB stack — measured 2026-12-03 with a stand-alone thread (`MALLOC_ARENA_MAX=1`:
//! 2 MB). Hand-offs add nothing after that (200 of 5 MB: none).
//!
//! A space is handed over only while the reclaimer is idle (a rendezvous, no queue): if it is
//! still freeing the last one, this one is freed inline, as before — so the memory held for later
//! freeing is never more than the one space being freed.
//! Freed inline also under Miri and on wasm (no threads), and with `BROOD_GC_RECLAIM_INLINE=1`
//! (for an A/B).

use super::*;

/// Free `space` — a collection's source, unreachable now — off the pause where possible.
pub(in crate::core::heap) fn release(mut space: Slabs) {
    if inline() {
        drop(space);
        return;
    }
    // In the pause: the dead vectors' holds on shared append buffers.
    for store in space.vectors.iter_mut() {
        if matches!(store, VecStore::Shared { .. }) {
            *store = VecStore::Inline {
                len: 0,
                items: [Value::nil(); INLINE_VEC_CAP],
            };
        }
    }
    if let Err(
        std::sync::mpsc::TrySendError::Full(space)
        | std::sync::mpsc::TrySendError::Disconnected(space),
    ) = reclaimer().try_send(space)
    {
        drop(space);
    }
}

fn inline() -> bool {
    if cfg!(any(miri, target_arch = "wasm32")) {
        return true;
    }
    static INLINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::diagnostics::debug_flags::is_set(&INLINE, "BROOD_GC_RECLAIM_INLINE")
}

/// The way to the reclaimer: a rendezvous, so a space is taken only by an idle reclaimer and
/// never waits behind another.
fn reclaimer() -> &'static std::sync::mpsc::SyncSender<Slabs> {
    static QUEUE: std::sync::OnceLock<std::sync::mpsc::SyncSender<Slabs>> =
        std::sync::OnceLock::new();
    QUEUE.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::sync_channel::<Slabs>(0);
        let spawned = std::thread::Builder::new()
            .name("brood-gc-reclaim".into())
            .spawn(move || {
                for space in receive {
                    drop(space);
                }
            });
        if spawned.is_err() {
            // No thread to be had: the receiver is gone with the closure, so every send is
            // refused and freed inline.
        }
        send
    })
}
