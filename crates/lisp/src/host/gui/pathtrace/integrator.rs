//! The light along a camera ray (ADR-886): a unidirectional path tracer with next-event
//! estimation, every light and the environment sampled at every vertex and their area lights'
//! samples weighted against the BSDF's by Veach's power heuristic (Veach and Guibas, "Optimally
//! Combining Sampling Techniques for Monte Carlo Rendering", 1995). A skin's light is carried to
//! where it leaves by its profile's probe (`subsurface.rs`) and the path goes on from there.
//! Russian roulette after a few bounces keeps it unbiased and finite.

use super::geometry::intersect_triangle;
use super::material::{
    FibreBsdf, Sampled, Scattering, SurfaceBsdf, exit_bsdf, scatter, shadow_opacity,
};
use super::prepare::{Hit, HitKind, Prepared, Primitive};
use super::sampling::{Random, power_heuristic};
use super::subsurface::{exit_density, probe};
use super::vector::{Frame, Vector};

/// The most surfaces a ray passes through (alpha) before it is taken as stopped.
const MOST_PASSES: u32 = 64;
/// The bounce from which a path may end by roulette.
const ROULETTE_FROM: u32 = 3;
/// A ray leaving a triangle starts this far off it along its normal, times the point's size
/// (with the triangle itself skipped as well).
const OFFSET_SCALE: f32 = 1e-6;
const OFFSET_LEAST: f32 = 1e-6;

/// A scattering vertex: where, which primitive, and its BSDF.
enum Bsdf<'b> {
    Surface(&'b SurfaceBsdf),
    Fibre(&'b FibreBsdf),
}

impl Bsdf<'_> {
    fn eval(&self, outgoing: Vector, incoming: Vector) -> (Vector, f32) {
        match self {
            Bsdf::Surface(bsdf) => bsdf.eval(outgoing, incoming),
            Bsdf::Fibre(bsdf) => bsdf.eval(outgoing, incoming),
        }
    }

    fn sample(&self, outgoing: Vector, random: &mut Random) -> Option<Sampled> {
        match self {
            Bsdf::Surface(bsdf) => {
                bsdf.sample(outgoing, [random.next(), random.next(), random.next()])
            }
            Bsdf::Fibre(bsdf) => bsdf.sample(
                outgoing,
                [random.next(), random.next(), random.next(), random.next()],
            ),
        }
    }
}

/// Where a ray leaving `point` toward `direction` starts, off the surface whose (viewer-side)
/// geometric normal is `geometric`: a fibre's rays start where they are (its segment is
/// skipped instead).
fn leave(point: Vector, geometric: Vector, direction: Vector, primitive: Primitive) -> Vector {
    match primitive {
        Primitive::Segment(_) => point,
        Primitive::Triangle(_) => {
            let size = point.x.abs().max(point.y.abs()).max(point.z.abs());
            let offset = OFFSET_LEAST + OFFSET_SCALE * size;
            let side = if direction.dot(geometric) >= 0.0 {
                1.0
            } else {
                -1.0
            };
            point + geometric * (offset * side)
        }
    }
}

/// How much light passes from `origin` along unit `direction` for `distance`: 1 unless a
/// surface stops it, less what alpha-drawn surfaces take.
fn transmittance(
    prepared: &Prepared,
    origin: Vector,
    direction: Vector,
    distance: f32,
    skip: Primitive,
) -> f32 {
    let mut passed = 1.0f32;
    let mut origin = origin;
    let mut remaining = distance;
    let mut skip = skip;
    for _ in 0..MOST_PASSES {
        let Some(hit) = prepared.intersect(origin, direction, remaining * 0.999_99, Some(skip))
        else {
            return passed;
        };
        let opacity = shadow_opacity(prepared, &hit);
        passed *= 1.0 - opacity;
        if passed <= 1e-4 {
            return 0.0;
        }
        origin += direction * hit.distance;
        remaining -= hit.distance;
        skip = hit.primitive();
    }
    0.0
}

/// The light arriving at a vertex directly from every light and the environment, times its
/// BSDF: `outgoing` toward where the ray came from.
fn direct_light(
    prepared: &Prepared,
    bsdf: &Bsdf,
    point: Vector,
    geometric: Vector,
    primitive: Primitive,
    outgoing: Vector,
    random: &mut Random,
) -> Vector {
    let mut out = Vector::ZERO;
    let surface = matches!(bsdf, Bsdf::Surface(_));
    let add =
        |direction: Vector, distance: f32, weighted: Vector, light_pdf: f32, out: &mut Vector| {
            // (a surface lets no light through from behind it; a fibre is lit from every side)
            if surface && direction.dot(geometric) <= 0.0 {
                return;
            }
            let (value, bsdf_pdf) = bsdf.eval(outgoing, direction);
            if value.is_black() {
                return;
            }
            let start = leave(point, geometric, direction, primitive);
            let passed = transmittance(prepared, start, direction, distance, primitive);
            if passed <= 0.0 {
                return;
            }
            let weight = if light_pdf > 0.0 {
                power_heuristic(light_pdf, bsdf_pdf)
            } else {
                1.0
            };
            *out += value * weighted * (passed * weight);
        };
    for light in &prepared.lights {
        if let Some(sample) = light.sample(point, random.pair()) {
            add(
                sample.direction,
                sample.distance,
                sample.weighted,
                sample.pdf,
                &mut out,
            );
        }
    }
    if !prepared.environment.is_black() {
        let (direction, pdf) = prepared.environment.sample(random.pair());
        let radiance = prepared.environment.radiance(direction);
        if !radiance.is_black() {
            add(direction, f32::INFINITY, radiance / pdf, pdf, &mut out);
        }
    }
    out
}

/// What a ray leaving the scene, or meeting an area light first, finds: the light a BSDF's
/// sample found, weighted against the light's own sampling. `far` is the surface's distance
/// (infinite when none).
fn found_light(
    prepared: &Prepared,
    origin: Vector,
    direction: Vector,
    far: f32,
    bsdf_pdf: f32,
) -> Option<(f32, Vector)> {
    let mut nearest: Option<(f32, Vector)> = None;
    for light in &prepared.lights {
        let bound = nearest.map_or(far, |(distance, _)| distance);
        if let Some((distance, radiance, light_pdf)) = light.hit(origin, direction, bound) {
            let weight = if bsdf_pdf > 0.0 {
                power_heuristic(bsdf_pdf, light_pdf)
            } else {
                1.0
            };
            nearest = Some((distance, radiance * weight));
        }
    }
    for emitter in &prepared.emitters {
        let bound = nearest.map_or(far, |(distance, _)| distance);
        if let Some((distance, radiance)) = emitter.hit(origin, direction, bound) {
            nearest = Some((distance, radiance));
        }
    }
    nearest
}

/// The normal the first surface along the ray from `origin` along unit `direction` is shaded
/// with (ADR-935): on through what lets the ray pass (alpha) as a sample's ray goes on, then the
/// normal its diffuse is lit about (a surface's `diffuse_frame`: its normal map's, an iris bowl's)
/// or, for a fibre or an unlit surface, the geometric normal turned toward the ray. None where
/// nothing is met. The alpha a sample decides by its own numbers is decided here by the middle
/// ones.
pub fn first_shading_normal(
    prepared: &Prepared,
    origin: Vector,
    direction: Vector,
) -> Option<Vector> {
    let mut origin = origin;
    let mut skip: Option<Primitive> = None;
    for _ in 0..=MOST_PASSES {
        let hit = prepared.intersect(origin, direction, f32::INFINITY, skip)?;
        let (shading, scattering) = scatter(prepared, &hit, origin, direction, [0.5, 0.5]);
        match scattering {
            Scattering::PassThrough => {
                origin += direction * hit.distance;
                skip = Some(hit.primitive());
            }
            Scattering::Surface(surface) => return Some(surface.diffuse_frame.normal),
            Scattering::Emit(_) | Scattering::Fibre(_) => return Some(shading.geometric),
        }
    }
    None
}

/// What a camera ray that has left the world shows of the `:distant` draws (ADR-856, ADR-943)
/// along unit `direction`: each met by the direction alone, as if from its own middle (the GPU
/// draws one about the eye, its translation unused), the last drawn over the rest (ADR-939), a
/// blended one's light or the ones beneath it by its alpha as at any surface. None where none
/// covers the direction: the environment's backdrop shows there.
fn distant_seen(prepared: &Prepared, direction: Vector, random: &mut Random) -> Option<Vector> {
    for layer in prepared.distant.iter().rev() {
        let mut found = None;
        let Some((distance, local)) =
            layer
                .hierarchy
                .closest(Vector::ZERO, direction, f32::INFINITY, |local, bound| {
                    let hit = intersect_triangle(
                        Vector::ZERO,
                        direction,
                        &prepared.triangle_corners[(layer.first + local) as usize],
                        0.0,
                        bound,
                    )?;
                    found = Some((local, hit));
                    Some(hit.distance)
                })
        else {
            continue;
        };
        let Some((_, triangle_hit)) = found.filter(|(met, _)| *met == local) else {
            continue;
        };
        let hit = Hit {
            distance,
            kind: HitKind::Triangle(layer.first + local, triangle_hit),
        };
        if let (_, Scattering::Emit(light)) =
            scatter(prepared, &hit, Vector::ZERO, direction, random.pair())
        {
            return Some(light);
        }
    }
    None
}

/// One sample's light along the ray from `origin` along unit `direction`, and whether it met
/// a surface (the picture's coverage).
pub fn trace(
    prepared: &Prepared,
    origin: Vector,
    direction: Vector,
    max_bounces: u32,
    random: &mut Random,
) -> (Vector, bool) {
    let mut radiance = Vector::ZERO;
    let mut throughput = Vector::ONE;
    let mut origin = origin;
    let mut direction = direction;
    let mut skip: Option<Primitive> = None;
    // the density the last bounce's direction was drawn with (0: a camera ray, which sees no
    // light, the painters drawing none)
    let mut bsdf_pdf = 0.0f32;
    let mut bounces = 0u32;
    let mut passes = 0u32;
    let mut covered = false;
    let mut probe_hits = Vec::new();
    loop {
        let hit = prepared.intersect(origin, direction, f32::INFINITY, skip);
        if bounces > 0 {
            let far = hit.as_ref().map_or(f32::INFINITY, |hit| hit.distance);
            if let Some((_, light)) = found_light(prepared, origin, direction, far, bsdf_pdf) {
                radiance += throughput * light;
                break;
            }
        }
        let Some(hit) = hit else {
            // (a camera ray: the `:distant` draws, ADR-943, and under them the environment
            // drawn where nothing is, ADR-893, cover its pixel)
            if bounces == 0 {
                if let Some(seen) = distant_seen(prepared, direction, random) {
                    radiance += throughput * seen;
                    covered = true;
                } else if let Some(seen) = prepared.environment.backdrop(direction, random.pair()) {
                    radiance += throughput * seen;
                    covered = true;
                }
            }
            if bounces > 0 {
                let environment = prepared.environment.radiance(direction);
                let weight = if bsdf_pdf > 0.0 {
                    power_heuristic(bsdf_pdf, prepared.environment.pdf(direction))
                } else {
                    1.0
                };
                radiance += throughput * environment * weight;
            }
            break;
        };
        let (shading, scattering) = scatter(prepared, &hit, origin, direction, random.pair());
        let primitive = hit.primitive();
        let bsdf_holder;
        let bsdf = match &scattering {
            Scattering::PassThrough => {
                passes += 1;
                if passes > MOST_PASSES {
                    break;
                }
                origin += direction * hit.distance;
                skip = Some(primitive);
                continue;
            }
            Scattering::Emit(light) => {
                covered |= bounces == 0;
                radiance += throughput * *light;
                break;
            }
            Scattering::Surface(surface) => Bsdf::Surface(surface),
            Scattering::Fibre(fibre) => Bsdf::Fibre(fibre),
        };
        covered |= bounces == 0;
        if bounces >= max_bounces {
            break;
        }
        let outgoing = -direction;
        let mut point = shading.point;
        let mut geometric = shading.geometric;
        let mut at = primitive;
        radiance +=
            throughput * direct_light(prepared, &bsdf, point, geometric, at, outgoing, random);
        let Some(sampled) = bsdf.sample(outgoing, random) else {
            break;
        };
        let (incoming, weight, pdf) = match sampled {
            Sampled::Direction {
                incoming,
                weight,
                pdf,
            } => (incoming, weight, pdf),
            Sampled::Subsurface { weight } => {
                let Bsdf::Surface(entry) = bsdf else {
                    break;
                };
                let Some((exit, exit_normal, exit_primitive, profile_weight)) =
                    find_exit(prepared, &hit, entry, point, random, &mut probe_hits)
                else {
                    break;
                };
                throughput *= weight * profile_weight;
                if throughput.is_black() || !throughput.is_finite() {
                    break;
                }
                // the light leaves there by the diffuse law, outward: lit directly, then on
                let facing = exit_normal;
                point = exit;
                geometric = facing;
                at = exit_primitive;
                bsdf_holder = exit_bsdf(entry, facing);
                let exit_view = facing;
                let leaving = Bsdf::Surface(&bsdf_holder);
                radiance += throughput
                    * direct_light(prepared, &leaving, point, geometric, at, exit_view, random);
                let Some(Sampled::Direction {
                    incoming,
                    weight,
                    pdf,
                }) = leaving.sample(exit_view, random)
                else {
                    break;
                };
                (incoming, weight, pdf)
            }
        };
        if matches!(scattering, Scattering::Surface(_)) && incoming.dot(geometric) <= 0.0 {
            break;
        }
        throughput *= weight;
        if throughput.is_black() || !throughput.is_finite() {
            break;
        }
        bsdf_pdf = pdf;
        origin = leave(point, geometric, incoming, at);
        direction = incoming;
        skip = Some(at);
        bounces += 1;
        if bounces >= ROULETTE_FROM {
            let survive = throughput.largest().min(0.95);
            if random.next() >= survive {
                break;
            }
            throughput *= 1.0 / survive;
        }
    }
    let radiance = if radiance.is_finite() {
        radiance.max(Vector::ZERO)
    } else {
        Vector::ZERO
    };
    (radiance, covered)
}

/// Where light entering a skin at `entry` (on `hit`'s draw) leaves: the exit point, its normal,
/// its triangle and the profile's weight `R(r) / pdf` (the albedo was the entry's), found by one
/// probe ray. None when the probe finds nothing.
fn find_exit(
    prepared: &Prepared,
    hit: &Hit,
    bsdf: &SurfaceBsdf,
    entry: Vector,
    random: &mut Random,
    found: &mut Vec<Hit>,
) -> Option<(Vector, Vector, Primitive, Vector)> {
    let profile = bsdf.profile.as_ref()?;
    let HitKind::Triangle(..) = hit.kind else {
        return None;
    };
    // (the probe's frame about the surface's own normal, its tangent the shading frame's)
    let frame = Frame::about_toward(bsdf.diffuse_frame.normal, bsdf.diffuse_frame.tangent);
    let numbers = [
        random.next(),
        random.next(),
        random.next(),
        random.next(),
        random.next(),
    ];
    let segment = probe(profile, entry, &frame, numbers)?;
    let draw = prepared.draw_of(hit);
    prepared.crossings(
        segment.origin,
        segment.direction,
        segment.length,
        draw,
        found,
    );
    if found.is_empty() {
        return None;
    }
    let chosen = found[((random.next() * found.len() as f32) as usize).min(found.len() - 1)];
    let count = found.len() as f32;
    let HitKind::Triangle(index, crossing) = chosen.kind else {
        return None;
    };
    let exit = segment.origin + segment.direction * chosen.distance;
    // (outward: the mesh's own normal there)
    let exit_normal = prepared.surface_normal(index, crossing.second, crossing.third);
    let density = exit_density(profile, entry, &frame, exit, exit_normal) / count;
    if density <= 0.0 {
        return None;
    }
    let radius = (exit - entry).length();
    let profile_weight = profile.radial(radius) / density;
    Some((
        exit,
        exit_normal,
        Primitive::Triangle(index),
        profile_weight,
    ))
}
