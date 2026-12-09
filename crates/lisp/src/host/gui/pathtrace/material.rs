//! How a surface the ray met scatters light (ADR-886): the painters' fixed material model
//! (`mesh::Material`) read as BSDFs.
//!
//! An opaque surface is a layered BSDF, bottom up:
//! - a **diffuse** of the base colour, energy-conserving under the specular: `ρ (1 − E(μo))
//!   (1 − E(μi)) / π (1 − Ē)`, with `E` the specular's directional albedo and `Ē` its average
//!   (Kelemen and Szirmay-Kalos 2001, the form Kulla and Conty give): what the specular does not
//!   reflect is diffused, so a white surface in a white furnace gives back exactly its light. On
//!   `:skin` with a `:scatter` the diffuse is carried under the surface by the profile
//!   (`subsurface.rs`) and leaves elsewhere, by the same law;
//! - the **specular**, one GGX lobe of the roughness, or two (`:lobes`, skin's
//!   [`crate::host::gui::mesh::SKIN_LOBES`] by default) mixed, reflecting from
//!   `specular × 0.08` at normal incidence (ADR-793);
//! - over them a **coat** (`:coat [strength roughness]`, ADR-795), a GGX lobe from 0.02, and a
//!   cloth's **sheen** (`:sheen-cloth`, ADR-836), Charlie's; each takes from what reaches the
//!   layers below the share it reflects of the light leaving toward the eye, as the GPU's
//!   `sheen_kept` does (energy-conserving, not reciprocal).
//!
//! A `:strands` surface and a `:hair` card are fibres (`hair.rs`): a card's strands run along its
//! bitangent and the ray strikes one at a random place across it. An `:eye` is the painters' eye
//! (ADR-796): what is under the cornea read where the sight line bent at it meets the iris
//! ([`eye_seen`]), the specular about the cornea's normal, the diffuse about the iris's bowl, the
//! light on it bent and thinned on its way in ([`light_under_cornea`]). `:unlit` is light. Alpha
//! decides whether a ray stops at all: a `:cutout`'s (and an eye's) texels under its `cutoff` are
//! not there; a `:blend` surface stops a ray as often as its alpha, a `:hair` card as often as
//! its coverage (from half its `cutoff` to one and a half, as the painters count it).
//!
//! Not yet read (the painters' approximations of what a path tracer has of its own are left out
//! on purpose): the occlusion map and `:surroundings`/`:cavity` (bounced light is traced), contact
//! shadows, the skin table by curvature. Not yet read and wanted: the detail tile, the regions
//! map, wrinkles, the flush, a knit's cover, `:see-through`.

use super::hair::{HairBsdf, fibre_absorption_of, pigmented_colour};
use super::microfacet::{
    alpha_of, eval_ggx, eval_sheen, ggx_albedo, ggx_average_albedo, sample_ggx, sheen_albedo,
};
use super::prepare::{DrawShading, Hit, HitKind, Prepared};
use super::sampling::{
    UNIFORM_HEMISPHERE_PDF, cosine_hemisphere, cosine_hemisphere_pdf, uniform_hemisphere,
};
use super::subsurface::Profile;
use super::vector::{Frame, Vector};
use crate::host::gui::mesh::{
    COAT_F0, EyeFrame, Surface, UnderCornea, eye_seen, light_under_cornea, sample, sample_raw,
    srgb_to_linear,
};
use std::f32::consts::PI;

/// What a surface does with a ray that met it.
pub enum Scattering {
    /// Nothing is there (alpha): the ray goes on.
    PassThrough,
    /// An `:unlit` surface's light.
    Emit(Vector),
    Surface(Box<SurfaceBsdf>),
    Fibre(Box<FibreBsdf>),
}

/// Where a ray met a surface.
#[derive(Clone, Copy, Debug)]
pub struct Shading {
    pub point: Vector,
    /// The geometric normal, turned toward the side the ray came from.
    pub geometric: Vector,
}

/// An opaque surface's layers.
#[derive(Clone, Debug)]
pub struct SurfaceBsdf {
    /// The frame the specular, the coat and the sheen are written in.
    pub frame: Frame,
    /// The frame the diffuse is written in (an eye's iris bowl; elsewhere `frame`).
    pub diffuse_frame: Frame,
    pub albedo: Vector,
    pub f0: f32,
    /// Up to two specular lobes, `(roughness, weight)`.
    pub lobes: [(f32, f32); 2],
    pub coat: Option<(f32, f32)>,
    pub sheen: Option<(Vector, f32)>,
    /// The skin's profile: the diffuse goes under the surface.
    pub profile: Option<Profile>,
    /// What bends the light reaching an iris.
    pub under_cornea: Option<UnderCornea>,
    /// The light leaving a skin where its scattering brought it out: the diffuse alone, white
    /// (the profile gave the colour).
    pub exit: bool,
}

/// A fibre's BSDF and the frame it is written in.
#[derive(Clone, Debug)]
pub struct FibreBsdf {
    pub frame: [Vector; 3],
    pub bsdf: HairBsdf,
}

impl FibreBsdf {
    fn to_local(&self, world: Vector) -> Vector {
        Vector::new(
            world.dot(self.frame[0]),
            world.dot(self.frame[1]),
            world.dot(self.frame[2]),
        )
    }

    fn to_world(&self, local: Vector) -> Vector {
        self.frame[0] * local.x + self.frame[1] * local.y + self.frame[2] * local.z
    }

    pub fn eval(&self, outgoing: Vector, incoming: Vector) -> (Vector, f32) {
        self.bsdf
            .eval(self.to_local(outgoing), self.to_local(incoming))
    }

    pub fn sample(&self, outgoing: Vector, numbers: [f32; 4]) -> Option<Sampled> {
        let (incoming, value, pdf) = self.bsdf.sample(self.to_local(outgoing), numbers)?;
        Some(Sampled::Direction {
            incoming: self.to_world(incoming).normalized(),
            weight: value / pdf,
            pdf,
        })
    }
}

/// What a BSDF drew.
pub enum Sampled {
    /// A direction, its `f·cos / pdf` and density.
    Direction {
        incoming: Vector,
        weight: Vector,
        pdf: f32,
    },
    /// Into the skin: its weight, the probe's to come.
    Subsurface { weight: Vector },
}

/// The shares the lobes of a surface are drawn by from `outgoing`: coat, sheen, specular, diffuse.
struct LobeChoice {
    shares: [f32; 4],
    /// What the layers above leave of the light leaving toward the eye.
    kept: f32,
}

impl SurfaceBsdf {
    fn specular_albedo(&self, cosine: f32) -> f32 {
        self.lobes
            .iter()
            .map(|(roughness, weight)| weight * ggx_albedo(*roughness, self.f0, cosine))
            .sum()
    }

    fn specular_average(&self) -> f32 {
        self.lobes
            .iter()
            .map(|(roughness, weight)| weight * ggx_average_albedo(*roughness, self.f0))
            .sum()
    }

    fn choice(&self, outgoing_cosine: f32) -> LobeChoice {
        let coat = self.coat.map_or(0.0, |(strength, roughness)| {
            strength * ggx_albedo(roughness, COAT_F0, outgoing_cosine)
        });
        let sheen = self.sheen.map_or(0.0, |(colour, roughness)| {
            colour.largest() * sheen_albedo(roughness, outgoing_cosine)
        });
        let kept = ((1.0 - coat) * (1.0 - sheen)).clamp(0.0, 1.0);
        let specular_albedo = if self.exit {
            0.0
        } else {
            self.specular_albedo(outgoing_cosine)
        };
        let diffuse = kept * (1.0 - specular_albedo).max(0.0) * self.albedo.largest().max(0.05);
        let shares = if self.exit {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            [coat, sheen * (1.0 - coat), kept * specular_albedo, diffuse]
        };
        let total: f32 = shares.iter().sum();
        LobeChoice {
            shares: if total > 0.0 {
                shares.map(|share| share / total)
            } else {
                [0.0, 0.0, 0.0, 1.0]
            },
            kept,
        }
    }

    /// The diffuse's `f·cos` for directions in its frame (white; the caller multiplies the
    /// albedo), and the law's own cosine density.
    fn diffuse(&self, outgoing: Vector, incoming: Vector) -> (f32, f32) {
        let mut incoming = incoming;
        let mut thinned = 1.0;
        if let Some(under) = &self.under_cornea {
            // (an iris: the light bent at the cornea and thinned by what it reflects)
            let world = self.diffuse_frame.to_world(incoming);
            let (bent, share) = light_under_cornea(under, world.to_array());
            incoming = self
                .diffuse_frame
                .to_local(Vector::from_array(bent).normalized());
            thinned = share;
        }
        if outgoing.z <= 0.0 || incoming.z <= 0.0 {
            return (0.0, 0.0);
        }
        let specular_in = self.specular_albedo(incoming.z);
        // (at a skin's exit the light's way in already paid for the specular toward the eye)
        let specular_out = if self.exit {
            0.0
        } else {
            self.specular_albedo(outgoing.z)
        };
        let average = self.specular_average();
        let value = (1.0 - specular_out).max(0.0) * (1.0 - specular_in).max(0.0)
            / (PI * (1.0 - average).max(1e-4))
            * incoming.z
            * thinned;
        (value, cosine_hemisphere_pdf(incoming.z))
    }

    /// `f(o, i)·cos θi` and the density [`SurfaceBsdf::sample`] draws `incoming` with
    /// (world directions; `outgoing` toward where the ray came from).
    pub fn eval(&self, outgoing: Vector, incoming: Vector) -> (Vector, f32) {
        let local_out = self.frame.to_local(outgoing);
        let local_in = self.frame.to_local(incoming);
        let choice = self.choice(local_out.z);
        let mut value = Vector::ZERO;
        let mut pdf = 0.0f32;
        if !self.exit {
            if let Some((strength, roughness)) = self.coat {
                let (coat_value, coat_pdf) =
                    eval_ggx(alpha_of(roughness), COAT_F0, local_out, local_in);
                value += Vector::splat(strength * coat_value);
                pdf += choice.shares[0] * coat_pdf;
            }
            if let Some((colour, roughness)) = self.sheen {
                let sheen_value = eval_sheen(roughness, local_out, local_in);
                value += colour * sheen_value;
                if local_in.z > 0.0 {
                    pdf += choice.shares[1] * UNIFORM_HEMISPHERE_PDF;
                }
            }
            let mut specular = 0.0f32;
            let mut specular_pdf = 0.0f32;
            for (roughness, weight) in self.lobes {
                if weight <= 0.0 {
                    continue;
                }
                let (lobe_value, lobe_pdf) =
                    eval_ggx(alpha_of(roughness), self.f0, local_out, local_in);
                specular += weight * lobe_value;
                specular_pdf += weight * lobe_pdf;
            }
            value += Vector::splat(choice.kept * specular);
            pdf += choice.shares[2] * specular_pdf;
        }
        if self.profile.is_none() {
            let diffuse_out = self.diffuse_frame.to_local(outgoing);
            let diffuse_in = self.diffuse_frame.to_local(incoming);
            let (diffuse_value, diffuse_pdf) = self.diffuse(diffuse_out, diffuse_in);
            value += self.albedo * (choice.kept * diffuse_value);
            pdf += choice.shares[3] * diffuse_pdf;
        }
        (value, pdf)
    }

    /// Draw a direction (or the way under a skin) from `outgoing`; three numbers.
    pub fn sample(&self, outgoing: Vector, numbers: [f32; 3]) -> Option<Sampled> {
        let local_out = self.frame.to_local(outgoing);
        let choice = self.choice(local_out.z.max(0.0));
        let pick = numbers[0];
        let pair = [numbers[1], numbers[2]];
        let mut start = 0.0;
        let mut chosen = 3;
        for (lobe, share) in choice.shares.iter().enumerate() {
            if pick < start + share {
                chosen = lobe;
                break;
            }
            start += share;
        }
        // (the pick's place within its lobe's share, 0 … 1: a number of its own again)
        let within = if choice.shares[chosen] > 0.0 {
            ((pick - start) / choice.shares[chosen]).clamp(0.0, 0.999_999)
        } else {
            0.5
        };
        if chosen == 3 && self.profile.is_some() {
            // into the skin: what the layers above and the specular leave of the light leaving
            // toward the eye, over the share this choice was made by
            if local_out.z <= 0.0 || choice.shares[3] <= 0.0 {
                return None;
            }
            let entering = choice.kept * (1.0 - self.specular_albedo(local_out.z)).max(0.0);
            return Some(Sampled::Subsurface {
                weight: self.albedo * (entering / choice.shares[3]),
            });
        }
        let incoming = match chosen {
            0 => {
                let (_, roughness) = self.coat?;
                self.frame
                    .to_world(sample_ggx(alpha_of(roughness), local_out, pair)?)
            }
            1 => self.frame.to_world(uniform_hemisphere(pair)),
            2 => {
                // one of the specular lobes by its weight
                let total: f32 = self.lobes.iter().map(|(_, weight)| weight).sum();
                let roughness = if within * total < self.lobes[0].1 {
                    self.lobes[0].0
                } else {
                    self.lobes[1].0
                };
                self.frame
                    .to_world(sample_ggx(alpha_of(roughness), local_out, pair)?)
            }
            _ => self.diffuse_frame.to_world(cosine_hemisphere(pair)),
        };
        let incoming = incoming.normalized();
        let (value, pdf) = self.eval(outgoing, incoming);
        if pdf <= 0.0 || value.is_black() {
            return None;
        }
        Some(Sampled::Direction {
            incoming,
            weight: value / pdf,
            pdf,
        })
    }
}

/// The light leaving a skin where its scattering brought it out (`subsurface.rs`): the diffuse
/// law alone, about the exit's normal, under the same specular.
pub fn exit_bsdf(entry: &SurfaceBsdf, normal: Vector) -> SurfaceBsdf {
    let frame = Frame::about(normal);
    SurfaceBsdf {
        frame,
        diffuse_frame: frame,
        albedo: Vector::ONE,
        f0: entry.f0,
        lobes: entry.lobes,
        coat: None,
        sheen: None,
        profile: None,
        under_cornea: None,
        exit: true,
    }
}

/// The interpolated vertex data at a triangle hit.
struct Corners {
    point: Vector,
    normal: Vector,
    geometric: Vector,
    tangent: Vector,
    sign: f32,
    uv: [f32; 2],
    curvature: f32,
    eye: EyeFrame,
}

fn triangle_corners(prepared: &Prepared, index: u32, second: f32, third: f32) -> Corners {
    let triangle = prepared.triangles[index as usize];
    let first = 1.0 - second - third;
    let weights = [first, second, third];
    let vertices = triangle
        .corners
        .map(|corner| &prepared.vertices[corner as usize]);
    let blend3 = |read: &dyn Fn(&crate::host::gui::mesh::WorldVertex) -> [f32; 3]| {
        let mut out = Vector::ZERO;
        for (vertex, weight) in vertices.iter().zip(weights) {
            out += Vector::from_array(read(vertex)) * weight;
        }
        out
    };
    let corners = prepared.triangle_corners[index as usize];
    let geometric = (corners[1] - corners[0])
        .cross(corners[2] - corners[0])
        .normalized();
    let uv = [0, 1].map(|axis| {
        vertices
            .iter()
            .zip(weights)
            .map(|(vertex, weight)| vertex.uv[axis] * weight)
            .sum()
    });
    Corners {
        point: blend3(&|vertex| vertex.world),
        normal: blend3(&|vertex| vertex.normal).normalized(),
        geometric,
        tangent: blend3(&|vertex| [vertex.tangent[0], vertex.tangent[1], vertex.tangent[2]]),
        sign: if vertices[0].tangent[3] < 0.0 {
            -1.0
        } else {
            1.0
        },
        uv,
        curvature: vertices
            .iter()
            .zip(weights)
            .map(|(vertex, weight)| vertex.curvature * weight)
            .sum(),
        eye: EyeFrame {
            centre: blend3(&|vertex| vertex.eye.centre).to_array(),
            axis: blend3(&|vertex| vertex.eye.axis).to_array(),
            up: blend3(&|vertex| vertex.eye.up).to_array(),
            index: vertices
                .iter()
                .zip(weights)
                .map(|(vertex, weight)| vertex.eye.index * weight)
                .sum(),
        },
    }
}

/// The base colour (linear) and alpha of `draw` at `uv`.
fn base_colour(draw: &DrawShading, uv: [f32; 2]) -> (Vector, f32) {
    let texel = draw
        .base
        .as_ref()
        .map_or([1.0; 4], |texture| sample(texture, uv[0], uv[1]));
    let colour = draw.material.color;
    (
        Vector::new(
            srgb_to_linear(texel[0]) * colour[0],
            srgb_to_linear(texel[1]) * colour[1],
            srgb_to_linear(texel[2]) * colour[2],
        ),
        texel[3] * colour[3],
    )
}

/// How much of a ray a surface of `draw` with alpha `alpha` stops, 0 … 1.
fn opacity_of(draw: &DrawShading, alpha: f32) -> f32 {
    let material = &draw.material;
    match material.surface {
        Surface::Cutout | Surface::Eye => {
            if alpha < material.cutoff {
                0.0
            } else {
                1.0
            }
        }
        Surface::Blend => alpha.clamp(0.0, 1.0),
        Surface::Hair => {
            let cutoff = material.cutoff.max(1e-3);
            ((alpha - 0.5 * cutoff) / cutoff).clamp(0.0, 1.0)
        }
        Surface::Skin | Surface::Standard | Surface::Strands => 1.0,
    }
}

/// How much of a shadow ray the surface at `hit` stops, 0 … 1: none for a draw that casts no
/// shadow, its alpha's share for one drawn by alpha.
pub fn shadow_opacity(prepared: &Prepared, hit: &Hit) -> f32 {
    let draw = &prepared.draws[prepared.draw_of(hit) as usize];
    if !draw.material.cast_shadow {
        return 0.0;
    }
    match hit.kind {
        HitKind::Segment(..) => 1.0,
        HitKind::Triangle(index, triangle_hit) => {
            if matches!(
                draw.material.surface,
                Surface::Skin | Surface::Standard | Surface::Strands
            ) {
                return 1.0;
            }
            let triangle = prepared.triangles[index as usize];
            let weights = [
                1.0 - triangle_hit.second - triangle_hit.third,
                triangle_hit.second,
                triangle_hit.third,
            ];
            let uv = [0, 1].map(|axis| {
                triangle
                    .corners
                    .iter()
                    .zip(weights)
                    .map(|(corner, weight)| prepared.vertices[*corner as usize].uv[axis] * weight)
                    .sum::<f32>()
            });
            opacity_of(draw, base_colour(draw, uv).1)
        }
    }
}

/// How a surface scatters the ray along unit `direction` that met it at `hit`; `numbers` decide
/// stochastic alpha and where across a card's strand it struck.
pub fn scatter(
    prepared: &Prepared,
    hit: &Hit,
    origin: Vector,
    direction: Vector,
    numbers: [f32; 2],
) -> (Shading, Scattering) {
    let draw = &prepared.draws[prepared.draw_of(hit) as usize];
    let material = &draw.material;
    match hit.kind {
        HitKind::Segment(index, segment_hit) => {
            let segment = &prepared.segments[index as usize];
            let info = prepared.segment_info[index as usize];
            // (+x toward the root, ADR-913: pbrt's scale tilt leans R toward +x by 2α, and the
            // cuticle's scales, lying toward the tip, lean it toward the root. Taken as the
            // segment's points came, R leaned to whichever end the mesh's winding listed first;
            // turned, so is the place across the width, which the frame's +y measures)
            let toward_root = info.root_share[1] >= info.root_share[0];
            let axis = if toward_root {
                segment.points[1] - segment.points[0]
            } else {
                segment.points[0] - segment.points[1]
            };
            let across = if toward_root {
                segment_hit.across
            } else {
                -segment_hit.across
            };
            let axis = strand_direction(axis, info.directions, segment_hit.along);
            let frame = super::geometry::fibre_frame(axis, direction);
            let point = origin + direction * segment_hit.distance;
            let root_share =
                info.root_share[0] + (info.root_share[1] - info.root_share[0]) * segment_hit.along;
            let uv = [1.0, root_share];
            let (colour, _) = base_colour(draw, uv);
            let (colour, roughness, tilt) = fibre_look(draw, colour, info.strand, root_share);
            let absorption = fibre_absorption_of(colour, roughness, keeps_whole(draw));
            let shading = Shading {
                point,
                geometric: frame[2],
            };
            (
                shading,
                Scattering::Fibre(Box::new(FibreBsdf {
                    frame,
                    bsdf: HairBsdf::new(across, absorption, roughness, tilt),
                })),
            )
        }
        HitKind::Triangle(index, triangle_hit) => {
            let corners =
                triangle_corners(prepared, index, triangle_hit.second, triangle_hit.third);
            let facing = if corners.geometric.dot(direction) > 0.0 {
                -1.0
            } else {
                1.0
            };
            let geometric = corners.geometric * facing;
            // (the mesh's normal on the side the ray came from, whichever way the triangle winds)
            let mut normal = if corners.normal.dot(geometric) < 0.0 {
                -corners.normal
            } else {
                corners.normal
            };
            // (an interpolated normal turned away from the eye is laid back to the horizon)
            if normal.dot(direction) > 0.0 {
                normal = (normal - direction * normal.dot(direction)).normalized();
            }
            let shading = Shading {
                point: corners.point,
                geometric,
            };
            let (mut base, alpha) = base_colour(draw, corners.uv);
            let opacity = opacity_of(draw, alpha);
            if opacity < 1.0 && numbers[0] >= opacity {
                return (shading, Scattering::PassThrough);
            }
            if material.unlit {
                return (shading, Scattering::Emit(base));
            }
            // the normal map (ADR-786), in the painters' tangent frame
            if let Some(map) = &draw.normal {
                let texel = sample(map, corners.uv[0], corners.uv[1]);
                let local = Vector::new(
                    texel[0] * 2.0 - 1.0,
                    texel[1] * 2.0 - 1.0,
                    texel[2] * 2.0 - 1.0,
                );
                let tangent = corners.tangent.normalized();
                let bitangent = normal.cross(tangent);
                let mapped =
                    (tangent * local.x + bitangent * (corners.sign * local.y) + normal * local.z)
                        .normalized();
                if mapped.dot(direction) < 0.0 {
                    normal = mapped;
                }
            }
            if material.surface == Surface::Hair {
                // a card's strands run along its bitangent, its v
                let tangent = corners.tangent.normalized();
                let strand = normal.cross(tangent) * corners.sign;
                let frame = super::geometry::fibre_frame(strand, direction);
                let (colour, roughness, tilt) = fibre_look(draw, base, 0.5, corners.uv[1]);
                let absorption = fibre_absorption_of(colour, roughness, keeps_whole(draw));
                return (
                    shading,
                    Scattering::Fibre(Box::new(FibreBsdf {
                        frame,
                        bsdf: HairBsdf::new(numbers[1] * 2.0 - 1.0, absorption, roughness, tilt),
                    })),
                );
            }
            let mut frame = Frame::about_toward(normal, corners.tangent);
            let mut diffuse_frame = frame;
            let mut under_cornea = None;
            if let Some(optics) = material.eye_optics() {
                let view = -direction;
                let seen = eye_seen(
                    optics,
                    &corners.eye,
                    corners.point.to_array(),
                    view.to_array(),
                    corners.uv,
                    normal.to_array(),
                    corners.curvature,
                );
                let specular_normal = Vector::from_array(seen.normal).normalized();
                if seen.through {
                    let (under, _) = base_colour(draw, seen.uv);
                    base = under * ((1.0 - seen.pupil) * seen.limbus);
                    diffuse_frame = Frame::about(Vector::from_array(seen.iris_normal).normalized());
                    under_cornea = Some(UnderCornea {
                        axis: seen.axis,
                        ratio: 1.0 / optics.ior.max(1.0),
                    });
                } else {
                    base *= seen.limbus;
                    diffuse_frame = frame;
                }
                if specular_normal.dot(direction) < 0.0 {
                    frame = Frame::about(specular_normal);
                }
            }
            let lobes = material.lobes();
            let roughness = material.roughness;
            let mix = lobes[2].clamp(0.0, 1.0);
            let bsdf = SurfaceBsdf {
                frame,
                diffuse_frame,
                albedo: base.max(Vector::ZERO).min(Vector::ONE),
                f0: material.f0(),
                lobes: [
                    (roughness * lobes[0], mix),
                    (roughness * lobes[1], 1.0 - mix),
                ],
                coat: material
                    .coat
                    .filter(|coat| coat[0] > 0.0)
                    .map(|coat| (coat[0].clamp(0.0, 1.0), coat[1])),
                sheen: material
                    .sheen_cloth
                    .filter(|_| {
                        matches!(
                            material.surface,
                            Surface::Standard | Surface::Cutout | Surface::Blend
                        )
                    })
                    .filter(|sheen| sheen[3] > 0.0)
                    .map(|sheen| {
                        (
                            Vector::new(sheen[0], sheen[1], sheen[2]).max(Vector::ZERO),
                            sheen[3],
                        )
                    }),
                profile: draw.profile.clone(),
                under_cornea,
                exit: false,
            };
            (shading, Scattering::Surface(Box::new(bsdf)))
        }
    }
}

/// Whether a fibre keeps the whole absorption of its colour instead of its two melanins' fit:
/// a dyed one (ADR-918), and one with a melanin map, whose colour `pigmented_colour` made of its
/// melanins already, keeping what they cannot make (ADR-880, ADR-920). The shader's `shade`.
fn keeps_whole(draw: &DrawShading) -> bool {
    draw.material.dye_color.is_some() || draw.melanin.is_some()
}

/// A fibre's colour, roughness and scale tilt (ADR-813, ADR-825, ADR-880): a `:fibres` strand's
/// own lightness, darker toward its root, lighter over its last third, its melanin map's pigment
/// and roughness, its roughness and tilt varied by its own value, as the GPU's fragment shader
/// makes them; any other strand or card the material's own.
/// The direction a strand's piece is shaded along at `along` (0 … 1 from its first end): its
/// ends' posed directions blended, as the GPU interpolates its vertices' normals, in the sense of
/// `chord` (the piece turned toward the root). By the chord alone a strand of a few points a
/// wave's turn was a run of straight pieces, each lit whole or not at all, and the trace drew a
/// wave's highlight band as scattered glints (the trace against the GPU on womanblend's hair,
/// 2026-12-09).
pub(super) fn strand_direction(chord: Vector, directions: [Vector; 2], along: f32) -> Vector {
    let [start, end] = directions;
    let blended = start + (end - start) * along;
    if blended.length_squared() <= 1e-12 {
        return chord;
    }
    if blended.dot(chord) < 0.0 {
        -blended
    } else {
        blended
    }
}

fn fibre_look(
    draw: &DrawShading,
    base: Vector,
    strand: f32,
    root_share: f32,
) -> (Vector, f32, f32) {
    let material = &draw.material;
    let mut colour = base;
    let mut roughness = material.roughness;
    let mut tilt = material.fibre_cut[0];
    if material.fibres {
        let root = root_share.clamp(0.0, 1.0);
        let mut roughness_scale = 1.0f32;
        if let Some(map) = &draw.melanin {
            let texel = melanin_texel(map, strand, 1.0 - root);
            let dye = material.dye_color.map(Vector::from_array);
            colour = pigmented_colour(colour, texel, dye, material.roughness);
            roughness_scale = ((texel[3] * 255.0 - 128.0) / 64.0).exp2();
        }
        let spread = material.fibre_look[2];
        let darker_root = if draw.melanin.is_some() {
            1.0
        } else {
            1.0 + (0.75 - 1.0) * root * root
        };
        colour *= (1.0 - spread + 2.0 * spread * strand.rem_euclid(1.0)) * darker_root;
        let toward_tip = ((0.3333 - root) * 3.0).clamp(0.0, 1.0);
        let lightened = colour.map(|channel| channel.max(0.0).sqrt());
        colour = colour + (lightened - colour) * (material.fibre_look[3] * toward_tip);
        let roughness_spread = material.fibre_cut[1];
        let width_scale =
            1.0 - 0.5 * roughness_spread + roughness_spread * (strand * 7.13).rem_euclid(1.0);
        roughness = roughness * roughness_scale * width_scale.max(0.0).sqrt();
        tilt *= 1.0 + 0.4 * (strand.rem_euclid(1.0) - 0.5);
    }
    (
        colour.max(Vector::ZERO).min(Vector::ONE),
        roughness.clamp(0.01, 1.0),
        tilt,
    )
}

/// A melanin map's texel for a strand (ADR-880): its column the strand's own value's nearest, its
/// rows blended by `from_root` (0 the root … 1 the tip), raw — the shader's `melanin_texel`.
fn melanin_texel(
    map: &crate::host::gui::mesh::TextureRef,
    strand: f32,
    from_root: f32,
) -> [f32; 4] {
    if map.w == 0 || map.h == 0 {
        return [0.5, 0.5, 0.0, 0.5];
    }
    let column = ((strand.rem_euclid(1.0) * map.w as f32) as u32).min(map.w - 1);
    let across = (column as f32 + 0.5) / map.w as f32;
    let place = (from_root * map.h as f32 - 0.5).clamp(0.0, map.h as f32 - 1.0);
    let low = place.floor();
    let high = (low + 1.0).min(map.h as f32 - 1.0);
    let read = |row: f32| sample_raw(map, across, (row + 0.5) / map.h as f32);
    let (first, second) = (read(low), read(high));
    let share = place - low;
    std::array::from_fn(|channel| first[channel] + (second[channel] - first[channel]) * share)
}
