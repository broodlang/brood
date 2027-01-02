//! How a section's bytes lie in the startup image: plain, or packed with LZ4 (ADR-1041), and
//! sealed with a checksum, so that damage is found before anything is defined from it (KI-513).
//!
//! A project that builds large data as it loads (a game's drawn circuits, 474 MB of floats)
//! has an image of hundreds of megabytes, one in every checkout. Packed it is a third of that,
//! for a tenth of a second at the start. A section is cut into blocks that unpack apart, so a
//! few threads share a large one; a small section is left plain and costs nothing.
//!
//! A stored section is its entry count (4 bytes, never packed: a copied section's is read
//! without unpacking it), then one of:
//! - [`PLAIN`], the rest of the section;
//! - [`PACKED`], the length of the rest (u64), the number of blocks (u32), each block's packed
//!   length (u32), the blocks.
//!
//! The checksum (CRC-32, 4 bytes) of all of that comes last.

/// The bytes of a stored section before its own: the entry count and the form.
const PREFIX: usize = 5;
const PLAIN: u8 = 0;
#[cfg(feature = "image-compression")]
const PACKED: u8 = 1;

/// Append `section` (its entry count first) to `out` as an image stores it.
pub(super) fn store(out: &mut Vec<u8>, section: &[u8]) {
    let start = out.len();
    let (count, rest) = section.split_at(4);
    out.extend_from_slice(count);
    if !pack(out, rest) {
        out.push(PLAIN);
        out.extend_from_slice(rest);
    }
    seal(out, start);
}

#[cfg(feature = "image-compression")]
fn pack(out: &mut Vec<u8>, rest: &[u8]) -> bool {
    lz4::pack(out, rest)
}

#[cfg(not(feature = "image-compression"))]
fn pack(_: &mut Vec<u8>, _: &[u8]) -> bool {
    false
}

/// Append the checksum of what `out` holds from `start` on.
pub(super) fn seal(out: &mut Vec<u8>, start: usize) {
    let checksum = crc32fast::hash(&out[start..]);
    out.extend_from_slice(&checksum.to_le_bytes());
}

/// Take the checksum off the end of `sealed`, or answer None when it is not that of the rest.
pub(super) fn unseal(mut sealed: Vec<u8>) -> Option<Vec<u8>> {
    let (bytes, checksum) = sealed.split_last_chunk::<4>()?;
    if crc32fast::hash(bytes) != u32::from_le_bytes(*checksum) {
        return None;
    }
    sealed.truncate(sealed.len() - 4);
    Some(sealed)
}

/// A section read back: its entry count, and the bytes its entries start in at the offset given.
/// None when they are no stored section, or one that is damaged.
pub(super) fn open(stored: Vec<u8>) -> Option<(u32, Vec<u8>, u64)> {
    let stored = unseal(stored)?;
    let count = u32::from_le_bytes(stored.get(..4)?.try_into().ok()?);
    match *stored.get(4)? {
        PLAIN => Some((count, stored, PREFIX as u64)),
        #[cfg(feature = "image-compression")]
        PACKED => Some((count, lz4::unpack(&stored[PREFIX..])?, 0)),
        _ => None,
    }
}

#[cfg(feature = "image-compression")]
mod lz4 {
    use std::sync::atomic::{AtomicBool, Ordering};

    use lz4_flex::block;

    /// What is packed and unpacked at once.
    const BLOCK: usize = 1 << 20;
    /// A section smaller than this is left plain: all of them together are 2% of a large image.
    const PACK_FROM: usize = BLOCK;
    /// Threads that share a large section, the one that asks included. More gain little, and the
    /// machine has other work.
    const THREADS: usize = 4;
    /// The most a byte of LZ4 stands for: what bounds the reservation a file can ask for.
    const MOST_PER_BYTE: usize = 255;

    /// Append `rest` packed, or answer false with `out` as it was: too small, or no smaller packed.
    pub(super) fn pack(out: &mut Vec<u8>, rest: &[u8]) -> bool {
        if rest.len() < PACK_FROM {
            return false;
        }
        let mut blocks: Vec<Vec<u8>> = vec![Vec::new(); rest.len().div_ceil(BLOCK)];
        share(rest.chunks(BLOCK).zip(&mut blocks), |(plain, packed)| {
            *packed = block::compress(plain);
            true
        });
        let packed: usize = blocks.iter().map(Vec::len).sum();
        if packed >= rest.len() {
            return false;
        }
        out.push(super::PACKED);
        out.extend_from_slice(&(rest.len() as u64).to_le_bytes());
        out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        for block in &blocks {
            out.extend_from_slice(&(block.len() as u32).to_le_bytes());
        }
        for block in &blocks {
            out.extend_from_slice(block);
        }
        true
    }

    pub(super) fn unpack(stored: &[u8]) -> Option<Vec<u8>> {
        let (length, stored) = stored.split_first_chunk::<8>()?;
        let (count, stored) = stored.split_first_chunk::<4>()?;
        let length = usize::try_from(u64::from_le_bytes(*length)).ok()?;
        let count = u32::from_le_bytes(*count) as usize;
        let (lengths, mut stored) = stored.split_at_checked(count.checked_mul(4)?)?;
        if length.div_ceil(BLOCK) != count || length / MOST_PER_BYTE > stored.len() {
            return None;
        }
        let mut blocks = Vec::with_capacity(count);
        for packed in lengths.as_chunks::<4>().0 {
            let (block, after) = stored.split_at_checked(u32::from_le_bytes(*packed) as usize)?;
            blocks.push(block);
            stored = after;
        }
        let mut plain = vec![0u8; length];
        share(plain.chunks_mut(BLOCK).zip(blocks), |(plain, packed)| {
            block::decompress_into(packed, plain).is_ok_and(|written| written == plain.len())
        })
        .then_some(plain)
    }

    /// Do `work` on every job, a few threads sharing them, and say whether all of it succeeded.
    /// The caller works too, so a thread that cannot be started costs time and nothing else.
    fn share<Job: Send>(
        jobs: impl ExactSizeIterator<Item = Job> + Send,
        work: impl Fn(Job) -> bool + Sync,
    ) -> bool {
        let threads = std::thread::available_parallelism()
            .map_or(1, |cores| cores.get())
            .min(THREADS)
            .min(jobs.len());
        let all = AtomicBool::new(true);
        let jobs = std::sync::Mutex::new(jobs);
        let run = || {
            loop {
                let next = crate::core::sync::lock(&jobs).next();
                let Some(job) = next else { break };
                if !work(job) {
                    all.store(false, Ordering::Relaxed);
                }
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..threads {
                let _ = std::thread::Builder::new().spawn_scoped(scope, run);
            }
            run();
        });
        all.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An entry count of 7 and `length` bytes that repeat, as a table of numbers does.
    fn section(length: usize) -> Vec<u8> {
        let mut section = 7u32.to_le_bytes().to_vec();
        section.extend((0..length).map(|index| (index / 64 % 251) as u8));
        section
    }

    fn stored(section: &[u8]) -> Vec<u8> {
        let mut out = b"before".to_vec();
        store(&mut out, section);
        out.split_off(6)
    }

    fn read_back(stored: Vec<u8>) -> Option<Vec<u8>> {
        let (count, bytes, start) = open(stored)?;
        let mut section = count.to_le_bytes().to_vec();
        section.extend_from_slice(&bytes[start as usize..]);
        Some(section)
    }

    #[test]
    fn a_section_of_any_size_reads_back_as_it_was() {
        for length in [0, 1, (1 << 20) - 1, 1 << 20, (1 << 20) + 1, (9 << 20) + 5] {
            let section = section(length);
            assert!(
                read_back(stored(&section)).as_ref() == Some(&section),
                "{length} bytes"
            );
        }
    }

    #[cfg(feature = "image-compression")]
    #[test]
    fn a_large_section_is_packed_and_a_small_or_random_one_is_not() {
        assert!(stored(&section(4 << 20)).len() < (4 << 20) / 10);
        assert_eq!(stored(&section(1000)).len(), 1000 + PREFIX + 4);
        let mut state = 1u64;
        let mut random = 7u32.to_le_bytes().to_vec();
        for _ in 0..(2 << 20) / 8 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            random.extend_from_slice(&state.to_le_bytes());
        }
        let kept = stored(&random);
        assert_eq!(kept.len(), (2 << 20) + PREFIX + 4);
        assert!(read_back(kept) == Some(random));
    }

    /// One wrong byte anywhere is found: in a table of numbers it decodes, to a wrong number.
    #[test]
    fn one_wrong_byte_anywhere_is_found() {
        for length in [40, 3 << 20] {
            let good = stored(&section(length));
            for at in (0..good.len()).step_by((good.len() / 50).max(1)) {
                let mut wrong = good.clone();
                wrong[at] ^= 1;
                assert!(open(wrong).is_none(), "byte {at} of a section of {length}");
            }
            assert!(open(good[..good.len() - 1].to_vec()).is_none(), "cut short");
            assert!(open(good).is_some());
        }
        assert!(open(Vec::new()).is_none());
    }

    /// What is sealed and no section all the same (another writer's) is refused, never half read,
    /// and never believed about how much room to reserve.
    #[cfg(feature = "image-compression")]
    #[test]
    fn a_sealed_section_that_says_what_it_is_not_is_refused() {
        let opens = |mut bytes: Vec<u8>| {
            seal(&mut bytes, 0);
            open(bytes).is_some()
        };
        let good = unseal(stored(&section(3 << 20))).expect("whole");
        assert!(opens(good.clone()));
        assert!(!opens(good[..good.len() - 1].to_vec()), "cut short");
        assert!(!opens(good[..9].to_vec()), "no more than a start");
        let mut form = good.clone();
        form[4] = 9;
        assert!(!opens(form), "an unknown form");
        for (length, what) in [
            ((3u64 << 20) - 1, "a length that is not the blocks'"),
            (4u64 << 20, "a block more than it holds"),
        ] {
            let mut other = good.clone();
            other[5..13].copy_from_slice(&length.to_le_bytes());
            assert!(!opens(other), "{what}");
        }
        let mut huge = vec![0u8; PREFIX];
        huge[4] = PACKED;
        huge.extend_from_slice(&(1u64 << 40).to_le_bytes());
        huge.extend_from_slice(&(1u32 << 20).to_le_bytes());
        huge.extend(std::iter::repeat_n(0u8, 4 << 20));
        assert!(!opens(huge), "a terabyte said to be in 4 MB");
    }
}
