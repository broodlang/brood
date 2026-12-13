//! ADR-903: a scene's motion blur (`:motion-blur`), what moves smeared along its motion over the
//! time the shutter is open, by the tile-based reconstruction of McGuire, Hennessy, Bukowski and
//! Osman's "A Reconstruction Filter for Plausible Motion Blur" (I3D 2012), in the form Jimenez gave
//! it in "Next Generation Post Processing in Call of Duty: Advanced Warfare" (SIGGRAPH 2014): each
//! tap's light counted by how much of the shutter its own streak covers the pixel, the rest of the
//! pixel its own light, so a streak keeps the light of what made it. Four compute passes in one, at
//! the picture's size, after the depth of field (ADR-902) and before the bloom, the local exposure
//! and the finish pass:
//!
//! 1. `prepare`: each picture pixel's motion from the colour pass's motion target (ADR-884: each
//!    surface's, posed, skinned and morphed, and the camera's; at the drawn size, so under
//!    `:temporal {:scale s}` read where the pixel falls and scaled to picture pixels), the nearest
//!    surface among its samples, as half a streak: `shutter × motion / 2`, held to `MOST_HALF`; and
//!    its distance (`FAR` where nothing is drawn).
//! 2. `tile_max`: the longest half streak in each tile of `TILE` × `TILE` pixels.
//! 3. `neighbour_max`: the longest of the 3 × 3 tiles round each (a diagonal one only where its
//!    streak runs toward the tile, Guertin, Guertin and McGuire's "A Fast and Stable Feature-Aware
//!    Motion Blur Filter", 2014): the dominant motion, which reaches any pixel a streak can reach.
//! 4. `gather`: at each pixel whose dominant half streak is half a pixel or more, taps spread
//!    evenly along it both ways (about one every two pixels, at most `MOST_TAPS`; offset by an
//!    interleaved gradient noise of the pixel's place). A tap before the pixel (nearer, softly by
//!    `SOFT_DEPTH` of its distance) counts where its own streak reaches the pixel: a moving arm
//!    blurs over a still wall behind it. A tap behind it counts where the pixel's own streak
//!    reaches the tap: a moving arm shows the wall through its blurred edge, a still card in front
//!    of a moving wall stays sharp. Their light is summed over the taps' count and the pixel's own
//!    light fills what they did not cover. Where the dominant half streak is under half a pixel the
//!    pixel is copied as it was.
//!
//! A frame in which nothing moved since the last (its camera, and each draw's mesh, model, palette
//! and morphs: `temporal::DrawnFrame::same_place`) skips the passes, and its picture is finished
//! as without the key, bit for bit. One in which something moved is finished from the seen light
//! one sample a pixel, as under `:temporal`: an edge of a still surface then shows its samples'
//! mean toned, not each sample toned.
//!
//! The noise is not turned frame by frame under `:temporal`: the blur runs after the resolve
//! (Unreal's and HDRP's order), whose history holds the sharp picture, so a turned noise would
//! only flicker.

/// A tile of the longest motion, in picture pixels a side; also the longest half streak, so the
/// 3 × 3 tiles round a pixel hold every streak that reaches it (McGuire's K).
pub(super) const TILE: u32 = 32;

/// The longest half streak in picture pixels: a streak 64 pixels long at most. A faster motion is
/// held to it, along its own way.
pub(super) const MOST_HALF: f32 = TILE as f32;

/// The passes' uniform: the sizes, the shutter and the tiles.
const UNIFORM_BYTES: u64 = 8 * 4;

/// The passes, one module (`TILE` given by `motion_blur_source`).
const MOTION_BLUR_BODY: &str = r#"
struct BlurU {
    // the picture's width and height, the drawn picture's (its motion target's) width and height
    size: vec4<f32>,
    // the shutter's share of the frame, the longest half streak (pixels), the tiles across and down
    settings: vec4<f32>,
};
@group(0) @binding(0) var<uniform> blur: BlurU;
// the colour pass's motion (`motion` in `MESH_SRC`), sample by sample, at the drawn size: pixels
// moved since last frame, the distance then, the distance now (0: nothing drawn there)
@group(0) @binding(1) var velocity: texture_multisampled_2d<f32>;
// each picture pixel's half streak (xy, pixels) and distance (z), written then read
@group(0) @binding(2) var motion_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(3) var motion_in: texture_2d<f32>;
// each tile's longest half streak, then the longest of the 3 × 3 tiles round each
@group(0) @binding(4) var<storage, read_write> tiles: array<vec2<f32>>;
@group(0) @binding(5) var<storage, read_write> neighbours: array<vec2<f32>>;
// the scene's seen light, and the picture written in its place
@group(0) @binding(6) var seen: texture_2d<f32>;
@group(0) @binding(7) var picture_out: texture_storage_2d<rgba16float, write>;

// a distance for where nothing is drawn, within a half float's range
const FAR: f32 = 60000.0;
// how far apart, as a share of the nearer's distance, two taps are before one counts wholly as
// in front of the other
const SOFT_DEPTH: f32 = 0.05;
// the dominant half streak, in pixels, under which a pixel is left as it was
const STILL: f32 = 0.5;
const LEAST_TAPS: i32 = 4;
const MOST_TAPS: i32 = 32;

@compute @workgroup_size(8, 8)
fn prepare(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(blur.size.xy);
    let pixel = vec2<i32>(id.xy);
    if (pixel.x >= size.x || pixel.y >= size.y) {
        return;
    }
    let drawn = vec2<i32>(blur.size.zw);
    // drawn pixels a picture pixel spans (1, or the scale under `:temporal {:scale s}`)
    let scale = blur.size.zw / blur.size.xy;
    let at = clamp(vec2<i32>((vec2<f32>(pixel) + 0.5) * scale), vec2<i32>(0), drawn - vec2<i32>(1));
    // the nearest surface among its samples; where none is, the first's (the backdrop's turn)
    var chosen = textureLoad(velocity, at, 0);
    var nearest = FAR;
    let count = i32(textureNumSamples(velocity));
    for (var index = 0; index < count; index++) {
        let sample = textureLoad(velocity, at, index);
        if (sample.w > 0.0 && sample.w < nearest) {
            nearest = sample.w;
            chosen = sample;
        }
    }
    // in picture pixels, over the shutter, half of it each side of where it is now
    var half = chosen.xy / scale * blur.settings.x * 0.5;
    let reach = length(half);
    if (reach > blur.settings.y) {
        half = half * (blur.settings.y / reach);
    }
    textureStore(motion_out, pixel, vec4<f32>(half, nearest, 0.0));
}

var<workgroup> longest: array<vec2<f32>, 64>;

// one workgroup a tile, each lane over (TILE / 8)² of its pixels
@compute @workgroup_size(8, 8)
fn tile_max(
    @builtin(workgroup_id) tile: vec3<u32>,
    @builtin(local_invocation_id) local: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let size = vec2<i32>(blur.size.xy);
    let span = TILE / 8;
    let origin = vec2<i32>(tile.xy) * TILE + vec2<i32>(local.xy) * span;
    var best = vec2<f32>(0.0);
    for (var row = 0; row < span; row++) {
        for (var column = 0; column < span; column++) {
            let pixel = origin + vec2<i32>(column, row);
            if (pixel.x < size.x && pixel.y < size.y) {
                let half = textureLoad(motion_in, pixel, 0).xy;
                if (dot(half, half) > dot(best, best)) {
                    best = half;
                }
            }
        }
    }
    longest[lane] = best;
    workgroupBarrier();
    if (lane == 0u) {
        var widest = vec2<f32>(0.0);
        for (var index = 0u; index < 64u; index++) {
            let candidate = longest[index];
            if (dot(candidate, candidate) > dot(widest, widest)) {
                widest = candidate;
            }
        }
        tiles[tile.y * u32(blur.settings.z) + tile.x] = widest;
    }
}

@compute @workgroup_size(8, 8)
fn neighbour_max(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = vec2<i32>(blur.settings.zw);
    let tile = vec2<i32>(id.xy);
    if (tile.x >= grid.x || tile.y >= grid.y) {
        return;
    }
    var widest = vec2<f32>(0.0);
    for (var row = -1; row <= 1; row++) {
        for (var column = -1; column <= 1; column++) {
            let other = tile + vec2<i32>(column, row);
            if (any(other < vec2<i32>(0)) || any(other >= grid)) {
                continue;
            }
            let candidate = tiles[other.y * grid.x + other.x];
            // a diagonal tile's streak counts where it runs toward this one (a streak is centred,
            // so either way along it): within 45° of the diagonal
            if (column != 0 && row != 0) {
                let way = vec2<f32>(f32(column), f32(row)) * 0.70710678;
                let reach = length(candidate);
                if (reach <= 0.0 || abs(dot(candidate, way)) < 0.70710678 * reach) {
                    continue;
                }
            }
            if (dot(candidate, candidate) > dot(widest, widest)) {
                widest = candidate;
            }
        }
    }
    neighbours[tile.y * grid.x + tile.x] = widest;
}

// Jimenez's interleaved gradient noise: 0 … 1, a different offset in each pixel of a 3 × 3
fn interleaved_noise(place: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(place, vec2<f32>(0.06711056, 0.00583715))));
}

// how much of the shutter a streak half `spread` long, of a pixel's width, covers a tap `offset`
// pixels off its middle, as a share of what the taps stand for: 1 within it, falling to 0 over the
// pixel past its end; a still pixel (under half a pixel) only within its own half pixel
fn reaches(offset: f32, spread: f32) -> f32 {
    return clamp(0.5 + spread + min(spread, 0.5) - offset, 0.0, 1.0);
}

@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(blur.size.xy);
    let pixel = vec2<i32>(id.xy);
    if (pixel.x >= size.x || pixel.y >= size.y) {
        return;
    }
    let centre = textureLoad(seen, pixel, 0);
    let tile = pixel / TILE;
    let dominant = neighbours[tile.y * i32(blur.settings.z) + tile.x];
    let dominant_length = length(dominant);
    if (dominant_length < STILL) {
        textureStore(picture_out, pixel, centre);
        return;
    }
    let own = textureLoad(motion_in, pixel, 0);
    let own_spread = length(own.xy);
    // about a tap every two pixels along the whole streak
    let taps = clamp(i32(ceil(dominant_length)), LEAST_TAPS, MOST_TAPS);
    let jitter = interleaved_noise(vec2<f32>(pixel));
    var sum = vec4<f32>(0.0);
    var covered = 0.0;
    for (var index = 0; index < taps; index++) {
        let along = (f32(index) + jitter) / f32(taps) * 2.0 - 1.0;
        let place = vec2<f32>(pixel) + vec2<f32>(0.5) + dominant * along;
        let at = clamp(vec2<i32>(floor(place)), vec2<i32>(0), size - vec2<i32>(1));
        let other = textureLoad(motion_in, at, 0);
        let offset = abs(along) * dominant_length;
        // 1 where the tap lies before this pixel, 0 behind it, softly between
        let soft = max(SOFT_DEPTH * min(own.z, other.z), 1e-4);
        let front = clamp(0.5 + (own.z - other.z) / soft, 0.0, 1.0);
        let weight = front * reaches(offset, length(other.xy))
            + (1.0 - front) * reaches(offset, own_spread);
        // (its light read where its motion and distance are, so what a tap is and what it shows
        // agree at an edge)
        sum += weight * textureLoad(seen, at, 0);
        covered += weight;
    }
    let count = f32(taps);
    textureStore(picture_out, pixel, sum / count + centre * (1.0 - covered / count));
}
"#;

/// The passes' WGSL, its tile given.
pub(super) fn motion_blur_source() -> String {
    format!("const TILE: i32 = {TILE};\n{MOTION_BLUR_BODY}")
}

/// The passes' pipelines (each its own layout, as the module's entry point uses its bindings),
/// made the first frame a scene has `:motion-blur`.
pub(super) struct MotionBlurPipelines {
    prepare: wgpu::ComputePipeline,
    tile_max: wgpu::ComputePipeline,
    neighbour_max: wgpu::ComputePipeline,
    gather: wgpu::ComputePipeline,
}

impl MotionBlurPipelines {
    pub(super) fn new(device: &wgpu::Device) -> MotionBlurPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("motion blur"),
            source: wgpu::ShaderSource::Wgsl(motion_blur_source().into()),
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        MotionBlurPipelines {
            prepare: pipeline("prepare"),
            tile_max: pipeline("tile_max"),
            neighbour_max: pipeline("neighbour_max"),
            gather: pipeline("gather"),
        }
    }
}

/// The tiles across and down for a picture `size`.
pub(super) fn tile_grid(size: (u32, u32)) -> (u32, u32) {
    (size.0.div_ceil(TILE).max(1), size.1.div_ceil(TILE).max(1))
}

/// The passes' uniform for `blur` over a picture `size` whose motion was drawn at `drawn`.
pub(super) fn uniform(
    blur: &crate::host::gui::mesh::MotionBlur,
    size: (u32, u32),
    drawn: (u32, u32),
) -> Vec<u8> {
    let tiles = tile_grid(size);
    [
        size.0 as f32,
        size.1 as f32,
        drawn.0 as f32,
        drawn.1 as f32,
        blur.shutter,
        MOST_HALF,
        tiles.0 as f32,
        tiles.1 as f32,
    ]
    .iter()
    .flat_map(|value| value.to_le_bytes())
    .collect()
}

/// A scene's motion blur buffers (ADR-903), made at its picture's size while it has
/// `:motion-blur` and its motion is drawn.
pub(super) struct MotionBlurTarget {
    /// The picture's size it was made for.
    pub(super) size: (u32, u32),
    uniform: wgpu::Buffer,
    /// Each pixel's half streak and distance.
    motion: wgpu::TextureView,
    tiles: wgpu::Buffer,
    neighbours: wgpu::Buffer,
    /// The gather's picture, copied into the seen light.
    picture: wgpu::Texture,
    picture_view: wgpu::TextureView,
}

impl MotionBlurTarget {
    pub(super) fn new(device: &wgpu::Device, size: (u32, u32)) -> MotionBlurTarget {
        let tiles = tile_grid(size);
        let texture = |label: &str, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING | usage,
                view_formats: &[],
            })
        };
        let buffer = |label: &str| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: u64::from(tiles.0 * tiles.1) * 2 * 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let picture = texture("motion blur picture", wgpu::TextureUsages::COPY_SRC);
        MotionBlurTarget {
            size,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("motion blur"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            motion: texture("motion blur streaks", wgpu::TextureUsages::TEXTURE_BINDING)
                .create_view(&wgpu::TextureViewDescriptor::default()),
            tiles: buffer("motion blur tiles"),
            neighbours: buffer("motion blur neighbourhoods"),
            picture_view: picture.create_view(&wgpu::TextureViewDescriptor::default()),
            picture,
        }
    }

    /// Records the passes over `seen` (the scene's seen light, at the picture's size, which the
    /// blurred picture is copied back into) by `velocity` (the colour pass's motion target, drawn
    /// at `drawn`), `stamps` the timer's around them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &MotionBlurPipelines,
        seen: &wgpu::TextureView,
        velocity: &wgpu::TextureView,
        drawn: (u32, u32),
        blur: &crate::host::gui::mesh::MotionBlur,
        stamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        queue.write_buffer(&self.uniform, 0, &uniform(blur, self.size, drawn));
        let group = |pipeline: &wgpu::ComputePipeline,
                     label: &str,
                     entries: &[(u32, wgpu::BindingResource<'_>)]| {
            let entries: Vec<wgpu::BindGroupEntry<'_>> = entries
                .iter()
                .map(|(binding, resource)| wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: resource.clone(),
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            })
        };
        let view = wgpu::BindingResource::TextureView;
        let uniform = || self.uniform.as_entire_binding();
        let tiles = tile_grid(self.size);
        let groups_over = |size: (u32, u32)| (size.0.div_ceil(8), size.1.div_ceil(8));
        let prepare = group(
            &pipelines.prepare,
            "motion blur prepare",
            &[(0, uniform()), (1, view(velocity)), (2, view(&self.motion))],
        );
        let tile_max = group(
            &pipelines.tile_max,
            "motion blur tiles",
            &[
                (0, uniform()),
                (3, view(&self.motion)),
                (4, self.tiles.as_entire_binding()),
            ],
        );
        let neighbour_max = group(
            &pipelines.neighbour_max,
            "motion blur neighbourhoods",
            &[
                (0, uniform()),
                (4, self.tiles.as_entire_binding()),
                (5, self.neighbours.as_entire_binding()),
            ],
        );
        let gather = group(
            &pipelines.gather,
            "motion blur gather",
            &[
                (0, uniform()),
                (3, view(&self.motion)),
                (5, self.neighbours.as_entire_binding()),
                (6, view(seen)),
                (7, view(&self.picture_view)),
            ],
        );
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("motion blur"),
                timestamp_writes: stamps,
            });
            let picture_groups = groups_over(self.size);
            pass.set_pipeline(&pipelines.prepare);
            pass.set_bind_group(0, &prepare, &[]);
            pass.dispatch_workgroups(picture_groups.0, picture_groups.1, 1);
            pass.set_pipeline(&pipelines.tile_max);
            pass.set_bind_group(0, &tile_max, &[]);
            pass.dispatch_workgroups(tiles.0, tiles.1, 1);
            let tile_groups = groups_over(tiles);
            pass.set_pipeline(&pipelines.neighbour_max);
            pass.set_bind_group(0, &neighbour_max, &[]);
            pass.dispatch_workgroups(tile_groups.0, tile_groups.1, 1);
            pass.set_pipeline(&pipelines.gather);
            pass.set_bind_group(0, &gather, &[]);
            pass.dispatch_workgroups(picture_groups.0, picture_groups.1, 1);
        }
        encoder.copy_texture_to_texture(
            self.picture.as_image_copy(),
            seen.texture().as_image_copy(),
            wgpu::Extent3d {
                width: self.size.0,
                height: self.size.1,
                depth_or_array_layers: 1,
            },
        );
    }
}
