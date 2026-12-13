//! A hair fibre's BSDF (ADR-886): d'Eon, Francois, Hill, Letteri and Aubry's energy-conserving
//! longitudinal scattering ("An Energy-Conserving Hair Reflectance Model", 2011) with Chiang,
//! Bitterli, Tappan and Burley's azimuthal logistic lobes, their absorption from a colour and
//! their importance sampling ("A Practical and Controllable Hair and Fur Model for Production
//! Path Tracing", 2016), as pbrt-v3 writes them (Pharr, Jakob and Humphreys, §9.10 of its
//! online edition): the paths R, TT, TRT and the rest summed, each through a rough cylinder
//! of index 1.55 whose scales tilt its highlights by `α`.
//!
//! It is driven by the GPU painter's fibre parameters (ADR-813, ADR-827, ADR-880): its colour
//! becomes an absorption by Chiang's inversion at its roughness and is then fitted to the two
//! melanins, eumelanin's and pheomelanin's absorption spectra (pbrt's, which the shader holds as
//! `EUMELANIN` and `PHEOMELANIN`), so its light through a fibre is tied across the channels as
//! a real hair's is; a melanin map's texel changes that pigment exactly as `fibre_pigmented`
//! does. The roughness is both β_m and β_n (the shader's Chiang denominator reads the same one).
//!
//! The frame: +x along the fibre toward its root (the tilt `α` leans R toward +x, and a hair's
//! scales, lying toward its tip, lean it toward the root; ADR-913), +y across it in
//! the plane the fibre was struck in, +z the rest; `across` (the papers' `h`) is where across
//! the fibre's width the ray struck it, −1 … 1 along +y. [`HairBsdf::eval`] answers
//! `f(o, i)·|cos θ|`, the whole of what the integrator multiplies the light by.

use super::vector::Vector;
use std::f32::consts::PI;

/// The index of refraction of a hair's keratin.
pub const HAIR_INDEX: f32 = 1.55;
/// The paths followed apart: R, TT and TRT; the rest are summed into one lobe.
const PATHS: usize = 3;

/// Eumelanin's and pheomelanin's absorption per unit of each, per unit of a fibre's radius
/// (d'Eon et al. 2011, as pbrt holds them; the GPU's `EUMELANIN` and `PHEOMELANIN`).
pub const EUMELANIN: Vector = Vector::new(0.419, 0.697, 1.37);
pub const PHEOMELANIN: Vector = Vector::new(0.187, 0.4, 1.05);

/// What a deep head of fibres returns of a uniform sky over it (ADR-952), `0.0218 + 0.9782 e^−(a√σ
/// + cσ)` channel by channel: this BSDF measured in a half-space of fibres of absorption σ at
/// roughness β (`deep_hair` below, its sweep), a and c fitted quadratic in β, within 5% of the
/// measure from σ 0.001 to 16 and β 0.1 to 1; 0.0218 the fibres' surface reflection. The two
/// coefficients at `roughness`.
fn deep_albedo_terms(roughness: f32) -> (f32, f32) {
    let b = roughness.clamp(0.0, 1.0);
    (
        5.2803 - 0.1482 * b - 2.1499 * b * b,
        -0.4807 + 0.7501 * b + 0.2157 * b * b,
    )
}
const SURFACE_REFLECTION: f32 = 0.0218;

/// The absorption whose deep head of hair returns `colour` of a sky, channel by channel:
/// [`colour_of_absorption`]'s inverse, `√σ = 2y / (a + √(a² + 4cy))`, y = −ln((A − 0.0218) /
/// 0.9782); a colour darker than the fibres' surface reflection is the most absorbing fibre the
/// fit holds. The shader's `fibre_absorption`. (Chiang et al. 2016's eq. 9 did this by their fit
/// of their renders: this fibre's head of hair returned up to three times the colour asked, a
/// dark brown drawn a light pink-brown, ADR-952)
pub fn absorption_of_colour(colour: Vector, roughness: f32) -> Vector {
    let (along, linear) = deep_albedo_terms(roughness);
    colour.map(|channel| {
        let left =
            ((channel.clamp(0.0, 1.0) - SURFACE_REFLECTION) / (1.0 - SURFACE_REFLECTION)).max(1e-4);
        let depth = -left.ln();
        let root = 2.0 * depth / (along + (along * along + 4.0 * linear * depth).max(0.0).sqrt());
        root * root
    })
}

/// What a deep head of hair of absorption `absorption` returns of a sky: the measured fit above.
/// The shader's `fibre_colour`.
pub fn colour_of_absorption(absorption: Vector, roughness: f32) -> Vector {
    let (along, linear) = deep_albedo_terms(roughness);
    absorption.map(|sigma| {
        let sigma = sigma.max(0.0);
        let exponent = (sigma.sqrt() * along + sigma * linear).max(0.0);
        SURFACE_REFLECTION + (1.0 - SURFACE_REFLECTION) * (-exponent).exp()
    })
}

/// The amounts of eumelanin and pheomelanin whose absorptions sum nearest `wanted` by least
/// squares, neither below none. The shader's `melanin_amounts`.
pub fn melanin_amounts(wanted: Vector) -> [f32; 2] {
    let eu_eu = EUMELANIN.dot(EUMELANIN);
    let pheo_pheo = PHEOMELANIN.dot(PHEOMELANIN);
    let eu_pheo = EUMELANIN.dot(PHEOMELANIN);
    let eu_wanted = EUMELANIN.dot(wanted);
    let pheo_wanted = PHEOMELANIN.dot(wanted);
    let determinant = eu_eu * pheo_pheo - eu_pheo * eu_pheo;
    let mut eu_amount = (eu_wanted * pheo_pheo - pheo_wanted * eu_pheo) / determinant;
    let mut pheo_amount = (pheo_wanted * eu_eu - eu_wanted * eu_pheo) / determinant;
    if eu_amount < 0.0 {
        eu_amount = 0.0;
        pheo_amount = (pheo_wanted / pheo_pheo).max(0.0);
    } else if pheo_amount < 0.0 {
        pheo_amount = 0.0;
        eu_amount = (eu_wanted / eu_eu).max(0.0);
    }
    [eu_amount, pheo_amount]
}

/// The absorption of a hair whose albedo is `colour`, its two melanins' (ADR-827): the shader's
/// `melanin_fit(fibre_absorption(colour))`.
pub fn melanin_absorption(colour: Vector, roughness: f32) -> Vector {
    let [eu_amount, pheo_amount] = melanin_amounts(absorption_of_colour(colour, roughness));
    EUMELANIN * eu_amount + PHEOMELANIN * pheo_amount
}

/// The absorption of a hair whose albedo is `colour`: its two melanins' ([`melanin_absorption`]),
/// or, `whole`, all of it, what its melanins cannot make kept: a dyed fibre's (`:dye-color`,
/// ADR-918) and one whose melanin map made its colour (ADR-920). The shader's `fibre_absorbed` in
/// `shade`.
pub fn fibre_absorption_of(colour: Vector, roughness: f32, whole: bool) -> Vector {
    if whole {
        absorption_of_colour(colour, roughness)
    } else {
        melanin_absorption(colour, roughness)
    }
}

/// The albedo of a hair of colour `base` whose pigment a melanin map's texel `[melanin redness
/// dye roughness]` (each 0 … 1) changes (ADR-880), `dye` the `:dye-color` if any: the shader's
/// `fibre_pigmented`, at roughness `roughness` (its Chiang denominator's).
pub fn pigmented_colour(
    base: Vector,
    texel: [f32; 4],
    dye: Option<Vector>,
    roughness: f32,
) -> Vector {
    let absorption = absorption_of_colour(base, roughness);
    let [eu_amount, pheo_amount] = melanin_amounts(absorption);
    let kept = absorption - (EUMELANIN * eu_amount + PHEOMELANIN * pheo_amount);
    let total = eu_amount + pheo_amount;
    let scale = texel[0] * 255.0 / 256.0;
    let factor = 4.0 * scale * scale;
    let melanin = total * factor;
    let share = if total > 1e-6 {
        pheo_amount / total
    } else {
        0.0
    };
    let redness = (share + (texel[1] * 255.0 - 128.0) / 127.5).clamp(0.0, 1.0);
    let mut changed = kept * factor.min(1.0)
        + EUMELANIN * (melanin * (1.0 - redness))
        + PHEOMELANIN * (melanin * redness);
    if let Some(dye) = dye {
        changed += absorption_of_colour(dye, roughness) * texel[2];
    }
    colour_of_absorption(changed, roughness)
}

/// A fibre struck at `across` across its width, of absorption `absorption` (per radius), roughness
/// `roughness` (β_m and β_n alike) and scale tilt `tilt` (radians; the GPU's `:cuticle-tilt`).
#[derive(Clone, Debug)]
pub struct HairBsdf {
    across: f32,
    gamma_outgoing: f32,
    absorption: Vector,
    /// Each path's longitudinal variance, the last the rest's.
    variances: [f32; PATHS + 1],
    /// The azimuthal logistic's scale.
    logistic_scale: f32,
    /// sin and cos of 2ᵏα, k = 0, 1, 2: the tilts of TT, R and TRT.
    sin_tilts: [f32; 3],
    cos_tilts: [f32; 3],
}

fn safe_sqrt(value: f32) -> f32 {
    value.max(0.0).sqrt()
}

fn safe_asin(value: f32) -> f32 {
    value.clamp(-1.0, 1.0).asin()
}

/// The modified Bessel function of the first kind, order 0, by its series (ten terms).
fn bessel_i0(value: f32) -> f32 {
    let mut sum = 0.0f32;
    let mut power = 1.0f32;
    let mut factorial_squared_times_four = 1.0f32;
    let squared = value * value;
    for index in 0..10 {
        if index > 0 {
            factorial_squared_times_four *= 4.0 * (index * index) as f32;
        }
        sum += power / factorial_squared_times_four;
        power *= squared;
    }
    sum
}

fn log_bessel_i0(value: f32) -> f32 {
    if value > 12.0 {
        value + 0.5 * (-(2.0 * PI).ln() + (1.0 / value).ln() + 1.0 / (8.0 * value))
    } else {
        bessel_i0(value).ln()
    }
}

/// d'Eon's longitudinal scattering, `M_p`, of variance `variance`.
fn longitudinal(cos_in: f32, cos_out: f32, sin_in: f32, sin_out: f32, variance: f32) -> f32 {
    let first = cos_in * cos_out / variance;
    let second = sin_in * sin_out / variance;
    if variance <= 0.1 {
        (log_bessel_i0(first) - second - 1.0 / variance
            + std::f32::consts::LN_2
            + (1.0 / (2.0 * variance)).ln())
        .exp()
    } else {
        ((-second).exp() * bessel_i0(first)) / ((1.0 / variance).sinh() * 2.0 * variance)
    }
}

fn logistic(value: f32, scale: f32) -> f32 {
    let value = value.abs();
    let falloff = (-value / scale).exp();
    falloff / (scale * (1.0 + falloff) * (1.0 + falloff))
}

fn logistic_cdf(value: f32, scale: f32) -> f32 {
    1.0 / (1.0 + (-value / scale).exp())
}

fn trimmed_logistic(value: f32, scale: f32, low: f32, high: f32) -> f32 {
    logistic(value, scale) / (logistic_cdf(high, scale) - logistic_cdf(low, scale))
}

fn sample_trimmed_logistic(number: f32, scale: f32, low: f32, high: f32) -> f32 {
    let span = logistic_cdf(high, scale) - logistic_cdf(low, scale);
    let value = -scale * (1.0 / (number * span + logistic_cdf(low, scale)) - 1.0).ln();
    value.clamp(low, high)
}

/// The azimuth path `path` leaves at, for entry angle `gamma_outgoing` and refracted
/// `gamma_transmitted`.
fn azimuth(path: usize, gamma_outgoing: f32, gamma_transmitted: f32) -> f32 {
    2.0 * path as f32 * gamma_transmitted - 2.0 * gamma_outgoing + path as f32 * PI
}

/// Chiang's azimuthal scattering, `N_p`: the logistic about path `path`'s azimuth.
fn azimuthal(
    phi: f32,
    path: usize,
    scale: f32,
    gamma_outgoing: f32,
    gamma_transmitted: f32,
) -> f32 {
    let mut offset = phi - azimuth(path, gamma_outgoing, gamma_transmitted);
    while offset > PI {
        offset -= 2.0 * PI;
    }
    while offset < -PI {
        offset += 2.0 * PI;
    }
    trimmed_logistic(offset, scale, -PI, PI)
}

/// A dielectric's Fresnel reflectance from outside at incidence cosine `cosine`, index `index`.
fn fresnel_dielectric(cosine: f32, index: f32) -> f32 {
    let cos_in = cosine.clamp(-1.0, 1.0);
    let (cos_in, index) = if cos_in < 0.0 {
        (-cos_in, 1.0 / index)
    } else {
        (cos_in, index)
    };
    let sin_in = safe_sqrt(1.0 - cos_in * cos_in);
    let sin_transmitted = sin_in / index;
    if sin_transmitted >= 1.0 {
        return 1.0;
    }
    let cos_transmitted = safe_sqrt(1.0 - sin_transmitted * sin_transmitted);
    let parallel = (index * cos_in - cos_transmitted) / (index * cos_in + cos_transmitted);
    let perpendicular = (cos_in - index * cos_transmitted) / (cos_in + index * cos_transmitted);
    0.5 * (parallel * parallel + perpendicular * perpendicular)
}

/// Each path's attenuation, `A_p`: Fresnel at the entry and the absorption through the fibre.
fn attenuations(cos_outgoing: f32, across: f32, transmittance: Vector) -> [Vector; PATHS + 1] {
    let cos_gamma = safe_sqrt(1.0 - across * across);
    let cosine = cos_outgoing * cos_gamma;
    let fresnel = fresnel_dielectric(cosine, HAIR_INDEX);
    let mut out = [Vector::ZERO; PATHS + 1];
    out[0] = Vector::splat(fresnel);
    out[1] = transmittance * ((1.0 - fresnel) * (1.0 - fresnel));
    for path in 2..PATHS {
        out[path] = out[path - 1] * transmittance * fresnel;
    }
    let rest = Vector::ONE - transmittance * fresnel;
    out[PATHS] = (out[PATHS - 1] * transmittance * fresnel).zip(rest, |value, open| {
        if open > 1e-6 { value / open } else { 0.0 }
    });
    out
}

impl HairBsdf {
    pub fn new(across: f32, absorption: Vector, roughness: f32, tilt: f32) -> HairBsdf {
        let across = across.clamp(-0.999, 0.999);
        let beta = roughness.clamp(0.01, 1.0);
        let first = 0.726 * beta + 0.812 * beta * beta + 3.7 * beta.powi(20);
        let variance = first * first;
        let variances = [variance, 0.25 * variance, 4.0 * variance, 4.0 * variance];
        let logistic_scale =
            (PI / 8.0).sqrt() * (0.265 * beta + 1.194 * beta * beta + 5.372 * beta.powi(22));
        let mut sin_tilts = [0.0f32; 3];
        let mut cos_tilts = [0.0f32; 3];
        sin_tilts[0] = tilt.sin();
        cos_tilts[0] = safe_sqrt(1.0 - sin_tilts[0] * sin_tilts[0]);
        for index in 1..3 {
            sin_tilts[index] = 2.0 * cos_tilts[index - 1] * sin_tilts[index - 1];
            cos_tilts[index] = cos_tilts[index - 1] * cos_tilts[index - 1]
                - sin_tilts[index - 1] * sin_tilts[index - 1];
        }
        HairBsdf {
            across,
            gamma_outgoing: safe_asin(across),
            absorption,
            variances,
            logistic_scale,
            sin_tilts,
            cos_tilts,
        }
    }

    /// `sin θo` and `cos θo` turned by path `path`'s scale tilt.
    fn tilted(&self, path: usize, sin_out: f32, cos_out: f32) -> (f32, f32) {
        let (sin_tilted, cos_tilted) = match path {
            0 => (
                sin_out * self.cos_tilts[1] - cos_out * self.sin_tilts[1],
                cos_out * self.cos_tilts[1] + sin_out * self.sin_tilts[1],
            ),
            1 => (
                sin_out * self.cos_tilts[0] + cos_out * self.sin_tilts[0],
                cos_out * self.cos_tilts[0] - sin_out * self.sin_tilts[0],
            ),
            2 => (
                sin_out * self.cos_tilts[2] + cos_out * self.sin_tilts[2],
                cos_out * self.cos_tilts[2] - sin_out * self.sin_tilts[2],
            ),
            _ => (sin_out, cos_out),
        };
        (sin_tilted, cos_tilted.abs())
    }

    /// The light through the fibre once, and the refracted entry angle, for an outgoing `sin θo`.
    fn transmittance(&self, sin_out: f32, cos_out: f32) -> (Vector, f32) {
        let sin_transmitted = sin_out / HAIR_INDEX;
        let cos_transmitted = safe_sqrt(1.0 - sin_transmitted * sin_transmitted);
        let index_projected =
            safe_sqrt(HAIR_INDEX * HAIR_INDEX - sin_out * sin_out) / cos_out.max(1e-6);
        let sin_gamma = self.across / index_projected;
        let cos_gamma = safe_sqrt(1.0 - sin_gamma * sin_gamma);
        let transmittance =
            (-self.absorption * (2.0 * cos_gamma / cos_transmitted.max(1e-6))).map(f32::exp);
        (transmittance, safe_asin(sin_gamma))
    }

    /// `f(o, i)·|cos θi|` and the density [`HairBsdf::sample`] draws `incoming` with, both in
    /// the fibre's frame.
    pub fn eval(&self, outgoing: Vector, incoming: Vector) -> (Vector, f32) {
        let sin_out = outgoing.x.clamp(-1.0, 1.0);
        let cos_out = safe_sqrt(1.0 - sin_out * sin_out);
        let phi_out = outgoing.z.atan2(outgoing.y);
        let sin_in = incoming.x.clamp(-1.0, 1.0);
        let cos_in = safe_sqrt(1.0 - sin_in * sin_in);
        let phi_in = incoming.z.atan2(incoming.y);
        let (transmittance, gamma_transmitted) = self.transmittance(sin_out, cos_out);
        let phi = phi_in - phi_out;
        let attenuation = attenuations(cos_out, self.across, transmittance);
        let weights = self.path_weights(&attenuation);
        let mut value = Vector::ZERO;
        let mut pdf = 0.0f32;
        for path in 0..PATHS {
            let (sin_tilted, cos_tilted) = self.tilted(path, sin_out, cos_out);
            let lobe = longitudinal(cos_in, cos_tilted, sin_in, sin_tilted, self.variances[path])
                * azimuthal(
                    phi,
                    path,
                    self.logistic_scale,
                    self.gamma_outgoing,
                    gamma_transmitted,
                );
            value += attenuation[path] * lobe;
            pdf += weights[path] * lobe;
        }
        let rest =
            longitudinal(cos_in, cos_out, sin_in, sin_out, self.variances[PATHS]) / (2.0 * PI);
        value += attenuation[PATHS] * rest;
        pdf += weights[PATHS] * rest;
        if !value.is_finite() || !pdf.is_finite() {
            return (Vector::ZERO, 0.0);
        }
        (value, pdf)
    }

    /// How often [`HairBsdf::sample`] follows each path: its attenuation's luminance's share.
    fn path_weights(&self, attenuation: &[Vector; PATHS + 1]) -> [f32; PATHS + 1] {
        let total: f32 = attenuation.iter().map(|value| value.luminance()).sum();
        if total <= 0.0 {
            return [0.25; PATHS + 1];
        }
        attenuation.map(|value| value.luminance() / total)
    }

    /// A direction the fibre scatters `outgoing` into, its `f·|cos|` and density; four numbers.
    pub fn sample(&self, outgoing: Vector, numbers: [f32; 4]) -> Option<(Vector, Vector, f32)> {
        let sin_out = outgoing.x.clamp(-1.0, 1.0);
        let cos_out = safe_sqrt(1.0 - sin_out * sin_out);
        let phi_out = outgoing.z.atan2(outgoing.y);
        let (transmittance, gamma_transmitted) = self.transmittance(sin_out, cos_out);
        let attenuation = attenuations(cos_out, self.across, transmittance);
        let weights = self.path_weights(&attenuation);
        let mut chosen = PATHS;
        let mut remaining = numbers[0];
        for (path, weight) in weights.iter().enumerate().take(PATHS) {
            if remaining < *weight {
                chosen = path;
                break;
            }
            remaining -= weight;
        }
        let (sin_tilted, cos_tilted) = self.tilted(chosen, sin_out, cos_out);
        let number = numbers[1].max(1e-5);
        let variance = self.variances[chosen];
        let cos_theta = 1.0 + variance * (number + (1.0 - number) * (-2.0 / variance).exp()).ln();
        let sin_theta = safe_sqrt(1.0 - cos_theta * cos_theta);
        let cos_phi = (2.0 * PI * numbers[2]).cos();
        let sin_in = -cos_theta * sin_tilted + sin_theta * cos_phi * cos_tilted;
        let cos_in = safe_sqrt(1.0 - sin_in * sin_in);
        let offset = if chosen < PATHS {
            azimuth(chosen, self.gamma_outgoing, gamma_transmitted)
                + sample_trimmed_logistic(numbers[3], self.logistic_scale, -PI, PI)
        } else {
            2.0 * PI * numbers[3]
        };
        let phi_in = phi_out + offset;
        let incoming = Vector::new(sin_in, cos_in * phi_in.cos(), cos_in * phi_in.sin());
        let (value, pdf) = self.eval(outgoing, incoming);
        (pdf > 0.0).then_some((incoming, value, pdf))
    }
}

#[cfg(test)]
mod deep_hair {
    use super::*;
    use crate::host::gui::pathtrace::sampling::{Random, cosine_hemisphere};

    /// What a deep head of fibres of `absorption` returns of a uniform sky (ADR-952): paths from
    /// above, cosine-weighted, through a half-space of parallel fibres lying along +x (a fibre
    /// met as often as its width faces the path, √(1 − (d·x)²)), each meeting scattered by this
    /// BSDF struck at a uniform `h`, until it leaves upward (the sky, 1) or is spent.
    fn deep_albedo(absorption: Vector, roughness: f32, paths: u32) -> Vector {
        let mut random = Random::new(952, 1);
        let mut total = Vector::ZERO;
        for _ in 0..paths {
            let start = cosine_hemisphere(random.pair());
            let mut direction = Vector::new(start.x, start.y, -start.z);
            let mut height = 0.0f32;
            let mut throughput = Vector::new(1.0, 1.0, 1.0);
            for bounce in 0..400 {
                let facing = (1.0 - direction.x * direction.x).max(1e-6).sqrt();
                let distance = -(1.0 - random.next()).ln() / facing;
                height += distance * direction.z;
                if height > 0.0 {
                    total += throughput;
                    break;
                }
                let across = 2.0 * random.next() - 1.0;
                let fibre = HairBsdf::new(across, absorption, roughness, 0.035);
                let outgoing = direction * -1.0;
                let numbers = [random.next(), random.next(), random.next(), random.next()];
                let Some((incoming, value, pdf)) = fibre.sample(outgoing, numbers) else {
                    break;
                };
                throughput *= value * (1.0 / pdf);
                direction = incoming;
                if bounce > 8 {
                    let keep = throughput.largest().clamp(0.05, 1.0);
                    if random.next() > keep {
                        break;
                    }
                    throughput *= 1.0 / keep;
                }
            }
        }
        total * (1.0 / paths as f32)
    }

    /// The fit both painters read a hair's colour by (`colour_of_absorption`, the shader's
    /// `fibre_colour`)
    /// says what this BSDF does in a deep head of hair, within 8%: her two hair colours, a dark
    /// one and a black lash, at a smooth and a rough fibre
    #[test]
    fn the_deep_albedo_fit_follows_the_fibre() {
        for roughness in [0.2f32, 0.6] {
            for colour in [
                Vector::new(0.080, 0.026, 0.0155),
                Vector::new(0.72, 0.17, 0.013),
                Vector::new(0.01, 0.006, 0.004),
            ] {
                let absorption = absorption_of_colour(colour, roughness);
                let measured = deep_albedo(absorption, roughness, 20_000);
                let fitted = colour_of_absorption(absorption, roughness);
                for channel in 0..3 {
                    let ratio = fitted[channel] / measured[channel];
                    assert!(
                        (ratio - 1.0).abs() < 0.08,
                        "β {roughness} colour {colour:?} channel {channel}: fit {} measured {}",
                        fitted[channel],
                        measured[channel]
                    );
                }
            }
        }
    }

    /// A colour asked comes back: the absorption made of it returns it, for every colour the
    /// fibres can return (above their surface reflection)
    #[test]
    fn a_colour_asked_is_what_its_hair_returns() {
        for roughness in [0.2f32, 0.6] {
            for colour in [
                Vector::new(0.080, 0.026, 0.03),
                Vector::new(0.72, 0.17, 0.05),
                Vector::new(0.9, 0.5, 0.25),
            ] {
                let back = colour_of_absorption(absorption_of_colour(colour, roughness), roughness);
                for channel in 0..3 {
                    assert!(
                        (back[channel] - colour[channel]).abs() < 1e-3 * colour[channel].max(0.05),
                        "β {roughness} {colour:?} → {back:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "the measurement the fit was made from (ADR-952), run by hand: cargo test deep_hair -- --ignored --nocapture"]
    fn what_a_deep_head_of_fibres_returns() {
        for roughness in [0.1f32, 0.2, 0.3, 0.45, 0.6, 0.8, 1.0] {
            for root in [
                0.02f32, 0.05, 0.1, 0.2, 0.3, 0.45, 0.6, 0.8, 1.0, 1.3, 1.7, 2.2, 3.0, 4.0,
            ] {
                let sigma = root * root;
                let albedo = deep_albedo(Vector::splat(sigma), roughness, 40_000).x;
                println!("sweep {roughness} {sigma} {albedo}");
            }
        }
    }
}
