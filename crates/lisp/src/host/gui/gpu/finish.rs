//! ADR-859: a scene's picture finished from its light. The colour pass draws linear light,
//! after `:exposure` (pre-exposed), into a multisampled
//! `scenes::LIGHT_FORMAT` target, so every blend (glass, steam, hair, a cutout's edge) and the
//! see-through mix (ADR-842) add light; this pass is the one place it becomes a displayed
//! colour. Each sample's light, with the `:fibres` composited over it (ADR-813), is toned on
//! ADR-830's curve, the toned samples are averaged as linear display light, and the average is
//! sRGB-encoded once, premultiplied, into the scene's `PICTURE_FORMAT` picture the 2D frame
//! draws. Toning each sample before the average is what Karis's 1 / (1 + luma) weighted resolve
//! approximates: a bright edge never aliases, and an edge between two colours is the mean of
//! what each shows.
//!
//! A colour given as displayed, not as light (the scene's `:background`, a `:show` picture, the
//! hair trial's flat colour), enters the light as the light the curve shows at it (`untone`),
//! so it comes out of this pass as it was given.
//!
//! With `:local-exposure` or `:bloom` (ADR-860), each pixel's samples are first averaged into the
//! scene's seen light (`fs_seen`), from which the local exposure's grid is measured
//! (`local_exposure.rs`) and the bloom made (`bloom.rs`), this frame; then each sample here has
//! the glow added and is moved by the grid's gain before it is toned.
//!
//! The CPU painter draws no scene (ADR-909).

use super::local_exposure::LocalExposureTarget;
use super::scenes::LIGHT_FORMAT;
use crate::host::gui::mesh::LocalExposure;

/// The scene picture the textured pipeline draws: premultiplied, sRGB-encoded, 8 bits.
pub(super) const PICTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The finish pass's shader (with the local exposure's grid numbers before it,
/// `finish_source`): a full-screen triangle, the scene's light read sample by sample.
const FINISH_BODY: &str = r#"
@group(0) @binding(0) var light: texture_multisampled_2d<f32>;
// the fibres' Π(1 − coverage) and Σ colour × coverage, Σ coverage (ADR-813), or 1×1 stand-ins
// (transmittance 1, nothing summed) for a scene without `:fibres`
@group(0) @binding(1) var fibre_transmit: texture_2d<f32>;
@group(0) @binding(2) var fibre_sum: texture_2d<f32>;
struct Finish {
    // `:local-exposure`'s `:highlights` `:shadows` `:detail` `:blur` (ADR-857)
    local_exposure: vec4<f32>,
    // whether it has `:local-exposure` (1 or 0), `:bloom`'s `:intensity` (0: none), a still's
    // round's weight 1 / n (ADR-869; 0: not accumulated), whether its skin's light scatters
    // across the picture (ADR-870; 1 or 0)
    flags: vec4<f32>,
    // the lens's and the film's (ADR-906): `:film-grain`'s `:intensity` (0: none), `:response`
    // and `:size`, `:chromatic-aberration`'s `:intensity` (pixels at a corner; 0: none)
    grain_aberration: vec4<f32>,
    // `:vignette`'s `:intensity` (0: none), `:lens-flare`'s `:intensity` (0: none), `:ghosts`
    // and `:halo`
    vignette_flare: vec4<f32>,
    // the frame's number, the grain's seed; the curve it is shown by (`:tone`, ADR-917:
    // `mesh::Tone::number`, `tone.wgsl`'s `tone_by`); spare
    frame: vec4<f32>,
};
@group(0) @binding(3) var<uniform> finish: Finish;
// the local exposure's grid (ADR-857, ADR-860, `local_exposure.rs`), measured from this frame's
// seen light: two floats a cell (its levels' sum, its weight), the grid then the wide Gaussian;
// a stand-in without `:local-exposure`
@group(0) @binding(4) var<storage, read> local_grid: array<vec2<f32>>;
// the bloom's glow (ADR-860, `bloom.rs`) at half the picture's size, or a 1×1 stand-in
@group(0) @binding(5) var glow: texture_2d<f32>;
@group(0) @binding(6) var smooth_sampler: sampler;
// a skin's scattering light (ADR-870, `subsurface.rs`): spread across the picture, and as the
// colour pass drew it, each a pixel's samples averaged; 1×1 stand-ins without `:subsurface`
@group(0) @binding(7) var scattered_light: texture_2d<f32>;
@group(0) @binding(8) var drawn_scattering: texture_2d<f32>;
// the auto exposure's adapted state (ADR-905, `auto_exposure.rs`): its EV100, the gain the light
// is multiplied by, its measured level, whether it holds a frame's; a stand-in of gain 1 without
// `:auto-exposure`
@group(0) @binding(9) var<storage, read> adapted: array<f32, 4>;
// the skin's colour its spread light is laid on by (ADR-946): its colour times its coverage and
// its coverage, each a pixel's samples averaged; a 1×1 stand-in without `:subsurface`
@group(0) @binding(10) var scattering_albedo: texture_2d<f32>;

override SAMPLES: u32 = 4u;
const LUMINANCE_WEIGHTS: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
}

fn linear_to_srgb(color: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(color, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055), color * 12.92, color <= vec3<f32>(0.0031308));
}

fn local_cell(x: i32, y: i32, z: i32) -> vec2<f32> {
    let at = clamp(vec3<i32>(x, y, z), vec3<i32>(0), LOCAL_GRID - vec3<i32>(1));
    return local_grid[(at.z * LOCAL_GRID.y + at.y) * LOCAL_GRID.x + at.x];
}

fn local_wide(x: i32, y: i32) -> vec2<f32> {
    let at = clamp(vec2<i32>(x, y), vec2<i32>(0), LOCAL_GRID.xy - vec2<i32>(1));
    return local_grid[LOCAL_GRID.x * LOCAL_GRID.y * LOCAL_GRID.z + at.y * LOCAL_GRID.x + at.x];
}

// ADR-857, ADR-860: how much the light round a sample moves its exposure (1: not at all), the
// eye's local adaptation in *Ghost of Tsushima*'s form. `exposed` is its light after the scene's
// exposure, `uv` its pixel's place in the picture. The grid sliced there at its own level (the
// levels like its own round it) and blended with the wide Gaussian by `:blur`: the base B. With
// c `:highlights` above middle grey M and `:shadows` below, d `:detail` and L its level, it is
// shown at c (B − M) + d (L − B) + M: the gain 2^((c − 1)(B − M) + (d − 1)(L − B)), exactly 1
// at c = d = 1. `adapted_level` is log₂ of the auto exposure's gain (ADR-905), already in
// `exposed`: the grid, measured before it, is read at the level less it, and its base moved by it
fn local_gain(uv: vec2<f32>, exposed: vec3<f32>, adapted_level: f32) -> f32 {
    let level = log2(max(dot(max(exposed, vec3<f32>(0.0)), LUMINANCE_WEIGHTS), 1e-12));
    let measured = clamp(level - adapted_level, LEVEL_LOW, LEVEL_HIGH);
    let at = vec3<f32>(uv * vec2<f32>(GRID.xy), (measured - LEVEL_LOW) / (LEVEL_HIGH - LEVEL_LOW) * f32(GRID.z)) - vec3<f32>(0.5);
    let corner = vec3<i32>(floor(at));
    let part = at - floor(at);
    // trilinear in the grid, bilinear in the wide Gaussian, as sums and weights
    var sliced = vec2<f32>(0.0);
    for (var corner_index = 0; corner_index < 8; corner_index = corner_index + 1) {
        let offset = vec3<i32>(corner_index & 1, (corner_index >> 1u) & 1, (corner_index >> 2u) & 1);
        let share = mix(vec3<f32>(1.0) - part, part, vec3<f32>(offset));
        sliced = sliced + local_cell(corner.x + offset.x, corner.y + offset.y, corner.z + offset.z) * (share.x * share.y * share.z);
    }
    let wide = mix(
        mix(local_wide(corner.x, corner.y), local_wide(corner.x + 1, corner.y), part.x),
        mix(local_wide(corner.x, corner.y + 1), local_wide(corner.x + 1, corner.y + 1), part.x),
        part.y,
    );
    // (nothing measured round it: no move; no level like its own round it: the wide alone)
    if (wide.y <= 1e-4) {
        return 1.0;
    }
    let wide_base = wide.x / wide.y;
    var base = wide_base;
    if (sliced.y > 1e-4) {
        base = mix(sliced.x / sliced.y, wide_base, finish.local_exposure.w);
    }
    base = base + adapted_level;
    let contrast = select(finish.local_exposure.y, finish.local_exposure.x, base > MIDDLE_LEVEL);
    let shift = (contrast - 1.0) * (base - MIDDLE_LEVEL) + (finish.local_exposure.z - 1.0) * (level - base);
    return exp2(clamp(shift, -16.0, 16.0));
}

// ADR-906: a place in the picture (pixels) from its middle, over half its diagonal: a corner is
// at length 1
fn from_middle(place: vec2<f32>) -> vec2<f32> {
    let size = vec2<f32>(textureDimensions(light));
    return (place - size * 0.5) / (0.5 * length(size));
}

// ADR-906: the light at a place between pixels (pixel centres at .5), bilinear over the four
// round it, each at sample `sample` (one sample a pixel: its level 0)
fn light_between(place: vec2<f32>, sample: u32) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(light));
    let at = place - vec2<f32>(0.5);
    let corner = vec2<i32>(floor(at));
    let part = at - floor(at);
    var sum = vec4<f32>(0.0);
    for (var corner_index = 0; corner_index < 4; corner_index = corner_index + 1) {
        let offset = vec2<i32>(corner_index & 1, corner_index >> 1u);
        let share = mix(vec2<f32>(1.0) - part, part, vec2<f32>(offset));
        let pixel = clamp(corner + offset, vec2<i32>(0), size - vec2<i32>(1));
        sum = sum + textureLoad(light, pixel, i32(sample)) * (share.x * share.y);
    }
    return sum;
}

// ADR-906: how the lens's ghosts of the bloom's glow are scaled through the picture's middle (1:
// the bright source's point reflection), and their tints
const GHOST_SCALES = array<f32, 8>(1.0, 0.55, 1.6, 0.3, 0.8, 2.2, 0.42, 1.3);
const GHOST_TINTS = array<vec3<f32>, 8>(
    vec3<f32>(1.0, 0.85, 0.6),
    vec3<f32>(0.6, 0.8, 1.0),
    vec3<f32>(0.8, 1.0, 0.7),
    vec3<f32>(1.0, 0.6, 0.8),
    vec3<f32>(0.7, 0.7, 1.0),
    vec3<f32>(1.0, 0.95, 0.8),
    vec3<f32>(0.6, 1.0, 0.9),
    vec3<f32>(1.0, 0.75, 0.7),
);
// the halo's radius, a share of half the picture's diagonal
const HALO_RADIUS: f32 = 0.45;

// ADR-906: the lens flare at `uv` (Chapman's, 2013, from the bloom's glow, which holds only what
// is past its threshold): `:ghosts` copies of the glow reflected through the picture's middle at
// their scales, tinted and fading toward the picture's edge, and a halo, the glow read the halo's
// radius toward the middle, weighed by (1 − that read's distance from the middle)⁵ (half the
// diagonal: 0), so a light near the middle rings the picture
fn lens_flare(uv: vec2<f32>) -> vec3<f32> {
    let ghosts = u32(finish.vignette_flare.z);
    var sum = vec3<f32>(0.0);
    for (var ghost = 0u; ghost < min(ghosts, 8u); ghost = ghost + 1u) {
        let place = vec2<f32>(0.5) + (vec2<f32>(0.5) - uv) * GHOST_SCALES[ghost];
        let reach = max(abs(place.x - 0.5), abs(place.y - 0.5));
        if (reach >= 0.5) {
            continue;
        }
        let fade = 1.0 - smoothstep(0.3, 0.5, reach);
        sum = sum + textureSampleLevel(glow, smooth_sampler, place, 0.0).rgb * GHOST_TINTS[ghost] * fade;
    }
    let halo = finish.vignette_flare.w;
    if (halo > 0.0) {
        let size = vec2<f32>(textureDimensions(light));
        let toward = (vec2<f32>(0.5) - uv) * size;
        let away = length(toward);
        if (away > 1e-3) {
            let radius = HALO_RADIUS * 0.5 * length(size);
            let place = uv + toward / away * radius / size;
            let weight = pow(max(1.0 - length((place - vec2<f32>(0.5)) * size) / (0.5 * length(size)), 0.0), 5.0);
            if (all(place > vec2<f32>(0.0)) && all(place < vec2<f32>(1.0))) {
                sum = sum + textureSampleLevel(glow, smooth_sampler, place, 0.0).rgb * halo * weight;
            }
        }
    }
    return sum;
}

// ADR-906: a word hashed (Jarzynski and Olano's PCG, 2020)
fn hashed(value: u32) -> u32 {
    let state = value * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// ADR-906: the film's grain at a cell of the picture in frame `frame`: the sum of two uniform
// numbers less 1 (a triangle on −1 … 1, variance 1/6), times √6, so its mean is 0 and its
// variance 1
fn grain_noise(cell: vec2<u32>, frame: u32) -> f32 {
    let first = hashed(cell.x + hashed(cell.y + hashed(frame)));
    let second = hashed(first ^ 0x9e3779b9u);
    let sum = f32(first >> 8u) / 16777216.0 + f32(second >> 8u) / 16777216.0;
    return (sum - 1.0) * 2.4494897;
}

// the fibres over a pixel (ADR-813): their mean colour by how much of it they cover together,
// premultiplied, and what they let through (nothing laid where no fibre was shaded)
struct Fibres {
    over: vec4<f32>,
    through: f32,
};

fn fibres_at(pixel: vec2<i32>) -> Fibres {
    // (a stand-in is one texel: read at its own corner)
    let fibre_at = vec2<i32>(min(vec2<u32>(pixel), textureDimensions(fibre_sum) - vec2<u32>(1u)));
    let sum = textureLoad(fibre_sum, fibre_at, 0);
    var fibres = Fibres(vec4<f32>(0.0), 1.0);
    if (sum.a > 1e-5) {
        fibres.through = textureLoad(fibre_transmit, fibre_at, 0).r;
        fibres.over = vec4<f32>(sum.rgb / sum.a * (1.0 - fibres.through), 1.0 - fibres.through);
    }
    return fibres;
}

// ADR-870: what a pixel's light gains where its skin's light is spread across the picture: the
// spread light less the light as drawn (the colour pass's own, sharp), added to each sample; both
// are irradiance, laid on the pixel's own skin colour (ADR-946), so the light spreads and a
// freckle's pigment stays where it is
fn scattering_gained(pixel: vec2<i32>) -> vec4<f32> {
    if (finish.flags.w < 0.5) {
        return vec4<f32>(0.0);
    }
    let drawn = textureLoad(drawn_scattering, pixel, 0);
    if (drawn.a <= 0.0) {
        return vec4<f32>(0.0);
    }
    let skin = textureLoad(scattering_albedo, pixel, 0);
    let colour = skin.rgb / max(skin.a, 1e-6);
    return vec4<f32>(colour * (textureLoad(scattered_light, pixel, 0).rgb - drawn.rgb), 0.0);
}

// ADR-860: the light the eye sees at a pixel, its samples (the fibres over each) averaged,
// premultiplied: what the local exposure is measured from and the bloom made from
@fragment
fn fs_seen(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(floor(at.xy));
    let fibres = fibres_at(pixel);
    let gained = scattering_gained(pixel);
    var sum = vec4<f32>(0.0);
    for (var sample = 0u; sample < SAMPLES; sample = sample + 1u) {
        sum = sum + fibres.over + (textureLoad(light, pixel, i32(sample)) + gained) * fibres.through;
    }
    return sum / f32(SAMPLES);
}

// ADR-884: the seen light of a scene with `:temporal`, which the temporal resolve reads one sample a
// pixel and the finish pass then tones as one: its samples averaged as the surfaces they show,
// each weighed by its coverage over 1 + its luminance (Karis's tone-aware resolve, which ADR-859's
// toning of each sample is exact for), so a bright sample at an edge does not alias once the
// curve folds it; the coverage averaged plainly
// ADR-901: drawn smaller than its picture (`flags.z` 1 here), the target is twice the drawn
// picture's width and height and each of its texels holds one quarter of a pixel: the samples
// that lie in that quarter (of the standard four, one each; of the eight, two each, `QUARTERS`),
// so the resolve rebuilds the picture from each quarter as a sample at its place (the mean of a
// pixel's samples is its whole area, a box two picture pixels wide no rebuild can sharpen)
fn quarter_samples(quarter: u32) -> vec2<u32> {
    if (SAMPLES == 8u) {
        return array<vec2<u32>, 4>(vec2<u32>(3u, 5u), vec2<u32>(0u, 7u), vec2<u32>(1u, 4u), vec2<u32>(2u, 6u))[quarter];
    }
    return vec2<u32>(quarter, quarter);
}

@fragment
fn fs_seen_weighted(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    var pixel = vec2<i32>(floor(at.xy));
    var count = SAMPLES;
    var samples = vec2<u32>(0u, 1u);
    let quartered = finish.flags.z > 0.5 && (SAMPLES == 4u || SAMPLES == 8u);
    if (quartered) {
        let quarter = u32(pixel.x & 1) + 2u * u32(pixel.y & 1);
        pixel = pixel >> vec2<u32>(1u);
        samples = quarter_samples(quarter);
        count = select(1u, 2u, SAMPLES == 8u);
    }
    let fibres = fibres_at(pixel);
    let gained = scattering_gained(pixel);
    var shown = vec3<f32>(0.0);
    var weights = 0.0;
    var covered = 0.0;
    for (var index = 0u; index < count; index = index + 1u) {
        var sample = index;
        if (quartered) {
            sample = select(samples.x, samples.y, index == 1u);
        }
        let here = fibres.over + (textureLoad(light, pixel, i32(sample)) + gained) * fibres.through;
        if (here.a > 1e-6) {
            let surface = max(here.rgb, vec3<f32>(0.0)) / here.a;
            let weight = here.a / (1.0 + dot(surface, LUMINANCE_WEIGHTS));
            shown = shown + surface * weight;
            weights = weights + weight;
            covered = covered + here.a;
        }
    }
    let alpha = clamp(covered / f32(count), 0.0, 1.0);
    if (weights <= 1e-12) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(shown / weights * alpha, alpha);
}

// the pixel's light finished as linear display light (straight, 0 … 1) and its coverage
fn finished(at: vec4<f32>) -> vec4<f32> {
    let pixel = vec2<i32>(floor(at.xy));
    let fibres = fibres_at(pixel);
    let uv = at.xy / vec2<f32>(textureDimensions(light));
    // the bloom's glow at this pixel, times `:intensity` (ADR-860)
    let intensity = finish.flags.y;
    var glowing = vec3<f32>(0.0);
    if (intensity > 0.0) {
        glowing = textureSampleLevel(glow, smooth_sampler, uv, 0.0).rgb * intensity;
    }
    // each sample's light, the glow added over its coverage and moved by the light round it (the
    // local exposure), toned as the surface it shows (its light over its coverage); then the
    // samples averaged as displayed light, weighted by their coverage
    // the lens flare's ghosts and halo of the glow (ADR-906)
    if (finish.vignette_flare.y > 0.0) {
        glowing = glowing + lens_flare(uv) * finish.vignette_flare.y;
    }
    // the vignette (ADR-906): the light falling off as cos⁴ of the angle whose tangent is
    // `:intensity` times the distance from the middle (a corner at 1)
    var vignetting = 1.0;
    if (finish.vignette_flare.x > 0.0) {
        let tangent = finish.vignette_flare.x * length(from_middle(at.xy));
        let cosine_squared = 1.0 / (1.0 + tangent * tangent);
        vignetting = cosine_squared * cosine_squared;
    }
    // the chromatic aberration's shift (ADR-906): red read nearer the middle and blue farther,
    // so red is drawn larger and blue smaller, by `:intensity` pixels at a corner
    let shift = from_middle(at.xy) * finish.grain_aberration.w;
    var shown = vec3<f32>(0.0);
    var covered = 0.0;
    let gained = scattering_gained(pixel);
    // the auto exposure's gain (ADR-905; 1 without it)
    let gain = adapted[1];
    let adapted_level = log2(max(gain, 1e-30));
    for (var sample = 0u; sample < SAMPLES; sample = sample + 1u) {
        var drawn = textureLoad(light, pixel, i32(sample));
        if (finish.grain_aberration.w > 0.0) {
            drawn = vec4<f32>(light_between(at.xy - shift, sample).r, drawn.g, light_between(at.xy + shift, sample).b, drawn.a);
        }
        var here = fibres.over + (drawn + gained) * fibres.through;
        if (here.a > 1e-6) {
            var surface = here.rgb / here.a;
            if (intensity > 0.0 || finish.vignette_flare.y > 0.0) {
                surface = surface + glowing;
            }
            surface = surface * (gain * vignetting);
            if (finish.flags.x > 0.5) {
                surface = surface * local_gain(uv, surface, adapted_level);
            }
            shown = shown + tone_by(surface, u32(finish.frame.y)) * here.a;
            covered = covered + here.a;
        }
    }
    let alpha = clamp(covered / f32(SAMPLES), 0.0, 1.0);
    if (alpha <= 1e-6) {
        return vec4<f32>(0.0);
    }
    var display = clamp(shown / covered, vec3<f32>(0.0), vec3<f32>(1.0));
    // the film's grain (ADR-906): the displayed light moved by a noise of mean 0 whose standard
    // deviation is `:intensity` of it, less in the highlights by `:response` × its luminance, a
    // new noise every frame, one a cell of `:size` pixels
    let grain = finish.grain_aberration.x;
    if (grain > 0.0) {
        let cell = vec2<u32>(floor(at.xy / max(finish.grain_aberration.z, 1.0)));
        let luminance = dot(display, LUMINANCE_WEIGHTS);
        let amount = grain * (1.0 - finish.grain_aberration.y * luminance);
        display = clamp(display * (1.0 + amount * grain_noise(cell, u32(finish.frame.x))), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(display, alpha);
}

// straight linear display light encoded, premultiplied: the picture the textured pipeline draws
// as a smooth sprite
fn encoded(shown: vec4<f32>) -> vec4<f32> {
    if (shown.a <= 1e-6) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(linear_to_srgb(shown.rgb) * shown.a, shown.a);
}

@fragment
fn fs_finish(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return encoded(finished(at));
}

// ADR-869: one round of an accumulated still, its finished light weighed by 1 / n
// (`finish.flags.z`) and added into the still's sum (the pipeline blends by adding)
@fragment
fn fs_finish_add(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let shown = finished(at);
    return vec4<f32>(shown.rgb * shown.a, shown.a) * finish.flags.z;
}

@group(1) @binding(0) var summed: texture_2d<f32>;
// … a round that a package's program finished (ADR-985), weighed by the blend's constant
@fragment
fn fs_finish_given(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(summed, vec2<i32>(floor(at.xy)), 0);
}
// … and the sum, after the last round, encoded into the picture
@fragment
fn fs_finish_summed(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let sum = textureLoad(summed, vec2<i32>(floor(at.xy)), 0);
    if (sum.a <= 1e-6) {
        return vec4<f32>(0.0);
    }
    return encoded(vec4<f32>(clamp(sum.rgb / sum.a, vec3<f32>(0.0), vec3<f32>(1.0)), min(sum.a, 1.0)));
}
"#;

/// The finish pass's WGSL: the local exposure's grid numbers (`local_exposure::grid_constants`)
/// and middle grey's level, then `FINISH_BODY`.
pub(super) fn finish_source() -> String {
    use super::local_exposure::{GRID_DEPTH, GRID_HEIGHT, GRID_WIDTH};
    format!(
        "{}const LOCAL_GRID: vec3<i32> = vec3<i32>({GRID_WIDTH}, {GRID_HEIGHT}, {GRID_DEPTH});\n\
         const MIDDLE_LEVEL: f32 = {:?};\n{FINISH_BODY}{TONE_SRC}",
        super::local_exposure::grid_constants(),
        0.18f32.log2()
    )
}

/// The curves (ADR-917), as the finish pass and the colour pass have them: `tone.wgsl`.
pub(super) const TONE_SRC: &str = include_str!("tone.wgsl");

/// The finish pass's `tone_by`: light already exposed to linear display light by `tone`. The
/// CPU's one copy is `mesh::display_tone`, which the path tracer tones by (ADR-886).
#[cfg(test)]
pub(super) fn tone(exposed: [f32; 3], tone: crate::host::gui::mesh::Tone) -> [f32; 3] {
    crate::host::gui::mesh::display_tone(exposed, tone)
}

/// The light `tone` shows as `displayed` (`mesh::display_untone`; the colour pass's `untone_by`
/// is the same).
pub(super) fn untone(displayed: [f32; 3], tone: crate::host::gui::mesh::Tone) -> [f32; 3] {
    crate::host::gui::mesh::display_untone(displayed, tone)
}

/// An sRGB-encoded channel (0 … 1) as linear light.
fn decode(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// A scene's `:background` (sRGB-encoded, straight alpha) as the light its target is cleared to:
/// premultiplied, the light the finish pass shows as that colour by its curve `tone`.
pub(super) fn background_light(
    background: [f32; 4],
    tone: crate::host::gui::mesh::Tone,
) -> wgpu::Color {
    let opacity = background[3].clamp(0.0, 1.0);
    let displayed =
        [0, 1, 2].map(|channel| decode(f64::from(background[channel].clamp(0.0, 1.0))) as f32);
    let light = untone(displayed, tone);
    wgpu::Color {
        r: f64::from(light[0] * opacity),
        g: f64::from(light[1] * opacity),
        b: f64::from(light[2] * opacity),
        a: f64::from(opacity),
    }
}

/// The finish pass's uniform (`Finish` in the shader): `:local-exposure`'s settings, whether it
/// has the key, `:bloom`'s intensity, an accumulated still's round's weight (ADR-869), whether
/// its skin's light scatters across the picture (ADR-870); the lens's and the film's (ADR-906,
/// `lens_words`).
pub(super) const FINISH_UNIFORM_BYTES: u64 = 80;

/// The finish shader's uniform (`Finish`): `:local-exposure`'s settings, then the flags, then the
/// lens's and the film's (`lens_words`).
pub(super) fn uniform_bytes(local: [f32; 4], flags: [f32; 4], lens: [f32; 12]) -> Vec<u8> {
    local
        .iter()
        .chain(&flags)
        .chain(&lens)
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// A scene's lens and film in the finish uniform (ADR-906, `Finish`'s last three vec4s):
/// `:film-grain`'s intensity, response and size and `:chromatic-aberration`'s intensity;
/// `:vignette`'s intensity and `:lens-flare`'s intensity, ghosts and halo; the frame's number
/// (the grain's seed, held under 2²⁴ so the float keeps it whole) and the curve it is shown by
/// (`:tone`, ADR-917, `mesh::Tone::number`). Zeros for what it does not have.
pub(super) fn lens_words(scene: &crate::host::gui::mesh::Scene, frame: u32) -> [f32; 12] {
    let grain = scene.film_grain;
    let flare = scene.lens_flare;
    [
        grain.map_or(0.0, |grain| grain.intensity),
        grain.map_or(0.0, |grain| grain.response),
        grain.map_or(1.0, |grain| grain.size),
        scene
            .chromatic_aberration
            .map_or(0.0, |aberration| aberration.intensity),
        scene.vignette.map_or(0.0, |vignette| vignette.intensity),
        flare.map_or(0.0, |flare| flare.intensity),
        flare.map_or(0.0, |flare| flare.ghosts as f32),
        flare.map_or(0.0, |flare| flare.halo),
        (frame % (1 << 24)) as f32,
        // the curve it is shown by (ADR-917)
        scene.tone.number() as f32,
        0.0,
        0.0,
    ]
}

/// `finish_source` reading a scene's light one sample a pixel (ADR-884: the temporal resolve's
/// output, the fibres and the skin's spread light already in it), for `SAMPLES` 1.
pub(super) fn resolved_finish_source() -> String {
    let source = finish_source();
    let multisampled = "@group(0) @binding(0) var light: texture_multisampled_2d<f32>;";
    debug_assert!(source.contains(multisampled));
    source.replace(
        multisampled,
        "@group(0) @binding(0) var light: texture_2d<f32>;",
    )
}

/// A texture of the scene's light format at `size`, `samples` a pixel, drawn into and read: a
/// scene's seen light (ADR-860), an accumulated still's sum (ADR-869), a skin's scattering
/// light and its passes' targets (ADR-870); one sample a pixel, it can be copied into (ADR-902).
pub(super) fn light_texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    samples: u32,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format: LIGHT_FORMAT,
            // (one sample a pixel: copied into, as the depth of field's picture is into the seen
            // light, ADR-902)
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | if samples == 1 {
                    wgpu::TextureUsages::COPY_DST
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// What one scene's finish pass reads.
pub(super) struct Finishing<'a> {
    /// Its multisampled light.
    pub(super) light: &'a wgpu::TextureView,
    /// Its fibres' transmittance and colour sum, when it has `:fibres`.
    pub(super) fibres: Option<(&'a wgpu::TextureView, &'a wgpu::TextureView)>,
    /// Its local exposure's grid and settings, when it has `:local-exposure`.
    pub(super) local: Option<(&'a LocalExposureTarget, LocalExposure)>,
    /// The glow added to its light and how much of it, when it has `:bloom`.
    pub(super) glow: Option<(&'a wgpu::TextureView, f32)>,
    /// Its finish uniform (`FINISH_UNIFORM_BYTES`).
    pub(super) uniform: &'a wgpu::Buffer,
    /// A round of an accumulated still (ADR-869): whether it is the first (the sum cleared) and
    /// its weight, 1 / n; the finished light is then added into the sum, not encoded.
    pub(super) adding: Option<(bool, f32)>,
    /// Its skin's scattering light spread and as drawn (ADR-870), and its skin's colour
    /// (ADR-946), when it has `:subsurface`.
    pub(super) scattered: Option<(
        &'a wgpu::TextureView,
        &'a wgpu::TextureView,
        &'a wgpu::TextureView,
    )>,
    /// Whether `light` is one sample a pixel, the temporal resolve's (ADR-884), with the fibres
    /// and the skin's spread light already in it (then `fibres` and `scattered` are none).
    pub(super) resolved: bool,
    /// Its auto exposure's adapted state (ADR-905), when it has `:auto-exposure`.
    pub(super) adapted: Option<&'a wgpu::Buffer>,
    /// Its lens and film (ADR-906, `lens_words`).
    pub(super) lens: [f32; 12],
}

/// The finish pass over light one sample a pixel (ADR-884): its layout and pipeline, made the
/// first frame a scene has `:temporal`.
struct ResolvedFinish {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

/// The finish pass and the seen-light pass before it: their pipelines, their bind group layout,
/// and the stand-ins for what a scene does not have.
pub(super) struct FinishPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    seen_pipeline: wgpu::RenderPipeline,
    /// An accumulated still's round added into its sum, and the sum encoded (ADR-869).
    add_pipeline: wgpu::RenderPipeline,
    summed_layout: wgpu::BindGroupLayout,
    summed_pipeline: wgpu::RenderPipeline,
    /// A round finished by a package's program added into the sum (ADR-985).
    given_pipeline: wgpu::RenderPipeline,
    no_transmit: wgpu::TextureView,
    no_sum: wgpu::TextureView,
    no_grid: wgpu::Buffer,
    /// The auto exposure's state without the key: gain 1 (ADR-905).
    no_adapted: wgpu::Buffer,
    no_glow: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// The seen light averaged by Karis's tone-aware weights (ADR-884, `fs_seen_weighted`) and the
    /// finish pass over light one sample a pixel, made the first frame a scene has `:temporal`
    /// from the module and layout kept for them.
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    samples: u32,
    weighted_seen_pipeline: std::cell::OnceCell<wgpu::RenderPipeline>,
    resolved: std::cell::OnceCell<ResolvedFinish>,
}

/// A fragment texture of the finish shader's group.
fn texture_entry(binding: u32, multisampled: bool, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled,
        },
        count: None,
    }
}

/// The finish shader's group: the light (multisampled), the fibres' two textures, the uniform,
/// the local exposure's grid, the glow, its sampler, the skin's two scattering textures, the auto
/// exposure's state, the skin's colour (ADR-946).
fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 11] {
    let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    [
        texture_entry(0, true, false),
        texture_entry(1, false, false),
        texture_entry(2, false, false),
        buffer(3, wgpu::BufferBindingType::Uniform),
        buffer(4, wgpu::BufferBindingType::Storage { read_only: true }),
        texture_entry(5, false, true),
        wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        texture_entry(7, false, false),
        texture_entry(8, false, false),
        buffer(9, wgpu::BufferBindingType::Storage { read_only: true }),
        texture_entry(10, false, false),
    ]
}

impl FinishPass {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, samples: u32) -> FinishPass {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene finish"),
            source: wgpu::ShaderSource::Wgsl(finish_source().into()),
        });
        let texture =
            |binding, multisampled, filterable| texture_entry(binding, multisampled, filterable);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene finish"),
            entries: &layout_entries(),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene finish"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // (the sum's layout: group 1 alone, the encoding of the sum reads nothing else)
        let summed_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("accumulated still's sum"),
            entries: &[texture(0, false, false)],
        });
        let summed_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("accumulated still's sum"),
                bind_group_layouts: &[None, Some(&summed_layout)],
                immediate_size: 0,
            });
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let adding = wgpu::BlendState {
            color: add,
            alpha: add,
        };
        let weighed = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Constant,
            ..add
        };
        let pipeline_blended = |entry: &str,
                                format: wgpu::TextureFormat,
                                blend: Option<wgpu::BlendState>,
                                layout: &wgpu::PipelineLayout| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("SAMPLES", f64::from(samples))],
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: super::pipeline_cache::of(device).as_ref(),
            })
        };
        let pipeline = |entry: &str, format: wgpu::TextureFormat| {
            pipeline_blended(entry, format, None, &pipeline_layout)
        };
        // one texel each: transmittance 1 (f16 1.0), nothing summed, no glow
        let one_texel = |label: &str, format: wgpu::TextureFormat, bytes: &[u8]| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes.len() as u32),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        };
        FinishPass {
            pipeline: pipeline("fs_finish", PICTURE_FORMAT),
            seen_pipeline: pipeline("fs_seen", LIGHT_FORMAT),
            add_pipeline: pipeline_blended(
                "fs_finish_add",
                LIGHT_FORMAT,
                Some(adding),
                &pipeline_layout,
            ),
            summed_pipeline: pipeline_blended(
                "fs_finish_summed",
                PICTURE_FORMAT,
                None,
                &summed_pipeline_layout,
            ),
            given_pipeline: pipeline_blended(
                "fs_finish_given",
                LIGHT_FORMAT,
                Some(wgpu::BlendState {
                    color: weighed,
                    alpha: weighed,
                }),
                &summed_pipeline_layout,
            ),
            summed_layout,
            no_transmit: one_texel(
                "no fibre transmittance",
                super::fibres::TRANSMIT_FORMAT,
                &0x3C00u16.to_le_bytes(),
            ),
            no_sum: one_texel("no fibre colour sum", super::fibres::ACCUM_FORMAT, &[0; 8]),
            no_glow: one_texel("no glow", LIGHT_FORMAT, &[0; 8]),
            no_grid: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("no local exposure grid"),
                size: 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            no_adapted: {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("no auto exposure"),
                    size: super::auto_exposure::STATE_BYTES,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(
                    &buffer,
                    0,
                    &[0.0f32, 1.0, 0.0, 0.0]
                        .iter()
                        .flat_map(|value| value.to_le_bytes())
                        .collect::<Vec<u8>>(),
                );
                buffer
            },
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("scene finish"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            layout,
            module,
            pipeline_layout,
            samples,
            weighted_seen_pipeline: std::cell::OnceCell::new(),
            resolved: std::cell::OnceCell::new(),
        }
    }

    /// A full-screen pipeline of `module`'s fragment `entry` into `format`, `samples` the
    /// shader's `SAMPLES`.
    fn full_screen(
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        entry: &str,
        format: wgpu::TextureFormat,
        samples: u32,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("SAMPLES", f64::from(samples))],
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: super::pipeline_cache::of(device).as_ref(),
        })
    }

    /// The finish pass over light one sample a pixel (ADR-884), made the first time it is asked
    /// for: the same shader with `light` a plain texture and `SAMPLES` 1.
    fn resolved_finish(&self, device: &wgpu::Device) -> &ResolvedFinish {
        self.resolved.get_or_init(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("scene finish, resolved"),
                source: wgpu::ShaderSource::Wgsl(resolved_finish_source().into()),
            });
            let mut entries = layout_entries();
            entries[0].ty = wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("scene finish, resolved"),
                entries: &entries,
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("scene finish, resolved"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = Self::full_screen(
                device,
                &module,
                &pipeline_layout,
                "fs_finish",
                PICTURE_FORMAT,
                1,
            );
            ResolvedFinish { layout, pipeline }
        })
    }

    /// The bind group over `light`, `fibres`, `uniform`, `grid` and `glow` (stand-ins for what
    /// is none).
    #[allow(clippy::too_many_arguments)]
    fn group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        light: &wgpu::TextureView,
        fibres: Option<(&wgpu::TextureView, &wgpu::TextureView)>,
        uniform: &wgpu::Buffer,
        grid: Option<&wgpu::Buffer>,
        glow: Option<&wgpu::TextureView>,
        scattered: Option<(&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView)>,
        adapted: Option<&wgpu::Buffer>,
    ) -> wgpu::BindGroup {
        let (spread, drawn, albedo) =
            scattered.unwrap_or((&self.no_glow, &self.no_glow, &self.no_glow));
        let (transmit, sum) = fibres.unwrap_or((&self.no_transmit, &self.no_sum));
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene finish"),
            layout,
            entries: &[
                view(0, light),
                view(1, transmit),
                view(2, sum),
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: grid.unwrap_or(&self.no_grid).as_entire_binding(),
                },
                view(5, glow.unwrap_or(&self.no_glow)),
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                view(7, spread),
                view(8, drawn),
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: adapted.unwrap_or(&self.no_adapted).as_entire_binding(),
                },
                view(10, albedo),
            ],
        })
    }

    /// The seen light (ADR-860): `light`'s samples a pixel averaged, `fibres` over them, into
    /// `seen`, for the local exposure to measure and the bloom to be made from; `weighted`, by
    /// Karis's tone-aware weights, for the temporal resolve to read (ADR-884, `fs_seen_weighted`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_seen(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        light: &wgpu::TextureView,
        fibres: Option<(&wgpu::TextureView, &wgpu::TextureView)>,
        scattered: Option<(&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView)>,
        uniform: &wgpu::Buffer,
        seen: &wgpu::TextureView,
        weighted: bool,
    ) {
        let group = self.group(
            device,
            &self.layout,
            light,
            fibres,
            uniform,
            None,
            None,
            scattered,
            None,
        );
        let pipeline = if weighted {
            self.weighted_seen_pipeline.get_or_init(|| {
                Self::full_screen(
                    device,
                    &self.module,
                    &self.pipeline_layout,
                    "fs_seen_weighted",
                    LIGHT_FORMAT,
                    self.samples,
                )
            })
        } else {
            &self.seen_pipeline
        };
        let mut pass = super::passes::render_pass(encoder, "scene seen light", seen, None);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Finish a scene's light into `picture`: its fibres over it, its bloom added, its local
    /// exposure's gain, toned, averaged and encoded.
    pub(super) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        finishing: Finishing,
        picture: &wgpu::TextureView,
    ) {
        let local = finishing.local.map_or([0.0; 4], |(_, settings)| {
            [
                settings.highlights,
                settings.shadows,
                settings.detail,
                settings.blur,
            ]
        });
        let flags = [
            if finishing.local.is_some() { 1.0 } else { 0.0 },
            finishing.glow.map_or(0.0, |(_, intensity)| intensity),
            finishing.adding.map_or(0.0, |(_, weight)| weight),
            if finishing.scattered.is_some() {
                1.0
            } else {
                0.0
            },
        ];
        queue.write_buffer(
            finishing.uniform,
            0,
            &uniform_bytes(local, flags, finishing.lens),
        );
        // (light one sample a pixel, the temporal resolve's, ADR-884: the plain-texture twin)
        let resolved = finishing
            .resolved
            .then(|| self.resolved_finish(device))
            .filter(|_| finishing.adding.is_none());
        let group = self.group(
            device,
            resolved.map_or(&self.layout, |resolved| &resolved.layout),
            finishing.light,
            finishing.fibres,
            finishing.uniform,
            finishing.local.map(|(local, _)| &local.grid),
            finishing.glow.map(|(glow, _)| glow),
            finishing.scattered,
            finishing.adapted,
        );
        // (a round of an accumulated still adds into its sum, cleared by the first)
        let (clear, pipeline) = match finishing.adding {
            Some((first, _)) => (
                first.then_some(wgpu::Color::TRANSPARENT),
                &self.add_pipeline,
            ),
            None => (
                Some(wgpu::Color::TRANSPARENT),
                resolved.map_or(&self.pipeline, |resolved| &resolved.pipeline),
            ),
        };
        let mut pass = super::passes::render_pass(encoder, "scene finish", picture, clear);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// What a scene's `:finish` is given (`gpu_program::FINISH_GIVEN`), a stand-in for what the
    /// scene has none of.
    pub(super) fn given<'a>(
        &'a self,
        seen: &'a wgpu::TextureView,
        samples: &'a wgpu::TextureView,
        fibres: Option<(&'a wgpu::TextureView, &'a wgpu::TextureView)>,
        scattered: Option<(
            &'a wgpu::TextureView,
            &'a wgpu::TextureView,
            &'a wgpu::TextureView,
        )>,
    ) -> [(&'static str, &'a wgpu::TextureView); 7] {
        let (transmit, sum) = fibres.unwrap_or((&self.no_transmit, &self.no_sum));
        let (spread, unspread, colour) =
            scattered.unwrap_or((&self.no_glow, &self.no_glow, &self.no_glow));
        [
            ("light", seen),
            ("samples", samples),
            ("fibre-transmittance", transmit),
            ("fibre-light", sum),
            ("spread-light", spread),
            ("unspread-light", unspread),
            ("skin-colour", colour),
        ]
    }

    /// The finish uniform of a scene whose `:finish` is a package's: what `fs_seen` reads of it.
    pub(super) fn write_scattered(
        &self,
        queue: &wgpu::Queue,
        uniform: &wgpu::Buffer,
        scattered: bool,
    ) {
        let flags = [0.0, 0.0, 0.0, if scattered { 1.0 } else { 0.0 }];
        queue.write_buffer(uniform, 0, &uniform_bytes([0.0; 4], flags, [0.0; 12]));
    }

    fn summed_group(&self, device: &wgpu::Device, light: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("accumulated still's sum"),
            layout: &self.summed_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(light),
            }],
        })
    }

    /// A round finished by a package's program (ADR-985), `finished` its linear light
    /// premultiplied, added into the still's `sum` by its weight.
    pub(super) fn encode_added(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        finished: &wgpu::TextureView,
        sum: &wgpu::TextureView,
        first: bool,
        weight: f32,
    ) {
        let group = self.summed_group(device, finished);
        let clear = first.then_some(wgpu::Color::TRANSPARENT);
        let mut pass = super::passes::render_pass(encoder, "accumulated round", sum, clear);
        let weight = f64::from(weight);
        pass.set_pipeline(&self.given_pipeline);
        pass.set_blend_constant(wgpu::Color {
            r: weight,
            g: weight,
            b: weight,
            a: weight,
        });
        pass.set_bind_group(1, &group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// An accumulated still's sum (ADR-869), after its last round, or the linear light a package's
    /// `:finish` shows (ADR-985), encoded into `picture`.
    pub(super) fn encode_summed(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        summed: &wgpu::TextureView,
        picture: &wgpu::TextureView,
    ) {
        let group = self.summed_group(device, summed);
        let mut pass = super::passes::render_pass(
            encoder,
            "accumulated still",
            picture,
            Some(wgpu::Color::TRANSPARENT),
        );
        pass.set_pipeline(&self.summed_pipeline);
        pass.set_bind_group(1, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}
