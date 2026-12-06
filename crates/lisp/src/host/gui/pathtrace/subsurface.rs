//! A skin's light carried under its surface (ADR-886): the painters' own diffusion profile, d'Eon
//! and Luebke's sum of six Gaussians ([`SKIN_PROFILE`], ADR-794, ADR-870), as a separable BSSRDF
//! sampled by probe rays (King, Kulla, Conty and Fajardo, "BSSRDF Importance Sampling", 2013;
//! the way Arnold and Cycles sample a profile on a mesh).
//!
//! Light enters at one point and leaves at another `r` away on the same draw's surface, `R(r)`
//! of it per unit area: `R(r) = albedo · Σᵢ wᵢ G(vᵢ, r)`, `G(v, r) = e^(−r²/2v) / 2πv`. Each
//! Gaussian integrates to one over the plane and the weights sum to one a channel, so the skin
//! gives back its albedo, its texture's colour, and the profile only moves the light: the same
//! promise the painters' table by curvature and screen-space spread keep. The variances are
//! the profile's millimetres² scaled into the world by the material's `:scatter` (ADR-794: 1 is
//! human skin on a mesh in metres, so a profile millimetre is `scatter / 1000` of a unit).
//!
//! To find where it leaves: a channel and one of its Gaussians are drawn, a radius from that
//! Gaussian, and an axis (the normal half the time, each tangent a quarter); a probe ray is
//! cast along the axis through the disc's point, within a sphere of the profile's reach, and one
//! of the draw's surfaces it crosses taken. The sample's density is the sum, over the three axes
//! and the three channels, of the radius density projected on that axis's disc, times the
//! cosine between the axis and the exit's normal (one-sample MIS over the axes and channels).
//! The light leaving there leaves as from the energy-conserving diffuse (`material.rs`): its
//! albedo was already given here.

use super::vector::{Frame, Vector};
use crate::host::gui::mesh::SKIN_PROFILE;
use std::f32::consts::PI;

/// How far the probe reaches, in deviations of the widest Gaussian: beyond 4 of them less than
/// a part in three thousand of its light is left.
const REACH_DEVIATIONS: f32 = 4.0;
/// The profile's millimetres in a world unit at `:scatter 1` (a mesh in metres).
const MILLIMETRES_PER_UNIT: f32 = crate::host::gui::mesh::SKIN_MILLIMETRES_PER_UNIT;

/// A skin's profile in the world.
#[derive(Clone, Debug)]
pub struct Profile {
    /// Each Gaussian's variance in world units².
    variances: [f32; 6],
    /// Each Gaussian's weight a channel (summing to one a channel).
    weights: [[f32; 3]; 6],
    /// The probe sphere's radius.
    pub reach: f32,
}

impl Profile {
    /// The profile at `:scatter` `scatter` (ADR-794).
    pub fn new(scatter: f32) -> Profile {
        let scale = scatter.max(1e-6) / MILLIMETRES_PER_UNIT;
        let variances = SKIN_PROFILE.map(|gaussian| gaussian[0] as f32 * scale * scale);
        let weights = SKIN_PROFILE
            .map(|gaussian| [gaussian[1] as f32, gaussian[2] as f32, gaussian[3] as f32]);
        let widest = variances.iter().copied().fold(0.0f32, f32::max);
        Profile {
            variances,
            weights,
            reach: REACH_DEVIATIONS * widest.sqrt(),
        }
    }

    /// `Σᵢ wᵢ G(vᵢ, r)` a channel: the light per unit area leaving `r` from where it entered,
    /// for an albedo of one.
    pub fn radial(&self, radius: f32) -> Vector {
        let mut out = Vector::ZERO;
        for (variance, weights) in self.variances.iter().zip(&self.weights) {
            let gaussian = (-radius * radius / (2.0 * variance)).exp() / (2.0 * PI * variance);
            out += Vector::from_array(*weights) * gaussian;
        }
        out
    }

    /// The density over the plane of the radius [`Profile::sample_radius`] draws for channel
    /// `channel`: that channel's mixture of Gaussians.
    fn radius_density(&self, channel: usize, radius: f32) -> f32 {
        let mut out = 0.0f32;
        for (variance, weights) in self.variances.iter().zip(&self.weights) {
            out += weights[channel] * (-radius * radius / (2.0 * variance)).exp()
                / (2.0 * PI * variance);
        }
        out
    }

    /// A radius drawn for channel `channel` from its mixture: a Gaussian by its weight, then a
    /// radius from that Gaussian over the plane (`r = √(−2v ln(1 − u))`). None past the reach.
    fn sample_radius(&self, channel: usize, choice: f32, number: f32) -> Option<f32> {
        let mut remaining = choice;
        let mut variance = self.variances[5];
        for (index, weights) in self.weights.iter().enumerate() {
            if remaining < weights[channel] {
                variance = self.variances[index];
                break;
            }
            remaining -= weights[channel];
        }
        let radius = (-2.0 * variance * (1.0 - number).max(1e-12).ln()).sqrt();
        (radius < self.reach).then_some(radius)
    }
}

/// A probe for where the light entering at `entry` (a frame about its normal) leaves: the
/// probe's segment (its start, its unit direction and its length) and the radius drawn, or none
/// when the radius fell past the reach. Six numbers.
pub struct Probe {
    pub origin: Vector,
    pub direction: Vector,
    pub length: f32,
}

/// The axes a probe is cast along: the normal half the time, each tangent a quarter.
const AXIS_CHOICES: [f32; 3] = [0.5, 0.25, 0.25];

fn axis_of(frame: &Frame, index: usize) -> (Vector, Vector, Vector) {
    // (the axis, then the disc's two directions)
    match index {
        0 => (frame.normal, frame.tangent, frame.bitangent),
        1 => (frame.tangent, frame.bitangent, frame.normal),
        _ => (frame.bitangent, frame.normal, frame.tangent),
    }
}

/// The probe for an entry at `entry` (the point and its frame), from five numbers.
pub fn probe(profile: &Profile, entry: Vector, frame: &Frame, numbers: [f32; 5]) -> Option<Probe> {
    let axis_index = if numbers[0] < AXIS_CHOICES[0] {
        0
    } else if numbers[0] < AXIS_CHOICES[0] + AXIS_CHOICES[1] {
        1
    } else {
        2
    };
    let channel = ((numbers[1] * 3.0) as usize).min(2);
    let radius = profile.sample_radius(channel, numbers[2], numbers[3])?;
    let angle = 2.0 * PI * numbers[4];
    let (axis, first, second) = axis_of(frame, axis_index);
    let half = (profile.reach * profile.reach - radius * radius)
        .max(0.0)
        .sqrt();
    let centre = entry + first * (radius * angle.cos()) + second * (radius * angle.sin());
    Some(Probe {
        origin: centre + axis * half,
        direction: -axis,
        length: 2.0 * half,
    })
}

/// The density of having found `exit` (with unit normal `exit_normal`) from `entry`, over the
/// three axes and channels; the found point's share of the probe's hits is the caller's.
pub fn exit_density(
    profile: &Profile,
    entry: Vector,
    frame: &Frame,
    exit: Vector,
    exit_normal: Vector,
) -> f32 {
    let offset = exit - entry;
    let mut density = 0.0f32;
    for (axis_index, choice) in AXIS_CHOICES.iter().enumerate() {
        let (axis, _, _) = axis_of(frame, axis_index);
        let along = offset.dot(axis);
        let radius = (offset.length_squared() - along * along).max(0.0).sqrt();
        let cosine = axis.dot(exit_normal).abs();
        for channel in 0..3 {
            density += choice * (1.0 / 3.0) * profile.radius_density(channel, radius) * cosine;
        }
    }
    density
}
