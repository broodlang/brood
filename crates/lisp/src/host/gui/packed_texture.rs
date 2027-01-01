//! A texture packed as a graphics card reads it (BC7): blocks of four by four texels in sixteen
//! bytes, a quarter of the memory of four bytes a texel (ADR-1040). The card takes the blocks as
//! they are; here is what the rest needs: how many there are, and the picture back from them,
//! for the CPU painter and for a card without the format.

/// A texture's pixels as the app gave them.
pub enum TexturePixels {
    /// `w*h*4` bytes, row-major straight alpha.
    Whole(Vec<u8>),
    /// BC7 blocks, row by row, their colours premultiplied by alpha (as a smooth texture is kept,
    /// ADR-783). A side that is no multiple of four is filled up to one.
    Packed(Vec<u8>),
}

/// The texels along one side of a block.
pub const BLOCK_SIDE: u32 = 4;
/// The bytes of a block.
pub const BLOCK_BYTES: u32 = 16;

/// How many bytes of blocks a picture of `w`×`h` is.
pub fn packed_bytes(w: u32, h: u32) -> u64 {
    u64::from(w.div_ceil(BLOCK_SIDE)) * u64::from(h.div_ceil(BLOCK_SIDE)) * u64::from(BLOCK_BYTES)
}

/// The `w`×`h` picture in `blocks`, its colours premultiplied as they are there.
#[cfg(feature = "gui")]
pub fn unpacked(blocks: &[u8], w: u32, h: u32) -> Vec<u8> {
    const SIDE: usize = BLOCK_SIDE as usize;
    let (w, h) = (w as usize, h as usize);
    let across = w.div_ceil(SIDE);
    let mut rgba = vec![0u8; w * h * 4];
    for (number, block) in blocks
        .as_chunks::<{ BLOCK_BYTES as usize }>()
        .0
        .iter()
        .enumerate()
    {
        let (left, top) = (number % across * SIDE, number / across * SIDE);
        let mut texels = [0u8; SIDE * SIDE * 4];
        bcdec_rs::bc7(block, &mut texels, SIDE * 4);
        // (what fills a side up to a whole block is left out)
        let wide = (w - left).min(SIDE) * 4;
        for (row, texels) in texels.as_chunks::<{ SIDE * 4 }>().0.iter().enumerate() {
            if top + row < h {
                let at = ((top + row) * w + left) * 4;
                rgba[at..at + wide].copy_from_slice(&texels[..wide]);
            }
        }
    }
    rgba
}

/// Premultiplied `rgba` with straight colours again, in place.
#[cfg(feature = "gui")]
pub fn straight(rgba: &mut [u8]) {
    for texel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(texel[3]);
        if alpha > 0 && alpha < 255 {
            for channel in &mut texel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
}

#[cfg(all(test, feature = "gui"))]
pub(super) mod tests {
    use super::*;

    /// A BC7 block of one colour (mode 5: seven bits a colour channel and eight of alpha, both ends
    /// the same and every texel at the first).
    pub fn plain_block([red, green, blue, alpha]: [u8; 4]) -> [u8; 16] {
        let mut bits = 1u128 << 5;
        let mut at = 8;
        for channel in [red, green, blue] {
            for _ in 0..2 {
                bits |= u128::from(channel >> 1) << at;
                at += 7;
            }
        }
        for _ in 0..2 {
            bits |= u128::from(alpha) << at;
            at += 8;
        }
        bits.to_le_bytes()
    }

    #[test]
    fn a_picture_comes_back_from_its_blocks_without_what_fills_them_up() {
        // five by five: four blocks, of which the last shows one texel
        let colours = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 0, 0],
        ];
        let blocks: Vec<u8> = colours.into_iter().flat_map(plain_block).collect();
        assert_eq!(packed_bytes(5, 5), blocks.len() as u64);
        let rgba = unpacked(&blocks, 5, 5);
        assert_eq!(rgba.len(), 5 * 5 * 4);
        let texel = |x: usize, y: usize| rgba[(y * 5 + x) * 4..][..4].to_vec();
        assert_eq!(texel(0, 0), colours[0]);
        assert_eq!(texel(3, 3), colours[0]);
        assert_eq!(texel(4, 3), colours[1]);
        assert_eq!(texel(3, 4), colours[2]);
        assert_eq!(texel(4, 4), colours[3]);
    }

    #[test]
    fn a_premultiplied_picture_is_straight_again() {
        let mut rgba = vec![100, 50, 25, 128, 7, 8, 9, 255, 0, 0, 0, 0];
        straight(&mut rgba);
        assert_eq!(rgba, [199, 100, 50, 128, 7, 8, 9, 255, 0, 0, 0, 0]);
    }
}
