//! The path tracer's tests (ADR-886): its integrals against their closed forms, its hierarchy
//! against brute force, and whole renders in a white furnace. Every render here is tiny (at most
//! 32×32, a few samples), so the file runs in seconds.

use super::bvh::{Bounds, Bvh};
use super::geometry::{Segment, intersect_segment, intersect_triangle};
use super::hair::HairBsdf;
use super::microfacet::{
    alpha_of, distribution, eval_ggx, ggx_albedo, ggx_average_albedo, sample_ggx, smith_masking,
};
use super::sampling::{Random, hammersley, uniform_sphere};
use super::subsurface::Profile;
use super::vector::Vector;
use super::*;
use crate::host::gui::mesh::{Draw, Light, Material, MeshParts, Surface};
use std::f32::consts::PI;

fn bytes_of(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// A unit sphere about the origin, `rings` × `segments`, its normals outward.
fn sphere(rings: usize, segments: usize) -> Mesh {
    sphere_of_radius(1.0, rings, segments)
}

/// A sphere of `radius` about the origin, `rings` × `segments`, its normals outward (the GPU's
/// tests draw it too: a skin's curvature is read off its mesh, so a ball is made at its size).
pub(crate) fn sphere_of_radius(radius: f32, rings: usize, segments: usize) -> Mesh {
    let point = |ring: usize, segment: usize| {
        let polar = PI * ring as f32 / rings as f32;
        let around = std::f32::consts::TAU * segment as f32 / segments as f32;
        [
            polar.sin() * around.cos(),
            polar.cos(),
            polar.sin() * around.sin(),
        ]
    };
    let mut normals: Vec<f32> = Vec::new();
    for ring in 0..=rings {
        for segment in 0..=segments {
            normals.extend(point(ring, segment));
        }
    }
    let positions: Vec<f32> = normals.iter().map(|value| value * radius).collect();
    let at = |ring: usize, segment: usize| (ring * (segments + 1) + segment) as u32;
    let mut indices: Vec<u32> = Vec::new();
    for ring in 0..rings {
        for segment in 0..segments {
            // (counter-clockwise seen from outside, as the GPU's culling takes a front face; the
            // path tracer turns each face to its normals either way)
            indices.extend([
                at(ring, segment),
                at(ring + 1, segment + 1),
                at(ring + 1, segment),
            ]);
            indices.extend([
                at(ring, segment),
                at(ring, segment + 1),
                at(ring + 1, segment + 1),
            ]);
        }
    }
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices: indices
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect(),
        indices_wide: true,
        ..MeshParts::default()
    })
    .expect("a sphere")
}

/// A `side`×`side` scene looking down +z at the unit sphere through an orthographic camera
/// (world z −2 … 2 is depth 0 … 1, the sphere filling 0.6 of the picture), lit by `lights` and
/// a uniform surrounding radiance of `ambient` (`:ambient-sh`'s L00 alone, 2√π times it).
fn sphere_scene(side: f32, material: Material, lights: Vec<Light>, ambient: f32) -> Scene {
    Scene {
        x: 0.0,
        y: 0.0,
        w: side,
        h: side,
        view_proj: [
            0.6, 0.0, 0.0, 0.0, 0.0, 0.6, 0.0, 0.0, 0.0, 0.0, 0.25, 0.0, 0.0, 0.0, 0.5, 1.0,
        ],
        eye: [0.0, 0.0, -10.0],
        lights,
        ambient_sh: (ambient > 0.0).then(|| {
            let mut coefficients = [[0.0; 3]; 9];
            coefficients[0] = [2.0 * std::f32::consts::PI.sqrt() * ambient; 3];
            coefficients
        }),
        probes: None,
        environment: None,
        exposure: 1.0,
        tone: crate::host::gui::mesh::Tone::AcesLuminance,
        physical_camera: None,
        auto_exposure: None,
        film_grain: None,
        chromatic_aberration: None,
        vignette: None,
        lens_flare: None,
        local_exposure: None,
        bloom: None,
        finish: None,
        show: 0,
        accumulate: 1,
        cut: false,
        subsurface: false,
        ambient_occlusion: None,
        gtao: None,
        contact_shadows: None,
        ssr: None,
        ssgi: None,
        fog: None,
        depth_of_field: None,
        motion_blur: None,
        keep_off: Vec::new(),
        temporal: false,
        temporal_scale: 1.0,
        skin_shadows: crate::host::gui::mesh::SkinShadows::default(),
        emitters: Vec::new(),
        background: [0.0, 0.0, 0.0, 0.0],
        palettes: vec![],
        contacts: Vec::new(),
        contact_drags: Vec::new(),
        contact_skips: Vec::new(),
        contact_garments: Vec::new(),
        contact_onlys: Vec::new(),
        contact_withins: Vec::new(),
        contact_owners: Vec::new(),
        contact_squashes: Vec::new(),
        cords: Vec::new(),
        draws: vec![Draw {
            mesh: 1,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: Vec::new(),
            material,
            loose: None,
        }],
    }
}

/// `scene` rendered with `samples` samples over the sphere mesh: its picture.
fn render_sphere(scene: &Scene, samples: u32) -> Picture {
    // (fine enough that its facets' normals stray little from the smooth ones: where they part,
    // a direction above the smooth normal but below the facet is lost)
    let mesh = Arc::new(sphere(64, 128));
    let settings = Settings {
        seed: 7,
        max_bounces: 8,
        threads: 2,
    };
    render(scene, &|_| Some(mesh.clone()), &|_| None, samples, settings)
        .expect("an invertible camera")
        .0
}

/// The mean light of the pixels wholly on the sphere, and the farthest any of them is from 1.
fn covered_light(picture: &Picture) -> (f32, f32, usize) {
    let mut sum = 0.0f32;
    let mut worst = 0.0f32;
    let mut count = 0;
    for (light, coverage) in picture.light.iter().zip(&picture.coverage) {
        if *coverage < 1.0 {
            continue;
        }
        for channel in light {
            sum += channel;
            worst = worst.max((channel - 1.0).abs());
        }
        count += 1;
    }
    (sum / (3 * count.max(1)) as f32, worst, count)
}

#[test]
fn a_white_diffuse_sphere_in_a_white_furnace_comes_out_white() {
    // a matte white sphere (no specular) in a uniform white surrounding and no light: every
    // point sees the furnace's radiance of 1 over its whole hemisphere and reflects all of it
    let material = Material {
        specular: 0.0,
        roughness: 1.0,
        ..Material::default()
    };
    let picture = render_sphere(&sphere_scene(32.0, material, Vec::new(), 1.0), 32);
    let (mean, worst, count) = covered_light(&picture);
    assert!(count > 200, "the sphere covers {count} pixels");
    // (about 8000 samples in all: the mean is within a percent; one pixel's 32 within a fifth)
    assert!((mean - 1.0).abs() < 0.01, "the furnace's mean is {mean}");
    assert!(worst < 0.2, "a pixel is {worst} from 1");
}

/// A `width` × `width / 2` `:environment` whose texel along the map-frame way `way` holds
/// `radiance(way)` (grey).
fn environment_of(
    width: u32,
    rotation: f32,
    radiance: impl Fn([f32; 3]) -> f32,
) -> crate::host::gui::mesh::Environment {
    use crate::host::gui::mesh::Environment;
    let height = width / 2;
    let texels: Vec<f32> = (0..height)
        .flat_map(|row| (0..width).map(move |column| (column, row)))
        .flat_map(|(column, row)| {
            [radiance(Environment::map_direction(
                (column as f32 + 0.5) / width as f32,
                (row as f32 + 0.5) / height as f32,
            )); 3]
        })
        .collect();
    Environment {
        width,
        height,
        digest: *blake3::hash(&bytes_of(&texels)).as_bytes(),
        radiance: Arc::from(texels),
        intensity: 1.0,
        rotation,
        background: None,
    }
}

#[test]
fn a_white_diffuse_sphere_in_a_white_environment_comes_out_white() {
    // ADR-892: the furnace again, its light a 64 × 32 `:environment` of radiance 1 drawn toward
    // by its light in place of the uniform `:ambient-sh`
    let material = Material {
        specular: 0.0,
        roughness: 1.0,
        ..Material::default()
    };
    let mut scene = sphere_scene(32.0, material, Vec::new(), 0.0);
    scene.environment = Some(environment_of(64, 0.7, |_| 1.0));
    let picture = render_sphere(&scene, 32);
    let (mean, worst, count) = covered_light(&picture);
    assert!(count > 200, "the sphere covers {count} pixels");
    assert!((mean - 1.0).abs() < 0.01, "the furnace's mean is {mean}");
    assert!(worst < 0.2, "a pixel is {worst} from 1");
}

#[test]
fn a_camera_ray_that_leaves_the_scene_sees_the_environment_only_with_its_background() {
    // ADR-893: the sphere's orthographic camera looks along +z; where its rays miss the sphere
    // (the picture's corner) a map brightest along +z is seen, covering the pixel, as
    // `radiance_from` reads it with `:background 0`, blurred by the roughest lobe at 1, and not at
    // all without the key (the scene's background shows there)
    let corner = |background: Option<f32>| {
        let mut scene = sphere_scene(16.0, Material::default(), Vec::new(), 0.0);
        let mut map = environment_of(64, 0.0, |way| 0.1 + 0.8 * way[2].max(0.0).powi(4));
        map.background = background;
        let ahead = map.radiance_from([0.0, 0.0, 1.0])[0];
        scene.environment = Some(map);
        let picture = render_sphere(&scene, 64);
        (picture.light[0][0], picture.coverage[0], ahead)
    };
    let (sharp, sharp_coverage, ahead) = corner(Some(0.0));
    assert_eq!(sharp_coverage, 1.0);
    assert!((sharp - ahead).abs() < 1e-4, "{sharp}, not {ahead}");
    assert!(ahead > 0.8, "the map's peak is {ahead}");
    let (blurred, blurred_coverage, _) = corner(Some(1.0));
    assert_eq!(blurred_coverage, 1.0);
    assert!(
        blurred > 0.1 && blurred < ahead - 0.1,
        "blurred {blurred} from {ahead}"
    );
    let (none, none_coverage, _) = corner(None);
    assert_eq!((none, none_coverage), (0.0, 0.0));
}

#[test]
fn an_environment_is_drawn_toward_by_its_light_with_the_density_it_gives() {
    // ADR-892: a map dim but for a bright patch, turned: each direction drawn has the density
    // `pdf` gives it, the density integrates to 1 over the sphere, and the light over the
    // density drawn that way averages to the map's whole light (its texels by their solid
    // angles), far nearer than drawing uniformly does with as many samples
    use super::lights::Environment as Light;
    let patch = [0.6f32, 0.64, -0.48];
    let map = environment_of(64, 1.3, |way| {
        let along = way[0] * patch[0] + way[1] * patch[1] + way[2] * patch[2];
        0.02 + 40.0 * along.max(0.0).powi(16)
    });
    let mut whole = 0.0f64;
    for row in 0..map.height {
        let v = (row as f32 + 0.5) / map.height as f32;
        let angle =
            (std::f32::consts::TAU / map.width as f32) * (PI / map.height as f32) * (PI * v).sin();
        for column in 0..map.width {
            whole += f64::from(map.texel(column, row)[0] * angle);
        }
    }
    let mut scene = sphere_scene(8.0, Material::default(), Vec::new(), 0.0);
    scene.environment = Some(map);
    let light = Light::of(&scene);
    let mut random = Random::new(3, 0);
    let count = 20_000;
    let (mut drawn_sum, mut uniform_sum, mut density_sum) = (0.0f64, 0.0f64, 0.0f64);
    for _ in 0..count {
        let (direction, pdf) = light.sample(random.pair());
        assert!(
            (pdf - light.pdf(direction)).abs() <= 1e-3 * pdf.max(1.0),
            "drawn with {pdf}, `pdf` says {}",
            light.pdf(direction)
        );
        drawn_sum += f64::from(light.radiance(direction)[0] / pdf);
        let uniform = uniform_sphere(random.pair());
        uniform_sum += f64::from(light.radiance(uniform)[0] * 4.0 * PI);
        density_sum += f64::from(light.pdf(uniform) * 4.0 * PI);
    }
    let drawn = drawn_sum / f64::from(count);
    let uniform = uniform_sum / f64::from(count);
    let density = density_sum / f64::from(count);
    assert!(
        (density - 1.0).abs() < 0.05,
        "the density integrates to {density}"
    );
    assert!(
        (drawn - whole).abs() < 0.01 * whole,
        "drawn by its light {drawn}, the whole {whole}"
    );
    eprintln!("the whole {whole}: by its light {drawn}, uniformly {uniform}");
}

#[test]
fn a_glossy_white_sphere_in_a_white_furnace_comes_out_white_too() {
    // the painters' default specular (F0 0.04) over the energy-conserving diffuse, at a middling
    // and a rough roughness: what the specular does not reflect the diffuse does, so a white
    // surface loses nothing and gains nothing
    for roughness in [0.3, 0.8] {
        let material = Material {
            roughness,
            ..Material::default()
        };
        let picture = render_sphere(&sphere_scene(24.0, material, Vec::new(), 1.0), 8);
        let (mean, _, count) = covered_light(&picture);
        assert!(count > 100);
        assert!(
            (mean - 1.0).abs() < 0.02,
            "at roughness {roughness} the furnace's mean is {mean}"
        );
    }
}

#[test]
fn a_white_skin_sphere_in_a_white_furnace_comes_out_white() {
    // the skin's diffuse carried under the surface by the profile (a sphere a metre across, so
    // the probes find the surface again): its albedo is still all it gives back
    let material = Material {
        surface: Surface::Skin,
        specular: 0.0,
        roughness: 1.0,
        scatter: Some(50.0),
        ..Material::default()
    };
    let picture = render_sphere(&sphere_scene(16.0, material, Vec::new(), 1.0), 16);
    let (mean, _, count) = covered_light(&picture);
    assert!(count > 40);
    assert!(
        (mean - 1.0).abs() < 0.05,
        "the skin furnace's mean is {mean}"
    );
}

#[test]
fn a_distant_draw_is_seen_round_the_eye_and_lights_and_hides_nothing_in_the_world() {
    // ADR-943: the white sphere, lit by nothing, and a `:distant` unlit sphere a fifth its size
    // whose model sets it between the camera and the white one. The GPU draws a distant draw about
    // the eye, its translation unused, behind every solid; so must the tracer: the middle pixel
    // shows the white sphere, dark, neither hidden nor lit by the distant one (before, the tracer
    // placed it in the world, where it covered the middle and lit what was near it, as the café's
    // sun card 1 m from its floor lit its floor); the corner, where the rays leave the world,
    // shows the distant sphere's light, covered.
    let glow = [0.3, 0.6, 0.9];
    let white = Material {
        specular: 0.0,
        roughness: 1.0,
        ..Material::default()
    };
    let mut scene = sphere_scene(16.0, white, Vec::new(), 0.0);
    let distant = Material {
        unlit: true,
        distant: true,
        color: [glow[0], glow[1], glow[2], 1.0],
        ..Material::default()
    };
    scene.draws.push(Draw {
        mesh: 1,
        model: [
            0.2, 0.0, 0.0, 0.0, 0.0, 0.2, 0.0, 0.0, 0.0, 0.0, 0.2, 0.0, 0.0, 0.0, -1.5, 1.0,
        ],
        palette: None,
        morphs: Vec::new(),
        material: distant,
        loose: None,
    });
    let picture = render_sphere(&scene, 16);
    let middle = picture.light[8 * 16 + 8];
    assert_eq!(picture.coverage[8 * 16 + 8], 1.0);
    assert!(
        middle.iter().all(|channel| *channel < 1e-3),
        "the white sphere shows {middle:?}: the distant one hid it or lit it"
    );
    let corner = picture.light[0];
    assert_eq!(picture.coverage[0], 1.0);
    for (channel, wanted) in corner.iter().zip(glow) {
        assert!(
            (channel - wanted).abs() < 1e-3,
            "the corner shows {corner:?}"
        );
    }
}

#[test]
fn a_directional_light_lights_a_white_card_square_to_it_by_its_colour() {
    // ADR-786: no 1/π on the diffuse, so a white matte surface facing a directional light of
    // colour C shows C. The sphere's middle faces the camera (−z); the light travels +z.
    let material = Material {
        specular: 0.0,
        roughness: 1.0,
        ..Material::default()
    };
    let light = Light::directional([0.0, 0.0, 1.0], [0.5, 0.5, 0.5]);
    let picture = render_sphere(&sphere_scene(17.0, material, vec![light], 0.0), 4);
    let middle = &picture.light[8 * 17 + 8];
    // (the middle pixel's normal is within a few degrees of the light)
    assert!(
        (middle[0] - 0.5).abs() < 0.02,
        "the middle shows {middle:?}"
    );
}

/// The form factor from a point to a rectangle `2 half_width × 2 half_height` parallel to it,
/// `height` above it, its middle straight over the point: four rectangles with a corner over it
/// (Howell's catalogue, configuration B-3).
fn form_factor_under_a_rectangle(half_width: f32, half_height: f32, height: f32) -> f32 {
    let (across, along) = (half_width / height, half_height / height);
    let corner = (across / (1.0 + across * across).sqrt()
        * (along / (1.0 + across * across).sqrt()).atan()
        + along / (1.0 + along * along).sqrt() * (across / (1.0 + along * along).sqrt()).atan())
        / (2.0 * PI);
    4.0 * corner
}

#[test]
fn a_rect_spot_lights_a_white_card_by_its_form_factor_not_as_a_point() {
    // ADR-896: a spot shaped `:rect` 1 m square, half a metre off the sphere's middle and facing
    // it, is that rectangle of radiance π·C/area: a white matte card there shows π·C·F/area, F the
    // rectangle's form factor (0.554: 1.741 C), not the C/d² of a point (4 C); a `:disc` of the
    // same area a little more (its edge nearer the middle than the square's corners)
    let material = Material {
        specular: 0.0,
        roughness: 1.0,
        ..Material::default()
    };
    let colour = 0.25f32;
    let shaped = |shape: crate::host::gui::mesh::EmitterShape| {
        let mut light = Light::spot(
            [0.0, 0.0, -1.5],
            [0.0, 0.0, 1.0],
            [colour; 3],
            0.0,
            [80.0f32.to_radians(), 89.0f32.to_radians()],
        );
        light.size = 2.0 / PI.sqrt();
        light.shape = Some(crate::host::gui::mesh::LightShape {
            shape,
            extent: [1.0, 1.0],
            up: [0.0, 1.0, 0.0],
        });
        light
    };
    let middle = |light: Light| {
        let picture = render_sphere(&sphere_scene(17.0, material.clone(), vec![light], 0.0), 256);
        picture.light[8 * 17 + 8][0]
    };
    let rect = middle(shaped(crate::host::gui::mesh::EmitterShape::Rect));
    let foretold = PI * colour * form_factor_under_a_rectangle(0.5, 0.5, 0.5);
    assert!(
        (rect - foretold).abs() < 0.03 * foretold,
        "the rect lights the card {rect}, its form factor says {foretold}"
    );
    let disc = middle(shaped(crate::host::gui::mesh::EmitterShape::Disc));
    // (a disc of radius r at height h: π·C·r²/(r² + h²) / (π r²) = C / (r² + h²))
    let disc_foretold = colour / (1.0 / PI + 0.25);
    assert!(
        (disc - disc_foretold).abs() < 0.03 * disc_foretold,
        "the disc lights the card {disc}, its form factor says {disc_foretold}"
    );
}

#[test]
fn ggx_normals_project_to_one_and_their_visible_ones_too() {
    // ∫ D(h) cos θh dω = 1 (the distribution is normalised), and for any view the visible normals
    // integrate to one: ∫ G1(o) D(h) max(0, o·h) / cos θo dω = 1 (Heitz 2014's weak white
    // furnace); both by quadrature over the hemisphere
    let count = 1 << 18;
    for roughness in [0.1f32, 0.3, 0.6, 1.0] {
        let alpha = alpha_of(roughness);
        let mut projected = 0.0f64;
        let views = [0.95f32, 0.5, 0.15];
        let mut visible = [0.0f64; 3];
        for index in 0..count {
            // (uniform in cos θ ∈ [0, 1] warped toward the pole for sharp lobes: θ = (π/2) u²)
            let [first, second] = hammersley(index, count);
            let theta = 0.5 * PI * first * first;
            let jacobian = 0.5 * PI * 2.0 * first * theta.sin() * 2.0 * PI;
            let phi = 2.0 * PI * second;
            let half = Vector::new(
                theta.sin() * phi.cos(),
                theta.sin() * phi.sin(),
                theta.cos(),
            );
            let density = distribution(alpha, half);
            projected += f64::from(density * half.z * jacobian);
            for (slot, cosine) in visible.iter_mut().zip(views) {
                let outgoing = Vector::new((1.0 - cosine * cosine).sqrt(), 0.0, cosine);
                *slot += f64::from(
                    smith_masking(alpha, outgoing) * density * outgoing.dot(half).max(0.0) / cosine
                        * jacobian,
                );
            }
        }
        let projected = projected / f64::from(count);
        assert!(
            (projected - 1.0).abs() < 0.01,
            "α {alpha}: ∫D cos = {projected}"
        );
        for (total, cosine) in visible.iter().zip(views) {
            let total = total / f64::from(count);
            assert!(
                (total - 1.0).abs() < 0.01,
                "α {alpha}, cos θo {cosine}: the visible normals integrate to {total}"
            );
        }
    }
}

#[test]
fn a_white_ggx_lobe_reflects_at_most_its_light_and_its_table_agrees_with_its_samples() {
    // a white furnace for the specular alone (F0 = 1): ∫ f cos dω ≤ 1, all of it for a smooth
    // lobe (the single-scattering loss only appears with roughness), and the tabulated albedo
    // equal to an independent estimate by the lobe's own sampling
    let mut random = Random::new(3, 0);
    for roughness in [0.05f32, 0.4, 0.9] {
        for cosine in [0.9f32, 0.4, 0.1] {
            let outgoing = Vector::new((1.0 - cosine * cosine).sqrt(), 0.0, cosine);
            let count = 20_000;
            let mut sum = 0.0f64;
            for _ in 0..count {
                if let Some(incoming) = sample_ggx(alpha_of(roughness), outgoing, random.pair()) {
                    let (value, pdf) = eval_ggx(alpha_of(roughness), 1.0, outgoing, incoming);
                    if pdf > 0.0 {
                        sum += f64::from(value / pdf);
                    }
                }
            }
            let estimate = (sum / f64::from(count)) as f32;
            let table = ggx_albedo(roughness, 1.0, cosine);
            assert!(
                estimate <= 1.0 + 1e-3,
                "r {roughness}, μ {cosine}: {estimate}"
            );
            assert!(
                (estimate - table).abs() < 0.02,
                "r {roughness}, μ {cosine}: sampled {estimate}, tabulated {table}"
            );
            if roughness < 0.1 {
                assert!(estimate > 0.97, "a smooth white lobe reflects {estimate}");
            }
        }
        let average = ggx_average_albedo(roughness, 1.0);
        assert!(
            average > 0.5 && average <= 1.0 + 1e-3,
            "the average is {average}"
        );
    }
}

#[test]
fn a_fibre_that_absorbs_nothing_scatters_all_its_light() {
    // pbrt's hair white furnace: with no absorption the fibre's paths together carry all the
    // light, `∫ f |cos| dω = 1` over the sphere, for any direction and roughness (that its
    // sampling agrees with its density is the next test's)
    let mut random = Random::new(11, 0);
    for roughness in [0.2f32, 0.5, 0.9] {
        for _ in 0..4 {
            let outgoing = uniform_sphere(random.pair());
            let bsdf = HairBsdf::new(random.next() * 2.0 - 1.0, Vector::ZERO, roughness, 0.035);
            // (by its own sampling: a uniform estimate of a narrow lobe is too noisy to pin)
            let count = 40_000;
            let mut sum = 0.0f64;
            for _ in 0..count {
                let numbers = [random.next(), random.next(), random.next(), random.next()];
                if let Some((_, value, pdf)) = bsdf.sample(outgoing, numbers) {
                    sum += f64::from(value.luminance() / pdf);
                }
            }
            let total = sum / f64::from(count);
            assert!(
                (total - 1.0).abs() < 0.05,
                "roughness {roughness}: the fibre scatters {total}"
            );
        }
    }
}

#[test]
fn a_fibres_samples_agree_with_its_density() {
    // its importance sampling against its own evaluation: the mean of f / pdf over its samples
    // is the uniform estimate of ∫ f |cos| dω
    let mut random = Random::new(5, 0);
    let bsdf = HairBsdf::new(0.3, Vector::new(0.4, 0.8, 1.6), 0.4, 0.035);
    let outgoing = Vector::new(0.3, 0.5, 0.81).normalized();
    let count = 40_000;
    let (mut sampled, mut uniform) = (Vector::ZERO, Vector::ZERO);
    for _ in 0..count {
        if let Some((_, value, pdf)) = bsdf.sample(
            outgoing,
            [random.next(), random.next(), random.next(), random.next()],
        ) {
            sampled += value / pdf;
        }
        let incoming = uniform_sphere(random.pair());
        uniform += bsdf.eval(outgoing, incoming).0 * (4.0 * PI);
    }
    let (sampled, uniform) = (sampled / count as f32, uniform / count as f32);
    for channel in 0..3 {
        assert!(
            (sampled[channel] - uniform[channel]).abs() < 0.05 * uniform[channel].max(0.05),
            "sampled {sampled:?}, uniform {uniform:?}"
        );
    }
}

#[test]
fn the_skin_profile_gives_back_one_a_channel() {
    // ∫ R(r) 2πr dr = 1 a channel: the profile only moves the light (ADR-794)
    let profile = Profile::new(1.0);
    let steps = 20_000;
    let step = profile.reach / steps as f32;
    let mut total = Vector::ZERO;
    for index in 0..steps {
        let radius = (index as f32 + 0.5) * step;
        total += profile.radial(radius) * (2.0 * PI * radius * step);
    }
    for channel in 0..3 {
        assert!(
            (total[channel] - 1.0).abs() < 0.01,
            "the profile gives back {total:?}"
        );
    }
}

#[test]
fn the_hierarchy_finds_what_brute_force_finds() {
    // a thousand random triangles and two hundred random strand segments, a thousand random rays:
    // the nearest hit through each hierarchy is the nearest by testing every primitive
    let mut random = Random::new(1, 0);
    let point = |random: &mut Random| {
        Vector::new(random.next(), random.next(), random.next()) * 4.0 - Vector::splat(2.0)
    };
    let triangles: Vec<[Vector; 3]> = (0..1000)
        .map(|_| {
            let centre = point(&mut random);
            let mut corner = || {
                centre
                    + (Vector::new(random.next(), random.next(), random.next())
                        - Vector::splat(0.5))
                        * 0.6
            };
            [corner(), corner(), corner()]
        })
        .collect();
    let segments: Vec<Segment> = (0..200)
        .map(|_| {
            let start = point(&mut random);
            let end = start
                + (Vector::new(random.next(), random.next(), random.next()) - Vector::splat(0.5))
                    * 0.5;
            Segment {
                points: [start, end],
                radii: [0.02 + 0.02 * random.next(), 0.01],
            }
        })
        .collect();
    let triangle_bounds: Vec<Bounds> = triangles
        .iter()
        .map(|corners| {
            corners
                .iter()
                .fold(Bounds::EMPTY, |bounds, corner| bounds.grow(*corner))
        })
        .collect();
    let segment_bounds: Vec<Bounds> = segments
        .iter()
        .map(|segment| {
            Bounds::of_point(segment.points[0])
                .padded(segment.radii[0])
                .union(Bounds::of_point(segment.points[1]).padded(segment.radii[1]))
        })
        .collect();
    let triangle_hierarchy = Bvh::build(&triangle_bounds);
    let segment_hierarchy = Bvh::build(&segment_bounds);
    assert!(triangle_hierarchy.nodes.len() > 100);
    let (mut triangle_hits, mut segment_hits) = (0, 0);
    for _ in 0..1000 {
        let origin = point(&mut random) * 1.5;
        let direction = (point(&mut random) - origin).normalized();
        let brute_triangle = triangles
            .iter()
            .enumerate()
            .filter_map(|(index, corners)| {
                intersect_triangle(origin, direction, corners, 0.0, f32::INFINITY)
                    .map(|hit| (hit.distance, index as u32))
            })
            .min_by(|left, right| left.0.total_cmp(&right.0));
        let through = triangle_hierarchy.closest(origin, direction, f32::INFINITY, |index, far| {
            intersect_triangle(origin, direction, &triangles[index as usize], 0.0, far)
                .map(|hit| hit.distance)
        });
        assert_eq!(through, brute_triangle);
        triangle_hits += usize::from(through.is_some());
        let brute_segment = segments
            .iter()
            .enumerate()
            .filter_map(|(index, segment)| {
                intersect_segment(origin, direction, segment, 0.0, f32::INFINITY)
                    .map(|hit| (hit.distance, index as u32))
            })
            .min_by(|left, right| left.0.total_cmp(&right.0));
        let through = segment_hierarchy.closest(origin, direction, f32::INFINITY, |index, far| {
            intersect_segment(origin, direction, &segments[index as usize], 0.0, far)
                .map(|hit| hit.distance)
        });
        assert_eq!(through, brute_segment);
        segment_hits += usize::from(through.is_some());
        let any = triangle_hierarchy.any(origin, direction, f32::INFINITY, |index, far| {
            intersect_triangle(origin, direction, &triangles[index as usize], 0.0, far).is_some()
        });
        assert_eq!(any, brute_triangle.is_some());
    }
    // (enough of the rays hit something for the agreement to mean something)
    assert!(triangle_hits > 300, "{triangle_hits} rays met a triangle");
    assert!(segment_hits > 20, "{segment_hits} rays met a segment");
}

#[test]
fn a_render_is_the_same_however_its_samples_are_split_and_whatever_threads_draw_it() {
    // sample n of pixel p is always drawn from the same stream: 2 + 2 samples on one thread are
    // 4 samples on three
    let material = Material::default();
    let light = Light::directional([0.3, -0.5, 1.0], [1.0, 0.9, 0.8]);
    let scene = sphere_scene(16.0, material, vec![light], 0.2);
    let mesh = Arc::new(sphere(12, 24));
    let meshes = |_| Some(mesh.clone());
    let mut split = Render::new(
        &scene,
        &meshes,
        &|_| None,
        Settings {
            threads: 1,
            ..Settings::default()
        },
    )
    .expect("a render");
    split.advance(2);
    split.advance(2);
    let mut whole = Render::new(
        &scene,
        &meshes,
        &|_| None,
        Settings {
            threads: 3,
            ..Settings::default()
        },
    )
    .expect("a render");
    whole.advance(4);
    assert_eq!(split.picture(), whole.picture());
}

#[test]
fn the_light_files_hold_the_picture() {
    // a 2×1 picture: the PFM's header and bottom-row-first floats, the EXR's magic, header end,
    // offsets and channels in A B G R order
    let picture = Picture {
        width: 2,
        height: 1,
        light: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
        coverage: vec![1.0, 0.5],
        samples: 1,
    };
    let pfm = pfm_bytes(&picture);
    assert!(pfm.starts_with(b"PF\n2 1\n-1.0\n"));
    assert_eq!(pfm.len(), 12 + 2 * 3 * 4);
    assert_eq!(&pfm[12..16], &1.0f32.to_le_bytes());
    let exr = exr_bytes(&picture);
    assert_eq!(&exr[..4], &[0x76, 0x2f, 0x31, 0x01]);
    // the one line: its y, its size, then A A B B G G R R
    let line = &exr[exr.len() - (8 + 2 * 4 * 4)..];
    assert_eq!(&line[..4], &0i32.to_le_bytes());
    assert_eq!(&line[4..8], &32i32.to_le_bytes());
    let floats: Vec<f32> = line[8..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();
    assert_eq!(floats, vec![1.0, 0.5, 3.0, 6.0, 2.0, 5.0, 1.0, 4.0]);
    // the offset table's one entry points at the line
    let offset = u64::from_le_bytes(exr[exr.len() - 40 - 8..exr.len() - 40].try_into().unwrap());
    assert_eq!(offset as usize, exr.len() - 40);
}

#[test]
fn the_layered_surface_reflects_all_the_light_a_white_one_is_given() {
    // the BSDF alone in a white furnace: a white base under the specular (no coat, no sheen)
    // reflects ∫ f cos dω = 1 from every direction, the diffuse taking what the specular leaves
    use super::material::SurfaceBsdf;
    use super::vector::Frame;
    let mut random = Random::new(9, 0);
    for (roughness, f0) in [(1.0f32, 0.0f32), (0.3, 0.04), (0.8, 0.04), (0.5, 0.5)] {
        let frame = Frame::about(Vector::new(0.0, 0.0, 1.0));
        let bsdf = SurfaceBsdf {
            frame,
            diffuse_frame: frame,
            albedo: Vector::ONE,
            f0,
            lobes: [(roughness, 1.0), (roughness, 0.0)],
            coat: None,
            sheen: None,
            profile: None,
            under_cornea: None,
            exit: false,
        };
        for cosine in [0.95f32, 0.5, 0.15] {
            let outgoing = Vector::new((1.0 - cosine * cosine).sqrt(), 0.0, cosine);
            // (by its own sampling, which draws each lobe by its share)
            let count = 100_000;
            let mut sum = 0.0f64;
            for _ in 0..count {
                if let Some(super::material::Sampled::Direction { weight, .. }) =
                    bsdf.sample(outgoing, [random.next(), random.next(), random.next()])
                {
                    sum += f64::from(weight.x);
                }
            }
            let total = sum / f64::from(count);
            assert!(
                (total - 1.0).abs() < 0.01,
                "roughness {roughness}, F0 {f0}, μo {cosine}: the surface reflects {total}"
            );
        }
    }
}

#[test]
fn the_normals_a_trace_shades_with_face_the_camera_at_a_balls_middle_and_turn_toward_its_rim() {
    // ADR-935: the shading normal of each pixel's first surface, world space and signed. The
    // sphere's middle faces the camera (at −z), and a pixel toward its right rim leans +x
    let material = Material {
        specular: 0.0,
        roughness: 1.0,
        ..Material::default()
    };
    let scene = sphere_scene(17.0, material, Vec::new(), 0.0);
    let mesh = Arc::new(sphere(64, 128));
    let picture =
        crate::host::gui::pathtrace::shading_normals(&scene, &|_| Some(mesh.clone()), &|_| None)
            .expect("an invertible camera");
    let at = |column: usize, row: usize| picture.light[row * 17 + column];
    let middle = at(8, 8);
    assert!(middle[2] < -0.99, "the middle's normal is {middle:?}");
    let right = at(12, 8);
    assert!(
        right[0] > 0.5 && right[2] < 0.0,
        "toward the rim it is {right:?}"
    );
    let length = (right[0] * right[0] + right[1] * right[1] + right[2] * right[2]).sqrt();
    assert!((length - 1.0).abs() < 1e-3, "a unit normal, not {length}");
    assert_eq!(picture.coverage[0], 0.0, "the corner meets nothing");
}

#[test]
fn a_strand_is_traced_along_the_curve_the_gpu_draws_through_its_points() {
    // ADR-931: the GPU draws a strand as the Catmull-Rom curve through its points; traced straight
    // from point to point, every wave's crest was a corner the GPU no longer drew, and the two
    // painters' strands lay apart everywhere between their points. Three points a quarter circle
    // apart (45° each, 5 cm round), two vertices a point as b3d makes them: the trace cuts each
    // segment into pieces that bulge out toward the circle from the chord, meet the strand's own
    // points, and turn with it, the middle point's direction along the circle there; its ends'
    // tangents (the neighbour's reflected across the end chord) keep it on the circle to the tip.
    // A straight strand stays one piece a segment.
    let vertex = |world: Vector, side: f32, place: f32| crate::host::gui::mesh::WorldVertex {
        world: world.to_array(),
        normal: [0.0, 0.0, 1.0],
        tangent: [0.0, 0.0, 1.0, 1.0],
        uv: [side, place],
        uv2: [0.0, 0.0],
        curvature: 0.25,
        eye: Default::default(),
    };
    let strand = |points: &[Vector]| {
        let vertices: Vec<_> = points
            .iter()
            .enumerate()
            .flat_map(|(index, point)| {
                let place = 1.0 - index as f32 / (points.len() - 1) as f32;
                [vertex(*point, -1.0, place), vertex(*point, 1.0, place)]
            })
            .collect();
        let indices: Vec<u32> = (0..points.len() as u32 - 1)
            .flat_map(|point| {
                let first = point * 2;
                [first, first + 1, first + 2, first + 1, first + 3, first + 2]
            })
            .collect();
        let (mut segments, mut info) = (Vec::new(), Vec::new());
        let curved = super::prepare::strand_curve_segments(
            &vertices,
            &indices,
            &Material::default(),
            0,
            &mut segments,
            &mut info,
        );
        assert!(curved, "a strand of points in a row is traced as a curve");
        (segments, info)
    };
    let radius = 0.05;
    let round = |angle: f32| Vector::new(radius * angle.cos(), radius * angle.sin(), 0.0);
    let points = [round(0.0), round(PI / 4.0), round(PI / 2.0)];
    let (segments, info) = strand(&points);
    assert!(
        segments.len() > 2,
        "each turning segment is cut into pieces: {}",
        segments.len()
    );
    let near = |a: Vector, b: Vector| (a - b).length() < 1e-6;
    assert!(
        near(segments[0].points[0], points[0]),
        "it starts at its first point"
    );
    assert!(
        near(segments[segments.len() - 1].points[1], points[2]),
        "it ends at its last point"
    );
    assert!(
        segments
            .iter()
            .any(|segment| near(segment.points[1], points[1])),
        "it passes through its middle point"
    );
    let chord_middle = radius * (PI / 8.0).cos();
    let farthest = segments
        .iter()
        .flat_map(|segment| segment.points)
        .map(|point| point.length())
        .fold(0.0f32, f32::max);
    assert!(
        farthest > chord_middle + 0.2 * (radius - chord_middle),
        "it bulges out from the chords"
    );
    for segment in &segments {
        for point in segment.points {
            let off = (point.length() - radius).abs();
            assert!(
                off < 0.015 * radius,
                "it keeps near the circle: {off} m off at {point:?}"
            );
        }
    }
    let middle = segments
        .iter()
        .position(|segment| near(segment.points[1], points[1]))
        .unwrap();
    let along = info[middle].directions[1].normalized();
    let circle = Vector::new(-(PI / 4.0).sin(), (PI / 4.0).cos(), 0.0);
    assert!(
        along.dot(circle) > (1.0f32).to_radians().cos(),
        "at its middle point it runs along the circle: {along:?}"
    );
    let straight = [
        Vector::new(0.0, 0.0, 0.0),
        Vector::new(0.0, 0.02, 0.0),
        Vector::new(0.0, 0.04, 0.0),
    ];
    assert_eq!(
        strand(&straight).0.len(),
        2,
        "a straight strand is one piece a segment"
    );
}

#[test]
fn a_strand_piece_is_shaded_along_its_curve_not_its_chord() {
    // A strand drawn in straight pieces is a curve sampled at its points: the GPU interpolates
    // its points' directions across each piece, and the trace must too. By each piece's chord
    // every piece was lit as one, and a wave's highlight band became scattered glints. A piece
    // of a circle 15° long: along it the direction turns with the circle, and it keeps the
    // chord's sense whichever way the ends' directions point.
    let arc = |angle: f32| Vector::new(-angle.sin(), angle.cos(), 0.0);
    let piece = 15f32.to_radians();
    let chord = Vector::new(piece.cos() - 1.0, piece.sin(), 0.0);
    for share in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
        let shaded =
            super::material::strand_direction(chord, [arc(0.0), arc(piece)], share).normalized();
        let wanted = arc(share * piece);
        let off = shaded.dot(wanted).clamp(-1.0, 1.0).acos().to_degrees();
        assert!(
            off < 0.2,
            "at {share} of the piece it is shaded {off}° off the curve"
        );
        let turned = super::material::strand_direction(-chord, [arc(0.0), arc(piece)], share);
        assert!(
            turned.dot(-chord) > 0.0,
            "turned toward the root, it keeps the chord's sense"
        );
    }
}
