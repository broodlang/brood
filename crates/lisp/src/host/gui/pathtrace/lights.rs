//! The painters' lights as a path tracer samples them (ADR-886).
//!
//! Brood's lights carry no 1/π on the diffuse (ADR-786): a white matte card square to a
//! directional light of colour `C` shows `C`. That is an irradiance of `π·C`, so here a
//! directional light delivers `π·C` and a point or spot light an intensity of `π·C` (the light 1 m
//! away), falling off as the painters' [`distance_falloff`] (the inverse square held below a
//! centimetre, windowed to nothing at `range`) and a spot's [`cone_falloff`].
//!
//! A light with a `size` is an area light, as its soft shadow says it is (ADR-793): a point or
//! spot light a sphere of that diameter, whose radiance gives the same light at a distance; a
//! directional light a disc of that apparent diameter in the sky (the sun is 0.0093 rad).
//! Without one it is a point, sampled exactly. Lights are not seen by the camera (the painters
//! draw no light), only by what reflects them.
//!
//! The scene's ambient is the environment, seen wherever a ray leaves the scene: with
//! `:ambient-sh` the radiance whose nine coefficients those are (its irradiance is then exactly
//! the painters' `sh_irradiance`); otherwise the sky over the ground, `L(ω) = (sky + ground)/2 +
//! ¾ (sky − ground) ω_y`, held at 0, the radiance whose irradiance is the painters' hemispheric
//! `mix(ground, sky, ½ + ½ n_y)` (∫ ω_y cos θ dω / π = ⅔ n_y). `:emitters`, which the painters
//! show only in reflections, are here what they stand for: shapes of that radiance, which light
//! the scene too, found only by rays a surface scatters (not sampled toward, not seen by the
//! camera). `:probes` are the GPU painter's stand-in for bounced light, which a path tracer has
//! of its own: they are not read.

use super::sampling::{UNIFORM_SPHERE_PDF, uniform_cone, uniform_cone_pdf, uniform_sphere};
use super::vector::{Frame, Vector};
use crate::host::gui::mesh::{
    EmitterShape, Light, LightKind, Scene, cone_falloff, distance_falloff,
};
use std::f32::consts::PI;

/// A light drawn toward from a point.
#[derive(Clone, Copy, Debug)]
pub struct LightSample {
    /// The unit direction from the point toward the light.
    pub direction: Vector,
    /// How far the light is along it (infinite for a directional light).
    pub distance: f32,
    /// The light arriving over its density: what `f·cos` multiplies.
    pub weighted: Vector,
    /// The density in solid angle it was drawn with; 0 for a point light, which nothing else
    /// can find.
    pub pdf: f32,
}

/// One of the scene's lights.
#[derive(Clone, Debug)]
pub struct SceneLight {
    light: Light,
    /// A sphere's radius (point, spot) or the cosine of a disc's half-angle (directional); none
    /// for a point.
    sphere_radius: Option<f32>,
    cone_cosine: Option<f32>,
    /// The way a directional light comes from (unit).
    toward: Vector,
}

impl SceneLight {
    pub fn new(light: &Light) -> SceneLight {
        let size = if light.size.is_finite() {
            light.size.max(0.0)
        } else {
            0.0
        };
        let toward = (-Vector::from_array(light.direction)).normalized();
        let (sphere_radius, cone_cosine) = match light.kind {
            LightKind::Directional if size > 0.0 => (None, Some((size * 0.5).min(PI / 2.0).cos())),
            LightKind::Point | LightKind::Spot if size > 0.0 => (Some(size * 0.5), None),
            _ => (None, None),
        };
        SceneLight {
            light: light.clone(),
            sphere_radius,
            cone_cosine,
            toward,
        }
    }

    fn colour(&self) -> Vector {
        Vector::from_array(self.light.color).max(Vector::ZERO)
    }

    /// The share of a point or spot light's light reaching `point` from its centre: the
    /// painters' falloff and cone.
    fn shaping(&self, point: Vector) -> f32 {
        let centre = Vector::from_array(self.light.position);
        let toward = centre - point;
        let distance = toward.length();
        let mut amount = distance_falloff(distance, self.light.range);
        if self.light.kind == LightKind::Spot {
            let axis = Vector::from_array(self.light.direction).normalized();
            let cos_angle = -(toward / distance.max(1e-12)).dot(axis);
            amount *= cone_falloff(cos_angle, self.light.cone);
        }
        amount
    }

    /// The radiance of a point or spot light's sphere seen from `point`: the light it would give
    /// there as a point, over the solid angle it covers.
    fn sphere_radiance(&self, point: Vector, radius: f32) -> Vector {
        let distance = (Vector::from_array(self.light.position) - point).length();
        // (π·C·falloff = L · π sin²θmax, sin θmax = radius / distance)
        self.colour() * (self.shaping(point) * distance * distance / (radius * radius))
    }

    /// Draw the light from `point`; two numbers.
    pub fn sample(&self, point: Vector, numbers: [f32; 2]) -> Option<LightSample> {
        match self.light.kind {
            LightKind::Directional => match self.cone_cosine {
                None => Some(LightSample {
                    direction: self.toward,
                    distance: f32::INFINITY,
                    weighted: self.colour() * PI,
                    pdf: 0.0,
                }),
                Some(cos_max) => {
                    let frame = Frame::about(self.toward);
                    let direction = frame.to_world(uniform_cone(numbers, cos_max)).normalized();
                    let pdf = uniform_cone_pdf(cos_max);
                    let radiance = self.colour() * (PI * pdf);
                    Some(LightSample {
                        direction,
                        distance: f32::INFINITY,
                        weighted: radiance / pdf,
                        pdf,
                    })
                }
            },
            LightKind::Point | LightKind::Spot => {
                let centre = Vector::from_array(self.light.position);
                let toward = centre - point;
                let distance = toward.length();
                if distance <= 0.0 {
                    return None;
                }
                let radius = self
                    .sphere_radius
                    .filter(|radius| *radius * 1.001 < distance);
                match radius {
                    None => {
                        let amount = self.shaping(point);
                        (amount > 0.0).then(|| LightSample {
                            direction: toward / distance,
                            distance,
                            weighted: self.colour() * (PI * amount),
                            pdf: 0.0,
                        })
                    }
                    Some(radius) => {
                        let radiance = self.sphere_radiance(point, radius);
                        if radiance.is_black() {
                            return None;
                        }
                        let sin_max = radius / distance;
                        let cos_max = (1.0 - sin_max * sin_max).max(0.0).sqrt();
                        let frame = Frame::about(toward / distance);
                        let direction = frame.to_world(uniform_cone(numbers, cos_max)).normalized();
                        let pdf = uniform_cone_pdf(cos_max);
                        let reach = sphere_distance(point, direction, centre, radius)
                            .unwrap_or(distance - radius);
                        Some(LightSample {
                            direction,
                            distance: reach,
                            weighted: radiance / pdf,
                            pdf,
                        })
                    }
                }
            }
        }
    }

    /// The light a ray from `origin` along unit `direction` finds on this light nearer than
    /// `far` (an area light only): its distance, radiance and the density [`SceneLight::sample`]
    /// would have drawn that direction with.
    pub fn hit(&self, origin: Vector, direction: Vector, far: f32) -> Option<(f32, Vector, f32)> {
        if let Some(cos_max) = self.cone_cosine {
            if far.is_finite() || direction.dot(self.toward) < cos_max {
                return None;
            }
            let pdf = uniform_cone_pdf(cos_max);
            return Some((f32::INFINITY, self.colour() * (PI * pdf), pdf));
        }
        let radius = self.sphere_radius?;
        let centre = Vector::from_array(self.light.position);
        let distance = (centre - origin).length();
        if radius * 1.001 >= distance {
            return None;
        }
        let reach = sphere_distance(origin, direction, centre, radius)?;
        if reach >= far {
            return None;
        }
        let sin_max = radius / distance;
        let cos_max = (1.0 - sin_max * sin_max).max(0.0).sqrt();
        Some((
            reach,
            self.sphere_radiance(origin, radius),
            uniform_cone_pdf(cos_max),
        ))
    }
}

/// The nearer distance at which the ray meets the sphere, if it does in front of it.
fn sphere_distance(origin: Vector, direction: Vector, centre: Vector, radius: f32) -> Option<f32> {
    let offset = origin - centre;
    let half = offset.dot(direction);
    let constant = offset.length_squared() - radius * radius;
    let discriminant = half * half - constant;
    if discriminant < 0.0 {
        return None;
    }
    let root = discriminant.sqrt();
    let near = -half - root;
    if near > 0.0 {
        return Some(near);
    }
    let far = -half + root;
    (far > 0.0).then_some(far)
}

/// The scene's ambient as the radiance arriving from every way.
#[derive(Clone, Debug)]
pub enum Environment {
    Hemispheric { sky: Vector, ground: Vector },
    Harmonic([[f32; 3]; 9]),
}

impl Environment {
    pub fn of(scene: &Scene) -> Environment {
        match scene.ambient_sh {
            Some(coefficients) => Environment::Harmonic(coefficients),
            None => Environment::Hemispheric {
                sky: Vector::from_array(scene.sky).max(Vector::ZERO),
                ground: Vector::from_array(scene.ground).max(Vector::ZERO),
            },
        }
    }

    pub fn is_black(&self) -> bool {
        match self {
            Environment::Hemispheric { sky, ground } => sky.is_black() && ground.is_black(),
            Environment::Harmonic(coefficients) => coefficients
                .iter()
                .all(|rgb| rgb.iter().all(|value| *value == 0.0)),
        }
    }

    /// The radiance arriving from unit direction `direction` (pointing away from the scene).
    pub fn radiance(&self, direction: Vector) -> Vector {
        match self {
            Environment::Hemispheric { sky, ground } => {
                ((*sky + *ground) * 0.5 + (*sky - *ground) * (0.75 * direction.y)).max(Vector::ZERO)
            }
            Environment::Harmonic(coefficients) => {
                let Vector { x, y, z } = direction;
                let basis = [
                    0.282_095,
                    0.488_603 * y,
                    0.488_603 * z,
                    0.488_603 * x,
                    1.092_548 * x * y,
                    1.092_548 * y * z,
                    0.315_392 * (3.0 * z * z - 1.0),
                    1.092_548 * x * z,
                    0.546_274 * (x * x - y * y),
                ];
                let mut out = Vector::ZERO;
                for (coefficient, weight) in coefficients.iter().zip(basis) {
                    out += Vector::from_array(*coefficient) * weight;
                }
                out.max(Vector::ZERO)
            }
        }
    }

    /// A direction drawn toward it (uniformly over the sphere) and its density.
    pub fn sample(&self, numbers: [f32; 2]) -> (Vector, f32) {
        (uniform_sphere(numbers), UNIFORM_SPHERE_PDF)
    }

    pub fn pdf(&self) -> f32 {
        UNIFORM_SPHERE_PDF
    }
}

/// One of the scene's `:emitters` (ADR-795): a disc, rectangle or ball of uniform radiance.
#[derive(Clone, Debug)]
pub struct SceneEmitter {
    shape: EmitterShape,
    position: Vector,
    /// The way its light travels: the face of a disc or rectangle.
    facing: Vector,
    right: Vector,
    up: Vector,
    extent: [f32; 2],
    radiance: Vector,
}

impl SceneEmitter {
    pub fn new(emitter: &crate::host::gui::mesh::Emitter) -> SceneEmitter {
        let facing = Vector::from_array(emitter.direction).normalized();
        let frame = Frame::about_toward(facing, Vector::from_array(emitter.up));
        SceneEmitter {
            shape: emitter.shape,
            position: Vector::from_array(emitter.position),
            facing,
            // (the frame's tangent is the up made square to the facing)
            up: frame.tangent,
            right: frame.bitangent,
            extent: emitter.extent,
            radiance: Vector::from_array(emitter.radiance).max(Vector::ZERO),
        }
    }

    /// Its distance and radiance along the ray, if the ray meets its face nearer than `far`.
    pub fn hit(&self, origin: Vector, direction: Vector, far: f32) -> Option<(f32, Vector)> {
        let distance = match self.shape {
            EmitterShape::Sphere => {
                sphere_distance(origin, direction, self.position, self.extent[0] * 0.5)?
            }
            EmitterShape::Disc | EmitterShape::Rect => {
                // (its light leaves along `facing`: seen only by a ray running against it)
                let facing_dot = direction.dot(self.facing);
                if facing_dot >= 0.0 {
                    return None;
                }
                let distance = (self.position - origin).dot(self.facing) / facing_dot;
                if distance <= 0.0 {
                    return None;
                }
                let offset = origin + direction * distance - self.position;
                let inside = if self.shape == EmitterShape::Disc {
                    offset.length() <= self.extent[0] * 0.5
                } else {
                    offset.dot(self.right).abs() <= self.extent[0] * 0.5
                        && offset.dot(self.up).abs() <= self.extent[1] * 0.5
                };
                if !inside {
                    return None;
                }
                distance
            }
        };
        (distance < far).then_some((distance, self.radiance))
    }
}
