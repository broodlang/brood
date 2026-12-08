// ADR-917: the curves a picture's exposed light is shown by (`:tone`; `mesh::Tone`), and the
// light each shows as a given displayed colour. The finish pass tones by `tone_by`; the colour
// pass draws a colour given as displayed (a `:show` picture, a flat colour) as `untone_by` of it.
// `mesh::display_tone` and `mesh::display_untone` are the same on the CPU, and their numbers are
// these: a change here is a change there. Each curve shows 18% grey as ADR-830's does (AgX's and
// PBR Neutral's gains, `mesh::TONE_GAINS`). Needs `LUMINANCE_WEIGHTS` (Rec. 709).

fn tone_rows(first: vec3<f32>, second: vec3<f32>, third: vec3<f32>, colour: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(first, colour), dot(second, colour), dot(third, colour));
}

// ADR-830 (`:aces-luminance`, the default): Narkowicz's ACES fit on the luminance alone, the
// colour scaled with it so its hue and its chroma are the scene's, moved toward white only past
// the display's top
fn tone_aces_fit(amount: f32) -> f32 {
    return (amount * (2.51 * amount + 0.03)) / (amount * (2.43 * amount + 0.59) + 0.14);
}

fn tone_aces_luminance(exposed: vec3<f32>) -> vec3<f32> {
    let luminance = dot(exposed, LUMINANCE_WEIGHTS);
    let mapped_luminance = tone_aces_fit(luminance);
    var mapped = exposed * (mapped_luminance / max(luminance, 1e-6));
    let peak = max(mapped.r, max(mapped.g, mapped.b));
    if (peak > 1.0) {
        mapped = mix(mapped, vec3<f32>(mapped_luminance), clamp((peak - 1.0) / max(peak - mapped_luminance, 1e-6), 0.0, 1.0));
    }
    return mapped;
}

// its inverse: the fit's quadratic solved for the luminance, the colour scaled with it; exact, as
// a displayed colour's peak is at most 1, where the curve never moves it toward white
fn untone_aces_luminance(shown: vec3<f32>) -> vec3<f32> {
    let wanted = dot(shown, LUMINANCE_WEIGHTS);
    if (wanted <= 1e-6) {
        return shown * (0.14 / 0.03);
    }
    let a = 2.51 - 2.43 * wanted;
    let b = 0.03 - 0.59 * wanted;
    let c = -0.14 * wanted;
    return shown * ((-b + sqrt(b * b - 4.0 * a * c)) / (2.0 * a) / wanted);
}

// `:agx`: Blender's AgX in Filament's and three.js's form: into Rec. 2020 and through the inset
// (one matrix), log₂ from 12.47 stops under middle grey to 4.03 over, Wrensch's fit to its
// sigmoid, the outset, a 2.2 power, back to linear sRGB
const TONE_AGX_GAIN: f32 = 1.3333013;
const TONE_AGX_LEAST: f32 = -12.47393;
const TONE_AGX_MOST: f32 = 4.026069;

fn tone_agx_sigmoid(encoded: vec3<f32>) -> vec3<f32> {
    let square = encoded * encoded;
    let fourth = square * square;
    return 15.5 * fourth * square - 40.14 * fourth * encoded + 31.96 * fourth - 6.868 * square * encoded + 0.4298 * square + 0.1191 * encoded - vec3<f32>(0.00232);
}

fn tone_agx(exposed: vec3<f32>) -> vec3<f32> {
    let inset = tone_rows(
        vec3<f32>(0.5448121, 0.37379744, 0.081380964),
        vec3<f32>(0.14041935, 0.7541078, 0.10539675),
        vec3<f32>(0.08881714, 0.17885976, 0.7323154),
        exposed * TONE_AGX_GAIN
    );
    let level = log2(max(inset, vec3<f32>(1e-10)));
    let shaped = tone_agx_sigmoid(clamp((level - vec3<f32>(TONE_AGX_LEAST)) / (TONE_AGX_MOST - TONE_AGX_LEAST), vec3<f32>(0.0), vec3<f32>(1.0)));
    let outset = tone_rows(
        vec3<f32>(1.1271006, -0.11060664, -0.016493939),
        vec3<f32>(-0.14132976, 1.1578237, -0.016493939),
        vec3<f32>(-0.14132976, -0.11060664, 1.2519364),
        shaped
    );
    return tone_rows(
        vec3<f32>(1.6605, -0.5876, -0.0728),
        vec3<f32>(-0.1246, 1.1329, -0.0083),
        vec3<f32>(-0.0182, -0.1006, 1.1187),
        pow(max(outset, vec3<f32>(0.0)), vec3<f32>(2.2))
    );
}

// its inverse: each step undone, the sigmoid (rising over 0 … 1) halved toward what it shows
fn untone_agx(shown: vec3<f32>) -> vec3<f32> {
    let outset = pow(max(tone_rows(
        vec3<f32>(0.6274094, 0.32926025, 0.043271894),
        vec3<f32>(0.06912484, 0.9195486, 0.011320767),
        vec3<f32>(0.016423358, 0.08804785, 0.8956167),
        shown
    ), vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    let shaped = tone_rows(
        vec3<f32>(0.89979696, 0.08719962, 0.013003425),
        vec3<f32>(0.11142099, 0.8755756, 0.013003425),
        vec3<f32>(0.11142099, 0.08719962, 0.8013794),
        outset
    );
    var low = vec3<f32>(0.0);
    var high = vec3<f32>(1.0);
    for (var step = 0u; step < 24u; step = step + 1u) {
        let middle = 0.5 * (low + high);
        let under = tone_agx_sigmoid(middle) < shaped;
        low = select(low, middle, under);
        high = select(middle, high, under);
    }
    let inset = exp2(0.5 * (low + high) * (TONE_AGX_MOST - TONE_AGX_LEAST) + vec3<f32>(TONE_AGX_LEAST));
    return max(tone_rows(
        vec3<f32>(2.1145138, -1.0274658, -0.08710675),
        vec3<f32>(-0.3705408, 1.5529864, -0.18233228),
        vec3<f32>(-0.16595339, -0.2546856, 1.4206289),
        inset
    ), vec3<f32>(0.0)) / TONE_AGX_GAIN;
}

// `:pbr-neutral`: Khronos PBR Neutral, its specification's equations: an offset in the darks, the
// peak compressed toward 1 past 0.76 and the colour moved toward white as it is, in the plane of
// its own hue
const TONE_NEUTRAL_GAIN: f32 = 1.704994;
const TONE_NEUTRAL_START: f32 = 0.76;
const TONE_NEUTRAL_DESATURATION: f32 = 0.15;

fn tone_pbr_neutral(exposed: vec3<f32>) -> vec3<f32> {
    var colour = exposed * TONE_NEUTRAL_GAIN;
    let least = min(colour.r, min(colour.g, colour.b));
    colour = colour - vec3<f32>(select(0.04, least - 6.25 * least * least, least < 0.08));
    let peak = max(colour.r, max(colour.g, colour.b));
    if (peak < TONE_NEUTRAL_START) {
        return colour;
    }
    let room = 1.0 - TONE_NEUTRAL_START;
    let new_peak = 1.0 - room * room / (peak + room - TONE_NEUTRAL_START);
    let toward = 1.0 - 1.0 / (TONE_NEUTRAL_DESATURATION * (peak - new_peak) + 1.0);
    return mix(colour * (new_peak / peak), vec3<f32>(new_peak), toward);
}

// its inverse: the peak shown is the compressed peak (the move toward white keeps it), so the
// compression and the move are undone from it, then the offset the least channel names
fn untone_pbr_neutral(shown: vec3<f32>) -> vec3<f32> {
    let shown_peak = min(max(shown.r, max(shown.g, shown.b)), 1.0 - 1e-6);
    var colour = shown;
    if (shown_peak >= TONE_NEUTRAL_START) {
        let room = 1.0 - TONE_NEUTRAL_START;
        let peak = room * room / (1.0 - shown_peak) - room + TONE_NEUTRAL_START;
        let kept = 1.0 / (TONE_NEUTRAL_DESATURATION * (peak - shown_peak) + 1.0);
        colour = (shown - vec3<f32>(shown_peak * (1.0 - kept))) / kept * (peak / shown_peak);
    }
    let least = max(min(colour.r, min(colour.g, colour.b)), 0.0);
    let offset = select(0.04, sqrt(least / 6.25) - least, least < 0.04);
    return max(colour + vec3<f32>(offset), vec3<f32>(0.0)) / TONE_NEUTRAL_GAIN;
}

// light already exposed (ADR-859) to linear display light 0 … 1, by curve `curve`
// (`mesh::Tone::number`)
fn tone_by(exposed_given: vec3<f32>, curve: u32) -> vec3<f32> {
    let exposed = max(exposed_given, vec3<f32>(0.0));
    var shown: vec3<f32>;
    switch curve {
        case 1u: {
            shown = tone_agx(exposed);
        }
        case 2u: {
            shown = tone_pbr_neutral(exposed);
        }
        default: {
            shown = tone_aces_luminance(exposed);
        }
    }
    return clamp(shown, vec3<f32>(0.0), vec3<f32>(1.0));
}

// the light curve `curve` shows as `displayed` (linear display light, each channel 0 … 1)
fn untone_by(displayed: vec3<f32>, curve: u32) -> vec3<f32> {
    let shown = clamp(displayed, vec3<f32>(0.0), vec3<f32>(1.0));
    switch curve {
        case 1u: {
            return untone_agx(shown);
        }
        case 2u: {
            return untone_pbr_neutral(shown);
        }
        default: {
            return untone_aces_luminance(shown);
        }
    }
}
