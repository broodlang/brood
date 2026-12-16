//! The pipelines' compiled code kept on disk between runs (ADR-953; wgpu's `PipelineCache`, a Vulkan
//! pipeline cache), so a new build's first frame does not compile every pipeline from nothing.
//!
//! WHY: the driver keeps its own shader cache per application, so each new brood binary started
//! cold, and its first scene frame compiled every shader and pipeline: 81 s on an RTX 5060 laptop
//! card (womanblend, 2026-12-12), in a window, after every rebuild. A Vulkan pipeline cache finds an
//! entry by a hash of the pipeline's whole state and code, so what one build compiled is found by
//! the next wherever a shader is unchanged, and a changed shader only misses. The file is therefore
//! keyed on the adapter and its driver alone (`wgpu::util::pipeline_cache_key`, and wgpu's own
//! header carries the driver's validation key), never on the build: keyed on the build, every new
//! binary would start cold again.
//!
//! THE FILE: `$XDG_CACHE_HOME/brood/gpu-pipelines/<adapter key>.bin` (`crate::boot::cache_dir`), or
//! in the folder `BROOD_GUI_PIPELINE_CACHE` names; `BROOD_GUI_PIPELINE_CACHE=off` keeps none. It is
//! brood's frame round wgpu's data: a magic, the data's length and its BLAKE3 hash. wgpu checks its
//! own header (format, backend, adapter, driver) and falls back to an empty cache on a mismatch, but
//! does not yet hash the data, which goes to the driver as it is; so a file whose hash does not hold
//! (cut short, overwritten, another program's) is never handed over, and the cache starts empty. It
//! is written whole beside itself and renamed in, so a reader never sees half of one. Over
//! `MOST_BYTES` it starts afresh: the driver's data keeps every build's pipelines.
//!
//! Only Vulkan honours a pipeline cache (`pipeline_cache_key` is `None` elsewhere): on other
//! backends, or an adapter without the feature, pipelines are made with no cache, as before.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

const MAGIC: &[u8; 8] = b"BRDPIPE1";
/// The frame round the data: magic, length (u64, little-endian), BLAKE3 hash.
const FRAME: usize = 8 + 8 + 32;
/// A cache file larger than this starts afresh (bytes).
const MOST_BYTES: usize = 512 * 1024 * 1024;

struct Kept {
    cache: wgpu::PipelineCache,
    path: PathBuf,
    /// a pipeline was made with the cache since it was last written
    dirty: bool,
}

/// Each device's cache, by the device's `identity`.
static CACHES: Mutex<Option<HashMap<usize, Kept>>> = Mutex::new(None);

/// What tells one device from every other in the process: the address of its Vulkan device
/// (`None` off Vulkan, where there is no pipeline cache). Not `wgpu::Device` itself, whose
/// equality is its id within its own instance alone: while each window (and each GPU test) made an
/// instance of its own, their first devices shared an id, so a device was handed another's
/// cache and wgpu panicked on an id it does not hold (one instance now, `setup::instance`, but an
/// id is still used again once its device is gone). An entry's cache holds its device alive,
/// so no other device can take that address while the entry stands.
fn identity(device: &wgpu::Device) -> Option<usize> {
    // SAFETY: only the Vulkan device's address is read; nothing is called on it, and the guard
    // is let go at once.
    let raw = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
    Some(&*raw as *const _ as usize)
}

/// Where the cache file for `info`'s adapter lives, or `None`: switched off, a backend with no
/// pipeline cache, or no cache folder.
fn path_for(info: &wgpu::AdapterInfo) -> Option<PathBuf> {
    let asked = std::env::var_os("BROOD_GUI_PIPELINE_CACHE").filter(|value| !value.is_empty());
    if asked.as_deref() == Some(std::ffi::OsStr::new("off")) {
        return None;
    }
    let key = wgpu::util::pipeline_cache_key(info)?;
    let folder = match asked {
        Some(folder) => PathBuf::from(folder),
        None => crate::boot::cache_dir()?.join("gpu-pipelines"),
    };
    Some(folder.join(format!("{key}.bin")))
}

/// The feature to ask the device for: `PIPELINE_CACHE` where the adapter has it and a file
/// would be kept.
pub(super) fn feature(adapter: &wgpu::Adapter) -> wgpu::Features {
    if path_for(&adapter.get_info()).is_some() {
        adapter.features() & wgpu::Features::PIPELINE_CACHE
    } else {
        wgpu::Features::empty()
    }
}

/// `bytes` framed for the file.
fn framed(data: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(FRAME + data.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(data.len() as u64).to_le_bytes());
    bytes.extend_from_slice(blake3::hash(data).as_bytes());
    bytes.extend_from_slice(data);
    bytes
}

/// The data inside a file's `bytes`, or why there is none to trust.
fn unframed(bytes: &[u8]) -> Result<&[u8], &'static str> {
    if bytes.len() < FRAME || &bytes[..8] != MAGIC {
        return Err("not a brood pipeline cache");
    }
    let length = u64::from_le_bytes(bytes[8..16].try_into().expect("8 bytes")) as usize;
    let data = &bytes[FRAME..];
    if data.len() != length {
        return Err("cut short or overlong");
    }
    if blake3::hash(data).as_bytes() != &bytes[16..FRAME] {
        return Err("its hash does not hold");
    }
    if length > MOST_BYTES {
        return Err("grown past its bound");
    }
    Ok(data)
}

/// Open `device`'s pipeline cache from its file (an empty one if there is none to trust), when
/// the device has the feature. Said on stderr under `BROOD_GUI_TRACE`.
pub(super) fn open(adapter: &wgpu::Adapter, device: &wgpu::Device) {
    if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        return;
    }
    let Some(path) = path_for(&adapter.get_info()) else {
        return;
    };
    let Some(identity) = identity(device) else {
        return;
    };
    let read = std::fs::read(&path);
    let data = match &read {
        Ok(bytes) => match unframed(bytes) {
            Ok(data) => Some(data),
            Err(why) => {
                eprintln!(
                    "brood gui: pipeline cache {} not used: {why}; starting empty",
                    path.display()
                );
                None
            }
        },
        Err(_) => None,
    };
    if std::env::var_os("BROOD_GUI_TRACE").is_some() {
        eprintln!(
            "brood gui: pipeline cache {} ({})",
            path.display(),
            data.map_or("none read".to_string(), |data| format!(
                "{} bytes read",
                data.len()
            ))
        );
    }
    // SAFETY: the data was written by `save` from `PipelineCache::get_data` for an adapter with
    // this key (the file's name), and its hash holds, so it is that data unchanged; wgpu checks
    // its own header against this adapter and driver, and `fallback` makes a mismatch an empty
    // cache rather than an error.
    let cache = unsafe {
        device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
            label: Some("brood pipelines"),
            data,
            fallback: true,
        })
    };
    CACHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(
            identity,
            Kept {
                cache,
                path,
                dirty: false,
            },
        );
}

/// The cache to make a pipeline on `device` with (`None`: make it without), marking the cache
/// as having something new to write.
pub(super) fn of(device: &wgpu::Device) -> Option<wgpu::PipelineCache> {
    let mut caches = CACHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let kept = caches.as_mut()?.get_mut(&identity(device)?)?;
    kept.dirty = true;
    Some(kept.cache.clone())
}

/// Write `device`'s cache to its file if a pipeline was made with it since it was last written:
/// called after a frame is submitted, so a run's first frames, where its pipelines are made, are
/// kept even if it is killed later. A failure to write is said once and costs nothing else.
pub(super) fn save(device: &wgpu::Device) {
    let (cache, path) = {
        let mut caches = CACHES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(kept) = identity(device)
            .and_then(|identity| caches.as_mut().and_then(|caches| caches.get_mut(&identity)))
        else {
            return;
        };
        if !kept.dirty {
            return;
        }
        kept.dirty = false;
        (kept.cache.clone(), kept.path.clone())
    };
    let Some(data) = cache.get_data() else {
        return;
    };
    if data.len() > MOST_BYTES {
        return;
    }
    let written = (|| -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let beside = path.with_extension(format!("bin.{}.writing", std::process::id()));
        std::fs::write(&beside, framed(&data))?;
        std::fs::rename(&beside, &path)
    })();
    if let Err(error) = written {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            eprintln!(
                "brood gui: pipeline cache {} not written: {error}",
                path.display()
            )
        });
    }
}

/// Forget `device`'s cache (the device is going away).
pub(super) fn close(device: &wgpu::Device) {
    let Some(identity) = identity(device) else {
        return;
    };
    if let Some(caches) = CACHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_mut()
    {
        caches.remove(&identity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_framed_cache_reads_back_its_data() {
        let data = b"pipeline bytes".to_vec();
        assert_eq!(unframed(&framed(&data)), Ok(&data[..]));
    }

    #[test]
    fn a_damaged_or_foreign_file_is_never_trusted() {
        let mut bytes = framed(b"pipeline bytes");
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert_eq!(unframed(&bytes), Err("its hash does not hold"));
        let whole = framed(b"pipeline bytes");
        assert_eq!(
            unframed(&whole[..whole.len() - 3]),
            Err("cut short or overlong")
        );
        assert_eq!(
            unframed(b"VkPipelineCache old file"),
            Err("not a brood pipeline cache")
        );
        assert_eq!(unframed(b""), Err("not a brood pipeline cache"));
    }
}
