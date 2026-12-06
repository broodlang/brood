//! The microfacet lobes the painters' parameters drive (ADR-886), written as BSDFs that
//! integrate to what they reflect, and the tables of how much each reflects.
//!
//! - **GGX** (Walter, Marschner, Li and Torrance, "Microfacet Models for Refraction through Rough
//!   Surfaces", 2007) with Smith's height-correlated shadowing–masking (Heitz, "Understanding the
//!   Masking-Shadowing Function in Microfacet-Based BRDFs", 2014) and Schlick's Fresnel, sampled
//!   by its visible normals (Heitz, "Sampling the GGX Distribution of Visible Normals", 2018).
//!   Its α is the roughness squared: the painters' Blinn-Phong exponent `2 / r⁴ − 2`
//!   ([`crate::host::gui::mesh::shininess`]) is the one Walter's paper pairs with GGX's α = r².
//! - **The directional albedo** of a GGX lobe, `E(μ, r, F0) = F0·A(μ, r) + B(μ, r)` (Schlick's
//!   Fresnel is linear in F0, as Karis's split sum uses it), tabulated once by quadrature over
//!   its visible normals, and its cosine-weighted average over the hemisphere: what the
//!   energy-conserving diffuse under it reads (Kelemen and Szirmay-Kalos, 2001; Kulla and Conty,
//!   "Revisiting Physically Based Shading at Imageworks", 2017).
//! - **Charlie sheen** (Estevez and Kulla, "Production Friendly Microfacet Sheen BRDF", 2017)
//!   with Neubelt and Pettineo's visibility, the GPU painter's cloth (ADR-836), and its albedo
//!   tabulated the same way (the GPU fits a polynomial to the same integral).

use super::sampling::{UNIFORM_HEMISPHERE_PDF, hammersley, uniform_hemisphere};
use super::vector::Vector;
use std::f32::consts::PI;
use std::sync::OnceLock;

/// The smoothest roughness a lobe is drawn at: the painters'
/// ([`crate::host::gui::mesh::MIN_ROUGHNESS`]).
pub const MIN_ROUGHNESS: f32 = crate::host::gui::mesh::MIN_ROUGHNESS;

/// GGX's α for a roughness: its square, held at the painters' smoothest.
pub fn alpha_of(roughness: f32) -> f32 {
    let roughness = roughness.clamp(MIN_ROUGHNESS, 1.0);
    roughness * roughness
}

/// Schlick's Fresnel: the reflectance at normal incidence `f0` rising to 1 at grazing.
pub fn schlick(f0: f32, cosine: f32) -> f32 {
    let grazing = (1.0 - cosine.clamp(0.0, 1.0)).powi(5);
    f0 + (1.0 - f0) * grazing
}

/// GGX's distribution of normals, `h` a unit half vector in the lobe's frame (+z its normal).
pub fn distribution(alpha: f32, half: Vector) -> f32 {
    if half.z <= 0.0 {
        return 0.0;
    }
    let alpha_squared = alpha * alpha;
    let cos_squared = half.z * half.z;
    let denominator = cos_squared * (alpha_squared - 1.0) + 1.0;
    alpha_squared / (PI * denominator * denominator)
}

/// Smith's Λ for GGX in direction `direction`.
pub fn smith_lambda(alpha: f32, direction: Vector) -> f32 {
    let cos_squared = direction.z * direction.z;
    if cos_squared <= 0.0 {
        return f32::INFINITY;
    }
    let tan_squared = (direction.x * direction.x + direction.y * direction.y) / cos_squared;
    0.5 * (-1.0 + (1.0 + alpha * alpha * tan_squared).sqrt())
}

/// The masking of one direction, `1 / (1 + Λ)`.
pub fn smith_masking(alpha: f32, direction: Vector) -> f32 {
    1.0 / (1.0 + smith_lambda(alpha, direction))
}

/// The height-correlated masking–shadowing of the pair, `1 / (1 + Λ(o) + Λ(i))`.
pub fn smith_masking_shadowing(alpha: f32, outgoing: Vector, incoming: Vector) -> f32 {
    1.0 / (1.0 + smith_lambda(alpha, outgoing) + smith_lambda(alpha, incoming))
}

/// A normal of GGX's distribution of normals visible from `outgoing` (+z hemisphere), by Heitz's
/// 2018 construction.
pub fn sample_visible_normal(alpha: f32, outgoing: Vector, numbers: [f32; 2]) -> Vector {
    let stretched = Vector::new(alpha * outgoing.x, alpha * outgoing.y, outgoing.z).normalized();
    let length_squared = stretched.x * stretched.x + stretched.y * stretched.y;
    let first = if length_squared > 0.0 {
        Vector::new(-stretched.y, stretched.x, 0.0) / length_squared.sqrt()
    } else {
        Vector::new(1.0, 0.0, 0.0)
    };
    let second = stretched.cross(first);
    let radius = numbers[0].sqrt();
    let angle = 2.0 * PI * numbers[1];
    let along_first = radius * angle.cos();
    let mut along_second = radius * angle.sin();
    let blend = 0.5 * (1.0 + stretched.z);
    along_second =
        (1.0 - blend) * (1.0 - along_first * along_first).max(0.0).sqrt() + blend * along_second;
    let rest = (1.0 - along_first * along_first - along_second * along_second)
        .max(0.0)
        .sqrt();
    let normal = first * along_first + second * along_second + stretched * rest;
    Vector::new(alpha * normal.x, alpha * normal.y, normal.z.max(0.0)).normalized()
}

/// `direction` mirrored about the unit `normal`.
pub fn reflect(direction: Vector, normal: Vector) -> Vector {
    normal * (2.0 * direction.dot(normal)) - direction
}

/// One GGX lobe of roughness α reflecting with Schlick's Fresnel from `f0`, in its own frame:
/// `f(o, i)·cos θi` and the density [`sample_ggx`] draws `incoming` with.
pub fn eval_ggx(alpha: f32, f0: f32, outgoing: Vector, incoming: Vector) -> (f32, f32) {
    if outgoing.z <= 0.0 || incoming.z <= 0.0 {
        return (0.0, 0.0);
    }
    let half = (outgoing + incoming).normalized();
    let density = distribution(alpha, half);
    let fresnel = schlick(f0, outgoing.dot(half));
    let shadowing = smith_masking_shadowing(alpha, outgoing, incoming);
    let value = fresnel * density * shadowing / (4.0 * outgoing.z);
    let pdf = smith_masking(alpha, outgoing) * density / (4.0 * outgoing.z);
    (value, pdf)
}

/// A direction GGX reflects `outgoing` into, drawn by its visible normals; none below the surface.
pub fn sample_ggx(alpha: f32, outgoing: Vector, numbers: [f32; 2]) -> Option<Vector> {
    if outgoing.z <= 0.0 {
        return None;
    }
    let normal = sample_visible_normal(alpha, outgoing, numbers);
    let incoming = reflect(outgoing, normal);
    (incoming.z > 0.0).then_some(incoming)
}

/// Charlie's sheen distribution over sheen roughness `roughness` (α its square, held at
/// 0.0049 as the GPU holds it): `(2 + 1/α) sin^(1/α) θh / 2π`.
pub fn sheen_distribution(roughness: f32, half: Vector) -> f32 {
    let alpha = (roughness * roughness).max(0.0049);
    let sine_squared = (1.0 - half.z * half.z).max(0.0);
    (2.0 + 1.0 / alpha) * sine_squared.powf(0.5 / alpha) / (2.0 * PI)
}

/// The sheen's `f(o, i)·cos θi` without its colour: Charlie's distribution times Neubelt and
/// Pettineo's visibility `1 / 4(n·l + n·v − n·l n·v)`, the GPU's (ADR-836).
pub fn eval_sheen(roughness: f32, outgoing: Vector, incoming: Vector) -> f32 {
    if outgoing.z <= 0.0 || incoming.z <= 0.0 {
        return 0.0;
    }
    let half = (outgoing + incoming).normalized();
    let visibility = 1.0 / (4.0 * (incoming.z + outgoing.z - incoming.z * outgoing.z)).max(1e-4);
    sheen_distribution(roughness, half) * visibility * incoming.z
}

/// The tables' side: cosines and roughnesses each at this many evenly spaced nodes from 0 to 1.
const TABLE_SIDE: usize = 32;
/// The quadrature points each table entry integrates over.
const TABLE_SAMPLES: u32 = 1024;

/// The precomputed albedos (ADR-886).
struct Tables {
    /// GGX's `A` and `B` by `[roughness][cosine]`.
    scale: Vec<f32>,
    bias: Vec<f32>,
    /// Their cosine-weighted averages by roughness, `2∫A μ dμ` and `2∫B μ dμ`.
    scale_average: Vec<f32>,
    bias_average: Vec<f32>,
    /// The sheen's albedo by `[roughness][cosine]`.
    sheen: Vec<f32>,
}

fn node(index: usize) -> f32 {
    index as f32 / (TABLE_SIDE - 1) as f32
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(build_tables)
}

fn build_tables() -> Tables {
    let mut scale = vec![0.0f32; TABLE_SIDE * TABLE_SIDE];
    let mut bias = vec![0.0f32; TABLE_SIDE * TABLE_SIDE];
    let mut sheen = vec![0.0f32; TABLE_SIDE * TABLE_SIDE];
    for roughness_index in 0..TABLE_SIDE {
        let roughness = node(roughness_index);
        let alpha = alpha_of(roughness);
        for cosine_index in 0..TABLE_SIDE {
            let cosine = node(cosine_index).max(1e-3);
            let outgoing = Vector::new((1.0 - cosine * cosine).sqrt(), 0.0, cosine);
            let (mut scale_sum, mut bias_sum, mut sheen_sum) = (0.0f64, 0.0f64, 0.0f64);
            for index in 0..TABLE_SAMPLES {
                let numbers = hammersley(index, TABLE_SAMPLES);
                let normal = sample_visible_normal(alpha, outgoing, numbers);
                let incoming = reflect(outgoing, normal);
                if incoming.z > 0.0 {
                    // f cos / pdf = F · G2 / G1(o)
                    let weight = smith_masking_shadowing(alpha, outgoing, incoming)
                        / smith_masking(alpha, outgoing);
                    let grazing = (1.0 - outgoing.dot(normal).clamp(0.0, 1.0)).powi(5);
                    scale_sum += f64::from((1.0 - grazing) * weight);
                    bias_sum += f64::from(grazing * weight);
                }
                let uniform = uniform_hemisphere(numbers);
                sheen_sum +=
                    f64::from(eval_sheen(roughness, outgoing, uniform) / UNIFORM_HEMISPHERE_PDF);
            }
            let at = roughness_index * TABLE_SIDE + cosine_index;
            scale[at] = (scale_sum / f64::from(TABLE_SAMPLES)) as f32;
            bias[at] = (bias_sum / f64::from(TABLE_SAMPLES)) as f32;
            sheen[at] = (sheen_sum / f64::from(TABLE_SAMPLES)) as f32;
        }
    }
    let average = |table: &[f32], roughness_index: usize| {
        // 2∫E(μ) μ dμ by the trapezoid rule over the nodes
        let step = 1.0 / (TABLE_SIDE - 1) as f32;
        let row = &table[roughness_index * TABLE_SIDE..(roughness_index + 1) * TABLE_SIDE];
        let mut sum = 0.0;
        for index in 0..TABLE_SIDE - 1 {
            let (left, right) = (node(index), node(index + 1));
            sum += 0.5 * (row[index] * left + row[index + 1] * right) * step;
        }
        2.0 * sum
    };
    let scale_average = (0..TABLE_SIDE).map(|row| average(&scale, row)).collect();
    let bias_average = (0..TABLE_SIDE).map(|row| average(&bias, row)).collect();
    Tables {
        scale,
        bias,
        scale_average,
        bias_average,
        sheen,
    }
}

/// `table` read bilinearly at roughness `roughness` and cosine `cosine`.
fn bilinear(table: &[f32], roughness: f32, cosine: f32) -> f32 {
    let place = |value: f32| {
        let at = value.clamp(0.0, 1.0) * (TABLE_SIDE - 1) as f32;
        let low = (at.floor() as usize).min(TABLE_SIDE - 2);
        (low, at - low as f32)
    };
    let (row, row_share) = place(roughness);
    let (column, column_share) = place(cosine);
    let read = |row: usize, column: usize| table[row * TABLE_SIDE + column];
    let upper = read(row, column) + (read(row, column + 1) - read(row, column)) * column_share;
    let lower =
        read(row + 1, column) + (read(row + 1, column + 1) - read(row + 1, column)) * column_share;
    upper + (lower - upper) * row_share
}

fn linear(table: &[f32], roughness: f32) -> f32 {
    let at = roughness.clamp(0.0, 1.0) * (TABLE_SIDE - 1) as f32;
    let low = (at.floor() as usize).min(TABLE_SIDE - 2);
    let share = at - low as f32;
    table[low] + (table[low + 1] - table[low]) * share
}

/// How much a GGX lobe of `roughness` with Schlick's Fresnel from `f0` reflects of light from
/// the direction whose cosine to the normal is `cosine`: `∫ f cos dω`.
pub fn ggx_albedo(roughness: f32, f0: f32, cosine: f32) -> f32 {
    let roughness = roughness.clamp(MIN_ROUGHNESS, 1.0);
    let tables = tables();
    f0 * bilinear(&tables.scale, roughness, cosine) + bilinear(&tables.bias, roughness, cosine)
}

/// [`ggx_albedo`] averaged over the hemisphere, weighted by the cosine: `2∫E(μ) μ dμ`.
pub fn ggx_average_albedo(roughness: f32, f0: f32) -> f32 {
    let roughness = roughness.clamp(MIN_ROUGHNESS, 1.0);
    let tables = tables();
    f0 * linear(&tables.scale_average, roughness) + linear(&tables.bias_average, roughness)
}

/// How much a white sheen of `roughness` reflects from the direction of cosine `cosine`.
pub fn sheen_albedo(roughness: f32, cosine: f32) -> f32 {
    bilinear(&tables().sheen, roughness, cosine)
}
