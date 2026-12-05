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
//! (`VecStore::Shared`) are released, so a live vector over such a buffer knows at once that it
//! holds it alone and its next `conj` goes in place (ADR-511), exactly as when the whole
//! space was dropped inline. Only a buffer an old vector has held can be shared with a live
//! vector (`AppendBuf::old_held`); the space notes the stores over those as they are made
//! (`Slabs::shared_vectors`), so the pause visits them alone, and every other hold — and a
//! buffer's last — goes with the space: nothing live reaches those buffers.
//! Everything else in a slab is owned by it alone.
//!
//! The thread costs each process ~66 MB of address space once, at its first collection: glibc's
//! 64 MB malloc arena for a new thread (reserved, not resident; Rust's thread start calls glibc
//! malloc) and its 2 MB stack — measured 2026-12-03 with a stand-alone thread (`MALLOC_ARENA_MAX=1`:
//! 2 MB). Hand-offs add nothing after that (200 of 5 MB: none).
//!
//! One space may wait while the reclaimer frees another; a third is freed inline, as before —
//! so the memory held for later freeing is at most two spaces. (A rendezvous, the reclaimer
//! taking a space only while idle, freed 3.4% of the course's minors inline, 1.7 ms each; one
//! waiting, 1.1%, and the minor's p99 2.9 → 1.8 ms, 2026-12-03.)
//! Freed inline also under Miri and on wasm (no threads), and with `BROOD_GC_RECLAIM_INLINE=1`
//! (for an A/B).

use super::*;

/// Free `space` — a collection's source, unreachable now — off the pause where possible:
/// true when the reclaimer took it, false when it was freed here (one space already waiting, no
/// reclaimer thread, or `BROOD_GC_RECLAIM_INLINE`). The collector's trace says which.
pub(in crate::core::heap) fn release(mut space: Slabs) -> bool {
    if inline() {
        drop(space);
        return false;
    }
    // In the pause: the dead vectors' holds on shared append buffers — the slots the space
    // noted as it filled, not a walk of every vector.
    #[cfg(debug_assertions)]
    let all_shared = space
        .vectors
        .iter()
        .filter(|store| matches!(store, VecStore::Shared { buf, .. } if buf.old_held()))
        .count();
    // Only a buffer an old vector has held can be shared with a live vector (a survivor gets
    // a buffer of its own), so only those holds are visited (`Slabs::shared_vectors`); every
    // other goes to the reclaimer with the space, untouched, its buffer reached by nothing
    // live. Of the visited, one that is its buffer's last is kept too, for the same reason:
    // letting it go here freed the buffer in the pause. Each other is let go here, a count
    // taken down, so a live vector over its buffer holds it alone at once. (Visiting every
    // shared store, and freeing the buffers whose last hold it let go, was 130-180 us of a
    // minor over `conj`-built vectors, 2026-12-03.)
    #[cfg(debug_assertions)]
    let mut seen = 0usize;
    for &index in &space.shared_vectors {
        if let Some(store) = space.vectors.get_mut(index as usize)
            && let VecStore::Shared { buf, .. } = store
        {
            #[cfg(debug_assertions)]
            {
                seen += 1;
            }
            if Arc::strong_count(buf) > 1 {
                *store = VecStore::Inline {
                    len: 0,
                    items: [Value::nil(); INLINE_VEC_CAP],
                };
            }
        }
    }
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        seen, all_shared,
        "a VecStore::Shared over an old-held buffer went into a space's vectors without `Slabs::note_vector`"
    );
    match reclaimer().try_send(space) {
        Ok(()) => true,
        Err(
            std::sync::mpsc::TrySendError::Full(space)
            | std::sync::mpsc::TrySendError::Disconnected(space),
        ) => {
            drop(space);
            false
        }
    }
}

fn inline() -> bool {
    if cfg!(any(miri, target_arch = "wasm32")) {
        return true;
    }
    static INLINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::diagnostics::debug_flags::is_set(&INLINE, "BROOD_GC_RECLAIM_INLINE")
}

/// The way to the reclaimer: one space may wait in it (the module's doc).
fn reclaimer() -> &'static std::sync::mpsc::SyncSender<Slabs> {
    static QUEUE: std::sync::OnceLock<std::sync::mpsc::SyncSender<Slabs>> =
        std::sync::OnceLock::new();
    QUEUE.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::sync_channel::<Slabs>(1);
        // A started thread runs detached. With no thread to be had the receiver is gone with
        // the closure, so every send is refused and the space freed inline.
        let _ = std::thread::Builder::new()
            .name("brood-gc-reclaim".into())
            .spawn(move || {
                for space in receive {
                    drop(space);
                }
            });
        send
    })
}
