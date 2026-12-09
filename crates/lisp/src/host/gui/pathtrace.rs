//! An offline path-traced reference for a `[:scene …]` op (ADR-886): the scene the painters draw —
//! the same meshes posed by the same skinning, morphs and contacts, the same camera, lights,
//! ambient and materials — rendered to ground truth, so the real-time painter can be tuned
//! against what the light would really do, and to make stills. Its aim is people: skin carried
//! under its surface by the painters' own diffusion profile, hair as fibres with a Marschner
//! BSDF driven by the same melanin, eyes by the same cornea.
//!
//! The pipeline, each stage a module written so a GPU or wavefront tracer can take it over:
//! [`prepare`] poses the scene through `mesh`'s posing, as the GPU's passes pose it
//! ([`crate::host::gui::mesh::pose_in_world`]) and flattens it into triangles and strand
//! segments under [`bvh`] hierarchies; [`integrator`] traces each sample's path with
//! next-event estimation and multiple importance sampling over [`lights`]; [`material`] reads the
//! painters' material model into BSDFs ([`microfacet`], [`hair`], [`subsurface`]); [`output`]
//! writes the light as OpenEXR or PFM and the toned picture as the GPU painter shows it.
//!
//! A render is progressive and deterministic: [`Render::advance`] adds samples to every pixel,
//! sample `n` of pixel `p` always drawn from the same random stream of the render's seed
//! ([`sampling`]), so a picture is the same whatever thread drew which tile and however its
//! samples were split into passes. Tiles are drawn on every core.

mod bvh;
mod geometry;
mod hair;
mod integrator;
mod lights;
mod material;
mod microfacet;
mod output;
mod prepare;
mod sampling;
mod subsurface;
mod vector;

#[cfg(test)]
pub(crate) mod tests;

pub use output::{exr_bytes, pfm_bytes, toned_rgba, write_light, write_png};
pub use prepare::Prepared;

use crate::host::gui::mesh::{Mesh, Scene, TextureRef};
use sampling::Random;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How a render is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// The seed every sample's random stream is drawn from.
    pub seed: u64,
    /// The most surfaces a path scatters from after the first.
    pub max_bounces: u32,
    /// How many threads draw the tiles; 0 is one a core.
    pub threads: usize,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            seed: 0,
            max_bounces: 16,
            threads: 0,
        }
    }
}

/// A picture's light: each pixel's mean over its samples, in linear light before exposure, of
/// what its rays met (premultiplied by `coverage`, the share of them that met a surface).
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub light: Vec<[f32; 3]>,
    pub coverage: Vec<f32>,
    /// The samples each pixel holds.
    pub samples: u32,
}

/// The side of the square tiles the threads take, pixels.
const TILE: u32 = 16;

/// A render in progress: the prepared scene and each pixel's sums so far.
pub struct Render<'t> {
    prepared: Prepared<'t>,
    settings: Settings,
    /// Each pixel's summed light and coverage, in double precision.
    sums: Vec<[f64; 4]>,
    samples: u32,
}

impl<'t> Render<'t> {
    /// A render of `scene`, its handles looked up in `meshes` and `textures`; none when its
    /// camera cannot be inverted.
    pub fn new(
        scene: &Scene,
        meshes: &dyn Fn(u32) -> Option<Arc<Mesh>>,
        textures: &dyn Fn(u32) -> Option<TextureRef<'t>>,
        settings: Settings,
    ) -> Option<Render<'t>> {
        let prepared = Prepared::new(scene, meshes, textures)?;
        let pixels = prepared.camera.width as usize * prepared.camera.height as usize;
        Some(Render {
            prepared,
            settings,
            sums: vec![[0.0; 4]; pixels],
            samples: 0,
        })
    }

    pub fn prepared(&self) -> &Prepared<'t> {
        &self.prepared
    }

    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// Draw `count` more samples in every pixel, the tiles shared among the threads.
    pub fn advance(&mut self, count: u32) {
        if count == 0 {
            return;
        }
        let (width, height) = (self.prepared.camera.width, self.prepared.camera.height);
        let across = width.div_ceil(TILE);
        let tiles = (across * height.div_ceil(TILE)) as usize;
        let threads = match self.settings.threads {
            0 => std::thread::available_parallelism().map_or(1, |count| count.get()),
            count => count,
        }
        .clamp(1, tiles.max(1));
        let next = AtomicUsize::new(0);
        let first_sample = self.samples;
        let finished: Mutex<Vec<(usize, Vec<[f64; 4]>)>> = Mutex::new(Vec::new());
        let prepared = &self.prepared;
        let settings = self.settings;
        let work = || {
            loop {
                let tile = next.fetch_add(1, Ordering::Relaxed);
                if tile >= tiles {
                    return;
                }
                let sums = draw_tile(
                    prepared,
                    &settings,
                    tile as u32,
                    across,
                    first_sample,
                    count,
                );
                finished
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((tile, sums));
            }
        };
        if threads == 1 {
            work();
        } else {
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(work);
                }
            });
        }
        let finished = finished
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (tile, sums) in finished {
            let (left, top) = ((tile as u32 % across) * TILE, (tile as u32 / across) * TILE);
            let tile_width = TILE.min(width - left);
            for (at, sum) in sums.into_iter().enumerate() {
                let (column, row) = (left + at as u32 % tile_width, top + at as u32 / tile_width);
                let pixel = &mut self.sums[(row * width + column) as usize];
                for channel in 0..4 {
                    pixel[channel] += sum[channel];
                }
            }
        }
        self.samples += count;
    }

    /// The picture so far: each pixel's mean.
    pub fn picture(&self) -> Picture {
        let samples = f64::from(self.samples.max(1));
        Picture {
            width: self.prepared.camera.width,
            height: self.prepared.camera.height,
            light: self
                .sums
                .iter()
                .map(|sum| [0, 1, 2].map(|channel| (sum[channel] / samples) as f32))
                .collect(),
            coverage: self
                .sums
                .iter()
                .map(|sum| (sum[3] / samples) as f32)
                .collect(),
            samples: self.samples,
        }
    }

    /// The picture so far as the GPU painter would show it: straight-alpha sRGB RGBA bytes.
    pub fn toned(&self) -> Vec<u8> {
        toned_rgba(
            &self.picture(),
            self.prepared.exposure,
            self.prepared.tone,
            self.prepared.background,
        )
    }
}

/// The sums of samples `first .. first + count` of every pixel of tile `tile`, row by row.
fn draw_tile(
    prepared: &Prepared,
    settings: &Settings,
    tile: u32,
    across: u32,
    first: u32,
    count: u32,
) -> Vec<[f64; 4]> {
    let (width, height) = (prepared.camera.width, prepared.camera.height);
    let (left, top) = ((tile % across) * TILE, (tile / across) * TILE);
    let (right, bottom) = ((left + TILE).min(width), (top + TILE).min(height));
    let mut sums = Vec::with_capacity(((right - left) * (bottom - top)) as usize);
    for row in top..bottom {
        for column in left..right {
            let pixel = u64::from(row) * u64::from(width) + u64::from(column);
            let mut sum = [0.0f64; 4];
            for sample in first..first + count {
                let mut random = Random::for_sample(settings.seed, pixel, u64::from(sample));
                let [jitter_across, jitter_down] = random.pair();
                // (through its lens, with `:depth-of-field`, ADR-902)
                let Some((origin, direction)) = prepared.camera.lens_ray(
                    column as f32 + jitter_across,
                    row as f32 + jitter_down,
                    || random.pair(),
                ) else {
                    continue;
                };
                let (light, covered) = integrator::trace(
                    prepared,
                    origin,
                    direction,
                    settings.max_bounces,
                    &mut random,
                );
                if covered {
                    sum[0] += f64::from(light.x);
                    sum[1] += f64::from(light.y);
                    sum[2] += f64::from(light.z);
                    sum[3] += 1.0;
                }
            }
            sums.push(sum);
        }
    }
    sums
}

/// The normal each pixel's first surface is shaded with (ADR-935,
/// [`integrator::first_shading_normal`]), through the pixel's middle and the lens's: world space,
/// unit and signed, as a picture's light (its coverage 1 where a surface was met, 0 elsewhere),
/// so it can be laid beside the GPU painter's `:show :normal` pixel by pixel. None when the
/// scene's camera cannot be inverted.
pub fn shading_normals<'t>(
    scene: &Scene,
    meshes: &dyn Fn(u32) -> Option<Arc<Mesh>>,
    textures: &dyn Fn(u32) -> Option<TextureRef<'t>>,
) -> Option<Picture> {
    let prepared = Prepared::new(scene, meshes, textures)?;
    let (width, height) = (prepared.camera.width, prepared.camera.height);
    let pixels = width as usize * height as usize;
    let mut light = Vec::with_capacity(pixels);
    let mut coverage = Vec::with_capacity(pixels);
    for row in 0..height {
        for column in 0..width {
            let normal = prepared
                .camera
                .lens_ray(column as f32 + 0.5, row as f32 + 0.5, || [0.5, 0.5])
                .and_then(|(origin, direction)| {
                    integrator::first_shading_normal(&prepared, origin, direction)
                });
            match normal {
                Some(normal) => {
                    light.push([normal.x, normal.y, normal.z]);
                    coverage.push(1.0);
                }
                None => {
                    light.push([0.0; 3]);
                    coverage.push(0.0);
                }
            }
        }
    }
    Some(Picture {
        width,
        height,
        light,
        coverage,
        samples: 1,
    })
}

/// `scene` rendered with `samples` samples a pixel: the picture's light.
pub fn render<'t>(
    scene: &Scene,
    meshes: &dyn Fn(u32) -> Option<Arc<Mesh>>,
    textures: &dyn Fn(u32) -> Option<TextureRef<'t>>,
    samples: u32,
    settings: Settings,
) -> Option<(Picture, Vec<u8>)> {
    let mut render = Render::new(scene, meshes, textures, settings)?;
    render.advance(samples);
    Some((render.picture(), render.toned()))
}
