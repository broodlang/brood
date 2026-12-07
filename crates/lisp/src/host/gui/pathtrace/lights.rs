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
//! directional light a disc of that apparent diameter in the sky (the sun is 0.0093 rad). A spot
//! light shaped `:disc` or `:rect` (ADR-795) is that disc or rectangle, facing its direction and
//! lit on that face alone, of the radiance `π·C/area` the painters give its image (ADR-896: the
//! GPU painter lights and reflects it by its polygon), times its cone and range window at its
//! centre; it is drawn toward a point of its face at a time. Without a size it is a point,
//! sampled exactly. Lights are not seen by the camera (the painters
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
//! of its own: they are not read. A scene's `:environment` (ADR-892) is the map itself, read
//! bilinearly as the GPU's level 0 is, and drawn toward by its light: a texel by its luminance
//! times the solid angle it stands for, then a point within it. With `:background` (ADR-893) the
//! camera sees it too where its rays leave the scene, blurred by that roughness's lobe.

use super::sampling::{
    UNIFORM_SPHERE_PDF, concentric_disc, uniform_cone, uniform_cone_pdf, uniform_sphere,
};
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
    /// A spot light's disc or rectangle (ADR-795, ADR-896); none for any other.
    face: Option<Face>,
    /// The way a directional light comes from (unit).
    toward: Vector,
}

/// A flat light's face: a disc or rectangle about `centre`, its light leaving along `facing`.
#[derive(Clone, Copy, Debug)]
struct Face {
    rect: bool,
    centre: Vector,
    facing: Vector,
    right: Vector,
    up: Vector,
    /// A rectangle's half width and half height; a disc's radius in the first.
    half: [f32; 2],
    area: f32,
}

impl Face {
    /// The face's point for two numbers, uniform over its area.
    fn point(&self, numbers: [f32; 2]) -> Vector {
        let [across, along] = if self.rect {
            [
                (2.0 * numbers[0] - 1.0) * self.half[0],
                (2.0 * numbers[1] - 1.0) * self.half[1],
            ]
        } else {
            concentric_disc(numbers).map(|offset| offset * self.half[0])
        };
        self.centre + self.right * across + self.up * along
    }

    /// Where a ray from `origin` along unit `direction` meets the face from its lit side, and the
    /// cosine it meets it at.
    fn hit(&self, origin: Vector, direction: Vector) -> Option<(f32, f32)> {
        let cosine = -direction.dot(self.facing);
        if cosine <= 0.0 {
            return None;
        }
        let distance = (origin - self.centre).dot(self.facing) / cosine;
        if distance <= 0.0 {
            return None;
        }
        let offset = origin + direction * distance - self.centre;
        let inside = if self.rect {
            offset.dot(self.right).abs() <= self.half[0]
                && offset.dot(self.up).abs() <= self.half[1]
        } else {
            offset.length_squared() <= self.half[0] * self.half[0]
        };
        inside.then_some((distance, cosine))
    }
}

impl SceneLight {
    pub fn new(light: &Light) -> SceneLight {
        let size = if light.size.is_finite() {
            light.size.max(0.0)
        } else {
            0.0
        };
        let toward = (-Vector::from_array(light.direction)).normalized();
        let face = light.shape.and_then(|shape| {
            let rect = match (light.kind, shape.shape) {
                (LightKind::Directional, _) | (_, EmitterShape::Sphere) => return None,
                (_, EmitterShape::Rect) => true,
                (_, EmitterShape::Disc) => false,
            };
            let half = if rect {
                [shape.extent[0] * 0.5, shape.extent[1] * 0.5]
            } else {
                [size * 0.5, 0.0]
            };
            let area = if rect {
                4.0 * half[0] * half[1]
            } else {
                PI * half[0] * half[0]
            };
            // (as the painters' plan: a face of no area leaves the light a point)
            if area.is_nan() || area <= 0.0 || !area.is_finite() {
                return None;
            }
            let facing = Vector::from_array(light.direction).normalized();
            let frame = Frame::about_toward(facing, Vector::from_array(shape.up));
            Some(Face {
                rect,
                centre: Vector::from_array(light.position),
                facing,
                // (the frame's tangent is the up made square to the facing)
                up: frame.tangent,
                right: frame.bitangent,
                half,
                area,
            })
        });
        let (sphere_radius, cone_cosine) = match light.kind {
            LightKind::Directional if size > 0.0 => (None, Some((size * 0.5).min(PI / 2.0).cos())),
            LightKind::Point | LightKind::Spot if size > 0.0 && face.is_none() => {
                (Some(size * 0.5), None)
            }
            _ => (None, None),
        };
        SceneLight {
            light: light.clone(),
            sphere_radius,
            cone_cosine,
            face,
            toward,
        }
    }

    /// The radiance of a spot light's face seen from `point`: `π·C/area` times its cone and
    /// range window at its centre (its own shape is its inverse square), as the painters dim its
    /// image.
    fn face_radiance(&self, point: Vector, face: &Face) -> Vector {
        let distance_squared = (face.centre - point).length_squared().max(1e-4);
        self.colour() * (PI * self.shaping(point) * distance_squared / face.area)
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
            LightKind::Point | LightKind::Spot if self.face.is_some() => {
                let face = self.face.as_ref()?;
                let target = face.point(numbers);
                let toward = target - point;
                let distance = toward.length();
                if distance <= 0.0 {
                    return None;
                }
                let direction = toward / distance;
                let cosine = -direction.dot(face.facing);
                if cosine <= 1e-6 {
                    return None;
                }
                let radiance = self.face_radiance(point, face);
                if radiance.is_black() {
                    return None;
                }
                // (uniform over the face: its density in solid angle d² / (A cos))
                let pdf = distance * distance / (face.area * cosine);
                Some(LightSample {
                    direction,
                    distance,
                    weighted: radiance / pdf,
                    pdf,
                })
            }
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
        if let Some(face) = &self.face {
            let (distance, cosine) = face.hit(origin, direction)?;
            if distance >= far {
                return None;
            }
            return Some((
                distance,
                self.face_radiance(origin, face),
                distance * distance / (face.area * cosine),
            ));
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
    Hemispheric {
        sky: Vector,
        ground: Vector,
    },
    Harmonic([[f32; 3]; 9]),
    /// A captured map (`:environment`, ADR-892), drawn toward by its light.
    Map(Box<MapLight>),
}

/// A `mesh::Environment` with what drawing toward it by its light takes: each row's share of the
/// whole and each texel's of its row, as running sums (0 … 1, the last 1).
#[derive(Clone, Debug)]
pub struct MapLight {
    map: crate::host::gui::mesh::Environment,
    rows: Vec<f32>,
    columns: Vec<f32>,
    /// Each texel's share of the whole.
    shares: Vec<f32>,
    black: bool,
}

impl MapLight {
    fn new(map: &crate::host::gui::mesh::Environment) -> MapLight {
        let (width, height) = (map.width as usize, map.height as usize);
        // a texel's weight: its luminance (and a thousandth of the mean, so no texel the
        // bilinear read lights is never drawn) times the solid angle it stands for
        let luminance = |column: usize, row: usize| {
            Vector::from_array(map.texel(column as u32, row as u32)).luminance() * map.intensity
        };
        let mean = (0..height)
            .flat_map(|row| (0..width).map(move |column| (column, row)))
            .map(|(column, row)| luminance(column, row))
            .sum::<f32>()
            / (width * height) as f32;
        let mut weights = vec![0.0f32; width * height];
        for row in 0..height {
            let sine = (PI * (row as f32 + 0.5) / height as f32).sin();
            for column in 0..width {
                weights[row * width + column] = (luminance(column, row) + mean * 1e-3) * sine;
            }
        }
        let total: f32 = weights.iter().sum();
        let black = total.is_nan() || total <= 0.0 || map.intensity == 0.0;
        let shares: Vec<f32> = weights
            .iter()
            .map(|weight| if black { 0.0 } else { weight / total })
            .collect();
        let mut rows = Vec::with_capacity(height);
        let mut columns = Vec::with_capacity(width * height);
        let mut running = 0.0f32;
        for row in 0..height {
            let row_shares = &shares[row * width..(row + 1) * width];
            let row_total: f32 = row_shares.iter().sum();
            running += row_total;
            rows.push(running);
            let mut along = 0.0f32;
            for share in row_shares {
                along += if row_total > 0.0 {
                    share / row_total
                } else {
                    1.0 / width as f32
                };
                columns.push(along);
            }
        }
        MapLight {
            map: map.clone(),
            rows,
            columns,
            shares,
            black,
        }
    }

    /// A direction drawn toward the map's light, and its density over solid angle.
    fn sample(&self, numbers: [f32; 2]) -> (Vector, f32) {
        let (width, height) = (self.map.width as usize, self.map.height as usize);
        let first = |sums: &[f32], number: f32| {
            sums.partition_point(|sum| *sum <= number)
                .min(sums.len() - 1)
        };
        let row = first(&self.rows, numbers[0] * self.rows[height - 1]);
        let row_sums = &self.columns[row * width..(row + 1) * width];
        let column = first(row_sums, numbers[1] * row_sums[width - 1]);
        // (where within the texel: what each number leaves past the running sum it picked,
        // stretched to 0 … 1)
        let below = if row == 0 { 0.0 } else { self.rows[row - 1] };
        let first_left = ((numbers[0] * self.rows[height - 1] - below) / (self.rows[row] - below))
            .clamp(0.0, 1.0);
        let left = if column == 0 {
            0.0
        } else {
            row_sums[column - 1]
        };
        let second_left =
            ((numbers[1] * row_sums[width - 1] - left) / (row_sums[column] - left)).clamp(0.0, 1.0);
        let u = (column as f32 + first_left) / width as f32;
        let v = (row as f32 + second_left) / height as f32;
        let direction = Vector::from_array(
            self.map
                .to_world(crate::host::gui::mesh::Environment::map_direction(u, v)),
        );
        (direction, self.pdf(direction))
    }

    /// The density `sample` draws the world's unit `direction` with.
    fn pdf(&self, direction: Vector) -> f32 {
        let (width, height) = (self.map.width as usize, self.map.height as usize);
        let way = self.map.to_map(direction.to_array());
        let [u, v] = crate::host::gui::mesh::Environment::map_place(way);
        let column = ((u * width as f32) as usize).min(width - 1);
        let row = ((v * height as f32) as usize).min(height - 1);
        let sine = (PI * v).sin();
        if sine <= 0.0 {
            return 0.0;
        }
        // a texel's share spread evenly over its (u, v), whose solid angle is 2π² sin θ du dv
        self.shares[row * width + column] * (width * height) as f32 / (2.0 * PI * PI * sine)
    }
}

impl Environment {
    pub fn of(scene: &Scene) -> Environment {
        if let Some(map) = &scene.environment {
            return Environment::Map(Box::new(MapLight::new(map)));
        }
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
            Environment::Map(map) => map.black,
        }
    }

    /// The radiance arriving from unit direction `direction` (pointing away from the scene).
    pub fn radiance(&self, direction: Vector) -> Vector {
        match self {
            Environment::Hemispheric { sky, ground } => {
                ((*sky + *ground) * 0.5 + (*sky - *ground) * (0.75 * direction.y)).max(Vector::ZERO)
            }
            Environment::Map(map) => {
                Vector::from_array(map.map.radiance_from(direction.to_array()))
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

    /// What a camera ray that leaves the scene along the unit `direction` sees (ADR-893): a map
    /// with `:background` the radiance along a way drawn from a GGX lobe of that roughness about
    /// `direction` (its visible normals with the normal and the eye both along it, as the GPU's
    /// prefiltered levels gather, each way unweighed by its cosine), the map itself at 0; `None`
    /// for any other ambient, or a map without one: the scene's `:background` shows there.
    pub fn backdrop(&self, direction: Vector, numbers: [f32; 2]) -> Option<Vector> {
        let Environment::Map(map) = self else {
            return None;
        };
        let roughness = map.map.background?;
        let way = if roughness <= 0.0 {
            direction
        } else {
            let alpha = roughness.clamp(0.0, 1.0).powi(2);
            let frame = Frame::about(direction);
            super::microfacet::sample_ggx(alpha, Vector::new(0.0, 0.0, 1.0), numbers)
                .map_or(direction, |local| frame.to_world(local))
        };
        Some(Vector::from_array(map.map.radiance_from(way.to_array())))
    }

    /// A direction drawn toward it (uniformly over the sphere; a map by its light) and its
    /// density.
    pub fn sample(&self, numbers: [f32; 2]) -> (Vector, f32) {
        match self {
            Environment::Map(map) => map.sample(numbers),
            _ => (uniform_sphere(numbers), UNIFORM_SPHERE_PDF),
        }
    }

    /// The density `sample` draws the unit `direction` with.
    pub fn pdf(&self, direction: Vector) -> f32 {
        match self {
            Environment::Map(map) => map.pdf(direction),
            _ => UNIFORM_SPHERE_PDF,
        }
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
