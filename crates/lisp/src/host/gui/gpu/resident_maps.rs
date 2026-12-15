//! A large mipmapped texture's finest levels, held on the device only while a draw asks for them
//! (ADR-969).
//!
//! A woman a hundred pixels tall samples nothing finer than a 512² level of her 4096² maps, and
//! the levels above that one are fifteen sixteenths of their memory. A draw says how far it is
//! seen from (`Material::map_level`, `:map-level`), and a texture larger than [`RESIDENT_FLOOR`]
//! keeps on the device only the levels the nearest draw of it can sample. The whole chain stays in
//! host memory, so the levels let go can be written again.
//!
//! Coarser waits [`HOLD_FRAMES`] frames, then copies the kept levels into a smaller texture on the
//! device. Finer makes the larger texture, copies what is resident, and writes the rest from the
//! host at most [`WRITE_BYTES`] a frame, the draws sampling what they had until it is whole.

use super::super::mesh::{Material, Scene};
use super::*;

/// The side, in texels, at or under which a texture is always held whole: what the first level
/// down asks for.
const RESIDENT_FLOOR: u32 = 1024;

/// How many painted frames in a row ask for less before a texture's finest levels are let go:
/// about two seconds, so a woman crossing a cut and back costs nothing.
pub(super) const HOLD_FRAMES: u32 = 120;

/// The most texels written to the device a frame while textures grow, in bytes: a 4096² level's
/// 64 MB in eight frames.
const WRITE_BYTES: usize = 8 << 20;

/// [`WRITE_BYTES`] for a window; a picture with no window is kept, so its maps are whole in the
/// frame that asks for them.
pub(super) fn write_bytes(target: &Target) -> usize {
    match target {
        Target::Window { .. } => WRITE_BYTES,
        Target::Offscreen { .. } => usize::MAX,
    }
}

/// The largest side a draw at `map_level` samples (`:map-level`, 0 to 3).
fn resident_side(map_level: u8) -> u32 {
    match map_level {
        0 => u32::MAX,
        level => RESIDENT_FLOOR >> (u32::from(level) - 1).min(2),
    }
}

/// One level as it is written to the device: premultiplied texels.
struct HostLevel {
    rgba: Vec<u8>,
    w: u32,
    h: u32,
}

/// A texture's whole chain in host memory, and which of it is on the device.
pub(super) struct ResidentChain {
    /// Finest first; the first is the texture at its own size.
    levels: Vec<HostLevel>,
    /// The level the device's texture starts at.
    first: usize,
    /// How many frames in a row have asked for less than is held.
    coarser_frames: u32,
    growing: Option<Growing>,
}

/// A larger texture being filled, beside the one its draws still sample.
struct Growing {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    first: usize,
    /// The level being written, down from the coarsest missing one to `first`.
    level: usize,
    /// The next row of it.
    row: u32,
}

impl ResidentChain {
    /// The chain to keep for a texture of `levels` (premultiplied, finest first), or none for one
    /// small enough to be held whole.
    pub(super) fn of(levels: Vec<(Vec<u8>, u32, u32)>) -> Option<Box<ResidentChain>> {
        let &(_, w, h) = levels.first()?;
        (w.max(h) > RESIDENT_FLOOR).then(|| {
            Box::new(ResidentChain {
                levels: levels
                    .into_iter()
                    .map(|(rgba, w, h)| HostLevel { rgba, w, h })
                    .collect(),
                first: 0,
                coarser_frames: 0,
                growing: None,
            })
        })
    }

    /// The finest level no larger than `side`.
    fn first_within(&self, side: u32) -> usize {
        self.levels
            .iter()
            .position(|level| level.w.max(level.h) <= side)
            .unwrap_or(self.levels.len() - 1)
    }
}

/// The largest side any draw of `scenes` samples each texture at; a texture no draw names is left
/// out, and so left as it is.
fn sides_asked(scenes: &[std::sync::Arc<Scene>]) -> HashMap<u32, u32> {
    let mut asked: HashMap<u32, u32> = HashMap::new();
    for draw in scenes.iter().flat_map(|scene| &scene.draws) {
        let side = resident_side(draw.material.map_level);
        for handle in textures_of(&draw.material) {
            let most = asked.entry(handle).or_insert(side);
            *most = (*most).max(side);
        }
    }
    asked
}

/// Every texture `material` names.
fn textures_of(material: &Material) -> impl Iterator<Item = u32> {
    let wrinkles = material.wrinkles.as_ref();
    [
        material.base,
        material.normal,
        material.occlusion,
        material.detail,
        material.regions,
        material.melanin_map,
        wrinkles.map(|wrinkles| wrinkles.compress),
        wrinkles.map(|wrinkles| wrinkles.stretch),
        wrinkles.map(|wrinkles| wrinkles.masks[0]),
        wrinkles.map(|wrinkles| wrinkles.masks[1]),
        material.flush.as_ref().map(|flush| flush.map),
    ]
    .into_iter()
    .flatten()
}

impl GpuWindow {
    /// Bring every large texture toward the levels this frame's draws ask for. `sprites` are the
    /// textures drawn flat, at a size nothing here knows: whole.
    pub(super) fn settle_maps(&mut self, scenes: &[std::sync::Arc<Scene>], sprites: &[u32]) {
        if !self
            .textures
            .values()
            .any(|texture| texture.chain.is_some())
        {
            return;
        }
        let mut asked = sides_asked(scenes);
        for &handle in sprites {
            asked.insert(handle, u32::MAX);
        }
        let mut budget = self.map_write_bytes;
        // (in the order of their handles, so one texture is finished before the next is begun)
        let mut handles: Vec<(u32, u32)> = asked.into_iter().collect();
        handles.sort_unstable();
        for (handle, side) in handles {
            // (out of the map while the device is written through `self`)
            let Some(mut chain) = self
                .textures
                .get_mut(&handle)
                .and_then(|texture| texture.chain.take())
            else {
                continue;
            };
            let wanted = chain.first_within(side);
            if wanted >= chain.first {
                chain.growing = None;
            }
            if wanted > chain.first {
                chain.coarser_frames += 1;
                if chain.coarser_frames >= HOLD_FRAMES {
                    let (texture, bind_group) = self.texture_from(handle, &chain, wanted);
                    self.swap_texture(handle, texture, bind_group);
                    chain.first = wanted;
                    chain.coarser_frames = 0;
                }
            } else {
                chain.coarser_frames = 0;
            }
            if wanted < chain.first && budget > 0 {
                self.grow(handle, &mut chain, wanted, &mut budget);
            }
            if let Some(texture) = self.textures.get_mut(&handle) {
                texture.chain = Some(chain);
            }
        }
    }

    /// Write toward texture `handle` held from level `wanted`, at most `budget` bytes, and draw
    /// from it once it is whole. One already growing is finished as it was begun; a finer level
    /// asked for since is grown to after.
    fn grow(&mut self, handle: u32, chain: &mut ResidentChain, wanted: usize, budget: &mut usize) {
        let mut growing = match chain.growing.take() {
            Some(growing) => growing,
            None => {
                let (texture, bind_group) = self.texture_from(handle, chain, wanted);
                Growing {
                    texture,
                    bind_group,
                    first: wanted,
                    level: chain.first - 1,
                    row: 0,
                }
            }
        };
        loop {
            let level = &chain.levels[growing.level];
            let row_bytes = level.w as usize * 4;
            // (a row at least, so a budget under one still ends)
            let rows = ((*budget / row_bytes).max(1) as u32).min(level.h - growing.row);
            let from = growing.row as usize * row_bytes;
            self.write_level(
                &growing.texture,
                (growing.level - growing.first) as u32,
                &level.rgba[from..from + rows as usize * row_bytes],
                level.w,
                rows,
                (0, growing.row),
            );
            *budget = budget.saturating_sub(rows as usize * row_bytes);
            growing.row += rows;
            if growing.row == level.h {
                if growing.level == growing.first {
                    chain.first = growing.first;
                    self.swap_texture(handle, growing.texture, growing.bind_group);
                    return;
                }
                growing.level -= 1;
                growing.row = 0;
            }
            if *budget == 0 {
                chain.growing = Some(growing);
                return;
            }
        }
    }

    /// A texture for `chain` from level `first` down, the levels texture `handle` already holds
    /// copied into it on the device.
    fn texture_from(
        &self,
        handle: u32,
        chain: &ResidentChain,
        first: usize,
    ) -> (wgpu::Texture, wgpu::BindGroup) {
        let held = &self.textures[&handle];
        let top = &chain.levels[first];
        let count = chain.levels.len() - first;
        let (texture, bind_group) = self.create_texture(top.w, top.h, held.filter, count as u32);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("resident maps"),
            });
        for index in first.max(chain.first)..chain.levels.len() {
            let level = &chain.levels[index];
            let at = |texture, from: usize| wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: (index - from) as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            };
            encoder.copy_texture_to_texture(
                at(&held.texture, chain.first),
                at(&texture, first),
                wgpu::Extent3d {
                    width: level.w,
                    height: level.h,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.queue.submit([encoder.finish()]);
        (texture, bind_group)
    }

    /// Draw texture `handle` from `texture` from now on.
    fn swap_texture(&mut self, handle: u32, texture: wgpu::Texture, bind_group: wgpu::BindGroup) {
        if let Some(held) = self.textures.get_mut(&handle) {
            held.view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            held.texture = texture;
            held.bind_group = bind_group;
        }
    }

    /// Write at most `bytes` of returning levels a frame, as a window does.
    #[cfg(test)]
    pub(crate) fn pace_maps(&mut self, bytes: usize) {
        self.map_write_bytes = bytes;
    }

    /// The side of texture `handle` as the device holds it.
    #[cfg(test)]
    pub(crate) fn resident_side_of(&self, handle: u32) -> Option<u32> {
        self.textures
            .get(&handle)
            .map(|texture| texture.texture.width().max(texture.texture.height()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draws_map_level_says_the_largest_side_it_samples() {
        assert_eq!([0, 1, 2, 3].map(resident_side), [u32::MAX, 1024, 512, 256]);
    }

    #[test]
    fn a_chain_is_kept_only_for_a_texture_larger_than_the_floor() {
        let chain = |side: u32| {
            let levels = (0..=side.ilog2())
                .map(|level| (Vec::new(), side >> level, ((side / 2) >> level).max(1)))
                .collect();
            ResidentChain::of(levels)
        };
        assert!(chain(1024).is_none());
        let large = chain(4096).expect("a chain");
        assert_eq!(large.first_within(u32::MAX), 0);
        assert_eq!(large.first_within(1024), 2);
        assert_eq!(large.first_within(256), 4);
    }
}
