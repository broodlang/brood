//! ADR-896: the fit the colour pass lights its shaped lights and reflects its emitters by, linearly
//! transformed cosines (Heitz, Dupuy, Hill and Neubelt, "Real-Time Polygonal-Light Shading with
//! Linearly Transformed Cosines", SIGGRAPH 2016). A GGX lobe seen at `cos θ` with roughness `r`
//! (α = r², the painters' pairing) is a clamped cosine moved by a 3 × 3 matrix; the integral of
//! the lobe over a polygon is the cosine's over the polygon moved back by its inverse, which has a
//! closed form edge by edge. Two 64 × 64 tables hold, at `r` across and `√(1 − cos θ)` down, the
//! inverse's four varying terms (its middle held at 1), and the lobe's magnitude and the share of
//! it Schlick's `(1 − v·h)⁵` weighs (so the Fresnel is `F0 · magnitude + (F90 − F0) · share`),
//! an unused zero and the horizon-clipped sphere's form factor. They are the authors' own numbers
//! (`assets/ltc_ggx.bin`, its licence in `assets/README.md`), uploaded once to a storage buffer
//! the colour pass reads at group 0 binding 14 (`ltc_table` in `MESH_SRC`): the fragment stage's
//! sampled textures are all taken, so it is read by index and filtered by hand.

/// The tables' side: entries across (the roughness) and down (`√(1 − cos θ)`).
pub(super) const SIDE: usize = 64;

/// The two tables, one after the other, four little-endian `f32`s an entry, row by row.
pub(super) const TABLE: &[u8] = include_bytes!("../../../../assets/ltc_ggx.bin");

/// The bytes the colour pass's `ltc_table` binds.
pub(super) const TABLE_BYTES: u64 = (2 * SIDE * SIDE * 16) as u64;

/// Entry (`across`, `down`) of table `which` (0: the inverse's terms, 1: the magnitude and its
/// Fresnel share).
#[cfg(test)]
pub(super) fn entry(which: usize, across: usize, down: usize) -> [f32; 4] {
    let start = ((which * SIDE + down) * SIDE + across) * 16;
    std::array::from_fn(|term| {
        let at = start + term * 4;
        f32::from_le_bytes(TABLE[at..at + 4].try_into().expect("four bytes"))
    })
}

/// The tables on the device: written once, read by every colour pass.
pub(super) fn table_buffer(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("area lights' fit"),
        size: TABLE_BYTES,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, TABLE);
    buffer
}
