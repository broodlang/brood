//! A render's pictures (ADR-886): its linear light as a float file, OpenEXR (uncompressed,
//! scanline, 32-bit float RGBA) or PFM (RGB), and as the painters show it, through the GPU
//! painter's exposure and tone curve (ADR-917, [`display_tone`]) with the scene's background
//! behind what nothing covers, as straight-alpha sRGB bytes for a PNG.

use super::Picture;
use crate::host::gui::mesh::{Tone, display_tone, linear_to_srgb};
use std::io::Write;

/// The picture as straight-alpha sRGB RGBA bytes: each pixel's light over its coverage exposed
/// by `exposure` and toned by `tone`, laid over `background` (linear display light and its alpha) by the
/// share of its samples that met nothing.
pub fn toned_rgba(picture: &Picture, exposure: f32, tone: Tone, background: [f32; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(picture.width as usize * picture.height as usize * 4);
    for (light, coverage) in picture.light.iter().zip(&picture.coverage) {
        let coverage = coverage.clamp(0.0, 1.0);
        let surface = if coverage > 0.0 {
            display_tone(light.map(|channel| channel / coverage * exposure), tone)
        } else {
            [0.0; 3]
        };
        let behind = (1.0 - coverage) * background[3];
        let alpha = coverage + behind;
        for channel in 0..3 {
            let shown = if alpha > 1e-6 {
                (surface[channel] * coverage + background[channel] * behind) / alpha
            } else {
                0.0
            };
            rgba.push((linear_to_srgb(shown) * 255.0).round() as u8);
        }
        rgba.push((alpha.clamp(0.0, 1.0) * 255.0).round() as u8);
    }
    rgba
}

/// The picture's light as a PFM (Portable Float Map): RGB, little-endian, bottom row first.
/// Unexposed, premultiplied by coverage (what nothing covers is black).
pub fn pfm_bytes(picture: &Picture) -> Vec<u8> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let mut out = format!("PF\n{width} {height}\n-1.0\n").into_bytes();
    out.reserve(width * height * 12);
    for row in (0..height).rev() {
        for light in &picture.light[row * width..(row + 1) * width] {
            for channel in light {
                out.extend_from_slice(&channel.to_le_bytes());
            }
        }
    }
    out
}

/// The picture's light as an OpenEXR file: uncompressed scanlines of 32-bit float A, B, G, R
/// (the channel list sorted, as the format asks), alpha the coverage, the light premultiplied
/// by it, unexposed (OpenEXR's convention: scene-referred, associated alpha).
pub fn exr_bytes(picture: &Picture) -> Vec<u8> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let mut header = Vec::new();
    // magic and version 2, single-part scanline
    header.extend_from_slice(&[0x76, 0x2f, 0x31, 0x01, 2, 0, 0, 0]);
    let mut attribute = |name: &str, kind: &str, value: &[u8]| {
        header.extend_from_slice(name.as_bytes());
        header.push(0);
        header.extend_from_slice(kind.as_bytes());
        header.push(0);
        header.extend_from_slice(&(value.len() as u32).to_le_bytes());
        header.extend_from_slice(value);
    };
    let mut channels = Vec::new();
    for name in ["A", "B", "G", "R"] {
        channels.extend_from_slice(name.as_bytes());
        channels.push(0);
        channels.extend_from_slice(&2i32.to_le_bytes()); // FLOAT
        channels.extend_from_slice(&[0, 0, 0, 0]); // pLinear, reserved
        channels.extend_from_slice(&1i32.to_le_bytes());
        channels.extend_from_slice(&1i32.to_le_bytes());
    }
    channels.push(0);
    attribute("channels", "chlist", &channels);
    attribute("compression", "compression", &[0]);
    let mut window = Vec::new();
    for value in [0i32, 0, width as i32 - 1, height as i32 - 1] {
        window.extend_from_slice(&value.to_le_bytes());
    }
    attribute("dataWindow", "box2i", &window);
    attribute("displayWindow", "box2i", &window);
    attribute("lineOrder", "lineOrder", &[0]);
    attribute("pixelAspectRatio", "float", &1.0f32.to_le_bytes());
    let mut centre = Vec::new();
    centre.extend_from_slice(&0.0f32.to_le_bytes());
    centre.extend_from_slice(&0.0f32.to_le_bytes());
    attribute("screenWindowCenter", "v2f", &centre);
    attribute("screenWindowWidth", "float", &1.0f32.to_le_bytes());
    header.push(0);
    let line_bytes = 4 + 4 + width * 4 * 4;
    let table_start = header.len();
    let first_line = table_start + height * 8;
    let mut out = header;
    for row in 0..height {
        out.extend_from_slice(&((first_line + row * line_bytes) as u64).to_le_bytes());
    }
    for row in 0..height {
        out.extend_from_slice(&(row as i32).to_le_bytes());
        out.extend_from_slice(&((width * 4 * 4) as i32).to_le_bytes());
        let lights = &picture.light[row * width..(row + 1) * width];
        let coverage = &picture.coverage[row * width..(row + 1) * width];
        for value in coverage {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for channel in [2, 1, 0] {
            for light in lights {
                out.extend_from_slice(&light[channel].to_le_bytes());
            }
        }
    }
    out
}

/// Write the picture's light to `path`, as OpenEXR when it ends `.exr` and as PFM otherwise.
pub fn write_light(picture: &Picture, path: &str) -> Result<(), String> {
    let bytes = if path.to_ascii_lowercase().ends_with(".exr") {
        exr_bytes(picture)
    } else {
        pfm_bytes(picture)
    };
    let mut file = std::fs::File::create(path).map_err(|error| format!("{path}: {error}"))?;
    file.write_all(&bytes)
        .map_err(|error| format!("{path}: {error}"))
}

/// Write straight-alpha RGBA bytes `rgba` as a PNG at `path`.
pub fn write_png(rgba: &[u8], width: u32, height: u32, path: &str) -> Result<(), String> {
    let picture = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| format!("{path}: not {width}×{height} pixels"))?;
    picture
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|error| format!("{path}: {error}"))
}
