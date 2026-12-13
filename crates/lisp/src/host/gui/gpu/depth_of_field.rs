//! ADR-902: a scene's depth of field (`:depth-of-field`), a thin lens's blur of what lies off its
//! focus, in the gather form of Jimenez's "Next Generation Post Processing in Call of Duty:
//! Advanced Warfare" (SIGGRAPH 2014) and Unreal's diaphragm depth of field. It runs on the scene's
//! seen light, after the temporal resolve (the picture's size, rebuilt whole under `:temporal
//! {:scale s}`) and before the bloom, the local exposure and the finish pass, so a highlight is
//! spread as light, before the curve folds it, and glows by its spread light. Seven compute passes
//! in one:
//!
//! 1. `prefilter`: each pixel's signed blur radius (the thin lens's, `mesh::DepthOfField`, from the
//!    camera's depth view: positive behind the focus, negative before it), and at half the
//!    picture's size its light split into the far field and the near field, each weighed by how far
//!    off the focus its pixels lie (a pixel within half a pixel's blur belongs to neither), and a
//!    third, what lies behind the near field: the light of the pixels not in it.
//! 2. `downsample`, twice: two more levels of each field and of their weights, so a tap stands for
//!    the share of the disc round it, not a point of it: a small highlight is found by whichever
//!    taps cover it and keeps its light.
//! 3. `tiles` and `dilate`: the near field's widest blur in each tile of 8 × 8 half-size texels,
//!    then the widest of the 5 × 5 tiles round each, how far a blurred foreground can reach.
//! 4. `gather`: at each half-size texel, the far field over its own radius, the near field over
//!    its tile's, by rings of taps shaped by the aperture's blades. A tap counts where its own
//!    disc reaches the texel, and by one over its disc's area (scatter as gather); the far field
//!    holds nothing in focus, so a sharp face never bleeds into the wall blurred behind it, while
//!    the near field's coverage spreads a blurred foreground over what is sharp behind it.
//!    Over the near field's disc it also gathers what lies behind it, the light of the taps not in
//!    the near field: a pixel of a blurred foreground shows that through its edge, where a lens
//!    sees past the foreground, not its own sharp light (which would leave its silhouette a step).
//! 5. `fill`: the far field's 3 × 3 median, the near field's and what lies behind it 3 × 3 tents,
//!    which close the gaps between the rings' taps.
//! 6. `composite`: at each pixel, its sharp light (what lies behind, where the pixel is itself in
//!    the near field), the far field over it by its own blur, the near field over that by its
//!    coverage; written to the target's picture and copied back into the seen light.
//!
//! The kernel is not turned frame by frame under `:temporal`: the history holds the sharp
//! picture, never the blurred one, so a jittered kernel would only flicker.

/// The widest blur's radius in picture pixels: a disc 64 pixels across. The gather's cost grows
/// with it; a lens asking for more is held to it.
pub(super) const MOST_RADIUS: f32 = 32.0;

/// The levels of each field: the half-size one and two halvings.
const LEVELS: u32 = 3;

/// A tile of the near field's widest blur, in half-size texels a side.
pub(super) const TILE: u32 = 8;

/// The passes' uniform: the camera's inverse view-projection, the lens, the sizes.
const UNIFORM_BYTES: u64 = (16 + 4 + 4 + 4) * 4;

/// The passes, one module.
pub(super) const DEPTH_OF_FIELD_SRC: &str = r#"
struct LensU {
    inverse_view_proj: mat4x4<f32>,
    // the blur's scale (pixels × metres: a point d metres along the axis blurs to a radius of
    // scale × (1 / focus − 1 / d) pixels), one over the focus distance (below 0: read at the
    // picture's middle), the widest radius (pixels), the aperture's blades (0: round)
    lens: vec4<f32>,
    // the picture's width and height, the camera's depth view's side, unused
    size: vec4<f32>,
    // the half-size fields' width and height, the tiles across and down
    grid: vec4<f32>,
};
@group(0) @binding(0) var<uniform> lens: LensU;
@group(0) @binding(1) var seen: texture_2d<f32>;
@group(0) @binding(2) var depth_view: texture_depth_2d;
@group(0) @binding(3) var smooth_sampler: sampler;
// what a pass reads: the weights (far, near), the signed radius and the weight of what lies
// behind the near field; the far field; the near field
@group(0) @binding(4) var coc_in: texture_2d<f32>;
@group(0) @binding(5) var far_in: texture_2d<f32>;
@group(0) @binding(6) var near_in: texture_2d<f32>;
// … and what it writes, the same three
@group(0) @binding(7) var coc_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var far_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(9) var near_out: texture_storage_2d<rgba16float, write>;
// each tile's widest near radius, then the widest of the 5 × 5 round it (half-size texels)
@group(0) @binding(10) var<storage, read_write> tiles: array<f32>;
@group(0) @binding(11) var picture_out: texture_storage_2d<rgba16float, write>;
// what lies behind the near field, read and written
@group(0) @binding(12) var behind_in: texture_2d<f32>;
@group(0) @binding(13) var behind_out: texture_storage_2d<rgba16float, write>;

const PI: f32 = 3.14159265;
const TILE: i32 = 8;
const MOST_RINGS: i32 = 4;
// the most a ring's spacing is, in half-size texels, before a ring is added
const RING_SPACING: f32 = 2.5;
const LUMINANCE_WEIGHTS: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

// one over the distance along the camera's axis of what the depth view holds at a texel (the
// view's far plane where nothing is): the w of the inverse view-projection's point
fn inverse_distance_at(texel: vec2<i32>) -> f32 {
    let side = i32(lens.size.z);
    let at = clamp(texel, vec2<i32>(0), vec2<i32>(side - 1));
    let depth = textureLoad(depth_view, at, 0);
    let unit = (vec2<f32>(at) + vec2<f32>(0.5)) / f32(side);
    let world = lens.inverse_view_proj * vec4<f32>(unit.x * 2.0 - 1.0, 1.0 - unit.y * 2.0, depth, 1.0);
    return max(world.w, 0.0);
}

// … at a place in the picture (pixels), bilinear between the view's texels: the blur is linear
// in it, so a silhouette's ramp is a texel wide
fn inverse_distance(at: vec2<f32>) -> f32 {
    let place = at / lens.size.xy * lens.size.z - vec2<f32>(0.5);
    let corner = vec2<i32>(floor(place));
    let part = place - floor(place);
    return mix(
        mix(inverse_distance_at(corner), inverse_distance_at(corner + vec2<i32>(1, 0)), part.x),
        mix(inverse_distance_at(corner + vec2<i32>(0, 1)), inverse_distance_at(corner + vec2<i32>(1, 1)), part.x),
        part.y,
    );
}

fn focus_inverse() -> f32 {
    if (lens.lens.y >= 0.0) {
        return lens.lens.y;
    }
    return inverse_distance(lens.size.xy * 0.5);
}

// the signed radius (picture pixels) the lens blurs the point at `at` to: behind the focus
// positive, before it negative, held to the widest
fn blur_radius(at: vec2<f32>, focus: f32) -> f32 {
    return clamp(lens.lens.x * (focus - inverse_distance(at)), -lens.lens.z, lens.lens.z);
}

@compute @workgroup_size(8, 8)
fn prefilter(@builtin(global_invocation_id) id: vec3<u32>) {
    let texel = vec2<i32>(id.xy);
    if (any(vec2<f32>(texel) >= lens.grid.xy)) {
        return;
    }
    let last = vec2<i32>(lens.size.xy) - vec2<i32>(1);
    let focus = focus_inverse();
    var far = vec4<f32>(0.0);
    var near = vec4<f32>(0.0);
    var behind = vec4<f32>(0.0);
    var weights = vec3<f32>(0.0);
    var radius_sum = 0.0;
    var nearest = 0.0;
    for (var index = 0; index < 4; index = index + 1) {
        let pixel = min(texel * 2 + vec2<i32>(index & 1, index >> 1u), last);
        let light = textureLoad(seen, pixel, 0);
        let radius = blur_radius(vec2<f32>(pixel) + vec2<f32>(0.5), focus);
        // (within half a pixel's blur: sharp, in neither field; wholly in one from a pixel and a half)
        let far_weight = clamp(radius - 0.5, 0.0, 1.0);
        let near_weight = clamp(-radius - 0.5, 0.0, 1.0);
        far = far + light * far_weight;
        near = near + light * near_weight;
        behind = behind + light * (1.0 - near_weight);
        weights = weights + vec3<f32>(far_weight, near_weight, 1.0 - near_weight);
        radius_sum = radius_sum + radius;
        nearest = min(nearest, radius);
    }
    // the texel's radius in half-size texels: its pixels' mean, or the nearest's where one is
    // blurred before the focus (the near field reaches from its widest)
    let radius = select(radius_sum * 0.25, nearest, nearest < -0.5) * 0.5;
    textureStore(coc_out, texel, vec4<f32>(weights.xy * 0.25, radius, weights.z * 0.25));
    textureStore(far_out, texel, far * 0.25);
    textureStore(near_out, texel, near * 0.25);
    textureStore(behind_out, texel, behind * 0.25);
}

// a level of the fields: the 2 × 2 below averaged
@compute @workgroup_size(8, 8)
fn downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    let texel = vec2<i32>(id.xy);
    if (any(vec2<u32>(texel) >= textureDimensions(coc_out))) {
        return;
    }
    let last = vec2<i32>(textureDimensions(coc_in)) - vec2<i32>(1);
    var coc = vec4<f32>(0.0);
    var far = vec4<f32>(0.0);
    var near = vec4<f32>(0.0);
    var behind = vec4<f32>(0.0);
    for (var index = 0; index < 4; index = index + 1) {
        let below = min(texel * 2 + vec2<i32>(index & 1, index >> 1u), last);
        coc = coc + textureLoad(coc_in, below, 0);
        far = far + textureLoad(far_in, below, 0);
        near = near + textureLoad(near_in, below, 0);
        behind = behind + textureLoad(behind_in, below, 0);
    }
    textureStore(coc_out, texel, coc * 0.25);
    textureStore(far_out, texel, far * 0.25);
    textureStore(near_out, texel, near * 0.25);
    textureStore(behind_out, texel, behind * 0.25);
}

fn tile_count() -> i32 {
    return i32(lens.grid.z) * i32(lens.grid.w);
}

@compute @workgroup_size(8, 8)
fn tile_max(@builtin(global_invocation_id) id: vec3<u32>) {
    let tile = vec2<i32>(id.xy);
    if (any(vec2<f32>(tile) >= lens.grid.zw)) {
        return;
    }
    let half_size = vec2<i32>(lens.grid.xy);
    var widest = 0.0;
    for (var row = 0; row < TILE; row = row + 1) {
        for (var column = 0; column < TILE; column = column + 1) {
            let texel = tile * TILE + vec2<i32>(column, row);
            if (all(texel < half_size)) {
                widest = max(widest, -textureLoad(coc_in, texel, 0).z);
            }
        }
    }
    tiles[tile.y * i32(lens.grid.z) + tile.x] = widest;
}

@compute @workgroup_size(8, 8)
fn dilate(@builtin(global_invocation_id) id: vec3<u32>) {
    let tile = vec2<i32>(id.xy);
    if (any(vec2<f32>(tile) >= lens.grid.zw)) {
        return;
    }
    let across = vec2<i32>(lens.grid.zw);
    var widest = 0.0;
    for (var row = -2; row <= 2; row = row + 1) {
        for (var column = -2; column <= 2; column = column + 1) {
            let neighbour = tile + vec2<i32>(column, row);
            if (all(neighbour >= vec2<i32>(0)) && all(neighbour < across)) {
                widest = max(widest, tiles[neighbour.y * across.x + neighbour.x]);
            }
        }
    }
    tiles[tile_count() + tile.y * across.x + tile.x] = widest;
}

// the aperture's edge toward `angle`, as a share of its round opening's radius: 1 round, an
// inscribed polygon of `blades` sides (a corner pointing along +x)
fn aperture_edge(angle: f32) -> f32 {
    let blades = lens.lens.w;
    if (blades < 3.0) {
        return 1.0;
    }
    let sector = 2.0 * PI / blades;
    let off_middle = fract(angle / sector) * sector - sector * 0.5;
    return cos(sector * 0.5) / cos(off_middle);
}

// a field gathered at `centre` (half-size texels) over `radius`: its light by each tap's
// coverage over its disc's area, normalised by the field's weight under the same (rgba), and the
// sum of that weight against a field as wide as the gather everywhere (a); for the near field,
// also what lies behind it, the light of the taps out of it, each alike, and their weight
struct Gathered {
    light: vec4<f32>,
    weight: f32,
    reference: f32,
    behind: vec4<f32>,
    behind_weight: f32,
};

fn gather_field(centre: vec2<f32>, radius: f32, near: bool) -> Gathered {
    let rings = clamp(i32(ceil(radius / RING_SPACING)), 1, MOST_RINGS);
    let spacing = radius / f32(rings);
    // (the level whose texel is about the share of the disc each tap stands for)
    let level = clamp(log2(0.886 * spacing), 0.0, 2.0);
    let half_size = lens.grid.xy;
    var gathered = Gathered(vec4<f32>(0.0), 0.0, 0.0, vec4<f32>(0.0), 0.0);
    for (var ring = 0; ring <= rings; ring = ring + 1) {
        let taps = max(ring * 8, 1);
        let reach = spacing * f32(ring);
        for (var tap = 0; tap < taps; tap = tap + 1) {
            let angle = 2.0 * PI * (f32(tap) + 0.5 * f32(ring & 1)) / f32(taps);
            let place = centre + vec2<f32>(cos(angle), sin(angle)) * reach * aperture_edge(angle);
            let texel = clamp(vec2<i32>(floor(place)), vec2<i32>(0), vec2<i32>(half_size) - vec2<i32>(1));
            let signed_radius = textureLoad(coc_in, texel, 0).z;
            let own = max(select(signed_radius, -signed_radius, near), 0.0);
            // (where the tap's own disc reaches the centre, its edge a ring's spacing soft)
            let cover = clamp((own - reach) / spacing + 0.5, 0.0, 1.0);
            let reference = clamp((radius - reach) / spacing + 0.5, 0.0, 1.0);
            let uv = place / half_size;
            let weights = textureSampleLevel(coc_in, smooth_sampler, uv, level);
            var light = vec4<f32>(0.0);
            var weight = 0.0;
            if (near) {
                light = textureSampleLevel(near_in, smooth_sampler, uv, level);
                weight = weights.y;
                gathered.behind = gathered.behind + textureSampleLevel(behind_in, smooth_sampler, uv, level);
                gathered.behind_weight = gathered.behind_weight + weights.w;
            } else {
                light = textureSampleLevel(far_in, smooth_sampler, uv, level);
                weight = weights.x;
            }
            let share = cover / max(own * own, 0.25);
            gathered.light = gathered.light + light * share;
            gathered.weight = gathered.weight + weight * share;
            gathered.reference = gathered.reference + reference;
        }
    }
    return gathered;
}

// writes, at half size: (the near field's coverage, whether the far field found any), the far
// field's light (none where it found none), the near field's light times its coverage, and what
// lies behind the near field (its light, and 1 where any was found)
@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let texel = vec2<i32>(id.xy);
    if (any(vec2<f32>(texel) >= lens.grid.xy)) {
        return;
    }
    let centre = vec2<f32>(texel) + vec2<f32>(0.5);
    let own = textureLoad(coc_in, texel, 0);
    var far = vec4<f32>(0.0);
    var found = 0.0;
    if (own.z >= 0.25) {
        let gathered = gather_field(centre, own.z, false);
        if (gathered.weight > 1e-6) {
            far = gathered.light / gathered.weight;
            found = 1.0;
        }
    }
    let tile = texel / TILE;
    let near_radius = tiles[tile_count() + tile.y * i32(lens.grid.z) + tile.x];
    var near = vec4<f32>(0.0);
    var coverage = 0.0;
    var behind = vec4<f32>(0.0);
    if (near_radius >= 0.25) {
        let gathered = gather_field(centre, near_radius, true);
        if (gathered.weight > 1e-6) {
            coverage = clamp(gathered.weight * near_radius * near_radius / max(gathered.reference, 1e-6), 0.0, 1.0);
            near = gathered.light / gathered.weight * coverage;
        }
        if (gathered.behind_weight > 1e-3) {
            behind = vec4<f32>((gathered.behind / gathered.behind_weight).rgb, 1.0);
        }
    }
    textureStore(coc_out, texel, vec4<f32>(coverage, found, 0.0, 0.0));
    textureStore(far_out, texel, far);
    textureStore(near_out, texel, near);
    textureStore(behind_out, texel, behind);
}

// the gaps between the rings' taps closed: the far field's 3 × 3 median by luminance (its light
// and whether it was found together), the near field's and what lies behind it 3 × 3 tents
@compute @workgroup_size(8, 8)
fn fill(@builtin(global_invocation_id) id: vec3<u32>) {
    let texel = vec2<i32>(id.xy);
    if (any(vec2<f32>(texel) >= lens.grid.xy)) {
        return;
    }
    let last = vec2<i32>(lens.grid.xy) - vec2<i32>(1);
    var levels: array<f32, 9>;
    var near = vec4<f32>(0.0);
    var behind = vec4<f32>(0.0);
    var coverage = 0.0;
    for (var index = 0; index < 9; index = index + 1) {
        let offset = vec2<i32>(index % 3 - 1, index / 3 - 1);
        let at = clamp(texel + offset, vec2<i32>(0), last);
        let far = textureLoad(far_in, at, 0);
        levels[index] = dot(far.rgb, LUMINANCE_WEIGHTS) + far.a * 1e-3;
        let tent = f32((2 - abs(offset.x)) * (2 - abs(offset.y))) / 16.0;
        near = near + textureLoad(near_in, at, 0) * tent;
        behind = behind + textureLoad(behind_in, at, 0) * tent;
        coverage = coverage + textureLoad(coc_in, at, 0).x * tent;
    }
    // the median: the one with four below it (the first of equals, counted by place)
    var middle = 4;
    for (var index = 0; index < 9; index = index + 1) {
        var below = 0;
        for (var other = 0; other < 9; other = other + 1) {
            if (levels[other] < levels[index] || (levels[other] == levels[index] && other < index)) {
                below = below + 1;
            }
        }
        if (below == 4) {
            middle = index;
        }
    }
    let middle_at = clamp(texel + vec2<i32>(middle % 3 - 1, middle / 3 - 1), vec2<i32>(0), last);
    let found = textureLoad(coc_in, middle_at, 0).y;
    textureStore(coc_out, texel, vec4<f32>(coverage, found, 0.0, 0.0));
    textureStore(far_out, texel, textureLoad(far_in, middle_at, 0));
    textureStore(near_out, texel, near);
    textureStore(behind_out, texel, behind);
}

// the picture: its sharp light (or, where it is itself before the focus, what lies behind the near
// field), the far field over it by its own blur, the near field over that
@compute @workgroup_size(8, 8)
fn composite(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = vec2<i32>(id.xy);
    if (any(vec2<f32>(pixel) >= lens.size.xy)) {
        return;
    }
    let at = vec2<f32>(pixel) + vec2<f32>(0.5);
    let sharp = textureLoad(seen, pixel, 0);
    let radius = blur_radius(at, focus_inverse());
    let uv = at * 0.5 / lens.grid.xy;
    let fields = textureSampleLevel(coc_in, smooth_sampler, uv, 0.0);
    var shown = sharp;
    // (a blurred foreground's own pixel: the lens sees past it at its edge, so what lies behind it
    // shows there under its coverage, not its own sharp light; inside it the coverage is whole)
    let behind = textureSampleLevel(behind_in, smooth_sampler, uv, 0.0);
    if (behind.a > 1e-3) {
        shown = mix(sharp, vec4<f32>(behind.rgb / behind.a, sharp.a), smoothstep(0.5, 1.5, -radius));
    }
    let far_share = smoothstep(0.5, 1.5, radius);
    if (far_share > 0.0 && fields.y > 1e-3) {
        let far = textureSampleLevel(far_in, smooth_sampler, uv, 0.0) / fields.y;
        shown = mix(sharp, far, far_share * clamp(fields.y * 2.0, 0.0, 1.0));
    }
    let near = textureSampleLevel(near_in, smooth_sampler, uv, 0.0);
    shown = shown * (1.0 - fields.x) + near;
    textureStore(picture_out, pixel, shown);
}
"#;

/// The passes' pipelines (each its own layout, as the module's entry point uses its bindings),
/// and their sampler, made the first frame a scene has `:depth-of-field`.
pub(super) struct DepthOfFieldPipelines {
    prefilter: wgpu::ComputePipeline,
    downsample: wgpu::ComputePipeline,
    tile_max: wgpu::ComputePipeline,
    dilate: wgpu::ComputePipeline,
    gather: wgpu::ComputePipeline,
    fill: wgpu::ComputePipeline,
    composite: wgpu::ComputePipeline,
    sampler: wgpu::Sampler,
}

impl DepthOfFieldPipelines {
    pub(super) fn new(device: &wgpu::Device) -> DepthOfFieldPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("depth of field"),
            source: wgpu::ShaderSource::Wgsl(DEPTH_OF_FIELD_SRC.into()),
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
        DepthOfFieldPipelines {
            prefilter: pipeline("prefilter"),
            downsample: pipeline("downsample"),
            tile_max: pipeline("tile_max"),
            dilate: pipeline("dilate"),
            gather: pipeline("gather"),
            fill: pipeline("fill"),
            composite: pipeline("composite"),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("depth of field"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
        }
    }
}

/// One of the half-size fields: its texture's view over every level, and one a level (what a
/// pass writes).
struct Field {
    whole: wgpu::TextureView,
    levels: Vec<wgpu::TextureView>,
}

impl Field {
    fn new(device: &wgpu::Device, label: &str, size: (u32, u32), levels: u32) -> Field {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Field {
            whole: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            levels: (0..levels)
                .map(|level| {
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: level,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect(),
        }
    }
}

/// The half-size fields' size for a picture `size`.
pub(super) fn half_size(size: (u32, u32)) -> (u32, u32) {
    (size.0.div_ceil(2).max(1), size.1.div_ceil(2).max(1))
}

/// The tiles across and down for a picture `size`.
pub(super) fn tile_grid(size: (u32, u32)) -> (u32, u32) {
    let half = half_size(size);
    (half.0.div_ceil(TILE), half.1.div_ceil(TILE))
}

/// The passes' uniform for a scene's `lens`, seen through `view_proj` into a picture `size`, its
/// camera's depth view `side` texels square; `None` when the matrix has no inverse.
pub(super) fn uniform(
    lens: &crate::host::gui::mesh::DepthOfField,
    view_proj: &[f32; 16],
    size: (u32, u32),
    side: u32,
) -> Option<Vec<u8>> {
    let inverse = super::subsurface::inverse(view_proj)?;
    let half = half_size(size);
    let tiles = tile_grid(size);
    let floats: Vec<f32> = inverse
        .iter()
        .copied()
        .chain([
            lens.blur_scale(view_proj, size.0),
            lens.focus_distance(view_proj)
                .map_or(-1.0, |focus| 1.0 / focus.max(1e-3)),
            MOST_RADIUS,
            lens.blades as f32,
            size.0 as f32,
            size.1 as f32,
            side as f32,
            0.0,
            half.0 as f32,
            half.1 as f32,
            tiles.0 as f32,
            tiles.1 as f32,
        ])
        .collect();
    Some(
        floats
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect(),
    )
}

/// A scene's fields and picture (ADR-902), made at its picture's size while it has
/// `:depth-of-field`.
pub(super) struct DepthOfFieldTarget {
    /// The picture's size it was made for.
    pub(super) size: (u32, u32),
    uniform: wgpu::Buffer,
    /// The weights and the signed radius, the far field, the near field; reused by the fill
    /// pass for what it writes (the gather has read them by then).
    coc: Field,
    far: Field,
    near: Field,
    /// What lies behind the near field, as the others.
    behind: Field,
    /// What the gather writes and the fill reads.
    gathered_coc: Field,
    gathered_far: Field,
    gathered_near: Field,
    gathered_behind: Field,
    tiles: wgpu::Buffer,
    /// The composite's picture, copied into the seen light.
    picture: wgpu::Texture,
    picture_view: wgpu::TextureView,
}

impl DepthOfFieldTarget {
    pub(super) fn new(device: &wgpu::Device, size: (u32, u32)) -> DepthOfFieldTarget {
        let half = half_size(size);
        let tiles = tile_grid(size);
        let picture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth of field picture"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        DepthOfFieldTarget {
            size,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("depth of field"),
                size: UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            coc: Field::new(device, "depth of field weights", half, LEVELS),
            far: Field::new(device, "depth of field far field", half, LEVELS),
            near: Field::new(device, "depth of field near field", half, LEVELS),
            behind: Field::new(device, "depth of field behind the near field", half, LEVELS),
            gathered_coc: Field::new(device, "depth of field gathered coverage", half, 1),
            gathered_far: Field::new(device, "depth of field gathered far field", half, 1),
            gathered_near: Field::new(device, "depth of field gathered near field", half, 1),
            gathered_behind: Field::new(device, "depth of field gathered behind", half, 1),
            tiles: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("depth of field tiles"),
                size: u64::from(tiles.0 * tiles.1) * 2 * 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            picture_view: picture.create_view(&wgpu::TextureViewDescriptor::default()),
            picture,
        }
    }

    /// Records the passes over `seen` (the scene's seen light, at the picture's size, which the
    /// blurred picture is copied back into) and `depth` (the camera's depth view, `side` texels
    /// square, seen through `view_proj`), `stamps` the timer's around them. With no inverse to the
    /// matrix, nothing is recorded: the picture stays sharp.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &DepthOfFieldPipelines,
        seen: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        side: u32,
        lens: &crate::host::gui::mesh::DepthOfField,
        view_proj: &[f32; 16],
        stamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let Some(bytes) = uniform(lens, view_proj, self.size, side) else {
            return;
        };
        queue.write_buffer(&self.uniform, 0, &bytes);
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
        let sampler = || wgpu::BindingResource::Sampler(&pipelines.sampler);
        let half = half_size(self.size);
        let tiles = tile_grid(self.size);
        let groups_over = |size: (u32, u32)| (size.0.div_ceil(8), size.1.div_ceil(8));
        let prefilter = group(
            &pipelines.prefilter,
            "depth of field prefilter",
            &[
                (0, uniform()),
                (1, view(seen)),
                (2, view(depth)),
                (7, view(&self.coc.levels[0])),
                (8, view(&self.far.levels[0])),
                (9, view(&self.near.levels[0])),
                (13, view(&self.behind.levels[0])),
            ],
        );
        let downsamples: Vec<(wgpu::BindGroup, (u32, u32))> = (1..LEVELS as usize)
            .map(|level| {
                let level_size = ((half.0 >> level).max(1), (half.1 >> level).max(1));
                let bind = group(
                    &pipelines.downsample,
                    "depth of field level",
                    &[
                        (4, view(&self.coc.levels[level - 1])),
                        (5, view(&self.far.levels[level - 1])),
                        (6, view(&self.near.levels[level - 1])),
                        (7, view(&self.coc.levels[level])),
                        (8, view(&self.far.levels[level])),
                        (9, view(&self.near.levels[level])),
                        (12, view(&self.behind.levels[level - 1])),
                        (13, view(&self.behind.levels[level])),
                    ],
                );
                (bind, level_size)
            })
            .collect();
        let tile_max = group(
            &pipelines.tile_max,
            "depth of field tiles",
            &[
                (0, uniform()),
                (4, view(&self.coc.levels[0])),
                (10, self.tiles.as_entire_binding()),
            ],
        );
        let dilate = group(
            &pipelines.dilate,
            "depth of field dilate",
            &[(0, uniform()), (10, self.tiles.as_entire_binding())],
        );
        let gather = group(
            &pipelines.gather,
            "depth of field gather",
            &[
                (0, uniform()),
                (3, sampler()),
                (4, view(&self.coc.whole)),
                (5, view(&self.far.whole)),
                (6, view(&self.near.whole)),
                (7, view(&self.gathered_coc.levels[0])),
                (8, view(&self.gathered_far.levels[0])),
                (9, view(&self.gathered_near.levels[0])),
                (10, self.tiles.as_entire_binding()),
                (12, view(&self.behind.whole)),
                (13, view(&self.gathered_behind.levels[0])),
            ],
        );
        let fill = group(
            &pipelines.fill,
            "depth of field fill",
            &[
                (0, uniform()),
                (4, view(&self.gathered_coc.whole)),
                (5, view(&self.gathered_far.whole)),
                (6, view(&self.gathered_near.whole)),
                (7, view(&self.coc.levels[0])),
                (8, view(&self.far.levels[0])),
                (9, view(&self.near.levels[0])),
                (12, view(&self.gathered_behind.whole)),
                (13, view(&self.behind.levels[0])),
            ],
        );
        let composite = group(
            &pipelines.composite,
            "depth of field composite",
            &[
                (0, uniform()),
                (1, view(seen)),
                (2, view(depth)),
                (3, sampler()),
                (4, view(&self.coc.levels[0])),
                (5, view(&self.far.levels[0])),
                (6, view(&self.near.levels[0])),
                (11, view(&self.picture_view)),
                (12, view(&self.behind.levels[0])),
            ],
        );
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("depth of field"),
                timestamp_writes: stamps,
            });
            let half_groups = groups_over(half);
            pass.set_pipeline(&pipelines.prefilter);
            pass.set_bind_group(0, &prefilter, &[]);
            pass.dispatch_workgroups(half_groups.0, half_groups.1, 1);
            pass.set_pipeline(&pipelines.downsample);
            for (bind, level_size) in &downsamples {
                let level_groups = groups_over(*level_size);
                pass.set_bind_group(0, bind, &[]);
                pass.dispatch_workgroups(level_groups.0, level_groups.1, 1);
            }
            let tile_groups = groups_over(tiles);
            pass.set_pipeline(&pipelines.tile_max);
            pass.set_bind_group(0, &tile_max, &[]);
            pass.dispatch_workgroups(tile_groups.0, tile_groups.1, 1);
            pass.set_pipeline(&pipelines.dilate);
            pass.set_bind_group(0, &dilate, &[]);
            pass.dispatch_workgroups(tile_groups.0, tile_groups.1, 1);
            pass.set_pipeline(&pipelines.gather);
            pass.set_bind_group(0, &gather, &[]);
            pass.dispatch_workgroups(half_groups.0, half_groups.1, 1);
            pass.set_pipeline(&pipelines.fill);
            pass.set_bind_group(0, &fill, &[]);
            pass.dispatch_workgroups(half_groups.0, half_groups.1, 1);
            let picture_groups = groups_over(self.size);
            pass.set_pipeline(&pipelines.composite);
            pass.set_bind_group(0, &composite, &[]);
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
