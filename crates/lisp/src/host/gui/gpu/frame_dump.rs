//! The frame readback: copying a drawn frame into a mapped buffer as RGB bytes, and the
//! `BROOD_GUI_DUMP` debug flag that writes every presented frame to a PPM file.

use crate::host::gui::Op;

/// `BROOD_GUI_DUMP=<path.ppm>`: the GPU path's half of the CPU painter's dump flag
/// (`paint::dump_canvas`) — read the presented frame back and write it as a binary PPM
/// after every paint, so what the GPU drew can be LOOKED at from a script (the desktop
/// forbids a screenshot to an unprivileged process). Read once; off by default. The
/// readback is a full round trip through a mapped buffer every frame, so it is a debug
/// aid, not a path anything else runs on.
pub(super) fn dump_path() -> Option<&'static str> {
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var("BROOD_GUI_DUMP").ok())
        .as_deref()
}

/// Write `texture` (the frame just drawn, `w`×`h`, `format`) to `path` as a PPM, with the
/// frame's `[:tag n]` in its header when it has one (ADR-851), and how many rounds an
/// accumulated still in it was drawn in when more than one (ADR-869). Written to a file beside `path`
/// and renamed onto it, so a script reading the dump never reads one paint's header over
/// another's pixels, nor a frame half written.
pub(super) fn dump_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    format: wgpu::TextureFormat,
    w: u32,
    h: u32,
    tag: Option<i64>,
    rounds: u32,
    path: &str,
) {
    let Some(rgb) = read_frame(device, queue, texture, format, w, h) else {
        return;
    };
    let header = ppm_header(w, h, tag, rounds);
    let mut out = Vec::with_capacity(rgb.len() + header.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&rgb);
    let part = format!("{path}.part");
    if std::fs::write(&part, out).is_ok() {
        let _ = std::fs::rename(&part, path);
    }
}

/// A binary PPM's header for a `w`×`h` picture, its frame's tag as a comment line after the
/// magic number (`# frame-tag n`, which every PPM reader skips) when it has one, and
/// `# accumulated n` when a still in it was drawn n times and averaged (ADR-869).
pub(super) fn ppm_header(w: u32, h: u32, tag: Option<i64>, rounds: u32) -> String {
    let tag = tag.map_or(String::new(), |n| format!("# frame-tag {n}\n"));
    let accumulated = if rounds > 1 {
        format!("# accumulated {rounds}\n")
    } else {
        String::new()
    };
    format!("P6\n{tag}{accumulated}{w} {h}\n255\n")
}

/// The frame's name for the dump: its first top-level `[:tag n]` (a fragment holding one is
/// spliced into the frame, so the top level is the whole of it).
pub(super) fn frame_tag(frame: &[Op]) -> Option<i64> {
    frame.iter().find_map(|op| match op {
        Op::Tag(n) => Some(*n),
        _ => None,
    })
}

/// Copy `texture` (`w`×`h`, `format`) into a mapped buffer and return its pixels as RGB
/// bytes, row by row. Rows are padded to wgpu's 256-byte copy alignment and unpadded on
/// the way out; a BGRA surface is swizzled to RGB. `None` when the device could not wait
/// for the copy or map the buffer.
pub(super) fn read_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    format: wgpu::TextureFormat,
    w: u32,
    h: u32,
) -> Option<Vec<u8>> {
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_row = (4 * w).div_ceil(align) * align;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("frame dump"),
        size: padded_row as u64 * h as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("frame dump"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(encoder.finish()));
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    if device.poll(wgpu::PollType::wait_indefinitely()).is_err() {
        return None;
    }
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let Ok(data) = slice.get_mapped_range() else {
        return None;
    };
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for row in data.chunks(padded_row as usize).take(h as usize) {
        for px in row[..(4 * w) as usize].chunks(4) {
            if bgra {
                out.extend_from_slice(&[px[2], px[1], px[0]]);
            } else {
                out.extend_from_slice(&[px[0], px[1], px[2]]);
            }
        }
    }
    drop(data);
    buffer.unmap();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ADR-851: the dump says which of the app's frames it holds, in its own header
    #[test]
    fn a_tagged_frame_writes_its_tag_in_the_dump_header() {
        assert_eq!(
            ppm_header(4, 3, Some(271), 1),
            "P6\n# frame-tag 271\n4 3\n255\n"
        );
        assert_eq!(
            ppm_header(4, 3, Some(-2), 1),
            "P6\n# frame-tag -2\n4 3\n255\n"
        );
        assert_eq!(ppm_header(4, 3, None, 1), "P6\n4 3\n255\n");
    }

    // ADR-869: and how many rounds an accumulated still in it was drawn in
    #[test]
    fn an_accumulated_still_says_its_rounds_in_the_dump_header() {
        assert_eq!(
            ppm_header(4, 3, Some(9), 16),
            "P6\n# frame-tag 9\n# accumulated 16\n4 3\n255\n"
        );
        assert_eq!(
            ppm_header(4, 3, None, 16),
            "P6\n# accumulated 16\n4 3\n255\n"
        );
    }

    #[test]
    fn the_first_tag_of_a_frame_names_it() {
        assert_eq!(frame_tag(&[Op::Clear, Op::Tag(7), Op::Tag(8)]), Some(7));
        assert_eq!(frame_tag(&[Op::Clear]), None);
        assert_eq!(frame_tag(&[]), None);
    }
}
