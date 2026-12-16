//! `[:scene …]` ops drawn by the GPU painter on a real device with no window, each checked
//! against what it should draw (the CPU painter draws no scene, ADR-909; a few against the path
//! tracer, ADR-886).
//!
//! Morph targets are kept sparse and blended on the CPU into one offset a vertex, which the GPU
//! target uploads each frame and its vertex shader reads (`mesh::add_morphs`); nothing in the
//! pure tests creates the pipelines or binds that buffer, so the first draws a triangle that ten
//! targets (more than the old cap of eight) move across the picture and checks it landed where
//! all ten put it. A pipeline whose layouts do not match the shader, or a bind group that does
//! not match its layout, fails here as wgpu's validation error.
//!
//! A machine without a hardware GPU (CI) skips them, and says so.

use std::sync::Arc;

mod hair_bench;

use super::fonts::default_families;
use super::render::Renderer;
use crate::host::gui::Op;
use crate::host::gui::gpu::{GpuWindow, hardware_adapters};
use crate::host::gui::mesh::{
    AmbientOcclusion, Bloom, Draw, Gtao, Light, LocalExposure, Material, Mesh, MeshParts, Scene,
    Shadow, Surface,
};

const SIDE: u32 = 64;
const TARGETS: u32 = 10;

fn bytes_of(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// A triangle in the left half of clip space, facing the camera, and `TARGETS` morphs that
/// each move it 0.08 to the right: all of them together put it in the right half.
fn mesh() -> Mesh {
    let shift = [0.08, 0.0, 0.0];
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&[-0.9, -0.9, 0.5, -0.1, -0.9, 0.5, -0.5, 0.9, 0.5]),
        normals: bytes_of(&[0.0, 0.0, -1.0, 0.0, 0.0, -1.0, 0.0, 0.0, -1.0]),
        morphs: (0..TARGETS)
            .map(|_| (bytes_of(&[shift, shift, shift].concat()), Vec::new()))
            .collect(),
        ..MeshParts::default()
    })
    .expect("a whole triangle")
}

fn scene() -> Scene {
    let mut identity = [0.0f32; 16];
    for axis in 0..4 {
        identity[axis * 5] = 1.0;
    }
    Scene {
        x: 0.0,
        y: 0.0,
        w: SIDE as f32,
        h: SIDE as f32,
        view_proj: identity,
        eye: [0.0, 0.0, -10.0],
        lights: vec![Light::directional([0.0, 0.0, 1.0], [1.0, 1.0, 1.0])],
        // a dim uniform ambient (what `:sky [0.1 0.1 0.1] :ground [0.1 0.1 0.1]` drew before
        // ADR-909)
        ambient_sh: Some(uniform_ambient(0.1)),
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
        show: 0,
        accumulate: 1,
        cut: false,
        subsurface: false,
        temporal: false,
        temporal_scale: 1.0,
        skin_shadows: crate::host::gui::mesh::SkinShadows::default(),
        ambient_occlusion: None,
        gtao: None,
        contact_shadows: None,
        ssr: None,
        ssgi: None,
        fog: None,
        depth_of_field: None,
        motion_blur: None,
        keep_off: Vec::new(),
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
            loose: None,
            mesh: 1,
            model: identity,
            palette: None,
            morphs: (0..TARGETS).map(|target| (target, 1.0)).collect(),
            material: Material {
                surface: Surface::Standard,
                color: [1.0, 0.0, 0.0, 1.0],
                double_sided: true,
                ..Material::default()
            },
        }],
    }
}

/// `:ambient-sh` of a uniform surrounding radiance `level`: L00 alone, 2√π times it.
fn uniform_ambient(level: f32) -> [[f32; 3]; 9] {
    hemisphere_ambient(level, level)
}

/// `:ambient-sh` of the radiance `(sky + ground)/2 + ¾ (sky − ground) y`, whose irradiance is the
/// ground blended to the sky by how far a surface faces up, `mix(ground, sky, ½ + ½ n_y)`: what
/// the flat `:sky` and `:ground` lit by before ADR-909.
fn hemisphere_ambient(sky: f32, ground: f32) -> [[f32; 3]; 9] {
    let mut coefficients = [[0.0; 3]; 9];
    coefficients[0] = [std::f32::consts::PI.sqrt() * (sky + ground); 3];
    coefficients[1] = [0.75 * (sky - ground) / 0.488_603; 3];
    coefficients
}

/// `scenes` drawn on `adapter` into `side`×`side` pictures over black, `meshes` uploaded under
/// their handles: each picture's RGB bytes, or `None` where the adapter makes no offscreen window.
fn gpu_frames(
    adapter: &wgpu::Adapter,
    side: u32,
    meshes: &[(u32, &Arc<Mesh>)],
    scenes: &[&Scene],
) -> Option<Vec<Vec<u8>>> {
    let mut gpu = GpuWindow::offscreen(adapter, side, side).ok()?;
    for (handle, mesh) in meshes {
        gpu.upload_mesh(*handle, mesh);
    }
    Some(
        scenes
            .iter()
            .map(|scene| {
                let mut renderer = Renderer::new(1.0, default_families(), 15.0);
                renderer.set_bg(Some([0, 0, 0]));
                gpu.paint(&[Op::Scene(Arc::new((*scene).clone()))], &mut renderer)
                    .expect("an offscreen frame is never skipped");
                gpu.read_pixels()
            })
            .collect(),
    )
}

/// Where the triangle was (x −0.5) and where its morphs put it (x +0.3), a quarter of the way
/// up from the bottom: as `(column, row)` in the picture.
const WAS: (u32, u32) = (16, 40);
const IS: (u32, u32) = (41, 40);

fn red(pixels: &[u8], stride: usize, (column, row): (u32, u32)) -> u8 {
    pixels[(row * SIDE + column) as usize * stride]
}

#[test]
fn a_morphed_scene_draws_where_every_target_puts_it_on_the_gpu() {
    let mesh = Arc::new(mesh());
    let scene = scene();
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut gpu = match GpuWindow::offscreen(adapter, SIDE, SIDE) {
            Ok(gpu) => gpu,
            Err(error) => {
                eprintln!("skipped {name}: {error}");
                continue;
            }
        };
        gpu.upload_mesh(1, &mesh);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
            .expect("an offscreen frame is never skipped");
        let pixels = gpu.read_pixels();
        let (is, was) = (red(&pixels, 3, IS), red(&pixels, 3, WAS));
        eprintln!("{name}: red where its morphs put it {is}, where it was {was}");
        if is <= 80 || was >= 30 {
            failures.push(format!(
                "{name}: red {is} where its {TARGETS} morphs put it, {was} where it was"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What a morphed figure costs a GPU frame at a real figure's size (womanblend's body: 70,737
/// vertices, 37 face targets each moving about 2,500 of them, scattered), lit by a shadowed
/// spot, at 900×1000: each frame painted and read back (so it is finished), for 0, 8, 16 and 37
/// targets moving at once. The difference from 0 is what the morphs cost: the CPU blending them
/// into the frame's offsets, the upload, and one read a vertex a pass.
/// `cargo test --release -p brood --features gui-gpu --lib -- --ignored gpu_morph_cost --nocapture`
#[test]
#[ignore = "a timing, run by hand"]
fn gpu_morph_cost_at_her_size() {
    // a grid of 266 × 266 vertices over the picture: 70,756, near her body's count
    let across = 266usize;
    let vertex_count = across * across;
    let mut positions = Vec::with_capacity(vertex_count * 3);
    let mut normals = Vec::with_capacity(vertex_count * 3);
    for row in 0..across {
        for column in 0..across {
            let at = |step: usize| step as f32 / (across - 1) as f32 * 1.8 - 0.9;
            positions.extend_from_slice(&[at(column), at(row), 0.5]);
            normals.extend_from_slice(&[0.0, 0.0, -1.0]);
        }
    }
    let mut indices: Vec<u8> = Vec::new();
    for row in 0..across - 1 {
        for column in 0..across - 1 {
            let corner = (row * across + column) as u32;
            let right = corner + 1;
            let below = corner + across as u32;
            for index in [corner, right, below, right, below + 1, below] {
                indices.extend(index.to_le_bytes());
            }
        }
    }
    let moved_each = 2_500usize;
    let morphs = (0..37usize)
        .map(|target| {
            let mut offsets = vec![0.0f32; vertex_count * 3];
            let stride = vertex_count / moved_each;
            for step in 0..moved_each {
                let vertex = (target * 7 + step * stride) % vertex_count;
                offsets[vertex * 3 + 2] = -0.001;
            }
            (bytes_of(&offsets), Vec::new())
        })
        .collect();
    let mesh = Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices,
        indices_wide: true,
        morphs,
        ..MeshParts::default()
    })
    .expect("a whole grid");
    let (width, height) = (900u32, 1000u32);
    let mut light = Light::directional([0.0, 0.0, 1.0], [1.0, 1.0, 1.0]);
    light.shadow = Some(crate::host::gui::mesh::Shadow::default());
    let scene_with = |count: u32| {
        let mut scene = scene();
        scene.w = width as f32;
        scene.h = height as f32;
        scene.lights = vec![light.clone()];
        scene.draws[0].morphs = (0..count).map(|target| (target, 0.5)).collect();
        Arc::new(scene)
    };
    for adapter in &hardware_adapters() {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, width, height) else {
            continue;
        };
        gpu.upload_mesh(1, &mesh);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for count in [0u32, 8, 16, 37] {
            let frame = [Op::Scene(scene_with(count))];
            // warmed up, then timed
            for _ in 0..5 {
                gpu.paint(&frame, &mut renderer).expect("painted");
                gpu.read_pixels();
            }
            let rounds = 40;
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                gpu.paint(&frame, &mut renderer).expect("painted");
                std::hint::black_box(gpu.read_pixels());
            }
            report.push(format!(
                "{count}: {:.2} ms",
                start.elapsed().as_secs_f64() * 1000.0 / rounds as f64
            ));
        }
        eprintln!(
            "GPU MORPH COST {name}, a frame with N targets: {}",
            report.join(", ")
        );
    }
}

/// A flat square at `height`, `half` metres each way about the origin, facing up.
fn square(height: f32, half: f32) -> Mesh {
    let corners = [[-half, half], [half, half], [half, -half], [-half, -half]];
    let positions: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, height, *z]).collect();
    let normals: Vec<f32> = (0..4).flat_map(|_| [0.0, 1.0, 0.0]).collect();
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices,
        ..MeshParts::default()
    })
    .expect("a whole square")
}

/// A closed plate from `bottom` to `top` (metres up), `half` each way across: its six faces
/// turned out, each with its own normal, as a body's skin is closed round it (ADR-915).
fn slab(bottom: f32, top: f32, half: f32) -> Mesh {
    closed_box([-half, bottom, -half], [half, top, half])
}

/// A closed box from corner `least` to corner `most`, its six faces turned out, each with its
/// own normal.
fn closed_box(least: [f32; 3], most: [f32; 3]) -> Mesh {
    // each face: its normal and its four corners counter-clockwise seen from outside
    let ([low_x, bottom, low_z], [high_x, top, high_z]) = (least, most);
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 1.0, 0.0],
            [
                [low_x, top, high_z],
                [high_x, top, high_z],
                [high_x, top, low_z],
                [low_x, top, low_z],
            ],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [low_x, bottom, low_z],
                [high_x, bottom, low_z],
                [high_x, bottom, high_z],
                [low_x, bottom, high_z],
            ],
        ),
        (
            [1.0, 0.0, 0.0],
            [
                [high_x, bottom, high_z],
                [high_x, bottom, low_z],
                [high_x, top, low_z],
                [high_x, top, high_z],
            ],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [low_x, bottom, low_z],
                [low_x, bottom, high_z],
                [low_x, top, high_z],
                [low_x, top, low_z],
            ],
        ),
        (
            [0.0, 0.0, 1.0],
            [
                [low_x, bottom, high_z],
                [high_x, bottom, high_z],
                [high_x, top, high_z],
                [low_x, top, high_z],
            ],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [high_x, bottom, low_z],
                [low_x, bottom, low_z],
                [low_x, top, low_z],
                [high_x, top, low_z],
            ],
        ),
    ];
    let positions: Vec<f32> = faces
        .iter()
        .flat_map(|(_, corners)| corners.iter().flatten().copied())
        .collect();
    let normals: Vec<f32> = faces
        .iter()
        .flat_map(|(normal, _)| (0..4).flat_map(|_| *normal))
        .collect();
    let indices: Vec<u8> = (0..6u16)
        .flat_map(|face| [0u16, 1, 2, 0, 2, 3].map(|corner| face * 4 + corner))
        .flat_map(|index| index.to_le_bytes())
        .collect();
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices,
        ..MeshParts::default()
    })
    .expect("a whole box")
}

#[test]
fn a_soft_shadow_grades_its_edge_and_keeps_its_middle_dark_on_the_gpu() {
    soft_shadow_on_the_gpu(Vec::new());
}

#[test]
fn a_soft_shadow_from_the_smaller_map_array_grades_its_edge_on_the_gpu() {
    // ADR-800: a dark light with a bigger map takes array 0, so the card's light's 1024 map is
    // kept and read in array 1
    let mut bigger = Light::directional([1.0, -1.0, 0.0], [0.0, 0.0, 0.0]);
    bigger.shadow = Some(Shadow {
        resolution: 2048,
        ..Shadow::default()
    });
    soft_shadow_on_the_gpu(vec![bigger]);
}

/// The soft shadow scene, with `more` lights after the one that casts it: dark in its middle,
/// lighter toward its edge and lighter again past it, the open floor lit.
fn soft_shadow_on_the_gpu(more: Vec<Light>) {
    // seen from above: a 1 m card a metre over an 8 m floor, lit at 45° toward −x, so its
    // shadow lies on x −1.5 … −0.5, its edges filtered over 0.3 m
    let side = 128u32;
    let floor = Arc::new(square(0.0, 4.0));
    let card = Arc::new(square(1.0, 0.5));
    let mut light = Light::directional([-1.0, -1.0, 0.0], [1.0, 1.0, 1.0]);
    light.shadow = Some(Shadow {
        softness: 0.3,
        ..Shadow::default()
    });
    let material = Material {
        double_sided: true,
        specular: 0.0,
        ..Material::default()
    };
    // x → clip x / 4, z → clip −y / 4, height → depth
    let view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = view_proj;
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![light];
    scene.lights.extend(more);
    let draw = |mesh: u32| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: material.clone(),
    };
    scene.draws = vec![draw(1), draw(2)];
    let at = |x: f32| (((64.0 + 16.0 * x) as u32), 64u32);
    let red_at = |pixels: &[u8], stride: usize, x: f32| {
        let (column, row) = at(x);
        i32::from(pixels[(row * side + column) as usize * stride])
    };
    let points = [-1.0f32, -1.35, -1.65, 2.5];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &card);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
            .expect("an offscreen frame is never skipped");
        let pixels = gpu.read_pixels();
        let gpu_reds: Vec<i32> = points.iter().map(|x| red_at(&pixels, 3, *x)).collect();
        eprintln!("{name}: soft shadow reds {gpu_reds:?}");
        // dark in its middle, graded toward its edge and past it (within the filter's grain)
        let graded = gpu_reds.windows(2).all(|pair| pair[0] <= pair[1] + 3);
        if gpu_reds[0] + 40 >= gpu_reds[3] || !graded {
            failures.push(format!(
                "{name}: the shadow's middle, inside and outside its edge, and the open floor \
                 {gpu_reds:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn an_unlit_surface_and_a_distant_one_draw_on_the_gpu_as_meant() {
    // seen from above under a light: an unlit card 1 m over a grey floor shows its own colour
    // toned (`mesh::display_tone`, ADR-830), and the same with the light off; a distant plane
    // (drawn round the eye at the far plane,
    // ADR-856) shows its colour where nothing stands, and the floor wins over it though the plane
    // is nearer the eye
    let side = 128u32;
    let floor = Arc::new(square(0.0, 4.0));
    let card = Arc::new(square(1.0, 0.5));
    let plane = Arc::new(square(-5.0, 30.0));
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    let draw = |mesh: u32, material: Material| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material,
    };
    let grey = Material {
        double_sided: true,
        specular: 0.0,
        ..Material::default()
    };
    let unlit = |color: [f32; 4], distant: bool| Material {
        unlit: true,
        distant,
        cast_shadow: false,
        double_sided: true,
        color,
        ..Material::default()
    };
    let with = |draws: Vec<Draw>| {
        let mut seen = scene.clone();
        seen.draws = draws;
        seen
    };
    let card_scene = with(vec![
        draw(1, grey.clone()),
        draw(2, unlit([0.3, 0.3, 0.3, 1.0], false)),
    ]);
    let mut card_dark = card_scene.clone();
    card_dark.lights.clear();
    let sky_alone = with(vec![draw(3, unlit([0.0, 0.0, 0.9, 1.0], true))]);
    let sky_and_floor = with(vec![
        draw(1, grey.clone()),
        draw(3, unlit([0.0, 0.0, 0.9, 1.0], true)),
    ]);
    let middle = |pixels: &[u8], stride: usize| {
        let at = (64 * side + 64) as usize * stride;
        [
            i32::from(pixels[at]),
            i32::from(pixels[at + 1]),
            i32::from(pixels[at + 2]),
        ]
    };
    // its grey (a linear colour) as light, toned and encoded
    let toned = crate::host::gui::mesh::display_tone([0.3 * scene.light_exposure(); 3], scene.tone);
    let expected = (crate::host::gui::mesh::linear_to_srgb(toned[0]) * 255.0).round() as i32;
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &card);
        gpu.upload_mesh(3, &plane);
        let mut drawn = |seen: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(seen.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            middle(&gpu.read_pixels(), 3)
        };
        let (card, dark, sky, floored) = (
            drawn(&card_scene),
            drawn(&card_dark),
            drawn(&sky_alone),
            drawn(&sky_and_floor),
        );
        if card != dark {
            failures.push(format!(
                "{name}: the unlit card under the light {card:?}, without {dark:?}"
            ));
        }
        eprintln!(
            "{name}: unlit card {card:?} (toned {expected}); distant sky {sky:?}, with the floor {floored:?}"
        );
        if card.iter().any(|channel| (channel - expected).abs() > 3) {
            failures.push(format!(
                "{name}: the unlit card {card:?}, its grey toned {expected}"
            ));
        }
        if !(sky[2] > 150 && sky[0] < 10) {
            failures.push(format!(
                "{name}: the distant plane alone is not its blue: {sky:?}"
            ));
        }
        if floored[2] > floored[0] + 10 {
            failures.push(format!(
                "{name}: the distant plane showed over the floor: {floored:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn distant_draws_lie_over_one_another_in_the_order_drawn_on_the_gpu() {
    // ADR-939: a sky's opaque dome and the clouds blended over it are both `:distant`, placed at
    // the far plane's one depth (ADR-856); the clouds lost the depth test to the dome but where a
    // pixel's rounding put them nearer (the café's sky through its window: regular dotted streaks).
    // Seen from above, an opaque blue distant plane and a half-covering red one blended over it,
    // of another size and height (so their vertices' depths round apart as a dome's and its
    // clouds' do): every pixel is the red over the blue, alike, and a floor still hides both
    let side = 128u32;
    let floor = Arc::new(square(0.0, 0.5));
    let dome = Arc::new(square(-5.0, 30.0));
    let clouds = Arc::new(square(-7.0, 53.0));
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    let draw = |mesh: u32, material: Material| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material,
    };
    let distant = |color: [f32; 4], surface: Surface| Material {
        unlit: true,
        distant: true,
        cast_shadow: false,
        double_sided: true,
        surface,
        color,
        ..Material::default()
    };
    scene.draws = vec![
        draw(
            1,
            Material {
                double_sided: true,
                specular: 0.0,
                ..Material::default()
            },
        ),
        draw(2, distant([0.0, 0.0, 0.9, 1.0], Surface::Standard)),
        draw(3, distant([0.45, 0.0, 0.0, 0.5], Surface::Blend)),
    ];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &dome);
        gpu.upload_mesh(3, &clouds);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
            .expect("an offscreen frame is never skipped");
        let pixels = gpu.read_pixels();
        // the sky: every pixel outside the floor's middle eighth each way
        let (mut reds, mut floor_reds) = (Vec::new(), Vec::new());
        for row in 0..side {
            for column in 0..side {
                let at = (row * side + column) as usize * 3;
                let near_middle = row.abs_diff(side / 2) < 6 && column.abs_diff(side / 2) < 6;
                let far_from_middle = row.abs_diff(side / 2) > 24 || column.abs_diff(side / 2) > 24;
                if near_middle {
                    floor_reds.push((i32::from(pixels[at]), i32::from(pixels[at + 2])));
                } else if far_from_middle {
                    reds.push((i32::from(pixels[at]), i32::from(pixels[at + 2])));
                }
            }
        }
        let lowest = reds.iter().map(|(red, _)| *red).min().unwrap_or(0);
        let highest = reds.iter().map(|(red, _)| *red).max().unwrap_or(0);
        let blues = reds.iter().filter(|(_, blue)| *blue > 40).count();
        eprintln!(
            "{name}: the sky's reds {lowest} to {highest}, {blues} of {} with its blue",
            reds.len()
        );
        if lowest < 40 || highest - lowest > 3 || blues != reds.len() {
            failures.push(format!(
                "{name}: the blended distant plane over the opaque one: reds {lowest} to \
                 {highest}, {blues} of {} pixels with the blue under it",
                reds.len()
            ));
        }
        if floor_reds.iter().any(|(red, blue)| (red - blue).abs() > 10) {
            failures.push(format!("{name}: a distant plane showed over the floor"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_curve_draws_her_lit_cheek_on_the_gpu_as_the_cpu_tones_it() {
    // ADR-917: an unlit card of her lit cheek's light (the brightest twentieth of Amy's skin
    // under a hard side light, path traced: red 1.59, green 1.03, blue 0.74 at exposure 1; the
    // card's colour times the scene's exposure) seen from above, each `:tone` in turn: the finish
    // pass draws it as `mesh::display_tone` has it, to 2 of 255; ADR-830's clips its red, AgX and
    // PBR Neutral keep it under the top
    use crate::host::gui::mesh::{Tone, display_tone, linear_to_srgb};
    let side = 128u32;
    let card = Arc::new(square(1.0, 4.0));
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.exposure = 3.0;
    let cheek = [1.589f32, 1.031, 0.744];
    let colour = cheek.map(|channel| channel / 3.0);
    scene.draws = vec![Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            unlit: true,
            cast_shadow: false,
            double_sided: true,
            color: [colour[0], colour[1], colour[2], 1.0],
            ..Material::default()
        },
    }];
    let expected = |tone: Tone| {
        display_tone(colour.map(|channel| channel * scene.light_exposure()), tone)
            .map(|channel| (linear_to_srgb(channel) * 255.0).round() as i32)
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &card);
        for (tone_name, tone) in Tone::ALL {
            let mut seen = scene.clone();
            seen.tone = tone;
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(seen))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            let pixels = gpu.read_pixels();
            let at = (64 * side + 64) as usize * 3;
            let drawn = [0, 1, 2].map(|channel| i32::from(pixels[at + channel]));
            let wanted = expected(tone);
            eprintln!("{name} :{tone_name}: drawn {drawn:?}, the CPU's {wanted:?}");
            if (0..3).any(|channel| (drawn[channel] - wanted[channel]).abs() > 2) {
                failures.push(format!(
                    "{name} :{tone_name}: drawn {drawn:?}, the CPU tones it {wanted:?}"
                ));
            }
            let clipped = drawn[0] >= 254;
            if clipped != (tone == Tone::AcesLuminance) {
                failures.push(format!(
                    "{name} :{tone_name}: its red {} (clipped: {clipped})",
                    drawn[0]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-857's room: seen from above, a grey wall 1 m up lit dimly from above, with a 2 m square
/// opening in its middle (32 px on a 128 px picture), and through it an unlit plane of sky blue
/// (`SKY`) whose luminance is `brightness` — `:distant` (drawn round the eye as the café's sky
/// is) or lying still on the ground; the scene at `exposure`, its local exposure `local`.
fn window_room(
    exposure: f32,
    brightness: f32,
    distant: bool,
    local: Option<LocalExposure>,
) -> Scene {
    let mut scene = self::scene();
    scene.w = 128.0;
    scene.h = 128.0;
    // x → clip x / 4, z → clip −y / 4, height → depth
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [0.3, 0.3, 0.3])];
    scene.exposure = exposure;
    scene.local_exposure = local;
    let grey = Material {
        double_sided: true,
        specular: 0.0,
        ..Material::default()
    };
    // a piece of the wall: the unit square scaled to `width` × `depth` about (`x`, 1, `z`)
    let piece = |x: f32, z: f32, width: f32, depth: f32| Draw {
        loose: None,
        mesh: 1,
        model: [
            width, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, depth, 0.0, x, 1.0, z, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: grey.clone(),
    };
    let sky_luminance = 0.2126 * SKY[0] + 0.7152 * SKY[1] + 0.0722 * SKY[2];
    let sky = Material {
        unlit: true,
        distant,
        cast_shadow: false,
        double_sided: true,
        color: [
            SKY[0] * brightness / sky_luminance,
            SKY[1] * brightness / sky_luminance,
            SKY[2] * brightness / sky_luminance,
            1.0,
        ],
        ..Material::default()
    };
    scene.draws = vec![
        piece(-2.5, 0.0, 3.0, 8.0),
        piece(2.5, 0.0, 3.0, 8.0),
        piece(0.0, 2.5, 2.0, 3.0),
        piece(0.0, -2.5, 2.0, 3.0),
        Draw {
            loose: None,
            // (the dome, mesh 2, below the far plane; the ground, mesh 3, under the wall)
            mesh: if distant { 2 } else { 3 },
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: sky,
        },
    ];
    scene
}

/// The window room's sky: sky blue (sRGB 135 206 235) in linear light.
const SKY: [f32; 3] = [0.2423, 0.6172, 0.8308];

/// The exposed luminance a grey shown as sRGB `value` was toned from (`tone`'s ACES fit on the
/// luminance, ADR-830, undone), as stops: log₂ of it.
fn grey_level(value: i32) -> f32 {
    let shown = value as f32 / 255.0;
    let linear = if shown <= 0.04045 {
        shown / 12.92
    } else {
        ((shown + 0.055) / 1.055).powf(2.4)
    };
    // y (2.43 x² + 0.59 x + 0.14) = 2.51 x² + 0.03 x, for x
    let (a, b, c) = (2.43 * linear - 2.51, 0.59 * linear - 0.03, 0.14 * linear);
    let exposed = (-b - (b * b - 4.0 * a * c).sqrt()) / (2.0 * a);
    exposed.max(1e-6).log2()
}

#[test]
fn local_exposure_keeps_a_bright_window_blue_and_the_room_as_metered_on_the_gpu() {
    // ADR-857: the window room exposed for its wall (the wall at middle grey, 0.18), the sky
    // through the opening five stops brighter. Toned globally the sky is nearly white. With
    // `:local-exposure`, from the first frame (its grid measured in the frame it moves, ADR-860)
    // the wall far from the opening stays within 0.1 stop of its global value, the wall just
    // beside it darkens by no more than `HALO_STOPS`, and the picture holds still frame to frame. At
    // `:highlights 0.25` the sky keeps its blue. (At the proposal's defaults, `:highlights 0.5`,
    // the wide Gaussian's share pulls the opening's base to about +3.8 stops and its detail keeps
    // the rest: the sky is shown at about +3.1 stops, past ADR-830's crossover to white for sky
    // blue, a pale blue; printed, not held.) Then, the sky lying on the ground, the camera moved
    // 2 m (32 px, the opening's width) for one frame: the grid is the frame's own, so the sky and
    // the wall show as before at their new places at once.
    const HALO_STOPS: f32 = 0.75;
    let side = 128u32;
    let unit = Arc::new(square(0.0, 0.5));
    let dome = Arc::new(square(-5.0, 30.0));
    let ground = Arc::new(square(0.0, 30.0));
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let at = |pixels: &[u8], (column, row): (u32, u32)| {
        let index = (row * side + column) as usize * 3;
        [
            i32::from(pixels[index]),
            i32::from(pixels[index + 1]),
            i32::from(pixels[index + 2]),
        ]
    };
    // the opening's middle, the wall 4 px beside it, the wall 40 px from it
    let (sky_at, beside_at, far_at) = ((64, 64), (44, 64), (8, 64));
    let defaults = LocalExposure::default();
    let compressed = LocalExposure {
        highlights: 0.25,
        ..defaults
    };
    // (whether the sky is distant, the settings, whether its blue is held)
    let cases = [
        (true, defaults, false),
        (true, compressed, true),
        (false, compressed, true),
    ];
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &unit);
        gpu.upload_mesh(2, &dome);
        gpu.upload_mesh(3, &ground);
        let mut drawn = |seen: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(seen.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        // the wall's light measured at exposure 1, the exposure that puts it at middle grey
        let metered = drawn(&window_room(1.0, 1.0, true, None));
        let wall_light = grey_level(at(&metered, far_at)[0]).exp2();
        let exposure = 0.18 / wall_light;
        let brightness = 0.18 * 32.0 / exposure;
        eprintln!(
            "{adapter_name}: the wall's light {wall_light:.4}, exposure {exposure:.3}, the sky's luminance {brightness:.3} (+5 stops exposed)"
        );
        for (distant, settings, blue_held) in cases {
            let name = format!(
                "{adapter_name}, the sky {}, :highlights {}",
                if distant { "distant" } else { "on the ground" },
                settings.highlights
            );
            let global = drawn(&window_room(exposure, brightness, distant, None));
            let frames: Vec<Vec<u8>> = (0..4)
                .map(|_| drawn(&window_room(exposure, brightness, distant, Some(settings))))
                .collect();
            let settled = &frames[3];
            let (global_sky, local_sky) = (at(&global, sky_at), at(settled, sky_at));
            let (global_far, local_far) = (at(&global, far_at), at(settled, far_at));
            let (global_beside, local_beside) = (at(&global, beside_at), at(settled, beside_at));
            let far_stops = grey_level(local_far[0]) - grey_level(global_far[0]);
            let beside_stops = grey_level(local_beside[0]) - grey_level(global_beside[0]);
            let profile = |pixels: &[u8]| -> Vec<i32> {
                (0..48)
                    .step_by(4)
                    .map(|column| at(pixels, (column, 64))[0])
                    .collect()
            };
            eprintln!(
                "{name}:\n  sky global {global_sky:?}, frames 1-4 {:?}\n  \
                 wall far global {global_far:?} local {local_far:?} ({far_stops:+.3} stops); \
                 beside global {global_beside:?} local {local_beside:?} ({beside_stops:+.3} stops)\n  \
                 the wall's row toward the opening, every 4 px: global {:?}\n  \
                 {:>47}local {:?}",
                frames
                    .iter()
                    .map(|frame| at(frame, sky_at))
                    .collect::<Vec<_>>(),
                profile(&global),
                "",
                profile(settled)
            );
            if !(global_sky[0] > 200 && global_sky[1] > 200) {
                failures.push(format!(
                    "{name}: the room was meant to whiten the sky globally, not {global_sky:?}"
                ));
            }
            if frames[0] != frames[3] {
                failures.push(format!(
                    "{name}: the first frame measures its own grid and must draw as every frame after it"
                ));
            }
            let [red, green, blue] = local_sky;
            if blue_held && !(blue > red + 60 && blue > green + 15 && red < 200) {
                failures.push(format!(
                    "{name}: the sky through the opening lost its blue: {local_sky:?} (global {global_sky:?})"
                ));
            }
            if far_stops.abs() > 0.1 {
                failures.push(format!(
                    "{name}: the wall far from the opening moved {far_stops:+.3} stops ({global_far:?} → {local_far:?})"
                ));
            }
            if beside_stops < -HALO_STOPS {
                failures.push(format!(
                    "{name}: the wall beside the opening darkened {beside_stops:+.3} stops, past {HALO_STOPS}"
                ));
            }
            if frames[2] != frames[3] {
                failures.push(format!(
                    "{name}: a still picture changed between frames 3 and 4"
                ));
            }
            // the camera 2 m to the right for one frame: everything 32 px to the left of where it
            // was (the distant sky stays where it is in the picture, so through the moved opening
            // it is other sky: the case is the ground's)
            if distant {
                continue;
            }
            let mut moved = window_room(exposure, brightness, distant, Some(settings));
            moved.view_proj[12] = -0.5;
            moved.eye[0] = 2.0;
            let after = drawn(&moved);
            let (moved_sky, moved_wall) = (at(&after, (32, 64)), at(&after, (52, 64)));
            // (the wall 4 px right of the opening, darkened by the halo)
            let settled_wall = at(settled, (84, 64));
            eprintln!(
                "{name}: moved 32 px for one frame: sky {moved_sky:?} (settled {local_sky:?}), the wall beside the opening's right {moved_wall:?} (settled {settled_wall:?})"
            );
            let near = |left: [i32; 3], right: [i32; 3]| {
                left.iter()
                    .zip(&right)
                    .all(|(one, other)| (one - other).abs() <= 4)
            };
            if !near(moved_sky, local_sky) || !near(moved_wall, settled_wall) {
                failures.push(format!(
                    "{name}: one frame after the camera moved the picture is not as it was at its new place: sky {moved_sky:?} against {local_sky:?}, wall {moved_wall:?} against {settled_wall:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn local_exposure_draws_with_every_kind_of_pass_on_the_gpu() {
    // ADR-857, ADR-860: with `:local-exposure` on, the colour pass split by a see-through draw,
    // hair through its depth and front passes, a `:fibres` strand through its own passes (laid
    // over the seen light the grid is measured from), and a blended pane of glass over the
    // opening all draw (a pipeline or attachment that did not match would be wgpu's validation
    // error here), the picture holds still, and the glass, measured as the light through it and
    // off it, keeps the sky behind it blue
    let side = 128u32;
    let unit = Arc::new(square(0.0, 0.5));
    let dome = Arc::new(square(-5.0, 30.0));
    let strand = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[2.0, 1.6, -2.0, 2.0, 1.6, -2.0, 2.0, 1.6, 2.0, 2.0, 1.6, 2.0]),
            normals: bytes_of(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
            uvs: bytes_of(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]),
            indices: [0u16, 1, 2, 1, 3, 2]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a strand"),
    );
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let placed = |mesh: u32, x: f32, height: f32, z: f32, scale: f32, material: Material| Draw {
        loose: None,
        mesh,
        model: [
            scale, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, scale, 0.0, x, height, z, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material,
    };
    let local = Some(LocalExposure {
        highlights: 0.25,
        ..LocalExposure::default()
    });
    let room = |local: Option<LocalExposure>| {
        let mut scene = window_room(0.452, 12.75, true, local);
        scene.draws.extend([
            // a see-through card over the left wall
            placed(
                1,
                -2.5,
                1.5,
                -2.5,
                1.0,
                Material {
                    double_sided: true,
                    specular: 0.0,
                    see_through: 0.5,
                    color: [0.8, 0.2, 0.2, 1.0],
                    ..Material::default()
                },
            ),
            // a hair card over the right wall
            placed(
                1,
                2.5,
                1.5,
                2.5,
                1.0,
                Material {
                    surface: Surface::Hair,
                    double_sided: true,
                    cutoff: 0.5,
                    color: [0.8, 0.6, 0.3, 0.8],
                    ..Material::default()
                },
            ),
            // a pane of glass over the opening
            placed(
                1,
                0.0,
                1.2,
                0.0,
                2.5,
                Material {
                    surface: Surface::Blend,
                    double_sided: true,
                    color: [0.9, 0.95, 1.0, 0.1],
                    ..Material::default()
                },
            ),
            // a fibre strand down the right wall
            placed(
                3,
                0.0,
                0.0,
                0.0,
                1.0,
                Material {
                    surface: Surface::Strands,
                    fibres: true,
                    double_sided: true,
                    strand_width: [0.05, 0.05],
                    color: [0.3, 0.2, 0.1, 1.0],
                    ..Material::default()
                },
            ),
        ]);
        scene
    };
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &unit);
        gpu.upload_mesh(2, &dome);
        gpu.upload_mesh(3, &strand);
        let mut drawn = |seen: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(seen.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let global = drawn(&room(None));
        let frames: Vec<Vec<u8>> = (0..3).map(|_| drawn(&room(local))).collect();
        let middle = |pixels: &[u8]| {
            let index = (64 * side + 64) as usize * 3;
            [
                i32::from(pixels[index]),
                i32::from(pixels[index + 1]),
                i32::from(pixels[index + 2]),
            ]
        };
        let (global_sky, local_sky) = (middle(&global), middle(&frames[2]));
        // the see-through card's middle and the hair card's, drawn over the wall
        let card = |pixels: &[u8], (column, row): (u32, u32)| {
            let index = (row * side + column) as usize * 3;
            [
                i32::from(pixels[index]),
                i32::from(pixels[index + 1]),
                i32::from(pixels[index + 2]),
            ]
        };
        eprintln!(
            "{name}: the see-through card global {:?} local {:?}; the hair card global {:?} local {:?}",
            card(&global, (24, 24)),
            card(&frames[2], (24, 24)),
            card(&global, (104, 104)),
            card(&frames[2], (104, 104))
        );
        eprintln!(
            "{name}: the sky through the glass, global {global_sky:?}, local frames {:?}",
            frames.iter().map(|frame| middle(frame)).collect::<Vec<_>>()
        );
        let [red, _, blue] = local_sky;
        if blue < red + 40 {
            failures.push(format!(
                "{name}: the sky through the glass lost its blue: {local_sky:?} (global {global_sky:?})"
            ));
        }
        if frames[1] != frames[2] {
            failures.push(format!(
                "{name}: a still picture changed between frames 2 and 3"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn without_local_exposure_or_at_its_neutral_setting_a_scene_draws_as_before_on_the_gpu() {
    // ADR-857: no `:local-exposure` draws every pixel at the scene's exposure, by the same code
    // as before it (its gain exactly 1); at contrasts and detail 1 its gain is 2⁰, exactly 1, so
    // the same picture to the byte, frame after frame, and again once the key is gone (the room
    // in mid-tones, its wall 1.6 stops under middle grey and its sky 1.3 over, where a gain off
    // by a tenth of a stop's share shows)
    let side = 128u32;
    let unit = Arc::new(square(0.0, 0.5));
    let plane = Arc::new(square(-5.0, 30.0));
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let neutral = Some(LocalExposure {
        highlights: 1.0,
        shadows: 1.0,
        detail: 1.0,
        blur: 0.6,
    });
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &unit);
        gpu.upload_mesh(2, &plane);
        let mut drawn = |seen: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(seen.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let absent = drawn(&window_room(0.15, 3.0, true, None));
        let neutral_frames: Vec<Vec<u8>> = (0..3)
            .map(|_| drawn(&window_room(0.15, 3.0, true, neutral)))
            .collect();
        let again = drawn(&window_room(0.15, 3.0, true, None));
        let differing = |frame: &[u8]| {
            frame
                .iter()
                .zip(&absent)
                .filter(|(one, other)| one != other)
                .count()
        };
        let counts: Vec<usize> = neutral_frames
            .iter()
            .map(|frame| differing(frame))
            .collect();
        eprintln!(
            "{name}: bytes differing from the picture without the key: neutral frames {counts:?}, without it again {}",
            differing(&again)
        );
        if counts.iter().any(|count| *count > 0) || differing(&again) > 0 {
            failures.push(format!(
                "{name}: the neutral setting or the key's absence changed the picture: {counts:?}, {}",
                differing(&again)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_blended_pane_reflects_whole_on_the_gpu() {
    // seen from above, no light but the sky: a black pane 1 m over a black floor, all it shows the
    // sky reflected, the same at coverage 0.06 as at 1 (ADR-853)
    let side = 128u32;
    let floor = Arc::new(square(0.0, 4.0));
    let pane = Arc::new(square(1.0, 0.5));
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // x → clip x / 4, z → clip −y / 4, height → depth
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![];
    scene.ambient_sh = Some(hemisphere_ambient(2.0, 0.0));
    let draw = |mesh: u32, material: Material| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material,
    };
    let black = Material {
        double_sided: true,
        specular: 0.0,
        color: [0.0, 0.0, 0.0, 1.0],
        ..Material::default()
    };
    let glass = |alpha: f32| Material {
        surface: Surface::Blend,
        color: [0.0, 0.0, 0.0, alpha],
        roughness: 0.05,
        specular: 1.0,
        double_sided: true,
        ..Material::default()
    };
    let with = |alpha: f32| {
        let mut seen = scene.clone();
        seen.draws = vec![draw(1, black.clone()), draw(2, glass(alpha))];
        seen
    };
    let middle =
        |pixels: &[u8], stride: usize| i32::from(pixels[(64 * side + 64) as usize * stride]);
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &pane);
        let gpu_reds = [0.06f32, 1.0].map(|alpha| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(with(alpha)))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            middle(&gpu.read_pixels(), 3)
        });
        eprintln!("{name}: a blended pane's reflection, coverage 0.06 and 1: {gpu_reds:?}");
        if gpu_reds[1] <= 20 || (gpu_reds[0] - gpu_reds[1]).abs() > 2 {
            failures.push(format!("{name}: {gpu_reds:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn ambient_occlusion_darkens_the_floor_beside_a_low_card_on_the_gpu() {
    // seen from above, lit by its ambient alone: a 1 m card lying 10 cm over an 8 m floor, the
    // floor beside its edges darkened over 0.3 m, open floor untouched
    let side = 128u32;
    let floor = Arc::new(square(0.0, 4.0));
    let card = Arc::new(square(0.1, 0.5));
    let material = Material {
        double_sided: true,
        specular: 0.0,
        ..Material::default()
    };
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // x → clip x / 4, z → clip −y / 4, height → depth
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![];
    scene.ambient_sh = Some(uniform_ambient(0.5));
    scene.ambient_occlusion = Some(AmbientOcclusion {
        radius: 0.3,
        strength: 1.0,
    });
    let draw = |mesh: u32| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: material.clone(),
    };
    scene.draws = vec![draw(1), draw(2)];
    let red_at = |pixels: &[u8], stride: usize, x: f32| {
        let (column, row) = ((64.0 + 16.0 * x) as u32, 64u32);
        i32::from(pixels[(row * side + column) as usize * stride])
    };
    let points = [-0.55f32, -0.75, 0.0, -2.5];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &card);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
            .expect("an offscreen frame is never skipped");
        let pixels = gpu.read_pixels();
        let gpu_reds: Vec<i32> = points.iter().map(|x| red_at(&pixels, 3, *x)).collect();
        eprintln!("{name}: ambient occlusion reds {gpu_reds:?}");
        // the floor beside the card darker than the open floor, less so further off
        if gpu_reds[0] + 5 >= gpu_reds[3] || gpu_reds[0] > gpu_reds[1] + 2 {
            failures.push(format!(
                "{name}: beside the card, further off, its top and the open floor {gpu_reds:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The grey floor's red across from a box standing on it (ADR-885), seen from straight above at
/// 64 pixels a metre, at `points` (metres from the box's middle along x, at its middle in z): a
/// 4 m floor and a box 0.6 m across whose top is 15 cm over it (its sides edge-on from above, so
/// the depth view holds its top alone, as it would a box's). Each hardware adapter's reds, by name.
fn floor_beside_a_box(gtao: Option<Gtao>, lit: bool, points: &[f32]) -> Vec<(String, Vec<i32>)> {
    let side = 256u32;
    let floor = Arc::new(square(0.0, 2.0));
    let box_top = Arc::new(square(0.15, 0.3));
    let material = Material {
        double_sided: true,
        specular: 0.0,
        color: [0.5, 0.5, 0.5, 1.0],
        ..Material::default()
    };
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // x → clip x / 2, z → clip −y / 2, height → depth
    scene.view_proj = [
        0.5, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.5, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    if lit {
        // a light straight down and no ambient: what the occlusion must leave alone
        scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [0.6, 0.6, 0.6])];
        scene.ambient_sh = None;
    } else {
        scene.lights = vec![];
        scene.ambient_sh = Some(uniform_ambient(0.6));
    }
    scene.gtao = gtao;
    let draw = |mesh: u32| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: material.clone(),
    };
    scene.draws = vec![draw(1), draw(2)];
    let mut found = Vec::new();
    for adapter in &hardware_adapters() {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &box_top);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
            .expect("an offscreen frame is never skipped");
        let pixels = gpu.read_pixels();
        let reds = points
            .iter()
            .map(|x| {
                let (column, row) = ((128.0 + 64.0 * x) as u32, 128u32);
                i32::from(pixels[(row * side + column) as usize * 3])
            })
            .collect();
        found.push((name, reds));
    }
    found
}

#[test]
fn gtao_darkens_the_floor_toward_a_box_and_leaves_the_open_floor_and_the_light_alone_on_the_gpu() {
    // ADR-885: lit by its ambient alone, the floor beside the box darkens toward the box's foot
    // (2, 6 and 15 cm out, then 40 cm, at the radius's edge), the open floor 1.3 m out and the
    // box's own top as without `:gtao`; lit by a light alone, nothing moves: the occlusion is the
    // ambient's, never a light's
    if hardware_adapters().is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let points = [-0.32f32, -0.36, -0.45, -0.7, -1.6, 0.0];
    let gtao = Some(Gtao {
        radius: 0.4,
        strength: 1.0,
    });
    let without = floor_beside_a_box(None, false, &points);
    let with = floor_beside_a_box(gtao, false, &points);
    let lit_without = floor_beside_a_box(None, true, &points);
    let lit_with = floor_beside_a_box(gtao, true, &points);
    let mut failures = Vec::new();
    for (((name, plain), (_, occluded)), ((_, lit_plain), (_, lit_occluded))) in without
        .iter()
        .zip(&with)
        .zip(lit_without.iter().zip(&lit_with))
    {
        eprintln!(
            "{name}: ambient without {plain:?} with {occluded:?}; lit without {lit_plain:?} with {lit_occluded:?}"
        );
        let open = plain[4];
        // without it the floor is the same everywhere it is open to the sky
        if plain[..5].iter().any(|red| (red - open).abs() > 1) {
            failures.push(format!("{name}: without :gtao the floor varies {plain:?}"));
        }
        // with it: darker toward the box, by a clear margin at its foot (both GPUs 162 169 175
        // 177 against 177: a grey floor's occlusion there, 0.7 or so, given back to about 0.82 by
        // its own albedo of 0.5)
        if !(occluded[0] + 10 < open
            && occluded[0] <= occluded[1]
            && occluded[1] <= occluded[2]
            && occluded[2] <= occluded[3]
            && occluded[3] <= open + 1)
        {
            failures.push(format!(
                "{name}: not darkening toward the box {occluded:?} (open {open})"
            ));
        }
        // the open floor and the box's top untouched
        if (occluded[4] - plain[4]).abs() > 2 || (occluded[5] - plain[5]).abs() > 2 {
            failures.push(format!(
                "{name}: the open floor or the box's top moved {plain:?} → {occluded:?}"
            ));
        }
        // a light's own light untouched anywhere
        if lit_plain
            .iter()
            .zip(lit_occluded)
            .any(|(before, after)| (before - after).abs() > 1)
        {
            failures.push(format!(
                "{name}: a light moved {lit_plain:?} → {lit_occluded:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hair_covers_and_shines_on_the_gpu() {
    // seen from above: a 1 m hair card over nothing, half covered (alpha at its cutoff) and
    // fully covered, lit and seen straight down, its strands running along z (UV v): what
    // reaches the picture over black
    let side = 128u32;
    let card = Arc::new(square(0.0, 0.5));
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    let hair = |opacity: f32| Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            surface: Surface::Hair,
            double_sided: true,
            cutoff: 0.5,
            roughness: 0.4,
            specular: 0.5,
            color: [0.8, 0.6, 0.3, opacity],
            ..Material::default()
        },
    };
    // a byte as light, and whether `half` is half the light of `whole` (within 4 %): coverage
    // mixes light since ADR-859, so half covered over black is half the light, not half the byte
    let light = |byte: i32| crate::host::gui::mesh::srgb_to_linear(byte as f32 / 255.0);
    let halved = |half: i32, whole: i32| (light(half) * 2.0 / light(whole) - 1.0).abs() < 0.04;
    let cases: Vec<(f32, Scene)> = [0.5f32, 1.0]
        .into_iter()
        .map(|opacity| {
            let mut seen = scene.clone();
            seen.draws = vec![hair(opacity)];
            (opacity, seen)
        })
        .collect();
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut gpu_reds = Vec::new();
        for (opacity, scene) in &cases {
            let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
                continue;
            };
            gpu.upload_mesh(1, &card);
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            let pixels = gpu.read_pixels();
            let gpu_red = i32::from(pixels[((64 * side + 64) * 3) as usize]);
            eprintln!("{name}: hair at opacity {opacity}: {gpu_red}");
            gpu_reds.push(gpu_red);
        }
        // half covered is half the light over black, and fully covered it is lit
        if let [half, whole] = gpu_reds[..]
            && (!halved(half, whole) || whole < 128)
        {
            failures.push(format!(
                "{name}: half covered {half} against whole {whole} (half the light, lit)"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The scene passes' timestamps (ADR-801): a few frames drawn, the card's time on the scene is
/// read back into `scene_gpu_times`, never waited on, and is a time a frame could take.
#[test]
fn a_scene_is_timed_on_the_gpu_a_few_frames_late() {
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let adapters: Vec<_> = hardware_adapters()
        .into_iter()
        .filter(|adapter| adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY))
        .collect();
    if adapters.is_empty() {
        eprintln!("skipped: no hardware GPU adapter with timestamp queries here");
        return;
    }
    let mesh = mesh();
    let scene = scene();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut gpu = match GpuWindow::offscreen(adapter, SIDE, SIDE) {
            Ok(gpu) => gpu,
            Err(error) => {
                eprintln!("skipped {name}: {error}");
                continue;
            }
        };
        gpu.upload_mesh(1, &mesh);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        let before = scene_gpu_times().len();
        // each read-back waits for the card, so the frame after it finds the stamps mapped
        for _ in 0..4 {
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels();
        }
        let times = scene_gpu_times();
        let newest = times.last().copied();
        eprintln!(
            "{name}: {} frames timed, newest {newest:?}",
            times.len() - before.min(times.len())
        );
        let newest = newest.unwrap_or_else(|| panic!("{name}: no frame was timed"));
        assert_eq!(newest.scenes, 1, "{name}: one scene a frame");
        assert!(
            newest.scene_us > 0.0 && newest.scene_us < 1_000_000.0,
            "{name}: the scene pass took {} us",
            newest.scene_us
        );
    }
}

/// ADR-805: a soft slab facing the camera with a ball pressed 5 cm into it. Its skin is laid onto
/// the ball (a bowl, facing into it) and rises in a ring round it; the same slab unpressed (no
/// contacts, or not `:deform`) is drawn as before. ADR-949: the ball owned by a body (`:palette 0`)
/// dents the slab drawn on that palette and leaves the slab drawn on another (a second woman, her
/// joints numbered as the first's) as unpressed, pixel for pixel.
#[test]
fn a_ball_pressed_into_soft_skin_dents_it_on_the_gpu() {
    // (it draws pressed skin, and a frame that does serves whatever read-back is asked for that
    // draw (ADR-841, ADR-847, ADR-848): it takes its turn even if it asks for none)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use crate::host::gui::mesh::Contact;
    let side = 96u32;
    // a 1 × 1 slab at z = 0.5 facing the camera (−z), 48 × 48 squares, all soft
    let cells = 48usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    for row in 0..=cells {
        for column in 0..=cells {
            let x = column as f32 / cells as f32 - 0.5;
            let y = row as f32 / cells as f32 - 0.5;
            positions.extend_from_slice(&[x, y, 0.5]);
            normals.extend_from_slice(&[0.0, 0.0, -1.0]);
        }
    }
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let corner = (row * (cells + 1) + column) as u32;
            let next = corner + (cells + 1) as u32;
            // (wound to face the camera, so neither painter turns its normals round)
            indices.extend_from_slice(&[corner, corner + 1, next, corner + 1, next + 1, next]);
        }
    }
    let count = (cells + 1) * (cells + 1);
    let slab = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            indices_wide: true,
            softness: bytes_of(&vec![1.0; count]),
            ..MeshParts::default()
        })
        .expect("a slab"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // seen from in front and a little to the side, lit from the upper left
    scene.lights = vec![Light::directional([0.6, -0.5, 0.6], [1.0, 1.0, 1.0])];
    let draw = |deform: bool| Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            surface: Surface::Standard,
            deform,
            double_sided: true,
            roughness: 0.6,
            specular: 0.0,
            color: [0.8, 0.8, 0.8, 1.0],
            ..Material::default()
        },
    };
    // a ball of radius 0.2 whose surface reaches 5 cm past the slab
    let ball = Contact::Sphere {
        centre: [0.0, 0.0, 0.35],
        radius: 0.2,
    };
    let shoot = |deform: bool, contacts: Vec<Contact>| {
        let mut scene = scene.clone();
        scene.draws = vec![draw(deform)];
        scene.contacts = contacts;
        scene
    };
    // (pressed and dragged 2 cm sideways by its friction, ADR-805's `:drag`)
    let mut pressed = shoot(true, vec![ball]);
    pressed.contact_drags = vec![[0.02, 0.0, 0.0]];
    let plain = shoot(true, vec![]);
    let not_deformed = shoot(false, vec![ball]);
    // ADR-816: the same ball acting only where x > 0 (`:within`): its left half drawn as the
    // unpressed slab
    let mut half = pressed.clone();
    half.contact_withins = vec![[1.0, 0.0, 0.0, 0.0]];
    // ADR-949: two bodies' palettes (each one still joint), the ball the first's; the slab drawn
    // on the first's palette, then on the second's, beside the second's slab unpressed
    let on_palette = |scene: &Scene, palette: usize, owned: bool| {
        let mut scene = scene.clone();
        let still: Arc<[f32]> = Arc::from(
            &[
                1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ][..],
        );
        scene.palettes = vec![still.clone(), still];
        scene.draws[0].palette = Some(palette);
        if owned {
            scene.contact_owners = vec![Some(0)];
        }
        scene
    };
    // ADR-973: the same ball, let lay skin 5 cm (`:squash`) where softness gives 2
    let mut squashed = pressed.clone();
    squashed.contact_squashes = vec![0.05];
    let owned_mine = on_palette(&pressed, 0, true);
    let owned_other = on_palette(&pressed, 1, true);
    let plain_other = on_palette(&plain, 1, false);
    let difference = |a: &[u8], b: &[u8]| -> u64 {
        a.chunks(3)
            .zip(b.chunks(3))
            .map(|(x, y)| u64::from(x[0].abs_diff(y[0])))
            .sum()
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut frames = Vec::new();
        for scene in [
            &pressed,
            &plain,
            &not_deformed,
            &half,
            &owned_mine,
            &owned_other,
            &plain_other,
            &squashed,
        ] {
            let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
                continue;
            };
            gpu.upload_mesh(1, &slab);
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            frames.push(gpu.read_pixels());
        }
        if frames.len() < 8 {
            continue;
        }
        let dent = difference(&frames[0], &frames[1]);
        let squashed_apart = difference(&frames[7], &frames[0]);
        let unchanged = difference(&frames[1], &frames[2]);
        // the far side of the `:within` unpressed, its near side pressed
        let left_apart = (0..side as usize)
            .flat_map(|row| (0..side as usize / 3).map(move |column| row * side as usize + column))
            .filter(|at| frames[3][at * 3].abs_diff(frames[1][at * 3]) > 4)
            .count();
        let near_dent = difference(&frames[3], &frames[1]);
        // its owner's slab dented as the ball dents it, another body's left as unpressed
        let owner_dent = difference(&frames[4], &frames[1]);
        let other_apart = difference(&frames[5], &frames[6]);
        eprintln!(
            "{name}: dent {dent}, unpressed apart {unchanged}; within: far side {left_apart} \
             pixels apart, near side dent {near_dent}; owned: its body's dent {owner_dent}, \
             another body's apart {other_apart}; squashed further: {squashed_apart}"
        );
        if dent < 500
            || squashed_apart < 100
            || unchanged > 0
            || left_apart >= 20
            || near_dent <= 100
            || owner_dent < 500
            || other_apart > 0
        {
            failures.push(format!(
                "{name}: dent {dent}, unpressed apart {unchanged}; within: far side \
                 {left_apart} pixels apart, near side dent {near_dent}; owned: its body's dent \
                 {owner_dent}, another body's apart {other_apart}; squashed further: {squashed_apart}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-805/810: contacts past the sixteenth. A soft slab with 21 contacts: a ball pressing and
/// dragging it at slot 4, and twenty far balls that press nothing, among them an `:only` at 17
/// and at 20 and a `:within` at 19. A skip mask of 16 bits (the CPU painter's, until 1f94bcc89)
/// wraps slot 20's `:only` onto slot 4, and the slab is never pressed there. Drawn, the 21 must
/// be the ball alone.
#[test]
fn contacts_past_sixteen_press_and_drag_on_the_gpu() {
    // (it draws pressed skin, and a frame that does serves whatever read-back is asked for that
    // draw (ADR-841, ADR-847, ADR-848): it takes its turn even if it asks for none)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use crate::host::gui::mesh::Contact;
    let side = 96u32;
    let cells = 48usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    for row in 0..=cells {
        for column in 0..=cells {
            positions.extend_from_slice(&[
                column as f32 / cells as f32 - 0.5,
                row as f32 / cells as f32 - 0.5,
                0.5,
            ]);
            normals.extend_from_slice(&[0.0, 0.0, -1.0]);
        }
    }
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let corner = (row * (cells + 1) + column) as u32;
            let next = corner + (cells + 1) as u32;
            indices.extend_from_slice(&[corner, corner + 1, next, corner + 1, next + 1, next]);
        }
    }
    let count = (cells + 1) * (cells + 1);
    let slab = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            indices_wide: true,
            softness: bytes_of(&vec![1.0; count]),
            ..MeshParts::default()
        })
        .expect("a slab"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.lights = vec![Light::directional([0.6, -0.5, 0.6], [1.0, 1.0, 1.0])];
    scene.draws = vec![Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            surface: Surface::Standard,
            deform: true,
            double_sided: true,
            roughness: 0.6,
            specular: 0.0,
            color: [0.8, 0.8, 0.8, 1.0],
            ..Material::default()
        },
    }];
    let ball = Contact::Sphere {
        centre: [0.0, 0.0, 0.35],
        radius: 0.2,
    };
    let far = Contact::Sphere {
        centre: [0.0, 0.0, -10.0],
        radius: 0.1,
    };
    let drag = [0.02, 0.0, 0.0];
    let none = [u16::MAX; 4];
    // the ball alone, pressing and dragging: what the 21 must draw
    let mut alone = scene.clone();
    alone.contacts = vec![ball];
    alone.contact_drags = vec![drag];
    // the 21: the ball at slot 4, an `:only` (joint 0) at 17 and 20, a `:within` at 19
    let mut many = scene.clone();
    many.contacts = (0..21)
        .map(|slot| if slot == 4 { ball } else { far })
        .collect();
    many.contact_drags = (0..21)
        .map(|slot| if slot == 4 { drag } else { [0.0; 3] })
        .collect();
    many.contact_onlys = (0..21)
        .map(|slot| {
            if slot == 17 || slot == 20 {
                [0, u16::MAX, u16::MAX, u16::MAX]
            } else {
                none
            }
        })
        .collect();
    many.contact_withins = (0..21)
        .map(|slot| {
            if slot == 19 {
                [1.0, 0.0, 0.0, 0.0]
            } else {
                [0.0; 4]
            }
        })
        .collect();
    let plain = scene.clone();
    let apart = |a: &[u8], b: &[u8]| -> usize {
        a.chunks(3)
            .zip(b.chunks(3))
            .filter(|(x, y)| x[0].abs_diff(y[0]) > 24)
            .count()
    };
    // (red summed over the picture, as the ball's test measures a dent: a dent shades many pixels
    // a little)
    let difference = |a: &[u8], b: &[u8]| -> u64 {
        a.chunks(3)
            .zip(b.chunks(3))
            .map(|(x, y)| u64::from(x[0].abs_diff(y[0])))
            .sum()
    };
    let pixels = (side * side) as usize;
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Some(frames) = gpu_frames(adapter, side, &[(1, &slab)], &[&alone, &many, &plain])
        else {
            continue;
        };
        let dent = difference(&frames[0], &frames[2]);
        let from_alone = apart(&frames[1], &frames[0]);
        let dented = difference(&frames[1], &frames[2]);
        eprintln!(
            "{name}: the ball's dent {dent}; 21 contacts: {from_alone} pixels apart from the ball \
             alone's of {pixels}, dented {dented} from the unpressed slab"
        );
        if dent <= 500 || from_alone > pixels / 50 || dented <= 500 {
            failures.push(format!(
                "{name}: the ball's dent {dent}; 21 contacts: {from_alone} pixels apart from the \
                 ball alone, dented {dented} from unpressed"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-812: a slab skinned to one joint, its left half bone (softness 0) and its right half soft
/// (1), drawn `:loose` toward a lagging palette 10 cm above its own at amount 0.5: its right half
/// is drawn 5 cm up and its left where it was; without `:loose` (or at amount 0) it is drawn as
/// its own palette puts it.
#[test]
fn loose_flesh_follows_its_lagging_bones_on_the_gpu() {
    // (it draws pressed skin, and a frame that does serves whatever read-back is asked for that
    // draw (ADR-841, ADR-847, ADR-848): it takes its turn even if it asks for none)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use crate::host::gui::mesh::Loose;
    let side = 96u32;
    let cells = 48usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut softness = Vec::new();
    for row in 0..=cells {
        for column in 0..=cells {
            let x = column as f32 / cells as f32 - 0.5;
            let y = row as f32 / cells as f32 - 0.5;
            positions.extend_from_slice(&[x, y * 0.6, 0.5]);
            normals.extend_from_slice(&[0.0, 0.0, -1.0]);
            softness.push(if x > 0.0 { 1.0f32 } else { 0.0 });
        }
    }
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let corner = (row * (cells + 1) + column) as u32;
            let next = corner + (cells + 1) as u32;
            indices.extend_from_slice(&[corner, corner + 1, next, corner + 1, next + 1, next]);
        }
    }
    let count = (cells + 1) * (cells + 1);
    let slab = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            indices_wide: true,
            // every vertex wholly on joint 0
            joints: vec![0u8; count * 4],
            weights: bytes_of(&[1.0f32, 0.0, 0.0, 0.0].repeat(count)),
            softness: bytes_of(&softness),
            ..MeshParts::default()
        })
        .expect("a slab"),
    );
    let identity: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let mut lifted = identity;
    lifted[13] = 0.1;
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.lights = vec![Light::directional([0.6, -0.5, 0.6], [1.0, 1.0, 1.0])];
    scene.palettes = vec![Arc::from(&identity[..]), Arc::from(&lifted[..])];
    let shoot = |loose: Option<Loose>| {
        let mut scene = scene.clone();
        scene.draws = vec![Draw {
            loose,
            mesh: 1,
            model: identity,
            palette: Some(0),
            morphs: vec![],
            material: Material {
                surface: Surface::Standard,
                deform: true,
                double_sided: true,
                roughness: 0.6,
                specular: 0.0,
                color: [0.8, 0.8, 0.8, 1.0],
                ..Material::default()
            },
        }];
        scene
    };
    let loose = shoot(Some(Loose {
        palette: 1,
        amount: 0.5,
    }));
    let plain = shoot(None);
    let still = shoot(Some(Loose {
        palette: 1,
        amount: 0.0,
    }));
    // the left third of the picture (bone) unmoved, the right third moved
    let third = |pixels: &[u8], right: bool| -> Vec<u8> {
        (0..side as usize)
            .flat_map(|row| {
                let columns = if right {
                    (2 * side as usize / 3)..side as usize
                } else {
                    0..side as usize / 3
                };
                columns.map(move |column| (row * side as usize + column) * 3)
            })
            .map(|at| pixels[at])
            .collect()
    };
    let apart = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .filter(|(x, y)| x.abs_diff(**y) > 24)
            .count()
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Some(frames) = gpu_frames(adapter, side, &[(1, &slab)], &[&loose, &plain, &still])
        else {
            continue;
        };
        let bone_moved = apart(&third(&frames[0], false), &third(&frames[1], false));
        let flesh_moved = apart(&third(&frames[0], true), &third(&frames[1], true));
        let still_apart = apart(&frames[2], &frames[1]);
        eprintln!(
            "{name}: bone moved {bone_moved}, soft flesh moved {flesh_moved}, amount 0 apart \
             {still_apart}"
        );
        // (5 cm is about two rows of the picture: the soft third's top and bottom edges move,
        // about 32 columns each)
        if bone_moved > 0 || flesh_moved < 20 || still_apart > 0 {
            failures.push(format!(
                "{name}: bone moved {bone_moved}, soft flesh moved {flesh_moved}, amount 0 apart \
                 {still_apart}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-813: a `:fibres` strand seen from above, at its real width. Half a pixel wide it
/// covers about half its pixel, blended over the black behind (no hash, no mask); sixteen
/// pixels wide it covers its pixel wholly; and nothing is drawn beside it. Its passes'
/// pipelines (`fibres.rs`, `fs_fibre_*`) are made and validated here.
#[test]
fn a_fibre_strand_covers_its_pixel_by_its_real_width() {
    let side = 128u32;
    // one strand along z through the middle, from z = −2 (its root) to z = 2 (its tip): two
    // vertices a point, its normal its direction, uv.x its side, uv.y 1 at the root
    let strand = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[0.0, 0.0, -2.0, 0.0, 0.0, -2.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0]),
            normals: bytes_of(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
            uvs: bytes_of(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]),
            indices: [0u16, 1, 2, 1, 3, 2]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a strand"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // seen straight down: 0.25 of the picture's half a metre, so 16 pixels a metre
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    let fibre = |width: f32| Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            surface: Surface::Strands,
            fibres: true,
            double_sided: true,
            strand_width: [width, width],
            roughness: 0.6,
            specular: 0.0,
            color: [0.9, 0.6, 0.3, 1.0],
            ..Material::default()
        },
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut reds = Vec::new();
        for width in [1.0f32 / 32.0, 1.0] {
            let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
                continue;
            };
            gpu.upload_mesh(1, &strand);
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            scene.draws = vec![fibre(width)];
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            let pixels = gpu.read_pixels();
            let red = |x: u32| i32::from(pixels[((64 * side + x) * 3) as usize]);
            // the strand's column (it runs between pixels 63 and 64) and well beside it
            let across = (red(63) + red(64), red(40));
            eprintln!(
                "{name}: a fibre {width} m wide: red in its column {}, beside it {}",
                across.0, across.1
            );
            reds.push(across);
        }
        if reds.len() < 2 {
            continue;
        }
        let (thin, wide) = (reds[0], reds[1]);
        assert!(
            wide.0 > 100,
            "{name}: a wide fibre covers its pixels: {wide:?}"
        );
        assert!(
            thin.0 > 10 && thin.0 * 10 < wide.0 * 7,
            "{name}: half a pixel wide covers part: {thin:?} against {wide:?}"
        );
        assert!(
            thin.1 < 3 && wide.1 < 3,
            "{name}: nothing beside it: {thin:?} {wide:?}"
        );
    }
}

/// ADR-813: a strand along z, seen from above, with glass at z = 1 facing back along it
/// (`:clamp-planes`). Its part past the glass is laid onto it, so nothing of it is drawn beyond
/// z = 1 and it is drawn as before short of it; without the plane it reaches z = 2.
#[test]
fn a_strand_is_laid_on_its_clamp_plane_on_the_gpu() {
    let side = 128u32;
    let strand = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[0.0, 0.0, -2.0, 0.0, 0.0, -2.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0]),
            normals: bytes_of(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
            uvs: bytes_of(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]),
            indices: [0u16, 1, 2, 1, 3, 2]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a strand"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // seen straight down, 16 pixels a metre: z = 0.5 at row 72, z = 1.5 at row 88
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    let shoot = |planes: Vec<[f32; 4]>| {
        let mut scene = scene.clone();
        scene.draws = vec![Draw {
            loose: None,
            mesh: 1,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: Material {
                surface: Surface::Strands,
                double_sided: true,
                strand_width: [0.25, 0.25],
                roughness: 0.6,
                specular: 0.0,
                color: [0.9, 0.6, 0.3, 1.0],
                clamp_planes: planes,
                ..Material::default()
            },
        }];
        scene
    };
    // the glass: normal −z (the strand keeps to z < 1), −z · (0, 0, 1) = −1
    let clamped = shoot(vec![[0.0, 0.0, -1.0, -1.0]]);
    let free = shoot(vec![]);
    let red = |pixels: &[u8], row: u32| i32::from(pixels[((row * side + 64) * 3) as usize]);
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Some(frames) = gpu_frames(adapter, side, &[(1, &strand)], &[&clamped, &free]) else {
            continue;
        };
        let (past, short, free_past) = (
            red(&frames[0], 88),
            red(&frames[0], 72),
            red(&frames[1], 88),
        );
        eprintln!(
            "{name}: past the glass {past}, short of it {short}, the free strand {free_past}"
        );
        if past >= 3 || short <= 40 || free_past <= 40 {
            failures.push(format!(
                "{name}: past the glass {past}, short of it {short}, the free strand there \
                 {free_past}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-921: a strand kept off the scene's `:keep-off` capsules has its points kept once a frame by
/// `cs_strand_kept`, and every pass reads them. The strand of the clamp-plane test, seen from
/// above: with a capsule round its far end (axis x = 0.25, radius 0.5) that end is drawn moved to
/// x = −0.25, so near it the strand lies left of its column; and with the capsule far away the
/// frame is the one drawn with no capsule at all (the vertex stage's own keeping, which
/// `cs_strand_kept` takes over), to a level.
#[test]
fn a_strand_is_kept_off_a_capsule_once_a_frame_on_the_gpu() {
    let side = 128u32;
    let strand = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[0.0, 0.0, -2.0, 0.0, 0.0, -2.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0]),
            normals: bytes_of(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
            uvs: bytes_of(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]),
            indices: [0u16, 1, 2, 1, 3, 2]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a strand"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // seen straight down, 16 pixels a metre: x = 0 at column 64, z = 1.625 at row 90
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    let shoot = |kept: bool, capsules: Vec<[f32; 7]>| {
        let mut scene = scene.clone();
        scene.keep_off = capsules;
        scene.draws = vec![Draw {
            loose: None,
            mesh: 1,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: Material {
                surface: Surface::Strands,
                double_sided: true,
                strand_width: [0.25, 0.25],
                roughness: 0.6,
                specular: 0.0,
                color: [0.9, 0.6, 0.3, 1.0],
                keep_off: kept,
                ..Material::default()
            },
        }];
        scene
    };
    let round_its_end = shoot(true, vec![[0.25, -1.0, 2.0, 0.25, 1.0, 2.0, 0.5]]);
    let far_away = shoot(true, vec![[20.0, -1.0, 20.0, 20.0, 1.0, 20.0, 0.5]]);
    let none = shoot(false, vec![]);
    let red = |pixels: &[u8], column: u32, row: u32| {
        i32::from(pixels[((row * side + column) * 3) as usize])
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Some(frames) = gpu_frames(
            adapter,
            side,
            &[(1, &strand)],
            &[&round_its_end, &far_away, &none],
        ) else {
            continue;
        };
        // (near its far end the kept strand lies at x ≈ −0.23, column 60; the free one at 64)
        let (kept_left, kept_own, free_left, free_own) = (
            red(&frames[0], 59, 90),
            red(&frames[0], 65, 90),
            red(&frames[2], 59, 90),
            red(&frames[2], 65, 90),
        );
        let most_apart = frames[1]
            .iter()
            .zip(&frames[2])
            .map(|(kept, free)| (i32::from(*kept) - i32::from(*free)).abs())
            .max()
            .unwrap_or(0);
        eprintln!(
            "{name}: kept left of its column {kept_left}, in it {kept_own}; free {free_left}, \
             {free_own}; a far capsule against none: {most_apart} levels apart at most"
        );
        if kept_left <= 40 || kept_own >= 3 || free_left >= 3 || free_own <= 40 || most_apart > 1 {
            failures.push(format!(
                "{name}: kept left of its column {kept_left}, in it {kept_own}; free \
                 {free_left}, {free_own}; a far capsule against none {most_apart} levels apart"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-960: a tress laid out as her hair is (`mesh::wavy_tress`: 24 points a strand), stored once a
/// point and drawn as a kept strand, draws as its
/// twin kept as vertices does, half of it in a cast shadow. (What only the fibre passes draw of a
/// stored mesh, its curves and its points' lit shadow, is held by
/// `a_kept_strands_own_words_are_read_by_its_meshs_layout`: a `:fibres` scene draws nothing in
/// these tests yet.)
#[test]
fn a_stored_tress_draws_as_its_vertices_do_on_the_gpu() {
    let side = 256u32;
    let stored = Arc::new(crate::host::gui::mesh::wavy_tress(false));
    let vertices = Arc::new(crate::host::gui::mesh::wavy_tress(true));
    // a roof out of the camera's sight, 3 m up on its left, its shadow over the tress's left half
    let roof = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[
                -12.0, 3.0, -6.0, -3.0, 3.0, -6.0, -12.0, 3.0, 6.0, -3.0, 3.0, 6.0,
            ]),
            normals: bytes_of(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0]),
            uvs: bytes_of(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0]),
            indices: [0u16, 2, 1, 1, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a roof"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // seen straight down, 32 pixels a metre
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    let mut light = Light::directional([1.0, -1.0, 0.0], [0.3, 0.3, 0.3]);
    light.shadow = Some(Shadow::default());
    scene.lights = vec![light];
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let shoot = |mesh: u32| {
        let mut scene = scene.clone();
        scene.draws = vec![
            Draw {
                loose: None,
                mesh,
                model: identity,
                palette: None,
                morphs: vec![],
                material: Material {
                    surface: Surface::Strands,
                    double_sided: true,
                    strand_width: [0.12, 0.12],
                    roughness: 0.6,
                    specular: 0.0,
                    color: [0.9, 0.6, 0.3, 1.0],
                    ..Material::default()
                },
            },
            Draw {
                loose: None,
                mesh: 3,
                model: identity,
                palette: None,
                morphs: vec![],
                material: Material::default(),
            },
        ];
        scene
    };
    let (from_points, from_vertices) = (shoot(1), shoot(2));
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Some(frames) = gpu_frames(
            adapter,
            side,
            &[(1, &stored), (2, &vertices), (3, &roof)],
            &[&from_points, &from_vertices],
        ) else {
            continue;
        };
        let red = |frame: &[u8], column: u32, row: u32| {
            i32::from(frame[((row * side + column) * 3) as usize])
        };
        // (the tress's brightest red, left of the middle in the roof's shadow and right of it lit)
        let brightest = |frame: &[u8], columns: std::ops::Range<u32>| {
            columns
                .flat_map(|column| (8..side - 8).map(move |row| (column, row)))
                .map(|(column, row)| red(frame, column, row))
                .max()
                .unwrap_or(0)
        };
        let (shaded, lit) = (
            brightest(&frames[1], 40..100),
            brightest(&frames[1], 156..216),
        );
        let apart: Vec<i32> = frames[0]
            .iter()
            .zip(&frames[1])
            .map(|(point, vertex)| (i32::from(*point) - i32::from(*vertex)).abs())
            .collect();
        let most = apart.iter().copied().max().unwrap_or(0);
        let differing = apart.iter().filter(|levels| **levels > 2).count();
        let drawn = frames[1].iter().filter(|level| **level > 8).count();
        eprintln!(
            "{name}: {drawn} channels drawn, shaded side's red {shaded}, lit side's {lit}; \
             stored against vertices {most} levels apart at most, {differing} channels over 2"
        );
        if drawn < 3000 || lit < shaded + 20 || differing > drawn / 200 {
            failures.push(format!(
                "{name}: {drawn} channels drawn, shaded {shaded} lit {lit}; {differing} channels \
                 over 2 levels apart (at most {most})"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-814: a tube bent 90° at its joint, seen side on, its vertices turning about their centres
/// of rotation: fuller at the bend than the same tube with its joints' matrices blended (which
/// collapses there).
#[test]
fn a_bent_tube_turns_about_its_centres_on_the_gpu() {
    let side = 96u32;
    let (rings, sides) = (21usize, 16usize);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut joints = Vec::new();
    let mut weights = Vec::new();
    for ring in 0..rings {
        let y = ring as f32 / (rings - 1) as f32 * 1.2 - 0.6;
        let upper = ((y + 0.2) / 0.4).clamp(0.0, 1.0);
        for around in 0..sides {
            let angle = around as f32 / sides as f32 * std::f32::consts::TAU;
            positions.extend_from_slice(&[0.2 * angle.cos(), y, 0.2 * angle.sin()]);
            normals.extend_from_slice(&[angle.cos(), 0.0, angle.sin()]);
            joints.extend_from_slice(&[0u8, 1, 0, 0]);
            weights.extend_from_slice(&[1.0 - upper, upper, 0.0, 0.0]);
        }
    }
    let mut indices: Vec<u32> = Vec::new();
    for ring in 0..rings - 1 {
        for around in 0..sides {
            let a = (ring * sides + around) as u32;
            let b = (ring * sides + (around + 1) % sides) as u32;
            let (c, d) = (a + sides as u32, b + sides as u32);
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    let parts = || MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        joints: joints.clone(),
        weights: bytes_of(&weights),
        indices: indices
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect(),
        indices_wide: true,
        ..MeshParts::default()
    };
    let blended = Arc::new(Mesh::from_parts(parts()).expect("a tube"));
    // (each vertex blended across the joint turns about its ring's point on the axis, so the ring
    // turns whole; one on a single bone is its own centre: what Le & Hodgins' centres give a
    // straight tube, the painter's part being only to turn each vertex about the one it is given)
    let found: Vec<[f32; 3]> = blended
        .positions
        .iter()
        .zip(&blended.weights)
        .map(|(position, weights)| {
            if weights[0] > 0.0 && weights[1] > 0.0 {
                [0.0, position[1], 0.0]
            } else {
                *position
            }
        })
        .collect();
    let turning = Arc::new(
        Mesh::from_parts(MeshParts {
            centres: bytes_of(&found.concat()),
            ..parts()
        })
        .expect("a tube with centres"),
    );
    let identity: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    // the upper bone turned 90° about z through the joint
    let bent: [f32; 16] = [
        0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.lights = vec![Light::directional([0.3, -0.5, 0.8], [1.0, 1.0, 1.0])];
    scene.palettes = vec![Arc::from(&[identity, bent].concat()[..])];
    scene.draws = vec![Draw {
        loose: None,
        mesh: 1,
        model: identity,
        palette: Some(0),
        morphs: vec![],
        material: Material {
            surface: Surface::Standard,
            double_sided: true,
            roughness: 0.6,
            specular: 0.0,
            color: [0.8, 0.8, 0.8, 1.0],
            ..Material::default()
        },
    }];
    let covered =
        |pixels: &[u8], stride: usize| pixels.chunks(stride).filter(|pixel| pixel[0] > 8).count();
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let (Some(blended), Some(turning)) = (
            gpu_frames(adapter, side, &[(1, &blended)], &[&scene]),
            gpu_frames(adapter, side, &[(1, &turning)], &[&scene]),
        ) else {
            continue;
        };
        let (blended, turning) = (covered(&blended[0], 3), covered(&turning[0], 3));
        eprintln!("{name}: covered blended {blended}, turning {turning}");
        // turning about its centres, the bend keeps its fullness
        if turning <= blended + 40 {
            failures.push(format!(
                "{name}: covered turning {turning} against blended {blended}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-817: a skin quad facing the camera, lit from the side, with a hand-made compress map
/// tilted along +u, a flat stretch map and a mask marking zone one: at zone one's weight 1 the
/// tilt turns its shading; at weight 0 it is drawn as without wrinkles.
#[test]
fn wrinkles_turn_the_skins_normal_on_the_gpu() {
    use crate::host::gui::mesh::Wrinkles;
    let side = 64u32;
    let positions = [
        -0.5f32, -0.5, 0.5, 0.5, -0.5, 0.5, 0.5, 0.5, 0.5, -0.5, 0.5, 0.5,
    ];
    let normals = [0.0f32, 0.0, -1.0].repeat(4);
    let uvs = [0.0f32, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
    // the second set mirrored in u: read by it (`:uv 1`), the wrinkles are where the head's own
    // layout says
    let uvs2 = [1.0f32, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0];
    let tangents = [1.0f32, 0.0, 0.0, 1.0].repeat(4);
    let quad = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            uvs: bytes_of(&uvs),
            uvs2: bytes_of(&uvs2),
            tangents: bytes_of(&tangents),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a quad"),
    );
    // 4 × 4 textures: the compress map tilted along +u (red 192: a tilt of 0.5), the stretch map
    // flat, zone one's mask full, the second mask empty
    let texture = |texel: [u8; 4]| texel.repeat(16);
    let compress = texture([192, 128, 255, 255]);
    let stretch = texture([128, 128, 255, 255]);
    let first = texture([255, 0, 0, 0]);
    let second = texture([0, 0, 0, 0]);
    // a flat compress map whose alpha says the skin lies a quarter open once folded (ADR-874)
    let hollow = texture([128, 128, 255, 64]);
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.lights = vec![Light::directional([0.8, 0.0, 0.6], [1.0, 1.0, 1.0])];
    let shoot = |compress: u32, weight: f32| {
        let mut scene = scene.clone();
        let mut weights = [0.0f32; 8];
        weights[0] = weight;
        scene.draws = vec![Draw {
            loose: None,
            mesh: 1,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: Material {
                surface: Surface::Skin,
                double_sided: true,
                specular: 0.0,
                color: [0.8, 0.8, 0.8, 1.0],
                wrinkles: Some(Wrinkles {
                    compress,
                    stretch: 12,
                    masks: [13, 14],
                    weights,
                    uv: 1,
                }),
                ..Material::default()
            },
        }];
        scene
    };
    let folded = shoot(11, 1.0);
    let still = shoot(11, 0.0);
    // (under the sky alone: a fold's shade is occlusion, which a light's direct light does not take)
    let under_sky = |compress: u32, weight: f32| {
        let mut scene = shoot(compress, weight);
        scene.lights = vec![];
        scene.ambient_sh = Some(uniform_ambient(0.6));
        scene
    };
    let (shaded, open, plain) = (under_sky(15, 1.0), under_sky(15, 0.0), under_sky(11, 0.0));
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut frames = Vec::new();
        for scene in [&folded, &still, &shaded, &open, &plain] {
            let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
                continue;
            };
            gpu.upload_mesh(1, &quad);
            for (handle, rgba) in [
                (11, &compress),
                (12, &stretch),
                (13, &first),
                (14, &second),
                (15, &hollow),
            ] {
                gpu.upload_texture(handle, rgba, 4, 4, crate::host::gui::TextureFilter::Data);
            }
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            frames.push(gpu.read_pixels());
        }
        if frames.len() < 5 {
            continue;
        }
        let at = ((side / 2 * side + side / 2) * 3) as usize;
        eprintln!(
            "{name}: centre red folded {} still {}",
            frames[0][at], frames[1][at]
        );
        // the wrinkle turns the light
        if frames[0][at].abs_diff(frames[1][at]) <= 8 {
            failures.push(format!(
                "{name}: the wrinkle does not turn the light: {} against {}",
                frames[0][at], frames[1][at]
            ));
        }
        // the shade inside a fold (ADR-874): folded, the flat map's alpha
        // of a quarter closes the skin to the sky, darker by far and never black (the skin's own
        // colour bounces some back, ADR-831); at rest it is drawn as a map with no alpha
        eprintln!(
            "{name}: centre red under the sky: shaded {} open {} plain {}",
            frames[2][at], frames[3][at], frames[4][at]
        );
        if frames[3][at].abs_diff(frames[4][at]) > 1 {
            failures.push(format!("{name}: a fold at rest shades the skin"));
        }
        if frames[2][at] as f32 > 0.8 * frames[3][at] as f32 || frames[2][at] < 8 {
            failures.push(format!(
                "{name}: the fold's shade is not the occlusion its alpha asks"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-876: a skin quad facing the light with a flush map whose red marks zone one whole and
/// whose green marks zone two by half: at weight 0 it is drawn as with no flush; zone one at 1
/// takes its green down toward what a full flush leaves of it, its red least; zone two at 1, by
/// its half mask, lies between the two. The GPU painter only (ADR-818).
#[test]
fn a_flush_reddens_a_skin_by_its_zones_weights_on_the_gpu() {
    use crate::host::gui::mesh::Flush;
    let side = 64u32;
    let positions = [
        -0.5f32, -0.5, 0.5, 0.5, -0.5, 0.5, 0.5, 0.5, 0.5, -0.5, 0.5, 0.5,
    ];
    let normals = [0.0f32, 0.0, -1.0].repeat(4);
    let uvs = [0.0f32, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
    let quad = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            uvs: bytes_of(&uvs),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a quad"),
    );
    let zones = [255u8, 128, 0, 0].repeat(16);
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.lights = vec![Light::directional([0.0, 0.0, 1.0], [1.0, 1.0, 1.0])];
    let shoot = |flush: Option<[f32; 4]>| {
        let mut scene = scene.clone();
        scene.draws = vec![Draw {
            loose: None,
            mesh: 1,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: Material {
                surface: Surface::Skin,
                double_sided: true,
                specular: 0.0,
                color: [0.6, 0.6, 0.6, 1.0],
                flush: flush.map(|weights| Flush {
                    map: 11,
                    weights,
                    color: [1.0, 0.5, 0.6],
                    uv: 0,
                }),
                ..Material::default()
            },
        }];
        scene
    };
    let scenes = [
        shoot(None),
        shoot(Some([0.0, 0.0, 0.0, 0.0])),
        shoot(Some([1.0, 0.0, 0.0, 0.0])),
        shoot(Some([0.0, 1.0, 0.0, 0.0])),
    ];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut frames = Vec::new();
        for scene in &scenes {
            let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
                continue;
            };
            gpu.upload_mesh(1, &quad);
            gpu.upload_texture(11, &zones, 4, 4, crate::host::gui::TextureFilter::Data);
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            frames.push(gpu.read_pixels());
        }
        if frames.len() < scenes.len() {
            continue;
        }
        let at = ((side / 2 * side + side / 2) * 3) as usize;
        let pixel = |frame: usize| {
            [
                frames[frame][at],
                frames[frame][at + 1],
                frames[frame][at + 2],
            ]
        };
        let (none, rest, whole, half) = (pixel(0), pixel(1), pixel(2), pixel(3));
        eprintln!(
            "{name}: none {none:?} at rest {rest:?} zone one {whole:?} zone two (half) {half:?}"
        );
        if (0..3).any(|part| none[part].abs_diff(rest[part]) > 1) {
            failures.push(format!("{name}: a flush at rest colours the skin"));
        }
        // (green falls furthest, blue less, red least; a pixel's green is its second byte)
        let fall = |shot: [u8; 3], part: usize| rest[part] as i32 - shot[part] as i32;
        if fall(whole, 1) < 20
            || fall(whole, 1) <= fall(whole, 2)
            || fall(whole, 2) <= fall(whole, 0)
        {
            failures.push(format!(
                "{name}: a whole flush does not take green most, then blue, red least"
            ));
        }
        if fall(half, 1) < 6 || fall(half, 1) >= fall(whole, 1) {
            failures.push(format!(
                "{name}: half a zone's mask is not between none and whole"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_contact_shadow_darkens_what_lies_just_under_a_near_edge_on_the_gpu() {
    // seen from above, lit by one shadowed light grazing in from +x (no ambient): a card 4 mm
    // over the floor. Just past its −x edge the floor is under it on the way to the light, too
    // near for the shadow map to tell (ADR-818): darker with the camera's depth view (the
    // ambient occlusion's, which the contact shadow marches through) than without; open floor
    // is the same either way. The GPU painter only: the CPU painter is brood's frozen fallback.
    let side = 128u32;
    let floor = Arc::new(square(0.0, 2.0));
    let card = Arc::new(square(0.004, 0.1));
    let mut light = Light::directional([-1.0, -0.25, 0.0], [1.0, 1.0, 1.0]);
    light.shadow = Some(Shadow::default());
    let material = Material {
        double_sided: true,
        specular: 0.0,
        ..Material::default()
    };
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // x → clip x × 4 (half a metre across, 4 mm a pixel), z → clip −y × 4, height → depth
    scene.view_proj = [
        4.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -4.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![light];
    scene.ambient_sh = None;
    let draw = |mesh: u32| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: material.clone(),
    };
    scene.draws = vec![draw(1), draw(2)];
    let mut with_depth = scene.clone();
    with_depth.ambient_occlusion = Some(AmbientOcclusion {
        radius: 0.01,
        strength: 1.0,
    });
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    // (pixel columns: the card's −x edge at x −0.1 m is column 64 − 0.1 × 4 × 64 = 38.4)
    let red_at = |pixels: &[u8], column: u32| i32::from(pixels[(64 * side + column) as usize * 3]);
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &card);
        let mut paint = |scene: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let plain = paint(&scene);
        let shaded = paint(&with_depth);
        let under = [37u32, 36].map(|column| (red_at(&plain, column), red_at(&shaded, column)));
        let open = (red_at(&plain, 10), red_at(&shaded, 10));
        eprintln!("{name}: under the edge (plain, contact) {under:?}, open floor {open:?}");
        if !under.iter().any(|(plain, shaded)| shaded + 20 < *plain) {
            failures.push(format!(
                "{name}: no contact shadow under the edge: {under:?}"
            ));
        }
        if (open.0 - open.1).abs() > 3 {
            failures.push(format!("{name}: open floor changed: {open:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn of_two_fibres_over_a_pixel_the_nearer_counts_more_on_the_gpu() {
    // seen from above: a red strand 0.2 m over a blue one, both along z through the middle and
    // each ~0.6 of a pixel wide. Composited front to back (ADR-813, amended), the red one's colour
    // weighs its coverage c and the blue one's c(1 − c): the pixel is redder than blue.
    // Averaged alike (as they once were), the two came out even and hair read over-blended.
    let side = 128u32;
    let strand_at = |height: f32| {
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&[
                    0.0, height, -2.0, 0.0, height, -2.0, 0.0, height, 2.0, 0.0, height, 2.0,
                ]),
                normals: bytes_of(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
                uvs: bytes_of(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]),
                indices: [0u16, 1, 2, 1, 3, 2]
                    .iter()
                    .flat_map(|index| index.to_le_bytes())
                    .collect(),
                ..MeshParts::default()
            })
            .expect("a strand"),
        )
    };
    let near = strand_at(0.2);
    let far = strand_at(0.0);
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    let fibre = |mesh: u32, color: [f32; 4]| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            surface: Surface::Strands,
            fibres: true,
            double_sided: true,
            strand_width: [0.04, 0.04],
            roughness: 0.6,
            specular: 0.0,
            color,
            ..Material::default()
        },
    };
    scene.draws = vec![
        fibre(2, [0.0, 0.0, 1.0, 1.0]),
        fibre(1, [1.0, 0.0, 0.0, 1.0]),
    ];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &near);
        gpu.upload_mesh(2, &far);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
            .expect("an offscreen frame is never skipped");
        let pixels = gpu.read_pixels();
        // (in linear light, what the compositing weighs: the frame's bytes are sRGB, whose curve
        // brings two bright values nearer each other. The strands carry no bake and are lit
        // whole, ADR-877; while a stand-in bake dimmed them the bytes' own ratio passed)
        let channel = |x: u32, c: u32| {
            (f32::from(pixels[((64 * side + x) * 3 + c) as usize]) / 255.0).powf(2.2)
        };
        let red = channel(63, 0) + channel(64, 0);
        let blue = channel(63, 2) + channel(64, 2);
        eprintln!("{name}: over the two fibres red {red} blue {blue}");
        // (each fibre lies over two pixels, ~0.32 of each: front to back gives red ~1/(1 − 0.32) of
        // blue, averaged alike they were even)
        if !(red * 4.0 > blue * 5.0 && blue > 0.0) {
            failures.push(format!(
                "{name}: the nearer fibre does not count more: red {red} blue {blue}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_normal_maps_green_tilts_toward_the_images_up_whatever_the_tangents_w_on_the_gpu() {
    // a quad facing the camera, its image upright (v runs down it, glTF's way), lit from above: a
    // normal map tilted "up" in green (glTF's +Y, the image's up) must light it more than a flat
    // one, with its tangent's w either way (her export's w was reversed on two thirds of her skin
    // and every baked relief was lit upside down, ADR-820). The GPU painter only.
    let side = 64u32;
    let quad = |w: f32| {
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&[
                    -0.5f32, -0.5, 0.5, 0.5, -0.5, 0.5, 0.5, 0.5, 0.5, -0.5, 0.5, 0.5,
                ]),
                normals: bytes_of(&[0.0f32, 0.0, -1.0].repeat(4)),
                uvs: bytes_of(&[0.0f32, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]),
                tangents: bytes_of(&[1.0f32, 0.0, 0.0, w].repeat(4)),
                indices: [0u16, 1, 2, 0, 2, 3]
                    .iter()
                    .flat_map(|index| index.to_le_bytes())
                    .collect(),
                ..MeshParts::default()
            })
            .expect("a quad"),
        )
    };
    let flat = [128u8, 128, 255, 255].repeat(16);
    let up = [128u8, 200, 255, 255].repeat(16);
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.lights = vec![Light::directional([0.0, -0.7, 0.7], [1.0, 1.0, 1.0])];
    scene.draws = vec![Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            double_sided: true,
            specular: 0.0,
            color: [0.8, 0.8, 0.8, 1.0],
            normal: Some(11),
            ..Material::default()
        },
    }];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let shoot = |w: f32, map: &[u8]| -> Option<i32> {
            let mut gpu = GpuWindow::offscreen(adapter, side, side).ok()?;
            gpu.upload_mesh(1, &quad(w));
            gpu.upload_texture(11, map, 4, 4, crate::host::gui::TextureFilter::Data);
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            let pixels = gpu.read_pixels();
            Some(i32::from(pixels[((32 * side + 32) * 3) as usize]))
        };
        let (Some(level), Some(right), Some(reversed)) =
            (shoot(-1.0, &flat), shoot(-1.0, &up), shoot(1.0, &up))
        else {
            continue;
        };
        eprintln!("{name}: flat {level}, green up with w -1 {right}, with w +1 {reversed}");
        if !(right > level + 5 && reversed > level + 5) {
            failures.push(format!(
                "{name}: green up not lit from above: flat {level}, w -1 {right}, w +1 {reversed}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_see_through_draw_shows_what_is_behind_it_never_another_garment_on_the_gpu() {
    // seen from above, lit straight down: a red floor, over it a green see-through card, over that
    // a smaller blue one (ADR-842: both `:see-through 0.5`). Where the blue card lies over the
    // green, what shows through it is the red floor, never the green card between: the pixel is
    // the same as with no green card at all, and the same again when the green card is an opaque
    // garment (a hem under a panel). Where the green card alone lies, the floor shows through it.
    // With a share of 0 both cards are opaque, as any draw. The GPU painter only.
    let side = 128u32;
    let floor = Arc::new(square(0.0, 2.0));
    let middle = Arc::new(square(0.01, 0.2));
    let top = Arc::new(square(0.02, 0.1));
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // x → clip x × 4, z → clip −y × 4, height → depth (as the contact shadow's test)
    scene.view_proj = [
        4.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -4.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    scene.ambient_sh = None;
    let draw = |mesh: u32, color: [f32; 4], see_through: f32| Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            color,
            double_sided: true,
            specular: 0.0,
            see_through,
            ..Material::default()
        },
    };
    let red = [1.0, 0.0, 0.0, 1.0];
    let green = [0.0, 1.0, 0.0, 1.0];
    let blue = [0.0, 0.0, 1.0, 1.0];
    let mut both = scene.clone();
    both.draws = vec![draw(1, red, 0.0), draw(2, green, 0.5), draw(3, blue, 0.5)];
    let mut top_alone = scene.clone();
    top_alone.draws = vec![draw(1, red, 0.0), draw(3, blue, 0.5)];
    let mut opaque = scene.clone();
    opaque.draws = vec![draw(1, red, 0.0), draw(2, green, 0.0), draw(3, blue, 0.0)];
    // (and an opaque garment between, a hem under a panel: never what shows through it either)
    let mut garment_between = scene.clone();
    let mut hem = draw(2, green, 0.0);
    hem.material.garment = true;
    garment_between.draws = vec![draw(1, red, 0.0), hem, draw(3, blue, 0.5)];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    // (the middle at column 64; the green card alone at x 0.15 m, column 64 + 0.15 × 4 × 64 = 102)
    let at = |pixels: &[u8], column: u32| {
        let start = (64 * side + column) as usize * 3;
        [0, 1, 2].map(|channel| i32::from(pixels[start + channel]))
    };
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &middle);
        gpu.upload_mesh(3, &top);
        let mut paint = |scene: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let (both, top_alone, opaque) = (paint(&both), paint(&top_alone), paint(&opaque));
        let garment_between = paint(&garment_between);
        let centre = (at(&both, 64), at(&top_alone, 64), at(&opaque, 64));
        let under_garment = at(&garment_between, 64);
        if (0..3).any(|channel| (under_garment[channel] - centre.1[channel]).abs() > 2) {
            failures.push(format!(
                "{name}: an opaque garment shows through the see-through card: {under_garment:?} against {:?} without it",
                centre.1
            ));
        }
        let green_alone = (at(&both, 102), at(&opaque, 102));
        eprintln!(
            "{name}: centre (both, top alone, opaque) {centre:?}; green alone (see-through, opaque) {green_alone:?}"
        );
        if (0..3).any(|channel| (centre.0[channel] - centre.1[channel]).abs() > 2) {
            failures.push(format!(
                "{name}: the green card shows through the blue: {:?} against {:?} without it",
                centre.0, centre.1
            ));
        }
        // (the tonemap greys a saturated colour a little: opaque blue is about [19 19 255])
        if centre.0[0] < centre.2[0] + 100 || centre.0[2] < 150 {
            failures.push(format!(
                "{name}: the blue card does not show the floor half through: {:?}",
                centre.0
            ));
        }
        if green_alone.0[0] < green_alone.1[0] + 100 || green_alone.0[1] < 150 {
            failures.push(format!(
                "{name}: the green card does not show the floor half through: {:?}",
                green_alone.0
            ));
        }
        if centre.2[2] < 240 || centre.2[0] > 40 || green_alone.1[1] < 240 || green_alone.1[0] > 70
        {
            failures.push(format!(
                "{name}: a share of 0 is not opaque: {:?} {:?}",
                centre.2, green_alone.1
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn one_term_of_the_shading_is_drawn_alone_on_the_gpu() {
    // ADR-850 `:show`: a matte orange square seen from above under one white light straight down,
    // no ambient. The picture is orange; its albedo alone is its colour as displayed, whatever the
    // light; its normal alone is +Y as a colour; the light alone is grey (the surface taken as
    // white); the specular alone is black (it has none); its occlusion and the first light's
    // shadow are white (nothing occludes or shades it). The GPU only.
    let side = 64u32;
    let half = 0.2f32;
    let corners = [[-half, half], [half, half], [half, -half], [-half, -half]];
    let positions: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, 0.0, *z]).collect();
    let normals: Vec<f32> = (0..4).flat_map(|_| [0.0, 1.0, 0.0]).collect();
    let uvs: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, -*z]).collect();
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    let square = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            uvs: bytes_of(&uvs),
            indices,
            ..MeshParts::default()
        })
        .expect("a whole square"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        4.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -4.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [0.5, 0.5, 0.5])];
    scene.ambient_sh = None;
    scene.draws = vec![Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            double_sided: true,
            specular: 0.0,
            color: [0.5, 0.2, 0.05, 1.0],
            ..Material::default()
        },
    }];
    let shown = |name: &str| {
        let mut scene = scene.clone();
        scene.show = crate::host::gui::mesh::shown_term(name).expect("a term :show knows");
        scene
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let at = |pixels: &[u8]| {
        let mut sum = [0i32; 3];
        for column in 28..36u32 {
            for row in 28..36u32 {
                let start = (row * side + column) as usize * 3;
                for channel in 0..3 {
                    sum[channel] += i32::from(pixels[start + channel]);
                }
            }
        }
        sum.map(|total| total / 64)
    };
    let near = |seen: [i32; 3], meant: [i32; 3]| {
        seen.iter()
            .zip(meant.iter())
            .all(|(one, other)| (one - other).abs() <= 3)
    };
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &square);
        let mut paint = |scene: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            at(&gpu.read_pixels())
        };
        let picture = paint(&scene);
        let albedo = paint(&shown("albedo"));
        let normal = paint(&shown("normal"));
        let light = paint(&shown("light"));
        let specular = paint(&shown("specular"));
        let occlusion = paint(&shown("occlusion"));
        let shadow = paint(&shown("shadow"));
        eprintln!(
            "{name}: picture {picture:?}, albedo {albedo:?}, normal {normal:?}, light {light:?}, specular {specular:?}, occlusion {occlusion:?}, shadow {shadow:?}"
        );
        if picture[0] < picture[1] + 30 || picture[1] < picture[2] + 20 {
            failures.push(format!("{name}: the picture is not orange: {picture:?}"));
        }
        // (0.5, 0.2 and 0.05 as displayed: sRGB's 188, 124 and 63)
        if !near(albedo, [188, 124, 63]) {
            failures.push(format!(
                "{name}: its albedo alone is not its colour: {albedo:?}"
            ));
        }
        if !near(normal, [128, 255, 128]) {
            failures.push(format!("{name}: its normal alone is not +Y: {normal:?}"));
        }
        if (light[0] - light[1]).abs() > 2 || (light[1] - light[2]).abs() > 2 || light[0] < 60 {
            failures.push(format!(
                "{name}: the light alone is not a lit grey: {light:?}"
            ));
        }
        if !near(specular, [0, 0, 0]) {
            failures.push(format!(
                "{name}: a matte surface's specular alone is not black: {specular:?}"
            ));
        }
        if !near(occlusion, [255, 255, 255]) {
            failures.push(format!(
                "{name}: its occlusion alone is not white: {occlusion:?}"
            ));
        }
        if !near(shadow, [255, 255, 255]) {
            failures.push(format!(
                "{name}: the first light's shadow alone is not white: {shadow:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_cloths_stretch_is_shown_live_red_where_drawn_wider_than_made_on_the_gpu() {
    // ADR-842 `:show-stretch`: a square of cloth, UVs in metres as made, seen from above. Drawn as
    // made it is at rest: white. Drawn 30 % wider (its model matrix: the pose's stretch, which the
    // view measures against the mesh as made) it is red; drawn 20 % smaller both ways, slack in
    // every direction, blue (20 % narrower one way only is white: its stronger stretch is rest's).
    // The GPU only.
    let side = 128u32;
    let half = 0.2f32;
    let corners = [[-half, half], [half, half], [half, -half], [-half, -half]];
    let positions: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, 0.0, *z]).collect();
    let normals: Vec<f32> = (0..4).flat_map(|_| [0.0, 1.0, 0.0]).collect();
    let uvs: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, -*z]).collect();
    // (its fitted stretch at rest, weft 1 and warp 1, as a glTF UV map holds it: v = 1 − warp)
    let uvs2: Vec<f32> = (0..4).flat_map(|_| [1.0, 0.0]).collect();
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    let cloth = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            uvs: bytes_of(&uvs),
            uvs2: bytes_of(&uvs2),
            indices,
            ..MeshParts::default()
        })
        .expect("a whole square"),
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        4.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -4.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    scene.ambient_sh = None;
    let widened = |across: f32, along: f32, fitted: bool| {
        let mut scene = scene.clone();
        scene.draws = vec![Draw {
            loose: None,
            mesh: 1,
            model: [
                across, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, along, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: Material {
                double_sided: true,
                specular: 0.0,
                show_stretch: true,
                stretch_from_uv2: fitted,
                ..Material::default()
            },
        }];
        scene
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    // (a pixel off any stroke: the strokes run along x when it is pulled along x, 6 mm apart in v
    // across them; the middle row's average over a few columns)
    let at = |pixels: &[u8]| {
        let mut sum = [0i32; 3];
        for column in 60..68u32 {
            for row in 60..68u32 {
                let start = (row * side + column) as usize * 3;
                for channel in 0..3 {
                    sum[channel] += i32::from(pixels[start + channel]);
                }
            }
        }
        sum.map(|total| total / 64)
    };
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &cloth);
        let mut paint = |scene: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let (rest, wide, narrow, smaller) = (
            at(&paint(&widened(1.0, 1.0, false))),
            at(&paint(&widened(1.3, 1.0, false))),
            at(&paint(&widened(0.8, 1.0, false))),
            at(&paint(&widened(0.8, 0.8, false))),
        );
        // (and with its fitted stretch read, at rest: rest's white, its warp read back from
        // glTF's flipped v, never 0, the blue of a cloth slack to a quarter, ADR-842)
        let fitted = at(&paint(&widened(1.0, 1.0, true)));
        if fitted != rest {
            failures.push(format!(
                "{name}: its fitted stretch at rest is not rest's white: {fitted:?}"
            ));
        }
        eprintln!(
            "{name}: as made {rest:?}, 30 % wider {wide:?}, 20 % narrower {narrow:?}, 20 % smaller {smaller:?}"
        );
        if (rest[0] - rest[2]).abs() > 12 || rest[1] < 150 {
            failures.push(format!("{name}: at rest it is not white: {rest:?}"));
        }
        if wide[0] < wide[2] + 80 || wide[0] < wide[1] + 40 {
            failures.push(format!("{name}: 30 % wider is not red: {wide:?}"));
        }
        if narrow != rest {
            failures.push(format!(
                "{name}: 20 % narrower one way is not rest's white: {narrow:?}"
            ));
        }
        if smaller[2] < smaller[0] + 60 {
            failures.push(format!(
                "{name}: 20 % smaller both ways is not blue: {smaller:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_knit_lets_through_only_what_it_lies_on_on_the_gpu() {
    // ADR-842: a white opaque knit card (its stretch read, at rest, a cover of 0.5: half its area
    // open) over a red floor, seen from above with the ambient occlusion's view on. Lying 1 mm
    // over the floor, within `:knit-contact` (3 mm), the floor shows through its open loops: red
    // in the white. Standing 2 cm off, past it, nothing shows: plain white, as a knit stood off
    // skin looks. The GPU painter only.
    use crate::host::gui::mesh::AmbientOcclusion;
    let side = 128u32;
    let floor = Arc::new(square(0.0, 2.0));
    let card = |height: f32| {
        let half = 0.2f32;
        let corners = [[-half, half], [half, half], [half, -half], [-half, -half]];
        let positions: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, height, *z]).collect();
        let normals: Vec<f32> = (0..4).flat_map(|_| [0.0, 1.0, 0.0]).collect();
        let uvs: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, -*z]).collect();
        // (weft 1, warp 1 as a glTF UV map holds it: v = 1 − warp)
        let uvs2: Vec<f32> = (0..4).flat_map(|_| [1.0, 0.0]).collect();
        let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect();
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&positions),
                normals: bytes_of(&normals),
                uvs: bytes_of(&uvs),
                uvs2: bytes_of(&uvs2),
                indices,
                ..MeshParts::default()
            })
            .expect("a whole card"),
        )
    };
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    // a perspective-free view from above (as the see-through test's): x → clip x × 4, z → clip
    // −y × 4, height → depth over 10 m
    scene.view_proj = [
        4.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -4.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    scene.ambient_sh = None;
    scene.ambient_occlusion = Some(AmbientOcclusion {
        radius: 0.01,
        strength: 0.0,
    });
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    scene.draws = vec![
        Draw {
            loose: None,
            mesh: 1,
            model: identity,
            palette: None,
            morphs: vec![],
            material: Material {
                color: [1.0, 0.0, 0.0, 1.0],
                double_sided: true,
                specular: 0.0,
                ..Material::default()
            },
        },
        Draw {
            loose: None,
            mesh: 2,
            model: identity,
            palette: None,
            morphs: vec![],
            material: Material {
                color: [1.0, 1.0, 1.0, 1.0],
                double_sided: true,
                specular: 0.0,
                garment: true,
                stretch_from_uv2: true,
                knit_cover: 0.5,
                knit_layers: 1.0,
                ..Material::default()
            },
        },
    ];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let at = |pixels: &[u8]| {
        let start = (64 * side + 64) as usize * 3;
        [0, 1, 2].map(|channel| i32::from(pixels[start + channel]))
    };
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        let mut paint = |height: f32| {
            gpu.upload_mesh(2, &card(height));
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let (lying, standing) = (at(&paint(0.001)), at(&paint(0.02)));
        eprintln!("{name}: lying 1 mm on the floor {lying:?}, standing 2 cm off {standing:?}");
        if lying[0] < lying[1] + 40 {
            failures.push(format!(
                "{name}: the floor does not show through the knit lying on it: {lying:?}"
            ));
        }
        if (standing[0] - standing[1]).abs() > 4 || standing[1] < 200 {
            failures.push(format!(
                "{name}: the knit standing off shows what is behind it: {standing:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The process-wide read-backs (ADR-841's posed positions, ADR-847's displacement watch, ADR-848's
/// watched places) serve one asker, from whichever window next draws the draw asked for pressed:
/// every GPU test that asks for one, or that draws pressed skin (and so can serve another test's
/// request), holds this while it does, or each reads the other's sample.
static READBACK_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_carried_garment_keeps_its_offset_over_the_pressed_skin_on_the_gpu() {
    // (the posed and displacement read-backs are one per process: tests that ask for them take turns)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // ADR-846: a soft slab pressed by a ball, and a garment slab 5 mm in front of it paired vertex
    // for vertex with it (`:carried-by 0`). Pressed on its own the garment would lie on the ball
    // with the skin; carried, it stays 5 mm off the skin's pressed middle.
    use crate::host::gui::mesh::Contact;
    use crate::host::gui::scene_posed;
    let side = 64u32;
    let cells = 24usize;
    let slab = |z: f32, paired: bool| {
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        for row in 0..=cells {
            for column in 0..=cells {
                let x = column as f32 / cells as f32 - 0.5;
                let y = row as f32 / cells as f32 - 0.5;
                positions.extend_from_slice(&[x, y, z]);
                normals.extend_from_slice(&[0.0, 0.0, -1.0]);
            }
        }
        let mut indices = Vec::new();
        for row in 0..cells {
            for column in 0..cells {
                let corner = (row * (cells + 1) + column) as u32;
                let next = corner + (cells + 1) as u32;
                indices.extend_from_slice(&[corner, corner + 1, next, corner + 1, next + 1, next]);
            }
        }
        let count = (cells + 1) * (cells + 1);
        let (skin_vertices, skin_bary) = if paired {
            (
                (0..count as u32)
                    .flat_map(|vertex| [vertex, vertex, vertex])
                    .flat_map(|vertex| vertex.to_le_bytes())
                    .collect(),
                bytes_of(
                    &(0..count)
                        .flat_map(|_| [1.0f32, 0.0, 0.0])
                        .collect::<Vec<_>>(),
                ),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&positions),
                normals: bytes_of(&normals),
                indices: indices
                    .iter()
                    .flat_map(|index| index.to_le_bytes())
                    .collect(),
                indices_wide: true,
                softness: bytes_of(&vec![1.0; count]),
                skin_vertices,
                skin_bary,
                skin_vertex_count: paired.then_some(count as u32),
                ..MeshParts::default()
            })
            .expect("a slab"),
        )
    };
    let skin = slab(0.5, false);
    let cloth = slab(0.495, true);
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.lights = vec![Light::directional([0.6, -0.5, 0.6], [1.0, 1.0, 1.0])];
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let draw = |mesh: u32, material: Material| Draw {
        loose: None,
        mesh,
        model: identity,
        palette: None,
        morphs: vec![],
        material,
    };
    scene.draws = vec![
        draw(
            1,
            Material {
                deform: true,
                double_sided: true,
                ..Material::default()
            },
        ),
        draw(
            2,
            Material {
                deform: true,
                garment: true,
                carried_by: Some(0),
                double_sided: true,
                ..Material::default()
            },
        ),
    ];
    // a ball reaching 5 cm past the skin, from in front
    scene.contacts = vec![Contact::Sphere {
        centre: [0.0, 0.0, 0.35],
        radius: 0.2,
    }];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let middle = cells / 2 * (cells + 1) + cells / 2;
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &skin);
        gpu.upload_mesh(2, &cloth);
        let mut read = |draw: usize| -> Option<f32> {
            scene_posed::request(draw);
            for _ in 0..8 {
                let mut renderer = Renderer::new(1.0, default_families(), 15.0);
                gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                    .expect("an offscreen frame is never skipped");
                std::thread::sleep(std::time::Duration::from_millis(20));
                if let Some(sample) = scene_posed::latest()
                    && sample.draw == draw
                    && scene_posed::requested().is_none()
                {
                    return sample.positions.get(middle * 3 + 2).copied();
                }
            }
            None
        };
        let (Some(skin_z), Some(cloth_z)) = (read(0), read(1)) else {
            failures.push(format!("{name}: the posed slabs were never read back"));
            continue;
        };
        // (and the same scene stated to `gui/posed`, ADR-954: each slab's vertices equal to the bit
        // to the frame's read-back of them, and the same on a second call)
        let frame_samples: Vec<Option<scene_posed::PosedSample>> = [0, 1]
            .into_iter()
            .map(|draw| {
                scene_posed::request(draw);
                (0..8).find_map(|_| {
                    let mut renderer = Renderer::new(1.0, default_families(), 15.0);
                    gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                        .expect("an offscreen frame is never skipped");
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    scene_posed::latest()
                        .filter(|sample| sample.draw == draw && scene_posed::requested().is_none())
                })
            })
            .collect();
        let stated = gpu.posed(&scene, &[0, 1]);
        let again = gpu.posed(&scene, &[0, 1]);
        match (&stated, &again) {
            (Ok(stated), Ok(again)) if stated == again => {
                for (draw, frame) in frame_samples.iter().enumerate() {
                    match (frame, stated.draws.get(draw)) {
                        (Some(frame), Some(posed)) if frame == posed => {}
                        (Some(frame), Some(posed)) => {
                            let worst = frame
                                .positions
                                .iter()
                                .zip(&posed.positions)
                                .map(|(a, b)| (a - b).abs())
                                .fold(0.0f32, f32::max);
                            failures.push(format!(
                                "{name}: gui/posed's draw {draw} is not the frame's: {} and {} floats, the worst {worst} apart",
                                posed.positions.len(),
                                frame.positions.len()
                            ));
                        }
                        _ => failures.push(format!(
                            "{name}: draw {draw} was not read back from the frame or posed"
                        )),
                    }
                }
            }
            other => failures.push(format!(
                "{name}: gui/posed did not answer the same twice: {:?}",
                (
                    other.0.as_ref().map(|posed| posed.draws.len()),
                    other.1.as_ref().map(|posed| posed.draws.len())
                )
            )),
        }
        // (a draw that is not pressed, or past the scene's, is refused by name)
        if gpu.posed(&scene, &[7]).is_ok() {
            failures.push(format!(
                "{name}: gui/posed answered for a draw the scene does not have"
            ));
        }
        // (and the skin's middle watched for its displacement, ADR-847: what the press moved it by)
        crate::host::gui::scene_displacements::watch(Some((0, vec![middle as u32])));
        let mut displaced = None;
        for _ in 0..8 {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            std::thread::sleep(std::time::Duration::from_millis(20));
            if let Some(sample) = crate::host::gui::scene_displacements::latest() {
                displaced = sample.displacements.get(2).copied();
                break;
            }
        }
        crate::host::gui::scene_displacements::watch(None);
        // (and both slabs' middles watched at their drawn places in one request, ADR-848, with a
        // draw past the scene's: not posed)
        crate::host::gui::scene_positions::watch(Some(vec![
            (0, vec![middle as u32]),
            (1, vec![middle as u32]),
            (7, vec![0]),
        ]));
        let mut places = None;
        for _ in 0..8 {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            std::thread::sleep(std::time::Duration::from_millis(20));
            if let Some(sample) = crate::host::gui::scene_positions::latest() {
                places = Some(sample);
                break;
            }
        }
        crate::host::gui::scene_positions::watch(None);
        match places {
            Some(sample)
                if sample.posed == [true, true, false]
                    && sample.positions.len() == 9
                    && (sample.positions[2] - skin_z).abs() < 1e-5
                    && (sample.positions[5] - cloth_z).abs() < 1e-5
                    && sample.positions[6..9] == [0.0, 0.0, 0.0] => {}
            other => failures.push(format!(
                "{name}: the watched places {other:?} are not the posed skin's z {skin_z} and cloth's z {cloth_z}"
            )),
        }
        match displaced {
            Some(dz) if (dz - (skin_z - 0.5)).abs() < 0.0002 => {}
            other => failures.push(format!(
                "{name}: the watched displacement {other:?} is not the press's {}",
                skin_z - 0.5
            )),
        }
        eprintln!(
            "{name}: the skin's middle at z {skin_z:.4}, the carried cloth's at {cloth_z:.4}"
        );
        // (pressed away from the ball, toward +z, by up to `MAX_SQUASH`)
        if skin_z < 0.51 {
            failures.push(format!(
                "{name}: the ball did not press the skin: z {skin_z}"
            ));
        }
        if ((skin_z - cloth_z) - 0.005).abs() > 0.0005 {
            failures.push(format!(
                "{name}: the cloth does not keep its 5 mm over the pressed skin: skin {skin_z}, cloth {cloth_z}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_press_ring_rises_beside_the_dent_measured_along_the_skin_on_the_gpu() {
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // ADR-849: a soft slab (1 m, 24 cells) pressed 5 cm by a ball from in front. The press is
    // capped at 2 cm, so its ring is (RING_WIDTH + SKIN_RING_SPREAD x 2 cm) x (0.5 + softness 1)
    // = 4.8 cm wide, and gone three widths (14 cm) along the skin past the pressed patch (13 cm
    // round). One cell past the patch (16.7 cm from the middle) the skin rises toward the ball by
    // millimetres; seven cells out (29 cm: 17 cm past the patch along the skin) it is untouched,
    // where the ring measured straight to the ball lifted it ~2 mm.
    use crate::host::gui::mesh::Contact;
    use crate::host::gui::scene_posed;
    let cells = 24usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    for row in 0..=cells {
        for column in 0..=cells {
            positions.extend_from_slice(&[
                column as f32 / cells as f32 - 0.5,
                row as f32 / cells as f32 - 0.5,
                0.5,
            ]);
            normals.extend_from_slice(&[0.0, 0.0, -1.0]);
        }
    }
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let corner = (row * (cells + 1) + column) as u32;
            let next = corner + (cells + 1) as u32;
            indices.extend_from_slice(&[corner, corner + 1, next, corner + 1, next + 1, next]);
        }
    }
    let count = (cells + 1) * (cells + 1);
    let skin = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            indices_wide: true,
            softness: bytes_of(&vec![1.0; count]),
            ..MeshParts::default()
        })
        .expect("a slab"),
    );
    let mut scene = self::scene();
    scene.w = 32.0;
    scene.h = 32.0;
    scene.lights = vec![Light::directional([0.6, -0.5, 0.6], [1.0, 1.0, 1.0])];
    scene.draws = vec![Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material: Material {
            deform: true,
            double_sided: true,
            ..Material::default()
        },
    }];
    scene.contacts = vec![Contact::Sphere {
        centre: [0.0, 0.0, 0.35],
        radius: 0.2,
    }];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let middle = cells / 2 * (cells + 1) + cells / 2;
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, 32, 32) else {
            continue;
        };
        gpu.upload_mesh(1, &skin);
        scene_posed::request(0);
        let mut got = None;
        for _ in 0..8 {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            std::thread::sleep(std::time::Duration::from_millis(20));
            if let Some(sample) = scene_posed::latest()
                && scene_posed::requested().is_none()
            {
                got = Some(sample.positions);
                break;
            }
        }
        let Some(got) = got else {
            failures.push(format!("{name}: never read back"));
            continue;
        };
        let z = |vertex: usize| got[vertex * 3 + 2];
        let (pressed, rim, far) = (z(middle), z(middle + 4), z(middle + 7));
        eprintln!(
            "{name}: middle z {pressed:.4}, one cell past the patch {rim:.4}, seven cells out {far:.4}"
        );
        if pressed < 0.51 {
            failures.push(format!(
                "{name}: the ball did not press the slab: z {pressed}"
            ));
        }
        // (the rim rises toward the ball, -z, by millimetres)
        if !(0.002..0.009).contains(&(0.5 - rim)) {
            failures.push(format!("{name}: no ring beside the dent: z {rim}"));
        }
        if (far - 0.5).abs() > 0.0002 {
            failures.push(format!(
                "{name}: the ring reached 17 cm past the patch along the skin: z {far}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn eight_influences_skin_on_the_gpu_as_the_path_tracer_poses_them() {
    // (the posed and displacement read-backs are one per process: tests that ask for them take turns)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // ADR-845: a vertex on eight joints, its weights spread over both sets of four and turned about
    // its centre of rotation (ADR-814), posed by the GPU's compute passes (read back, ADR-841) as
    // `skin_matrix` poses it for the path tracer (`mesh::pose_in_world`)
    use crate::host::gui::mesh::{JointRotations, joint_rotations, skin_matrix, transform};
    use crate::host::gui::scene_posed;
    let positions: Vec<f32> = vec![0.0, 0.0, 0.5, 0.1, 0.0, 0.5, 0.0, 0.1, 0.5];
    let normals: Vec<f32> = [0.0, 0.0, -1.0].repeat(3);
    let joints: Vec<u8> = (0..3).flat_map(|_| [0u8, 1, 2, 3]).collect();
    let joints1: Vec<u8> = (0..3).flat_map(|_| [4u8, 5, 6, 7]).collect();
    let weights: Vec<f32> = (0..3).flat_map(|_| [0.2f32, 0.15, 0.1, 0.1]).collect();
    let weights1: Vec<f32> = (0..3).flat_map(|_| [0.15f32, 0.1, 0.1, 0.1]).collect();
    let centres: Vec<f32> = [0.05, 0.03, 0.5].repeat(3);
    let mesh = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            joints,
            weights: bytes_of(&weights),
            joints1,
            weights1: bytes_of(&weights1),
            centres: bytes_of(&centres),
            ..MeshParts::default()
        })
        .expect("a triangle on eight joints"),
    );
    // eight joints each turned a little about its own axis and moved
    let palette: Vec<f32> = (0..8)
        .flat_map(|joint| {
            let angle = 0.1 * (joint as f32 + 1.0);
            let (sine, cosine) = angle.sin_cos();
            let shift = 0.01 * joint as f32;
            match joint % 3 {
                0 => [
                    1.0, 0.0, 0.0, 0.0, 0.0, cosine, sine, 0.0, 0.0, -sine, cosine, 0.0, shift,
                    0.0, 0.0, 1.0,
                ],
                1 => [
                    cosine, 0.0, -sine, 0.0, 0.0, 1.0, 0.0, 0.0, sine, 0.0, cosine, 0.0, 0.0,
                    shift, 0.0, 1.0,
                ],
                _ => [
                    cosine, sine, 0.0, 0.0, -sine, cosine, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
                    shift, 1.0,
                ],
            }
        })
        .collect();
    let rotations: JointRotations = joint_rotations(&palette);
    let expected: Vec<[f32; 3]> = (0..3)
        .map(|index| {
            let skin =
                skin_matrix(&mesh, Some(&palette), Some(&rotations), index).expect("skinned");
            let at = [
                positions[index * 3],
                positions[index * 3 + 1],
                positions[index * 3 + 2],
            ];
            let moved = transform(&skin, at, 1.0);
            [moved[0], moved[1], moved[2]]
        })
        .collect();
    let mut scene = self::scene();
    scene.palettes = vec![Arc::from(palette.clone())];
    scene.draws = vec![Draw {
        loose: None,
        mesh: 1,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        palette: Some(0),
        morphs: vec![],
        material: Material {
            deform: true,
            double_sided: true,
            ..Material::default()
        },
    }];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, 32, 32) else {
            continue;
        };
        gpu.upload_mesh(1, &mesh);
        scene_posed::request(0);
        let mut got = None;
        for _ in 0..8 {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            std::thread::sleep(std::time::Duration::from_millis(20));
            if let Some(sample) = scene_posed::latest()
                && scene_posed::requested().is_none()
            {
                got = Some(sample.positions);
                break;
            }
        }
        let Some(got) = got else {
            failures.push(format!("{name}: never read back"));
            continue;
        };
        for (index, want) in expected.iter().enumerate() {
            let have = [got[index * 3], got[index * 3 + 1], got[index * 3 + 2]];
            let off = (0..3)
                .map(|axis| (have[axis] - want[axis]).abs())
                .fold(0.0f32, f32::max);
            if off > 1e-5 {
                failures.push(format!(
                    "{name}: vertex {index} at {have:?}, `skin_matrix`'s {want:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-859: a top-down scene, `side` pixels square, seen as `a_blended_pane_reflects_whole_…`
/// sees it (x → clip x / 4, z → clip −y / 4), lit by nothing but its sky.
fn from_above(side: u32) -> Scene {
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.view_proj = [
        0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.eye = [0.0, 10.0, 0.0];
    scene.lights = vec![];
    scene
}

/// A flat draw of `mesh`, moved `shift` along x.
fn flat_draw(mesh: u32, material: Material, shift: f32) -> Draw {
    Draw {
        loose: None,
        mesh,
        model: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, shift, 0.0, 0.0, 1.0,
        ],
        palette: None,
        morphs: vec![],
        material,
    }
}

/// An `:unlit` material of `color`, `:blend` when `blended`.
fn unlit_material(color: [f32; 4], blended: bool) -> Material {
    Material {
        surface: if blended {
            Surface::Blend
        } else {
            Surface::Standard
        },
        unlit: true,
        cast_shadow: false,
        double_sided: true,
        color,
        ..Material::default()
    }
}

/// A grey of exposed light `light` as the finish pass shows it (ADR-830's curve; on a grey the
/// luminance's curve is each channel's): its byte.
fn shown_grey(light: f32) -> i32 {
    let mapped = (light * (2.51 * light + 0.03)) / (light * (2.43 * light + 0.59) + 0.14);
    (crate::host::gui::mesh::linear_to_srgb(mapped) * 255.0).round() as i32
}

/// Each scene of `scenes` drawn on every hardware GPU, the meshes `meshes` uploaded: per GPU its
/// name and each scene's RGB pixels (`side` square). Empty where there is no hardware GPU.
fn drawn_on_every_gpu(
    side: u32,
    meshes: &[(u32, &Arc<Mesh>)],
    scenes: &[Scene],
) -> Vec<(String, Vec<Vec<u8>>)> {
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
    }
    let mut out = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        for (handle, mesh) in meshes {
            gpu.upload_mesh(*handle, mesh);
        }
        let pictures = scenes
            .iter()
            .map(|seen| {
                let mut renderer = Renderer::new(1.0, default_families(), 15.0);
                renderer.set_bg(Some([0, 0, 0]));
                gpu.paint(&[Op::Scene(Arc::new(seen.clone()))], &mut renderer)
                    .expect("an offscreen frame is never skipped");
                gpu.read_pixels()
            })
            .collect();
        out.push((name, pictures));
    }
    out
}

#[test]
fn a_blend_and_an_edge_are_mixed_as_light_on_the_gpu() {
    // ADR-859. A half-covering black veil over a white plane lets half its light through: the
    // finish pass shows that light, not half the plane's displayed bytes (the encoded blend gave
    // about 116). A white card's edge through the middle of a pixel, over black, averages the
    // samples as displayed light: the middle grey of light, 188, not the encoded byte's 128.
    let side = 64u32;
    let plane = Arc::new(square(0.0, 4.0));
    let card = Arc::new(square(1.0, 0.5));
    let mut veiled = from_above(side);
    veiled.draws = vec![
        flat_draw(1, unlit_material([1.0, 1.0, 1.0, 1.0], false), 0.0),
        flat_draw(2, unlit_material([0.0, 0.0, 0.0, 0.5], true), 0.0),
    ];
    let mut bare = veiled.clone();
    bare.draws.truncate(1);
    // the card over an opaque black background, exposed so its white shows white; moved half a
    // pixel (1/16 m) right, so its right edge halves pixel 36 and its left edge pixel 28
    let mut edged = from_above(side);
    edged.background = [0.0, 0.0, 0.0, 1.0];
    edged.exposure = 8.0;
    edged.draws = vec![flat_draw(
        2,
        unlit_material([1.0, 1.0, 1.0, 1.0], false),
        1.0 / 16.0,
    )];
    let at = |pixels: &[u8], stride: usize, column: u32| {
        i32::from(pixels[(32 * side + column) as usize * stride])
    };
    let (white, half) = (shown_grey(1.0), shown_grey(0.5));
    assert!(white > 225 && half > 200, "{white} {half}");
    let mut failures = Vec::new();
    let mut judge = |name: &str, seen: [i32; 5]| {
        let wanted = [white, half, 255, 188, 188];
        if seen
            .iter()
            .zip(wanted)
            .any(|(seen, wanted)| (seen - wanted).abs() > 2)
        {
            failures.push(format!("{name}: {seen:?}, wanted {wanted:?}"));
        }
    };
    for (name, pictures) in drawn_on_every_gpu(
        side,
        &[(1, &plane), (2, &card)],
        &[bare.clone(), veiled.clone(), edged.clone()],
    ) {
        let seen = [
            at(&pictures[0], 3, 32),
            at(&pictures[1], 3, 32),
            at(&pictures[2], 3, 32),
            at(&pictures[2], 3, 36),
            at(&pictures[2], 3, 28),
        ];
        eprintln!("{name}: plane, veiled, card, its two halved edges {seen:?}");
        judge(&name, seen);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_faint_reflection_over_a_bright_view_adds_its_light_on_the_gpu() {
    // ADR-859, womanblend's café: a dark pane (black, coverage 0.06, a 4 % Fresnel) between the
    // eye and a bright sky-blue plane. Over black its reflection of the sky shows plainly; over
    // the bright plane it adds its light to the plane's, and the plane, dimmed 6 % by the pane,
    // changes by a level or two, as light does, not by the 15 to 20 levels the reflection's
    // encoded bytes added when blending was done on displayed values
    let side = 64u32;
    let plane = Arc::new(square(0.0, 4.0));
    let pane = Arc::new(square(1.0, 0.5));
    let mut base = from_above(side);
    base.ambient_sh = Some(hemisphere_ambient(1.0, 0.0));
    base.exposure = 2.5;
    let glass = Material {
        surface: Surface::Blend,
        color: [0.0, 0.0, 0.0, 0.06],
        roughness: 0.05,
        specular: 1.0,
        double_sided: true,
        ..Material::default()
    };
    let with = |under: [f32; 4], pane: bool| {
        let mut seen = base.clone();
        seen.draws = vec![flat_draw(1, unlit_material(under, false), 0.0)];
        if pane {
            seen.draws.push(flat_draw(2, glass.clone(), 0.0));
        }
        seen
    };
    let sky_blue = [0.6, 0.8, 0.95, 1.0];
    let black = [0.0, 0.0, 0.0, 1.0];
    let scenes = [
        with(black, true),
        with(sky_blue, false),
        with(sky_blue, true),
    ];
    let middle = |pixels: &[u8], stride: usize| {
        let at = (32 * side + 32) as usize * stride;
        [0, 1, 2].map(|channel| i32::from(pixels[at + channel]))
    };
    let mut failures = Vec::new();
    let mut judge = |name: &str, seen: [[i32; 3]; 3]| {
        let [reflected, bare, through] = seen;
        let moved = (0..3)
            .map(|channel| (through[channel] - bare[channel]).abs())
            .max()
            .unwrap_or(0);
        eprintln!(
            "{name}: the pane over black {reflected:?}; the plane {bare:?}, through the pane {through:?} (moved {moved})"
        );
        if reflected[0] < 60 || moved > 3 || bare[2] < 230 {
            failures.push(format!("{name}: {seen:?}"));
        }
    };
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &plane), (2, &pane)], &scenes) {
        judge(
            &name,
            [
                middle(&pictures[0], 3),
                middle(&pictures[1], 3),
                middle(&pictures[2], 3),
            ],
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_bright_small_source_glows_into_its_neighbours_falling_off_with_distance_on_the_gpu() {
    // ADR-860: a small unlit card (2 px square) 10 stops over middle grey on black. Without
    // `:bloom` its neighbours stay black; with it the light above the threshold spreads round it,
    // less the farther from it, on both sides alike, and the card itself still shows white; a
    // wider `:radius` reaches farther (its light 24 px out against 3 px out more than twice the
    // tighter glow's)
    let side = 128u32;
    let card = Arc::new(square(1.0, 0.0625));
    let mut plain = from_above(side);
    plain.background = [0.0, 0.0, 0.0, 1.0];
    plain.draws = vec![flat_draw(
        1,
        unlit_material([184.0, 184.0, 184.0, 1.0], false),
        0.0,
    )];
    let glowing = |radius: f32| {
        let mut scene = plain.clone();
        scene.bloom = Some(Bloom {
            radius,
            ..Bloom::default()
        });
        scene
    };
    // (the card covers columns 63 and 64: a distance is counted from its edge on either side)
    let distances = [3u32, 6, 12, 24, 40];
    let row = |pixels: &[u8], column: i64| -> i32 {
        i32::from(pixels[(64 * side + column as u32) as usize * 3])
    };
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(
        side,
        &[(1, &card)],
        &[plain.clone(), glowing(0.7), glowing(0.95)],
    ) {
        let profile = |pixels: &[u8], sign: i64| -> Vec<i32> {
            distances
                .iter()
                .map(|distance| {
                    let edge = if sign > 0 { 64 } else { 63 };
                    row(pixels, edge + sign * i64::from(*distance))
                })
                .collect()
        };
        let (bare, right, left, wide) = (
            profile(&pictures[0], 1),
            profile(&pictures[1], 1),
            profile(&pictures[1], -1),
            profile(&pictures[2], 1),
        );
        let (centre_bare, centre) = (row(&pictures[0], 64), row(&pictures[1], 64));
        // how far a glow reaches: its light 24 px out against 3 px out
        let light = |byte: i32| crate::host::gui::mesh::srgb_to_linear(byte as f32 / 255.0);
        let reach = |profile: &[i32]| light(profile[3]) / light(profile[0]).max(1e-6);
        eprintln!(
            "{name}: the card {centre_bare} bare, {centre} glowing; at {distances:?} px: bare {bare:?}, glowing right {right:?} left {left:?}, wider radius {wide:?}"
        );
        // (falling all the way, strictly while it is more than a byte or two: its tail is
        // quantized to the bytes 2 and 1, and still lit at 24 px)
        let falling = right.windows(2).all(|pair| pair[0] >= pair[1])
            && right[..3].windows(2).all(|pair| pair[0] > pair[1])
            && right[3] > 0;
        if bare.iter().any(|value| *value != 0)
            || right[0] < 40
            || !falling
            || right
                .iter()
                .zip(&left)
                .any(|(one, other)| (one - other).abs() > 3)
            || reach(&wide) <= reach(&right) * 2.0
            || centre < 250
        {
            failures.push(format!(
                "{name}: bare {bare:?}, glowing right {right:?} left {left:?}, wide {wide:?}, card {centre}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn without_bloom_or_below_its_threshold_a_scene_draws_as_before_on_the_gpu() {
    // ADR-860: no `:bloom` is the finish pass as before; a scene whose light lies wholly below the
    // threshold's knee (here at most a stop over middle grey, against the default threshold of 3
    // stops and its knee of half of it) gives the bloom nothing, the same picture to the byte
    let side = 64u32;
    let plane = Arc::new(square(0.0, 4.0));
    let card = Arc::new(square(1.0, 0.5));
    let mut dim = from_above(side);
    dim.lights = vec![Light::directional([0.0, -1.0, 0.0], [0.5, 0.5, 0.5])];
    dim.draws = vec![
        flat_draw(1, unlit_material([0.36, 0.2, 0.1, 1.0], false), 0.0),
        flat_draw(
            2,
            Material {
                double_sided: true,
                color: [0.4, 0.5, 0.6, 1.0],
                ..Material::default()
            },
            0.0,
        ),
    ];
    let mut bloomed = dim.clone();
    bloomed.bloom = Some(Bloom::default());
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(
        side,
        &[(1, &plane), (2, &card)],
        &[dim.clone(), bloomed.clone(), dim.clone()],
    ) {
        let differing = |one: &[u8], other: &[u8]| {
            one.iter()
                .zip(other)
                .filter(|(left, right)| left != right)
                .count()
        };
        let (with, again) = (
            differing(&pictures[0], &pictures[1]),
            differing(&pictures[0], &pictures[2]),
        );
        eprintln!("{name}: bytes differing with :bloom {with}, without it again {again}");
        if with > 0 || again > 0 {
            failures.push(format!("{name}: {with} and {again} bytes differ"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-861: a grey floor seen from above (`from_above`), lit by nothing but its ambient: the
/// scene's own nine coefficients, a uniform `scene_light`, unless its probes light it. Its
/// surface reflects nothing (`:specular 0`), so a pixel is the albedo times the irradiance.
fn ambient_floor(side: u32, scene_light: f32) -> Scene {
    let mut scene = from_above(side);
    let mut uniform = [[0.0f32; 3]; 9];
    uniform[0] = [scene_light; 3];
    scene.ambient_sh = Some(uniform);
    scene.draws = vec![flat_draw(
        1,
        Material {
            color: [FLOOR_ALBEDO, FLOOR_ALBEDO, FLOOR_ALBEDO, 1.0],
            specular: 0.0,
            double_sided: true,
            ..Material::default()
        },
        0.0,
    )];
    scene
}

const FLOOR_ALBEDO: f32 = 0.5;

/// A probe grid of `counts` from `origin`, `spacing` apart, probe `i` a uniform grey `light(i)`
/// (its L00 alone), at the default bias and reach.
fn grey_probes(
    origin: [f32; 3],
    spacing: [f32; 3],
    counts: [u32; 3],
    light: impl Fn(usize) -> f32,
) -> crate::host::gui::mesh::Probes {
    let total = counts.iter().product::<u32>() as usize;
    let sh: Vec<f32> = (0..total)
        .flat_map(|index| {
            let value = light(index);
            (0..9).flat_map(move |coefficient| [if coefficient == 0 { value } else { 0.0 }; 3])
        })
        .collect();
    crate::host::gui::mesh::Probes {
        origin,
        spacing,
        counts,
        sh: Arc::from(sh),
        next: None,
        mix: 0.0,
        bias: 0.1,
        reach: crate::host::gui::mesh::Probes::default_reach(origin, spacing, counts),
        relight: None,
        moments: None,
    }
}

/// The world x a column of `from_above`'s picture `side` wide shows at its middle.
fn column_x(side: u32, column: u32) -> f32 {
    4.0 * ((column as f32 + 0.5) / (side as f32 * 0.5) - 1.0)
}

/// What the floor shows at world `x` (z 0, facing up) by its probes, as the finish pass tones it:
/// `mesh::probe_coefficients` → `sh_irradiance` × the albedo, at exposure 1.
fn probed_floor(probes: &crate::host::gui::mesh::Probes, x: f32) -> i32 {
    let up = [0.0, 1.0, 0.0];
    let coefficients =
        crate::host::gui::mesh::probe_coefficients(probes, [x, 0.0, 0.0], up).expect("inside");
    shown_grey(FLOOR_ALBEDO * crate::host::gui::mesh::sh_irradiance(&coefficients, up)[0])
}

/// The red byte of row `row`, column `column` of an RGB picture `side` wide.
fn grey_at(pixels: &[u8], side: u32, column: u32, row: u32) -> i32 {
    i32::from(pixels[(row * side + column) as usize * 3])
}

#[test]
fn without_probes_or_with_a_grid_of_the_scenes_own_ambient_a_scene_draws_as_before_on_the_gpu() {
    // ADR-861: a scene without `:probes` draws as it did; one whose probes lie wholly out of
    // sight (their reach nowhere near the floor) is the same picture to the byte; and a grid
    // whose every probe holds the scene's own nine coefficients draws within a level of it (the
    // weights renormalised in floats), which pins the probes' convention to `:ambient-sh`'s
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let plain = ambient_floor(side, 1.2);
    let mut away = plain.clone();
    away.probes = Some(grey_probes([50.0, 50.0, 50.0], [1.0; 3], [2, 2, 2], |_| {
        9.0
    }));
    let mut own = plain.clone();
    let mut lumpy = [[0.0f32; 3]; 9];
    lumpy[0] = [1.2; 3];
    lumpy[2] = [0.1, 0.2, 0.3];
    lumpy[6] = [0.05; 3];
    own.ambient_sh = Some(lumpy);
    let mut own_probed = own.clone();
    let sh: Vec<f32> = (0..8).flat_map(|_| lumpy.concat()).collect();
    own_probed.probes = Some(crate::host::gui::mesh::Probes {
        sh: Arc::from(sh),
        ..grey_probes([-4.0, 0.0, -4.0], [8.0, 1.0, 8.0], [2, 2, 2], |_| 0.0)
    });
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[plain.clone(), away, own, own_probed],
    ) {
        let differing = |one: &[u8], other: &[u8]| {
            one.iter()
                .zip(other)
                .filter(|(left, right)| left != right)
                .count()
        };
        let most_apart = |one: &[u8], other: &[u8]| {
            one.iter()
                .zip(other)
                .map(|(left, right)| (i32::from(*left) - i32::from(*right)).abs())
                .max()
                .unwrap_or(0)
        };
        let away_differs = differing(&pictures[0], &pictures[1]);
        let own_apart = most_apart(&pictures[2], &pictures[3]);
        eprintln!(
            "{name}: the floor {} ; bytes differing with probes out of reach {away_differs}; with probes of its own ambient at most {own_apart} apart (the floor {} / {})",
            grey_at(&pictures[0], side, 32, 32),
            grey_at(&pictures[2], side, 32, 32),
            grey_at(&pictures[3], side, 32, 32),
        );
        if away_differs > 0 || own_apart > 1 {
            failures.push(format!(
                "{name}: {away_differs} bytes differ, {own_apart} apart"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_floor_between_a_bright_and_a_dim_probe_is_lit_by_where_it_lies_smoothly_on_the_gpu() {
    // ADR-861: two probes half a metre over a grey floor, 6 m apart along x, the left bright
    // (L00 4), the right dim (0.4), the scene's own ambient a middling 1.2. The floor is
    // brighter toward the bright probe, falling smoothly across (no step between neighbouring
    // pixels), as `mesh::probe_coefficients` says to within two levels wherever it reaches
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let probes = grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |index| {
        [4.0, 0.4][index]
    });
    let mut lit = ambient_floor(side, 1.2);
    lit.probes = Some(probes.clone());
    let row = 32u32;
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor)], &[lit.clone()]) {
        let seen: Vec<i32> = (0..side)
            .map(|column| grey_at(&pictures[0], side, column, row))
            .collect();
        let wanted: Vec<i32> = (0..side)
            .map(|column| probed_floor(&probes, column_x(side, column)))
            .collect();
        eprintln!("{name}: across the floor {seen:?}\n  wanted {wanted:?}");
        let off = seen
            .iter()
            .zip(&wanted)
            .map(|(seen, wanted)| (seen - wanted).abs())
            .max()
            .unwrap_or(0);
        let falling = seen.windows(2).all(|pair| pair[0] >= pair[1]);
        // (smooth: each pixel's step from the last within 3 levels of the step before it, no
        // jump anywhere, the trilinear ramp's ends included)
        let steps: Vec<i32> = seen.windows(2).map(|pair| pair[0] - pair[1]).collect();
        let jump = steps
            .windows(2)
            .map(|pair| (pair[0] - pair[1]).abs())
            .max()
            .unwrap_or(0);
        // (the left end lies under the bright probe, the right under the dim one)
        if off > 2 || !falling || jump > 3 || seen[2] - seen[61] < 80 {
            failures.push(format!(
                "{name}: off by {off}, falling {falling}, the largest change of step {jump}, ends {} {}",
                seen[2], seen[61]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_thin_wall_between_a_bright_and_a_dark_probe_barely_lights_its_dark_side_on_the_gpu() {
    // ADR-861: a wall laid flat (the floor, seen from above) with a bright probe (L00 8) half a
    // metre on one side of it and a dark one (0) half a metre on the other. Mixed by distance
    // alone the wall's face would take half the bright probe's light whichever side it faces.
    // The normal bias and DDGI's back-face weight give the dark side 0.4 × 0.2 against 0.6 × 1.2:
    // a tenth of it, and the bright side nine tenths; each as `mesh::probe_coefficients` says,
    // within two levels
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    // (one probe under the wall's middle, one over it; their reach the whole wall)
    let pair = |below: f32, above: f32| crate::host::gui::mesh::Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0],
        ..grey_probes([0.0, -0.5, 0.0], [1.0; 3], [1, 2, 1], |index| {
            [below, above][index]
        })
    };
    let (bright_below, bright_above) = (pair(8.0, 0.0), pair(0.0, 8.0));
    let mut dark_side = ambient_floor(side, 1.0);
    dark_side.probes = Some(bright_below.clone());
    let mut bright_side = ambient_floor(side, 1.0);
    bright_side.probes = Some(bright_above.clone());
    let leaked = |probes: &crate::host::gui::mesh::Probes| {
        let up = [0.0, 1.0, 0.0];
        crate::host::gui::mesh::probe_coefficients(probes, [0.0; 3], up).expect("inside")[0][0]
    };
    // (the share each side takes, from the CPU's lookup: the bound the GPU is held to)
    assert!((leaked(&bright_below) - 0.8).abs() < 1e-4);
    assert!((leaked(&bright_above) - 7.2).abs() < 1e-4);
    let (dark_wanted, bright_wanted, half_wanted) = (
        probed_floor(&bright_below, 0.0),
        probed_floor(&bright_above, 0.0),
        shown_grey(FLOOR_ALBEDO * 4.0 * 0.886_227 / std::f32::consts::PI),
    );
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[dark_side.clone(), bright_side.clone()],
    ) {
        let (dark, bright) = (
            grey_at(&pictures[0], side, 32, 32),
            grey_at(&pictures[1], side, 32, 32),
        );
        eprintln!(
            "{name}: the dark side {dark} (wanted {dark_wanted}), the bright side {bright} (wanted {bright_wanted}); mixed by distance alone either would be {half_wanted}"
        );
        if (dark - dark_wanted).abs() > 2 || (bright - bright_wanted).abs() > 2 {
            failures.push(format!("{name}: dark {dark}, bright {bright}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-861's thin wall's two probes (`below` half a metre under the floor's plane, `above` half a
/// metre over it) with their distance moments (ADR-950): rays toward the plane meet it, the
/// others are held to 2.6 m.
fn walled_probes(below: f32, above: f32) -> crate::host::gui::mesh::Probes {
    let count = 256usize;
    let ways: Vec<[f32; 3]> = (0..count)
        .map(|index| {
            let y = 1.0 - 2.0 * (index as f32 + 0.5) / count as f32;
            let ring = (1.0 - y * y).max(0.0).sqrt();
            let turn = index as f32 * std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
            [ring * turn.cos(), y, ring * turn.sin()]
        })
        .collect();
    let farthest = 2.6;
    let distances: Vec<f32> = ways
        .iter()
        .map(|way| if way[1] > 0.0 { 0.5 / way[1] } else { farthest })
        .chain(ways.iter().map(|way| {
            if way[1] < 0.0 {
                -0.5 / way[1]
            } else {
                farthest
            }
        }))
        .collect();
    crate::host::gui::mesh::Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0],
        moments: Some(Arc::from(crate::host::gui::mesh::probe_moments(
            &ways, &distances, farthest,
        ))),
        ..grey_probes([0.0, -0.5, 0.0], [1.0; 3], [1, 2, 1], |index| {
            [below, above][index]
        })
    }
}

#[test]
fn a_thin_wall_with_moments_lights_its_dark_side_by_its_own_probe_alone_on_the_gpu() {
    // ADR-950: ADR-861's thin wall, a bright probe (8) under it and a dim one (1) over it, now
    // with their distance moments. The top (the floor seen from above) takes the dim probe's
    // light, under 1.1 times it, not the 1.7 distance and facing alone give it; and every pixel
    // across the floor is `mesh::probe_coefficients`' (its `probe_visibility` the shader's
    // `probe_visible_by`) within two levels
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let probes = walled_probes(8.0, 1.0);
    let mut unseen = probes.clone();
    unseen.moments = None;
    let mut seen = ambient_floor(side, 1.0);
    seen.probes = Some(probes.clone());
    let mut without = ambient_floor(side, 1.0);
    without.probes = Some(unseen.clone());
    let up = [0.0, 1.0, 0.0];
    let top =
        crate::host::gui::mesh::probe_coefficients(&probes, [0.0; 3], up).expect("inside")[0][0];
    assert!(top < 1.1, "the top takes {top}");
    let (dim_wanted, leaked_wanted) = (probed_floor(&probes, 0.0), probed_floor(&unseen, 0.0));
    let mut failures = Vec::new();
    for (name, pictures) in
        drawn_on_every_gpu(side, &[(1, &floor)], &[seen.clone(), without.clone()])
    {
        let across: Vec<i32> = (0..side)
            .map(|column| grey_at(&pictures[0], side, column, 32))
            .collect();
        // (each at the point the pixel shows: row 32's z is not 0, and with moments the light
        // there is not the same as along z 0)
        let row_z = column_x(side, 32);
        let wanted: Vec<i32> = (0..side)
            .map(|column| {
                let coefficients = crate::host::gui::mesh::probe_coefficients(
                    &probes,
                    [column_x(side, column), 0.0, row_z],
                    up,
                )
                .expect("inside");
                shown_grey(
                    FLOOR_ALBEDO * crate::host::gui::mesh::sh_irradiance(&coefficients, up)[0],
                )
            })
            .collect();
        let off = across
            .iter()
            .zip(&wanted)
            .map(|(drawn, wanted)| (drawn - wanted).abs())
            .max()
            .unwrap_or(0);
        let leaked = grey_at(&pictures[1], side, 32, 32);
        eprintln!(
            "{name}: the top {} (wanted {dim_wanted}), without moments {leaked} (wanted {leaked_wanted}); across, off by at most {off}",
            across[32]
        );
        if off > 2 || (leaked - leaked_wanted).abs() > 2 || across[32] >= leaked {
            failures.push(format!(
                "{name}: off by {off}, the top {} against {leaked} without moments",
                across[32]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn outside_the_probes_reach_the_scene_ambient_lights_on_the_gpu() {
    // ADR-861: probes reaching only x −2 … 2 of a floor 8 m wide. Inside the reach the floor takes
    // their light; outside it each pixel is the scene's own ambient to the byte
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let plain = ambient_floor(side, 1.2);
    let mut probed = plain.clone();
    let mut probes = grey_probes([-1.5, 0.5, -1.5], [3.0, 1.0, 3.0], [2, 1, 2], |_| 4.0);
    probes.reach = [-2.0, -1.0, -4.0, 2.0, 1.0, 4.0];
    probed.probes = Some(probes);
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor)], &[plain, probed]) {
        let (mut outside_differing, mut inside_same) = (0, 0);
        for row in 4..60u32 {
            for column in 0..side {
                let x = column_x(side, column);
                let same = grey_at(&pictures[0], side, column, row)
                    == grey_at(&pictures[1], side, column, row);
                if x.abs() > 2.1 && !same {
                    outside_differing += 1;
                } else if x.abs() < 1.9 && same {
                    inside_same += 1;
                }
            }
        }
        eprintln!(
            "{name}: the floor {} without probes, {} inside their reach, {} outside; pixels outside differing {outside_differing}, inside unchanged {inside_same}",
            grey_at(&pictures[0], side, 32, 32),
            grey_at(&pictures[1], side, 32, 32),
            grey_at(&pictures[1], side, 2, 32),
        );
        if outside_differing > 0 || inside_same > 0 {
            failures.push(format!(
                "{name}: {outside_differing} outside differ, {inside_same} inside the same"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn probes_blend_between_two_bakes_by_their_mix_on_the_gpu() {
    // ADR-862: a floor lit by a grid (`:sh`) and a next one (`:next`) of the same counts. At
    // `:mix` 0 the picture is the first grid's alone to the byte, at 1 the next's alone, at 0.5
    // every pixel lies between the two (within a level), and the floor shows as the CPU's
    // lookup says, mixed
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let first = grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |index| {
        [4.0, 0.4][index]
    });
    let next = grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |index| {
        [0.6, 2.5][index]
    });
    let lit = |probes: &crate::host::gui::mesh::Probes| {
        let mut scene = ambient_floor(side, 1.2);
        scene.probes = Some(probes.clone());
        scene
    };
    let blended = |mix: f32| crate::host::gui::mesh::Probes {
        next: Some(next.sh.clone()),
        mix,
        ..first.clone()
    };
    let halfway = blended(0.5);
    let scenes = [
        lit(&first),
        lit(&next),
        lit(&blended(0.0)),
        lit(&blended(1.0)),
        lit(&halfway),
    ];
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor)], &scenes) {
        let differing = |one: &[u8], other: &[u8]| {
            one.iter()
                .zip(other)
                .filter(|(left, right)| left != right)
                .count()
        };
        let (at_zero, at_one) = (
            differing(&pictures[0], &pictures[2]),
            differing(&pictures[1], &pictures[3]),
        );
        let outside = pictures[4]
            .iter()
            .zip(pictures[0].iter().zip(&pictures[1]))
            .filter(|(half, (one, other))| {
                let (low, high) = ((**one).min(**other), (**one).max(**other));
                **half + 1 < low || **half > high.saturating_add(1)
            })
            .count();
        let row = |pixels: &[u8]| -> Vec<i32> {
            [2u32, 20, 32, 44, 61]
                .iter()
                .map(|column| grey_at(pixels, side, *column, 32))
                .collect()
        };
        let wanted: Vec<i32> = [2u32, 20, 32, 44, 61]
            .iter()
            .map(|column| probed_floor(&halfway, column_x(side, *column)))
            .collect();
        let half_row = row(&pictures[4]);
        let off = half_row
            .iter()
            .zip(&wanted)
            .map(|(seen, wanted)| (seen - wanted).abs())
            .max()
            .unwrap_or(0);
        eprintln!(
            "{name}: bytes differing at mix 0 from :sh alone {at_zero}, at mix 1 from :next alone {at_one}; across the floor :sh {:?}, :next {:?}, mix 0.5 {half_row:?} (wanted {wanted:?}); pixels outside the two {outside}",
            row(&pictures[0]),
            row(&pictures[1]),
        );
        if at_zero > 0 || at_one > 0 || outside > 0 || off > 2 || pictures[4] == pictures[0] {
            failures.push(format!(
                "{name}: {at_zero} / {at_one} bytes differ, {outside} outside, off by {off}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each scene of `scenes` drawn on every hardware GPU with `meshes` and `textures` (handle, RGBA
/// bytes, side, filter) uploaded: per GPU its name and each scene's RGB pixels.
fn drawn_with_textures_on_every_gpu(
    side: u32,
    meshes: &[(u32, &Arc<Mesh>)],
    textures: &[(u32, &[u8], u32, crate::host::gui::TextureFilter)],
    scenes: &[Scene],
) -> Vec<(String, Vec<Vec<u8>>)> {
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
    }
    let mut out = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        for (handle, mesh) in meshes {
            gpu.upload_mesh(*handle, mesh);
        }
        for (handle, rgba, texture_side, filter) in textures {
            gpu.upload_texture(*handle, rgba, *texture_side, *texture_side, *filter);
        }
        let pictures = scenes
            .iter()
            .map(|seen| {
                let mut renderer = Renderer::new(1.0, default_families(), 15.0);
                renderer.set_bg(Some([0, 0, 0]));
                gpu.paint(&[Op::Scene(Arc::new(seen.clone()))], &mut renderer)
                    .expect("an offscreen frame is never skipped");
                gpu.read_pixels()
            })
            .collect();
        out.push((name, pictures));
    }
    out
}

/// The deviation of channel `channel` of an RGB picture `side` wide along row `row`, columns
/// `from` … `to`: how much its relief changes it.
fn channel_spread(
    pixels: &[u8],
    side: u32,
    row: u32,
    (from, to): (u32, u32),
    channel: usize,
) -> f32 {
    let values: Vec<f32> = (from..to)
        .map(|column| f32::from(pixels[((row * side + column) * 3) as usize + channel]))
        .collect();
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    (values
        .iter()
        .map(|value| (value - mean) * (value - mean))
        .sum::<f32>()
        / values.len() as f32)
        .sqrt()
}

#[test]
fn a_skins_relief_shades_its_red_softest_and_its_blue_sharpest_on_the_gpu() {
    // ADR-863: a quad facing the camera with a normal map of stripes tilting left and right a texel
    // each (16 texels across, two pixels a texel), lit from the side, so its relief shows as
    // stripes. As skin whose light spreads four texels in red (`:scatter` 61), red's stripes are
    // gone while blue's, spreading under a texel, stay; as skin with no scatter, both show them.
    // Each colour alone (a pure red surface, a pure blue one): the finish pass tones by luminance,
    // so in a white surface one channel's bytes move with the others'. No specular: the diffuse alone
    let side = 64u32;
    let quad = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[
                -0.5f32, -0.5, 0.5, 0.5, -0.5, 0.5, 0.5, 0.5, 0.5, -0.5, 0.5, 0.5,
            ]),
            normals: bytes_of(&[0.0f32, 0.0, -1.0].repeat(4)),
            uvs: bytes_of(&[0.0f32, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]),
            tangents: bytes_of(&[1.0f32, 0.0, 0.0, -1.0].repeat(4)),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a quad"),
    );
    let stripes: Vec<u8> = (0..16 * 16)
        .flat_map(|texel| {
            if texel % 2 == 0 {
                [188u8, 128, 230, 255]
            } else {
                [68u8, 128, 230, 255]
            }
        })
        .collect();
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.ambient_sh = None;
    scene.lights = vec![Light::directional([0.7, 0.0, 0.7], [1.0, 1.0, 1.0])];
    let with = |scatter: f32, color: [f32; 4]| {
        let mut seen = scene.clone();
        seen.draws = vec![flat_draw(
            1,
            Material {
                surface: Surface::Skin,
                scatter: Some(scatter),
                double_sided: true,
                specular: 0.0,
                color,
                normal: Some(11),
                ..Material::default()
            },
            0.0,
        )];
        seen
    };
    let (red, blue) = ([0.8, 0.0, 0.0, 1.0], [0.0, 0.0, 0.8, 1.0]);
    let scenes = [
        with(61.0, red),
        with(0.0, red),
        with(61.0, blue),
        with(0.0, blue),
    ];
    let mut failures = Vec::new();
    for (name, pictures) in drawn_with_textures_on_every_gpu(
        side,
        &[(1, &quad)],
        &[(11, &stripes, 16, crate::host::gui::TextureFilter::Smooth)],
        &scenes,
    ) {
        let spread = |index: usize, channel: usize| {
            channel_spread(&pictures[index], side, 32, (20, 44), channel)
        };
        let (red_scattered, red_plain) = (spread(0, 0), spread(1, 0));
        let (blue_scattered, blue_plain) = (spread(2, 2), spread(3, 2));
        eprintln!(
            "{name}: the stripes' deviation: red {red_scattered:.1} scattering, {red_plain:.1} not; blue {blue_scattered:.1} scattering, {blue_plain:.1} not"
        );
        if !(red_plain > 8.0 && red_scattered < 0.15 * red_plain) {
            failures.push(format!(
                "{name}: red's relief not blurred away: {red_scattered:.1} against {red_plain:.1}"
            ));
        }
        if !(blue_plain > 8.0 && blue_scattered > 0.6 * blue_plain) {
            failures.push(format!(
                "{name}: blue's relief blurred: {blue_scattered:.1} against {blue_plain:.1}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_thin_skin_lets_red_light_through_from_behind_and_a_thick_one_none_on_the_gpu() {
    // ADR-864: seen from above, a skin plate lit from below by a shadowed light: its top face,
    // toward the camera, faces away from the light, lit only by what comes through. Two
    // millimetres thick (an ear's rim) it glows red, little green, no blue; three centimetres,
    // nothing; the same thin plate as a plain surface, nothing. (Closed plates since ADR-915: two
    // open squares 2 mm apart counted the air between them as skin, the fault it cured)
    let scenes_and_pictures = skin_through_plates(&[
        (&[(0.0, 0.002)], Surface::Skin, 1.0),
        (&[(0.0, 0.03)], Surface::Skin, 1.0),
        (&[(0.0, 0.002)], Surface::Standard, 1.0),
    ]);
    let mut failures = Vec::new();
    for (name, colours) in scenes_and_pictures {
        let [thin_skin, thick_skin, thin_plain] = [colours[0], colours[1], colours[2]];
        eprintln!(
            "{name}: the far face, rgb: thin skin {thin_skin:?}, thick skin {thick_skin:?}, thin plain {thin_plain:?}"
        );
        if !glows_red(thin_skin) {
            failures.push(format!(
                "{name}: thin skin does not glow red: {thin_skin:?}"
            ));
        }
        if !dark(thick_skin) || !dark(thin_plain) {
            failures.push(format!(
                "{name}: light through thick skin {thick_skin:?} or a plain surface {thin_plain:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn light_through_skin_crosses_the_first_layer_it_meets_not_the_air_behind_it_on_the_gpu() {
    // ADR-915: a cheek in the shadow of a nose glowed red under a hard side light, the air between
    // nose and cheek counted as tissue (the entry the shadow map holds is the nose's near side).
    // Seen from above, lit from below, at `:scatter` 6 (each millimetre a sixth): a plate 2 mm
    // thick with another 2 mm plate 8 mm of air over it, the upper plate's top face 12 mm past
    // where the light came in, takes nothing; one plate 12 mm thick, the same 12 mm of skin,
    // glows red (it is the air that is not counted, not the depth)
    // (by a light from far off, its shadow view square, and by a spot 30 cm under the plates, its
    // view a perspective one)
    let cases: &[(&[(f32, f32)], Surface, f32)] = &[
        (&[(0.0, 0.002), (0.010, 0.012)], Surface::Skin, 6.0),
        (&[(0.0, 0.012)], Surface::Skin, 6.0),
    ];
    let spot = Light::spot(
        [0.0, -0.3, 0.0],
        [0.0, 1.0, 0.0],
        [0.27, 0.27, 0.27],
        6.0,
        [0.3, 0.5],
    );
    let scenes_and_pictures = skin_through_plates(cases).into_iter().chain(
        skin_through_plates_lit(cases, spot)
            .into_iter()
            .map(|(name, colours)| (format!("{name}, by a spot"), colours)),
    );
    let mut failures = Vec::new();
    for (name, colours) in scenes_and_pictures {
        let [over_air, one_layer] = [colours[0], colours[1]];
        eprintln!(
            "{name}: the top face, rgb: over 8 mm of air {over_air:?}, one 12 mm plate {one_layer:?}"
        );
        if !dark(over_air) {
            failures.push(format!(
                "{name}: light through the air between two plates: {over_air:?}"
            ));
        }
        if !glows_red(one_layer) {
            failures.push(format!(
                "{name}: one plate of the same depth does not glow red: {one_layer:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Red where light came through skin: red well up, green under half of it, blue no more than green.
fn glows_red(colour: [i32; 3]) -> bool {
    colour[0] > 25 && colour[0] > 2 * colour[1] && colour[1] >= colour[2]
}

/// Nothing: every channel within three levels of black.
fn dark(colour: [i32; 3]) -> bool {
    colour.iter().all(|&channel| channel <= 3)
}

/// Each case's plates (bottom and top, metres up, two metres square), of `surface` at
/// `:scatter`, lit from below by a shadowed light and seen from above: the colour at the
/// picture's middle, a case each, on every GPU.
fn skin_through_plates(cases: &[(&[(f32, f32)], Surface, f32)]) -> Vec<(String, Vec<[i32; 3]>)> {
    skin_through_plates_lit(cases, Light::directional([0.0, 1.0, 0.0], [3.0, 3.0, 3.0]))
}

/// [`skin_through_plates`] by `light`, given a shadow map.
fn skin_through_plates_lit(
    cases: &[(&[(f32, f32)], Surface, f32)],
    mut light: Light,
) -> Vec<(String, Vec<[i32; 3]>)> {
    let side = 64u32;
    light.shadow = Some(Shadow::default());
    let mut scene = from_above(side);
    scene.ambient_sh = None;
    scene.lights = vec![light];
    let mut meshes: Vec<(u32, Arc<Mesh>)> = Vec::new();
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(plates, surface, scatter)| {
            let mut seen = scene.clone();
            seen.draws = plates
                .iter()
                .map(|(bottom, top)| {
                    let handle = meshes.len() as u32 + 1;
                    meshes.push((handle, Arc::new(slab(*bottom, *top, 2.0))));
                    flat_draw(
                        handle,
                        Material {
                            surface: *surface,
                            scatter: Some(*scatter),
                            specular: 0.0,
                            color: [0.8, 0.8, 0.8, 1.0],
                            ..Material::default()
                        },
                        0.0,
                    )
                })
                .collect();
            seen
        })
        .collect();
    let handles: Vec<(u32, &Arc<Mesh>)> = meshes
        .iter()
        .map(|(handle, mesh)| (*handle, mesh))
        .collect();
    drawn_on_every_gpu(side, &handles, &scenes)
        .into_iter()
        .map(|(name, pictures)| {
            let colours = pictures
                .iter()
                .map(|pixels| {
                    let start = ((32 * side + 32) * 3) as usize;
                    [pixels[start], pixels[start + 1], pixels[start + 2]].map(i32::from)
                })
                .collect();
            (name, colours)
        })
        .collect()
}

#[test]
fn the_light_under_the_skin_at_its_terminator_takes_a_cast_shadow_from_within_its_reach_on_the_gpu()
{
    // ADR-916: seen from above, a skin ball 5 cm across (a cheek's curve) at `:scatter` 3, lit by
    // a spot 45° up to its side, its terminator in view; a level card 2 mm thick, 3.4 cm by 2,
    // 1.3 cm over its top on the light's side, its shadow over the terminator's band, as a nose's
    // over the cheek beside it. Just past the terminator the light under the skin (the red wrap)
    // took its shadow from a point lifted 8 mm × `:scatter` off the skin (ADR-815), 24 mm here, out
    // past the card's shadow, and glowed red inside it (womanblend's eye sockets and nose folds
    // under a hard side light). Looked up one red spread (`SKIN_SPREAD_MM`, times `:scatter`)
    // along the skin toward the light, it is in the card's shadow and dark; with no card the wrap
    // still shows there
    let side = 128u32;
    let light = {
        let mut light = Light::spot(
            [-0.3, 0.3, 0.0],
            [
                std::f32::consts::FRAC_1_SQRT_2,
                -std::f32::consts::FRAC_1_SQRT_2,
                0.0,
            ],
            [0.54, 0.54, 0.54],
            6.0,
            [0.3, 0.5],
        );
        light.shadow = Some(Shadow {
            resolution: 2048,
            ..Shadow::default()
        });
        light
    };
    let mut scene = from_above(side);
    // (13 cm across the picture, a pixel a millimetre)
    scene.view_proj = [
        15.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -15.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.ambient_sh = None;
    scene.lights = vec![light];
    let ball = Arc::new(crate::host::gui::pathtrace::tests::sphere_of_radius(
        0.025, 96, 192,
    ));
    let card = Arc::new(closed_box([-0.02, 0.038, -0.01], [0.014, 0.04, 0.01]));
    let skin = Material {
        surface: Surface::Skin,
        scatter: Some(3.0),
        specular: 0.0,
        color: [0.8, 0.8, 0.8, 1.0],
        ..Material::default()
    };
    let ball_draw = flat_draw(1, skin, 0.0);
    let card_draw = flat_draw(
        2,
        Material {
            double_sided: true,
            specular: 0.0,
            color: [0.8, 0.8, 0.8, 1.0],
            ..Material::default()
        },
        0.0,
    );
    let with = |draws: Vec<Draw>| {
        let mut seen = scene.clone();
        seen.draws = draws;
        seen
    };
    let scenes = [
        with(vec![ball_draw.clone()]),
        with(vec![ball_draw, card_draw]),
    ];
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &ball), (2, &card)], &scenes) {
        // (a millimetre past the terminator, which runs 17.7 mm from the ball's middle, away
        // from the light: the card hides the ball nearer the light from the camera)
        let at = |pixels: &[u8]| {
            let start = ((64 * side + 82) * 3) as usize;
            [pixels[start], pixels[start + 1], pixels[start + 2]].map(i32::from)
        };
        let (open, shadowed) = (at(&pictures[0]), at(&pictures[1]));
        eprintln!(
            "{name}: a millimetre past the terminator, rgb: open {open:?}, in the card's shadow {shadowed:?}"
        );
        if !(open[0] > 20 && open[0] > open[1]) {
            failures.push(format!(
                "{name}: no red wrap past an open terminator: {open:?}"
            ));
        }
        if shadowed[0] * 4 > open[0] {
            failures.push(format!(
                "{name}: the red wrap shines in the card's shadow: {shadowed:?} against {open:?} open"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_point_under_a_blocker_the_sparse_search_steps_over_is_still_shaded_on_the_gpu() {
    // ADR-867: a soft light at 45° (a size, so its penumbra is searched for), a blocker 4 mm square
    // a centimetre over a floor whose shadow map has 2 mm texels, its shadow a centimetre aside: the
    // 32-tap blocker search lies four texels out and more, so it stepped over the blocker, found
    // none, and the floor in its shadow was drawn fully lit (its shadow gone: 212 against 212). Its
    // core must be darker than the open floor by its penumbra's share (188 against 212 measured)
    let side = 64u32;
    let floor = Arc::new(square(0.0, 1.0));
    let blocker = Arc::new(square(0.01, 0.002));
    let mut light = Light::directional([0.7, -0.7, 0.0], [1.0, 1.0, 1.0]);
    light.size = 0.3;
    light.shadow = Some(Shadow {
        resolution: 1024,
        ..Shadow::default()
    });
    let mut scene = from_above(side);
    // (6 cm across the picture, its middle under the blocker)
    scene.view_proj = [
        33.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -33.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    scene.ambient_sh = None;
    scene.lights = vec![light];
    let matte = Material {
        double_sided: true,
        specular: 0.0,
        color: [0.8, 0.8, 0.8, 1.0],
        ..Material::default()
    };
    scene.draws = vec![
        flat_draw(1, matte.clone(), 0.0),
        flat_draw(
            2,
            Material {
                cast_shadow: true,
                ..matte
            },
            0.0,
        ),
    ];
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor), (2, &blocker)], &[scene]) {
        let pixels = &pictures[0];
        // (the shadow a centimetre toward +x, its core 7 to 10 pixels right of the middle)
        let beside = (38..42u32)
            .map(|column| grey_at(pixels, side, column, 32))
            .min()
            .unwrap_or(255);
        let open = grey_at(pixels, side, 60, 60);
        eprintln!(
            "{name}: the floor in the blocker's shadow {beside}, the open floor {open}; row {:?}",
            (28..50u32)
                .map(|column| grey_at(pixels, side, column, 32))
                .collect::<Vec<_>>()
        );
        if beside * 100 > open * 93 {
            failures.push(format!("{name}: the floor in the blocker's shadow is lit as the open floor: {beside} against {open}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_blocker_beside_the_lights_disc_does_not_widen_a_near_shadow_on_the_gpu() {
    // ADR-873: a soft light straight down (0.1 rad across), a floor with 2 mm shadow texels, a low
    // card a centimetre over it whose edge lies 4 mm to one side of the picture's middle (its true
    // penumbra there half a millimetre wide) and a high card half a metre up whose edge lies 4 cm
    // to the other side (its penumbra reaches 2.5 cm: not the middle). The middle of the floor
    // sees the whole light. The blocker search reads 6.4 cm round it and found both cards; the
    // high one, counted though it covers none of the light from there, widened the low card's
    // penumbra to a centimetre, and the middle was drawn in its shade. It must be lit as the floor
    // with no cards is.
    let side = 64u32;
    let floor = Arc::new(square(0.0, 1.0));
    let low = Arc::new(square(0.01, 0.05));
    let high = Arc::new(square(0.5, 0.1));
    let mut light = Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0]);
    light.size = 0.1;
    light.shadow = Some(Shadow {
        resolution: 1024,
        ..Shadow::default()
    });
    let mut open = from_above(side);
    // (6 cm across the picture)
    open.view_proj = [
        33.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -33.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
    ];
    open.ambient_sh = None;
    open.lights = vec![light];
    let matte = Material {
        double_sided: true,
        specular: 0.0,
        color: [0.8, 0.8, 0.8, 1.0],
        ..Material::default()
    };
    let casting = Material {
        cast_shadow: true,
        ..matte.clone()
    };
    // (the floor casts too in both scenes, so the map covers the same ground in each)
    open.draws = vec![flat_draw(1, casting.clone(), 0.0)];
    let mut carded = open.clone();
    carded.draws = vec![
        flat_draw(1, casting.clone(), 0.0),
        flat_draw(2, casting.clone(), -0.054),
        flat_draw(3, casting, 0.14),
    ];
    let mut failures = Vec::new();
    for (name, pictures) in
        drawn_on_every_gpu(side, &[(1, &floor), (2, &low), (3, &high)], &[carded, open])
    {
        let between = grey_at(&pictures[0], side, 32, 32);
        let bare = grey_at(&pictures[1], side, 32, 32);
        eprintln!(
            "{name}: the floor between the cards {between}, with no cards {bare}; row {:?}",
            (24..48u32)
                .map(|column| grey_at(&pictures[0], side, column, 32))
                .collect::<Vec<_>>()
        );
        if between * 100 < bare * 97 {
            failures.push(format!("{name}: the floor between the cards, which sees the whole light, is shaded: {between} against {bare}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_pressed_skin_lays_its_detail_tile_at_its_true_size_as_an_unpressed_one_on_the_gpu() {
    // (it draws pressed skin, and a frame that does serves whatever read-back is asked for that
    // draw (ADR-841, ADR-847, ADR-848): it takes its turn even if it asks for none)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // ADR-865: a quad of a unit of surface a unit of its UVs (its span 1), a detail tile of stripes
    // laid at `:detail-size` 0.25 (four repeats), lit from the side: drawn pressed (`:deform`, a
    // contact far off so nothing moves) it must show the same stripes as unpressed. The pressed
    // path once left the span out: its tile at 0 repeats, one texel's tilt over the whole quad
    use crate::host::gui::mesh::Contact;
    let side = 64u32;
    let quad = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[
                -0.5f32, -0.5, 0.5, 0.5, -0.5, 0.5, 0.5, 0.5, 0.5, -0.5, 0.5, 0.5,
            ]),
            normals: bytes_of(&[0.0f32, 0.0, -1.0].repeat(4)),
            uvs: bytes_of(&[0.0f32, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]),
            tangents: bytes_of(&[1.0f32, 0.0, 0.0, -1.0].repeat(4)),
            softness: bytes_of(&[1.0f32; 4]),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a quad"),
    );
    let stripes: Vec<u8> = (0..8 * 8)
        .flat_map(|texel| {
            if texel % 2 == 0 {
                [176u8, 128, 255, 255]
            } else {
                [80u8, 128, 255, 255]
            }
        })
        .collect();
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.ambient_sh = None;
    scene.lights = vec![Light::directional([0.7, 0.0, 0.7], [1.0, 1.0, 1.0])];
    scene.contacts = vec![Contact::Sphere {
        centre: [0.0, 0.0, -10.0],
        radius: 0.1,
    }];
    let with = |deform: bool| {
        let mut seen = scene.clone();
        seen.draws = vec![flat_draw(
            1,
            Material {
                deform,
                double_sided: true,
                specular: 0.0,
                color: [0.8, 0.8, 0.8, 1.0],
                detail: Some(11),
                detail_size: Some(0.25),
                ..Material::default()
            },
            0.0,
        )];
        seen
    };
    let mut failures = Vec::new();
    for (name, pictures) in drawn_with_textures_on_every_gpu(
        side,
        &[(1, &quad)],
        &[(11, &stripes, 8, crate::host::gui::TextureFilter::Smooth)],
        &[with(false), with(true)],
    ) {
        let row = |pixels: &[u8]| {
            (20..44u32)
                .map(|column| grey_at(pixels, side, column, 32))
                .collect::<Vec<_>>()
        };
        let (plain, pressed) = (row(&pictures[0]), row(&pictures[1]));
        let spread = channel_spread(&pictures[0], side, 32, (20, 44), 0);
        eprintln!("{name}: unpressed {plain:?}\n{name}: pressed   {pressed:?}");
        let apart = plain
            .iter()
            .zip(&pressed)
            .map(|(one, other)| (one - other).abs())
            .max()
            .unwrap_or(0);
        if spread < 4.0 || apart > 2 {
            failures.push(format!(
                "{name}: the pressed tile differs by {apart} (the stripes' deviation {spread:.1})"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-869: the soft-shadow scene `soft_shadow_on_both_painters` draws (a card's shadow on a
/// floor, seen from above, its edges filtered over 0.3 m), `side` pixels square, and its meshes.
fn soft_shadow_scene(side: u32) -> (Scene, Arc<Mesh>, Arc<Mesh>) {
    let mut light = Light::directional([-1.0, -1.0, 0.0], [1.0, 1.0, 1.0]);
    light.shadow = Some(Shadow {
        softness: 0.3,
        ..Shadow::default()
    });
    let material = Material {
        double_sided: true,
        specular: 0.0,
        ..Material::default()
    };
    let mut scene = from_above(side);
    // (closer: x −2 … 0 and z −1 … 1 fill the picture, the shadow's straight edges (x −1.5 and
    // −0.5, along z −0.5 … 0.5) each a penumbra a sixth of the picture wide)
    scene.view_proj = [
        1.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.5, 1.0,
    ];
    scene.lights = vec![light];
    scene.draws = vec![
        flat_draw(1, material.clone(), 0.0),
        flat_draw(2, material, 0.0),
    ];
    (
        scene,
        Arc::new(square(0.0, 4.0)),
        Arc::new(square(1.0, 0.5)),
    )
}

// ADR-869: a still drawn n times and averaged is the same picture every time it is drawn, its
// soft shadow's grain settles, and its shades are the once-drawn picture's on average
#[test]
fn an_accumulated_still_is_one_picture_and_its_soft_shadow_settles_on_the_gpu() {
    let side = 128u32;
    let (once, floor, card) = soft_shadow_scene(side);
    let still = Scene {
        accumulate: 16,
        ..once.clone()
    };
    let scenes = [once.clone(), still.clone(), still, once];
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor), (2, &card)], &scenes) {
        assert!(
            pictures[0] == pictures[3],
            "{name}: drawn once, twice the same"
        );
        assert!(
            pictures[1] == pictures[2],
            "{name}: an accumulated still twice the same, byte for byte"
        );
        let red =
            |picture: &[u8], x: usize, y: usize| i32::from(picture[(y * side as usize + x) * 3]);
        // (the rows along the edges' straight middle, where the shade changes only across)
        let rows = side as usize * 3 / 8..side as usize * 5 / 8;
        let middle = side as usize / 2;
        let (dark, bright) = (
            red(&pictures[0], 48, middle),
            red(&pictures[0], 120, middle),
        );
        assert!(
            dark + 60 < bright,
            "{name}: a shadow ({dark}) on a lit floor ({bright})"
        );
        // the penumbra's columns (the edges run down the picture), the grain the difference of
        // each pixel from the next one down, where the true shade does not change
        let penumbra: Vec<usize> = (0..side as usize)
            .filter(|&x| {
                let shade = red(&pictures[0], x, middle);
                shade > dark + 12 && shade < bright - 12
            })
            .collect();
        assert!(
            penumbra.len() >= 4,
            "{name}: a penumbra to measure, {penumbra:?}"
        );
        let grain = |picture: &[u8]| {
            let steps: Vec<i32> = penumbra
                .iter()
                .flat_map(|&x| rows.clone().map(move |y| (x, y)))
                .map(|(x, y)| (red(picture, x, y) - red(picture, x, y + 1)).abs())
                .collect();
            steps.iter().sum::<i32>() as f32 / steps.len() as f32
        };
        let mean = |picture: &[u8]| {
            let shades: Vec<i32> = penumbra
                .iter()
                .flat_map(|&x| rows.clone().map(move |y| red(picture, x, y)))
                .collect();
            shades.iter().sum::<i32>() as f32 / shades.len() as f32
        };
        let (grain_once, grain_still) = (grain(&pictures[0]), grain(&pictures[1]));
        eprintln!(
            "{name}: penumbra grain {grain_once:.2} drawn once, {grain_still:.2} accumulated over 16"
        );
        assert!(
            grain_once > 1.0,
            "{name}: the once-drawn penumbra has grain to settle ({grain_once})"
        );
        assert!(
            grain_still < 0.5 * grain_once,
            "{name}: grain {grain_still} against {grain_once}"
        );
        let (mean_once, mean_still) = (mean(&pictures[0]), mean(&pictures[1]));
        assert!(
            (mean_once - mean_still).abs() < 4.0,
            "{name}: the penumbra's shade {mean_still} against {mean_once}"
        );
        checked += 1;
    }
    eprintln!("checked on {checked} GPU(s)");
}

// ADR-870: a hard shadow's edge on skin, seen 2 cm across: with `:subsurface` its red spreads
// across the edge further than its blue, as light under the skin carries it; without, red and blue
// change over alike (flat skin: the table by curvature is Lambert's). A scene without the key draws
// as before
#[test]
fn a_shadows_edge_on_skin_spreads_red_furthest_with_subsurface_on_the_gpu() {
    let side = 128u32;
    // a 1 cm card 1 cm over a 10 cm skin floor, lit from far to the side (its shadow 2 cm off):
    // the shadow's edge at x −1.5 cm; the picture x −2.5 … −0.5 cm, z −1 … 1 cm
    let mut light = Light::directional([-2.0, -1.0, 0.0], [3.0, 3.0, 3.0]);
    light.shadow = Some(Shadow::default());
    let skin = Material {
        surface: Surface::Skin,
        specular: 0.0,
        double_sided: true,
        color: [0.8, 0.8, 0.8, 1.0],
        ..Material::default()
    };
    let mut sharp = from_above(side);
    let scale = 100.0;
    sharp.view_proj = [
        scale, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -scale, 0.0, 0.0, 1.5, 0.0, 0.5, 1.0,
    ];
    sharp.lights = vec![light];
    sharp.draws = vec![flat_draw(1, skin.clone(), 0.0), flat_draw(2, skin, 0.0)];
    let scattered = Scene {
        subsurface: true,
        ..sharp.clone()
    };
    let floor = Arc::new(square(0.0, 0.05));
    let card = Arc::new(square(0.01, 0.005));
    let scenes = [sharp.clone(), scattered, sharp];
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor), (2, &card)], &scenes) {
        assert!(
            pictures[0] == pictures[2],
            "{name}: without the key, the same picture"
        );
        let row = side as usize / 2;
        let at = |picture: &[u8], x: usize, channel: usize| {
            f32::from(picture[(row * side as usize + x) * 3 + channel])
        };
        // how many pixels the channel takes to rise from a tenth to nine tenths of its step
        let width = |picture: &[u8], channel: usize| {
            let (dark, lit) = (
                at(picture, 4, channel),
                at(picture, side as usize - 5, channel),
            );
            let (low, high) = (dark + 0.1 * (lit - dark), dark + 0.9 * (lit - dark));
            (0..side as usize)
                .filter(|&x| {
                    let value = at(picture, x, channel);
                    value > low && value < high
                })
                .count()
        };
        let (sharp_red, sharp_blue) = (width(&pictures[0], 0), width(&pictures[0], 2));
        let (soft_red, soft_blue) = (width(&pictures[1], 0), width(&pictures[1], 2));
        eprintln!(
            "{name}: edge width red {sharp_red} blue {sharp_blue} sharp; red {soft_red} blue {soft_blue} with :subsurface"
        );
        assert!(
            at(&pictures[0], 4, 0) + 40.0 < at(&pictures[0], side as usize - 5, 0),
            "{name}: a shadow and a lit side"
        );
        assert!(
            sharp_red.abs_diff(sharp_blue) <= 1,
            "{name}: sharp, red {sharp_red} and blue {sharp_blue} alike"
        );
        assert!(
            soft_red >= soft_blue + 4,
            "{name}: red {soft_red} spreads further than blue {soft_blue}"
        );
        assert!(
            soft_red >= sharp_red + 4,
            "{name}: red {soft_red} spread against {sharp_red} sharp"
        );
        checked += 1;
    }
    eprintln!("checked on {checked} GPU(s)");
}

// ADR-946: the light under skin spreads, its pigment does not. A pale skin floor and, over its
// left half, a darker skin square (a freckle's edge, seen 2 cm across), lit evenly from straight
// above: only the colour changes across the edge. With `:subsurface` its red goes over in as few
// pixels as without, for the spread light is laid on each pixel's own colour after the blur
// (before, the light times the colour was spread, and the edge's red widened as a shadow's does)
#[test]
fn a_freckles_edge_on_skin_stays_sharp_with_subsurface_on_the_gpu() {
    let side = 128u32;
    let skin = |shade: f32| Material {
        surface: Surface::Skin,
        specular: 0.0,
        double_sided: true,
        color: [shade, shade, shade, 1.0],
        ..Material::default()
    };
    let mut sharp = from_above(side);
    let scale = 100.0;
    sharp.view_proj = [
        scale, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -scale, 0.0, 0.0, 1.5, 0.0, 0.5, 1.0,
    ];
    // (lit at 1, both skins stand in the tone curve's middle: at 2 the pale one stood at its
    // shoulder, 243 of 255 beside the dark one's 208, and the two sides were too alike to tell)
    sharp.lights = vec![Light::directional([0.0, -1.0, 0.0], [1.0, 1.0, 1.0])];
    // (the dark square 2 cm across, its right edge at x −1.5 cm, the picture's middle)
    sharp.draws = vec![
        flat_draw(1, skin(0.8), 0.0),
        flat_draw(2, skin(0.25), -0.025),
    ];
    let scattered = Scene {
        subsurface: true,
        ..sharp.clone()
    };
    let floor = Arc::new(square(0.0, 0.05));
    let freckle = Arc::new(square(0.0001, 0.01));
    let scenes = [sharp, scattered];
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor), (2, &freckle)], &scenes) {
        let row = side as usize / 2;
        let at = |picture: &[u8], x: usize, channel: usize| {
            f32::from(picture[(row * side as usize + x) * 3 + channel])
        };
        // how many pixels the channel takes to rise from a tenth to nine tenths of its step
        let width = |picture: &[u8], channel: usize| {
            let (dark, pale) = (
                at(picture, 4, channel),
                at(picture, side as usize - 5, channel),
            );
            let (low, high) = (dark + 0.1 * (pale - dark), dark + 0.9 * (pale - dark));
            (0..side as usize)
                .filter(|&x| {
                    let value = at(picture, x, channel);
                    value > low && value < high
                })
                .count()
        };
        let (sharp_red, soft_red) = (width(&pictures[0], 0), width(&pictures[1], 0));
        eprintln!(
            "{name}: dark side {:.0}, pale side {:.0}",
            at(&pictures[0], 4, 0),
            at(&pictures[0], side as usize - 5, 0)
        );
        eprintln!("{name}: a freckle's edge, red {sharp_red} sharp, {soft_red} with :subsurface");
        assert!(
            at(&pictures[0], 4, 0) + 40.0 < at(&pictures[0], side as usize - 5, 0),
            "{name}: a dark and a pale side"
        );
        assert!(
            soft_red <= sharp_red + 1,
            "{name}: the freckle's edge red {soft_red} with :subsurface against {sharp_red} sharp"
        );
        checked += 1;
    }
    eprintln!("checked on {checked} GPU(s)");
}

#[test]
fn a_floor_under_a_tress_takes_its_shadow_from_the_hairs_pyramid_on_the_gpu() {
    // ADR-879. Seen from above: an 8 m floor, and half a metre over it a tress of 128 strands
    // along z, 0.6 m across (x 0.2 … 0.8), lit at 45° toward −x, so its shadow lies on the
    // floor at x −0.3 … 0.3, beside the tress as the camera sees it. The floor reads the hair's
    // light from the pyramid made of the tress's opacity maps: dark in the shadow's middle,
    // as lit as without the tress 2 m away, and under a light with a size neither at the
    // shadow's edge, where the penumbra (the light's size times the gap to the tress) reads a
    // coarser level than the middle does.
    let side = 128u32;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices: Vec<u16> = Vec::new();
    for strand in 0..128usize {
        let first = (strand * 4) as u16;
        // (the shadow passes draw the first eighth of the strands: spread them in any eighth)
        let x = 0.2 + 0.6 * ((strand * 37) % 128) as f32 / 128.0;
        positions.extend_from_slice(&[x, 0.5, -2.0, x, 0.5, -2.0, x, 0.5, 2.0, x, 0.5, 2.0]);
        normals.extend_from_slice(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
        uvs.extend_from_slice(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]);
        indices.extend_from_slice(&[first, first + 1, first + 2, first + 1, first + 3, first + 2]);
    }
    let tress = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            uvs: bytes_of(&uvs),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a tress"),
    );
    let floor = Arc::new(square(0.0, 4.0));
    let scene_with = |light_size: f32, tress_casts: bool| {
        let mut light = Light::directional([-1.0, -1.0, 0.0], [1.0, 1.0, 1.0]);
        light.size = light_size;
        light.shadow = Some(Shadow::default());
        let mut scene = self::scene();
        scene.w = side as f32;
        scene.h = side as f32;
        scene.view_proj = [
            0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
        ];
        scene.eye = [0.0, 10.0, 0.0];
        scene.lights = vec![light];
        let model = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        scene.draws = vec![
            Draw {
                loose: None,
                mesh: 1,
                model,
                palette: None,
                morphs: vec![],
                material: Material {
                    double_sided: true,
                    specular: 0.0,
                    cast_shadow: false,
                    ..Material::default()
                },
            },
            Draw {
                loose: None,
                mesh: 2,
                model,
                palette: None,
                morphs: vec![],
                material: Material {
                    surface: Surface::Strands,
                    fibres: true,
                    double_sided: true,
                    strand_width: [0.02, 0.02],
                    roughness: 0.6,
                    specular: 0.0,
                    color: [0.0, 0.0, 0.0, 1.0],
                    cast_shadow: tress_casts,
                    fibre_shadow_keep: 0.95,
                    ..Material::default()
                },
            },
        ];
        scene
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &tress);
        // the floor's red along the middle row: 2 m from the shadow, at its edge (x −0.3: the
        // two pixels about it), in its middle
        let mut floor_light = |light_size: f32, tress_casts: bool| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(
                &[Op::Scene(Arc::new(scene_with(light_size, tress_casts)))],
                &mut renderer,
            )
            .expect("an offscreen frame is never skipped");
            let pixels = gpu.read_pixels();
            let red = |x: u32| i32::from(pixels[((64 * side + x) * 3) as usize]);
            [red(32), (red(58) + red(59)) / 2, red(63)]
        };
        for light_size in [0.0f32, 0.5] {
            let [open_far, open_edge, open_middle] = floor_light(light_size, false);
            let [far, edge, middle] = floor_light(light_size, true);
            eprintln!(
                "{name}: a light of size {light_size}: the floor without the tress's shadow \
                 {open_far} {open_edge} {open_middle}, with it {far} {edge} {middle}"
            );
            if !(open_middle > 40 && middle * 2 < open_middle) {
                failures.push(format!(
                    "{name}: size {light_size}: the floor under the tress is not in its shadow: \
                     {middle} against {open_middle} lit"
                ));
            }
            if (far - open_far).abs() > 2 {
                failures.push(format!(
                    "{name}: size {light_size}: the floor far from the tress changed: {far} \
                     against {open_far}"
                ));
            }
            if light_size > 0.0 && !(edge > middle + 10 && edge + 10 < open_edge) {
                failures.push(format!(
                    "{name}: size {light_size}: no penumbra at the shadow's edge: {edge} between \
                     {middle} and {open_edge}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_fibre_strand_without_a_bake_takes_the_hairs_cast_shadow_on_the_gpu() {
    // ADR-877, ADR-952. Seen from above: a strand along z through the middle, at the ground, and a
    // tress of 64 strands 0.2 m up and 0.2 m toward the light, which comes down at 45°: the tress
    // stands between the light and the strand, and not between the camera and the strand. The
    // strand is lit whole when the tress casts no shadow and under half as bright when it casts
    // one, whether its mesh carries no bake, none is asked for (`:density 0`), or it has one: every
    // shadowed light reaches a strand through the hair's opacity maps, the bake is the sky's
    // alone. (A mesh with no bake once read its stand-in tangent as a bake of one hair crossed, and
    // the tress took nothing from the strand's light: womanblend's Amy, a rim light behind her
    // lighting the hair at her nape through all the hair over it.) No sky, which would light the
    // strand under the tress as well. 64 strands, for the maps draw an eighth of them eight times
    // as wide (ADR-813), each stopping its own fibre's loss: the eight of them this once had were
    // one hair crossed, a third of the light through it, `:shadow-keep` no longer a fibre's
    let side = 128u32;
    let strands = |count: usize, x: f32, height: f32, baked: bool| {
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let mut indices: Vec<u16> = Vec::new();
        let mut visibility = Vec::new();
        for strand in 0..count {
            let first = (strand * 4) as u16;
            positions.extend_from_slice(&[
                x, height, -2.0, x, height, -2.0, x, height, 2.0, x, height, 2.0,
            ]);
            normals
                .extend_from_slice(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
            uvs.extend_from_slice(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]);
            indices.extend_from_slice(&[
                first,
                first + 1,
                first + 2,
                first + 1,
                first + 3,
                first + 2,
            ]);
            // (a bake of a strand deep in the hair, the sky seen hardly at all: no light reads it)
            visibility.extend_from_slice(&[1.0e-3f32; 16]);
        }
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&positions),
                normals: bytes_of(&normals),
                uvs: bytes_of(&uvs),
                indices: indices
                    .iter()
                    .flat_map(|index| index.to_le_bytes())
                    .collect(),
                visibility: if baked {
                    bytes_of(&visibility)
                } else {
                    Vec::new()
                },
                ..MeshParts::default()
            })
            .expect("strands"),
        )
    };
    let strand = strands(1, 0.0, 0.0, false);
    let baked_strand = strands(1, 0.0, 0.0, true);
    let tress = strands(64, 0.2, 0.2, false);
    let mut light = Light::directional([-1.0, -1.0, 0.0], [1.0, 1.0, 1.0]);
    light.shadow = Some(Shadow::default());
    let scene_with = |receiver: u32, density: f32, tress_casts: bool| {
        let mut scene = self::scene();
        scene.w = side as f32;
        scene.h = side as f32;
        scene.view_proj = [
            0.25, 0.0, 0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0,
        ];
        scene.eye = [0.0, 10.0, 0.0];
        scene.lights = vec![light.clone()];
        scene.ambient_sh = None;
        let fibre = |mesh: u32, color: [f32; 4], cast_shadow: bool| Draw {
            loose: None,
            mesh,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: Material {
                surface: Surface::Strands,
                fibres: true,
                double_sided: true,
                strand_width: [0.04, 0.04],
                roughness: 0.6,
                specular: 0.0,
                color,
                cast_shadow,
                fibre_density: density,
                ..Material::default()
            },
        };
        scene.draws = vec![
            fibre(receiver, [1.0, 1.0, 1.0, 1.0], false),
            fibre(3, [0.0, 0.0, 0.0, 1.0], tress_casts),
        ];
        scene
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &strand);
        gpu.upload_mesh(2, &baked_strand);
        gpu.upload_mesh(3, &tress);
        let mut lit = |receiver: u32, density: f32, tress_casts: bool| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(
                &[Op::Scene(Arc::new(scene_with(
                    receiver,
                    density,
                    tress_casts,
                )))],
                &mut renderer,
            )
            .expect("an offscreen frame is never skipped");
            let pixels = gpu.read_pixels();
            // (the strand lies over the two middle pixels of the row)
            (63..=64u32)
                .map(|x| i32::from(pixels[((64 * side + x) * 3) as usize]))
                .sum::<i32>()
        };
        for (what, receiver, density) in [
            ("a strand with no bake", 1u32, 0.4f32),
            ("a strand whose bake is not asked for (:density 0)", 2, 0.0),
            ("a strand with a bake", 2, 0.4),
        ] {
            let open = lit(receiver, density, false);
            let shaded = lit(receiver, density, true);
            eprintln!("{name}: {what}: lit {open}, under the tress's shadow {shaded}");
            if !(open > 20 && shaded * 2 < open) {
                failures.push(format!(
                    "{name}: {what} takes no cast shadow: lit {open}, under the tress {shaded}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// How many frames the temporal tests draw a scene for before they measure it: about four times
/// the history's reach (`HISTORY_WEIGHT` 0.9: what is older than 40 frames weighs under 2 %).
const TEMPORAL_FRAMES: usize = 40;

// ADR-884: a still scene with `:temporal`, drawn frame after frame, settles: its soft shadow's
// grain (each frame's taps turned, as an accumulated still's rounds turn them) falls as the
// accumulated still's does, its shades stay the once-drawn picture's on average, and once settled
// one frame hardly differs from the next although each is moved by part of a pixel
// (on two GPUs: grain 3.0 once, 0.5 after 40 frames; 0.05 apart on average, 4 at most)
#[test]
fn a_still_scene_resolved_over_time_settles_its_grain_and_holds_still_on_the_gpu() {
    let side = 128u32;
    let (once, floor, card) = soft_shadow_scene(side);
    let temporal = Scene {
        temporal: true,
        ..once.clone()
    };
    let mut scenes = vec![once.clone()];
    scenes.extend(std::iter::repeat_n(temporal, TEMPORAL_FRAMES));
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor), (2, &card)], &scenes) {
        let red =
            |picture: &[u8], x: usize, y: usize| i32::from(picture[(y * side as usize + x) * 3]);
        let rows = side as usize * 3 / 8..side as usize * 5 / 8;
        let middle = side as usize / 2;
        let (dark, bright) = (
            red(&pictures[0], 48, middle),
            red(&pictures[0], 120, middle),
        );
        let penumbra: Vec<usize> = (0..side as usize)
            .filter(|&x| {
                let shade = red(&pictures[0], x, middle);
                shade > dark + 12 && shade < bright - 12
            })
            .collect();
        assert!(
            penumbra.len() >= 4,
            "{name}: a penumbra to measure, {penumbra:?}"
        );
        let grain = |picture: &[u8]| {
            let steps: Vec<i32> = penumbra
                .iter()
                .flat_map(|&x| rows.clone().map(move |y| (x, y)))
                .map(|(x, y)| (red(picture, x, y) - red(picture, x, y + 1)).abs())
                .collect();
            steps.iter().sum::<i32>() as f32 / steps.len() as f32
        };
        let mean = |picture: &[u8]| {
            let shades: Vec<i32> = penumbra
                .iter()
                .flat_map(|&x| rows.clone().map(move |y| red(picture, x, y)))
                .collect();
            shades.iter().sum::<i32>() as f32 / shades.len() as f32
        };
        let (first, settled, before) = (
            &pictures[1],
            &pictures[TEMPORAL_FRAMES],
            &pictures[TEMPORAL_FRAMES - 1],
        );
        let (grain_once, grain_first, grain_settled) =
            (grain(&pictures[0]), grain(first), grain(settled));
        // how much the settled frame differs from the one before it, over the whole picture
        let differences: Vec<i32> = settled
            .iter()
            .zip(before.iter())
            .map(|(now, then)| (i32::from(*now) - i32::from(*then)).abs())
            .collect();
        let largest = differences.iter().copied().max().unwrap_or(0);
        let average = differences.iter().sum::<i32>() as f32 / differences.len() as f32;
        eprintln!(
            "{name}: penumbra grain {grain_once:.2} drawn once, {grain_first:.2} the first temporal frame, {grain_settled:.2} after {TEMPORAL_FRAMES}; the last two frames differ by {average:.3} on average, {largest} at most; the penumbra's shade {:.1} once, {:.1} settled",
            mean(&pictures[0]),
            mean(settled)
        );
        assert!(
            grain_once > 1.0,
            "{name}: the once-drawn penumbra has grain to settle ({grain_once})"
        );
        assert!(
            grain_settled < 0.5 * grain_once,
            "{name}: grain {grain_settled} settled against {grain_once} drawn once"
        );
        assert!(
            (mean(&pictures[0]) - mean(settled)).abs() < 4.0,
            "{name}: the penumbra's shade {} settled against {} drawn once",
            mean(settled),
            mean(&pictures[0])
        );
        assert!(
            average < 0.5 && largest <= 6,
            "{name}: settled, a frame differs from the one before by {average} on average, {largest} at most"
        );
        checked += 1;
    }
    eprintln!("checked on {checked} GPU(s)");
}

/// How many stripes the moving card has, and each stripe's width and the gap after it, in metres
/// (3 px at `side` 128, where the picture spans x −4 … 4).
const STRIPES: usize = 4;
const STRIPE_WIDTH: f32 = 0.1875;

/// Frames of a grey unlit card of `STRIPES` stripes, `STRIPE_WIDTH` wide and as far apart, over
/// black, from above: at frame k its first stripe at x `start + k · step` (metres) and the camera
/// moved along x by `pan · k`, `temporal` or not. Stripes six pixels apart, moving four or three a
/// frame, are where a history read from the wrong place shows: a neighbourhood holding both the
/// grey and the black lets the wrong one through its clip.
fn moving_card_frames(side: u32, start: f32, step: f32, pan: f32, temporal: bool) -> Vec<Scene> {
    (0..TEMPORAL_FRAMES)
        .map(|frame| {
            let mut scene = from_above(side);
            scene.background = [0.0, 0.0, 0.0, 1.0];
            scene.temporal = temporal;
            // (column-major: clip x = 0.25 (x − camera))
            scene.view_proj[12] = -0.25 * pan * frame as f32;
            scene.draws = (0..STRIPES)
                .map(|stripe| {
                    let mut draw = flat_draw(
                        1,
                        unlit_material([0.5, 0.5, 0.5, 1.0], false),
                        start + step * frame as f32 + 2.0 * STRIPE_WIDTH * stripe as f32,
                    );
                    // (the square 1 m wide, narrowed to a stripe)
                    draw.model[0] = STRIPE_WIDTH;
                    draw
                })
                .collect();
            scene
        })
        .collect()
}

// ADR-884, ADR-901 (its 2026-12-12 addendum): `:fibres` hair over a lit grey floor, dense and
// sparse, moving 4 px a frame or drifting a sixth of a pixel, resolved over time at ¾ and ½ size,
// leaves at most 4 levels of its orange on the floor behind it, against the floor drawn without
// `:temporal`. The history keeps the hair's distance where hair covers the pixel, so the floor it
// uncovers is a disocclusion. This guards the kept distance; it does not reproduce the treadmill's
// dot lattice (without the change it reads 6 at most): the addendum says why the change rests on
// the treadmill's frames.
#[test]
fn moving_hair_resolved_over_time_leaves_no_dots_behind_it_on_the_gpu() {
    let side = 128u32;
    // (a block of `count` strands across a metre, each `width` wide: dense, covering every
    // pixel, and sparse, a few strands under a pixel wide, as her hair's edge is)
    let block_of = |count: usize| {
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let mut indices: Vec<u16> = Vec::new();
        for strand in 0..count {
            let first = (strand * 4) as u16;
            let x = strand as f32 / count as f32;
            positions.extend_from_slice(&[x, 3.0, -1.5, x, 3.0, -1.5, x, 3.0, 1.5, x, 3.0, 1.5]);
            normals
                .extend_from_slice(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
            uvs.extend_from_slice(&[-1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 0.0]);
            indices.extend_from_slice(&[
                first,
                first + 1,
                first + 2,
                first + 1,
                first + 3,
                first + 2,
            ]);
        }
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&positions),
                normals: bytes_of(&normals),
                uvs: bytes_of(&uvs),
                indices: indices
                    .iter()
                    .flat_map(|index| index.to_le_bytes())
                    .collect(),
                ..MeshParts::default()
            })
            .expect("a block of strands"),
        )
    };
    let floor = Arc::new(square(0.0, 20.0));
    // (seen in perspective from 10 m up, the hair 3 m over the floor: its distance, 7 m, and the
    // floor's, 10, tell apart; a view from above without perspective gives every surface the same)
    let frame = |index: usize, temporal: bool, scale: f32, width: f32, step: f32| {
        let mut scene = from_above(side);
        scene.eye = [0.0, 10.0, 0.0];
        scene.view_proj = crate::host::gui::mesh::perspective_view(
            scene.eye,
            [0.0, -0.995, -0.0998],
            0.577,
            0.1,
            100.0,
        );
        scene.temporal = temporal;
        scene.temporal_scale = scale;
        scene.lights = vec![Light::directional([-0.5, -1.0, 0.3], [2.0, 2.0, 2.0])];
        let strands = Material {
            surface: Surface::Strands,
            fibres: true,
            double_sided: true,
            strand_width: [width, width],
            roughness: 0.6,
            specular: 0.0,
            color: [1.0, 0.45, 0.1, 1.0],
            cast_shadow: false,
            ..Material::default()
        };
        // (the block moving `step` a frame to the right, its left edge at 0.75 on the last frame)
        let mut moving = flat_draw(2, strands, 0.0);
        moving.model[12] = 0.75 - step * (TEMPORAL_FRAMES - 1 - index) as f32;
        scene.draws = vec![
            flat_draw(
                1,
                Material {
                    color: [0.3, 0.3, 0.3, 1.0],
                    specular: 0.0,
                    double_sided: true,
                    ..Material::default()
                },
                0.0,
            ),
            moving,
        ];
        scene
    };
    let mut failures = Vec::new();
    for (what, count, width, step) in [
        ("dense, fast", 256usize, 0.02f32, 0.25f32),
        ("sparse, fast", 24, 0.01, 0.25),
        ("sparse, drifting", 24, 0.01, 0.01),
        ("dense, drifting", 256, 0.02, 0.01),
    ] {
        let block = block_of(count);
        for scale in [0.75f32, 0.5] {
            let mut scenes: Vec<Scene> = (0..TEMPORAL_FRAMES)
                .map(|index| frame(index, true, scale, width, step))
                .collect();
            scenes.push(frame(TEMPORAL_FRAMES - 1, false, 1.0, width, step));
            // (where the block is on its last frame, drawn dense and alone: the rows and the
            // left edge it spans, whatever its strands' count)
            scenes.push(Scene {
                draws: frame(TEMPORAL_FRAMES - 1, false, 1.0, 0.02, step).draws,
                ..frame(TEMPORAL_FRAMES - 1, false, 1.0, 0.02, step)
            });
            let dense = block_of(256);
            for (name, pictures) in
                drawn_on_every_gpu(side, &[(1, &floor), (2, &block), (3, &dense)], &{
                    let mut all = scenes.clone();
                    let last = all.len() - 1;
                    all[last].draws[1].mesh = 3;
                    all
                })
            {
                let (resolved, plain, place) = (
                    &pictures[TEMPORAL_FRAMES - 1],
                    &pictures[TEMPORAL_FRAMES],
                    &pictures[TEMPORAL_FRAMES + 1],
                );
                // the orange a pixel shows: its red over its green (the floor grey, 0)
                let tint = |picture: &[u8], x: usize, y: usize| {
                    let at = (y * side as usize + x) * 3;
                    i32::from(picture[at]) - i32::from(picture[at + 1])
                };
                let row = side as usize / 2;
                let Some(left) = (0..side as usize).find(|&x| tint(place, x, row) > 20) else {
                    failures.push(format!("{name}: {what} at scale {scale}, no hair drawn"));
                    continue;
                };
                let spanned: Vec<usize> = (0..side as usize)
                    .filter(|&y| tint(place, left + 4, y) > 20)
                    .collect();
                // behind it, 3 … 24 px past its trailing edge, over the rows it spans: the
                // tint the history left against the floor's as drawn alone
                let mut worst = 0;
                for &y in &spanned {
                    for offset in 2..=24usize {
                        let Some(x) = left.checked_sub(offset) else {
                            continue;
                        };
                        worst = worst.max(tint(resolved, x, y) - tint(plain, x, y));
                    }
                }
                eprintln!(
                    "{name}: {what} at scale {scale}, behind the hair at most {worst} of orange on the floor"
                );
                if worst > 4 {
                    failures.push(format!(
                        "{name}: {what} at scale {scale}, {worst} of orange left behind the hair"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ADR-884: a striped card moving 4 px a frame, and a still one under a camera panning 3 px a
// frame, leave no ghost with `:temporal`: where the card was a few frames before is the
// background again, and across the card its gaps stay black (2 at most on two GPUs) and its
// stripes their grey but for a softened edge column (36 short at most): its history was found
// where it was, by its motion. (With the motion taken as none the gaps fill with grey, 122 … 181
// on both GPUs: each pixel's 3 × 3 holds both, so the clip lets the wrong place's history through.)
// ADR-901: and drawn at half size (`:temporal {:scale 0.5}`): nothing behind it, its gaps 15 at
// most (the column ahead of each stripe, whose guess takes a little of samples a picture pixel
// off), its stripes 39 short at most (the trailing edge column). Without the background's clamp
// to the 3 × 3's extremes, 165 behind the moving card and 185 behind the panned one; with the
// motion searched in each drawn pixel's first sample alone, 192.
#[test]
fn a_moving_scene_resolved_over_time_leaves_no_ghost_on_the_gpu() {
    let side = 128u32;
    let card = Arc::new(square(1.0, 0.5));
    // (the card moving 0.25 m a frame to the right, from x −8, off the picture, to 1.75; the camera
    // panning 0.1875 m a frame to the right over a still card at x 6.5, which so moves 3 px a frame
    // to the left on the picture, from off it on the right to −0.8 m from the camera)
    let cases = [
        ("a moving card", -8.0f32, 0.25f32, 0.0f32),
        ("a panning camera", 6.5, 0.0, 0.1875),
    ];
    let mut failures = Vec::new();
    let mut checked = 0;
    // (and drawn at half size, ADR-901: the motion in drawn pixels, the history at the picture's)
    for ((what, start, step, pan), scale) in cases
        .iter()
        .flat_map(|case| [(*case, 1.0f32), (*case, 0.5)])
    {
        let what = format!("{what} at scale {scale}");
        let mut scenes: Vec<Scene> = moving_card_frames(side, start, step, pan, true)
            .into_iter()
            .map(|scene| Scene {
                temporal_scale: scale,
                ..scene
            })
            .collect();
        scenes.push(
            moving_card_frames(side, start, step, pan, false)
                .pop()
                .expect("a frame"),
        );
        for (name, pictures) in drawn_on_every_gpu(side, &[(1, &card)], &scenes) {
            let (resolved, plain) = (&pictures[TEMPORAL_FRAMES - 1], &pictures[TEMPORAL_FRAMES]);
            let row = side as usize / 2;
            let grey = |picture: &[u8], x: usize| i32::from(picture[(row * side as usize + x) * 3]);
            // the card's columns in the frame's own picture, and which way it moves on it
            let covered: Vec<usize> = (0..side as usize)
                .filter(|&x| grey(plain, x) > 40)
                .collect();
            let (Some(&left), Some(&right)) = (covered.first(), covered.last()) else {
                failures.push(format!("{name}: {what}: no card drawn"));
                continue;
            };
            let rightward = step - pan > 0.0;
            // behind it, 3 … 12 px past its trailing edge, where it was 1 … 4 frames ago
            let behind: Vec<i32> = (3..=12)
                .filter_map(|offset| {
                    if rightward {
                        left.checked_sub(offset)
                    } else {
                        Some(right + offset).filter(|&x| x < side as usize)
                    }
                })
                .map(|x| grey(resolved, x))
                .collect();
            // across it, a pixel past each edge: resolved against drawn alone
            let across: Vec<(i32, i32)> = (left.saturating_sub(1)
                ..=(right + 1).min(side as usize - 1))
                .map(|x| (grey(resolved, x), grey(plain, x)))
                .collect();
            // a gap (black drawn alone) resolved lighter than a few levels is history let through
            // from where a stripe was; a stripe's grey may soften at its edges a little (the
            // rebuild at the pixels' centres of a frame moved by part of a pixel), not fade
            let ghost = across
                .iter()
                .filter(|(_, alone)| *alone == 0)
                .map(|(now, _)| *now)
                .max()
                .unwrap_or(0);
            let faded = across
                .iter()
                .filter(|(_, alone)| *alone > 0)
                .map(|(now, alone)| alone - now)
                .max()
                .unwrap_or(0);
            eprintln!(
                "{name}: {what}: the card over columns {left} … {right}; across it resolved against drawn alone {across:?}: its gaps at most {ghost}, its stripes at most {faded} short; behind it {behind:?}"
            );
            if behind.iter().any(|value| *value > 8) {
                failures.push(format!(
                    "{name}: {what}: a ghost behind the card {behind:?}"
                ));
            }
            if ghost > 16 {
                failures.push(format!(
                    "{name}: {what}: the card's gaps resolved as light as {ghost}: {across:?}"
                ));
            }
            if faded > 64 {
                failures.push(format!(
                    "{name}: {what}: the card's stripes resolved {faded} darker than drawn alone: {across:?}"
                ));
            }
            checked += 1;
        }
    }
    eprintln!("checked {checked} case(s) on the GPU(s)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A `width` × `width / 2` `:environment` whose texel looking along the map-frame unit way `way`
/// (at its middle) holds `radiance(way)`, turned `rotation` about the vertical.
fn environment_of(
    width: u32,
    rotation: f32,
    radiance: impl Fn([f32; 3]) -> [f32; 3],
) -> crate::host::gui::mesh::Environment {
    let height = width / 2;
    let texels: Vec<f32> = (0..height)
        .flat_map(|row| (0..width).map(move |column| (column, row)))
        .flat_map(|(column, row)| {
            radiance(crate::host::gui::mesh::Environment::map_direction(
                (column as f32 + 0.5) / width as f32,
                (row as f32 + 0.5) / height as f32,
            ))
        })
        .collect();
    crate::host::gui::mesh::Environment {
        width,
        height,
        digest: *blake3::hash(&bytes_of(&texels)).as_bytes(),
        radiance: Arc::from(texels),
        intensity: 1.0,
        rotation,
        background: None,
    }
}

/// `environment`'s light as nine SH coefficients in the world's frame (`:ambient-sh`'s basis),
/// summed over its texels by the solid angle each stands for: what the GPU's projection, made
/// in the map's own frame and read through its turn, must light a surface as.
fn environment_sh(environment: &crate::host::gui::mesh::Environment) -> [[f32; 3]; 9] {
    let (width, height) = (environment.width, environment.height);
    let mut sums = [[0.0f32; 3]; 9];
    for row in 0..height {
        let v = (row as f32 + 0.5) / height as f32;
        let angle = (std::f32::consts::TAU / width as f32)
            * (std::f32::consts::PI / height as f32)
            * (std::f32::consts::PI * v).sin();
        for column in 0..width {
            let way = crate::host::gui::mesh::Environment::map_direction(
                (column as f32 + 0.5) / width as f32,
                v,
            );
            let [x, y, z] = environment.to_world(way);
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
            let light = environment.texel(column, row);
            for (coefficient, weight) in basis.iter().enumerate() {
                for channel in 0..3 {
                    sums[coefficient][channel] +=
                        light[channel] * environment.intensity * weight * angle;
                }
            }
        }
    }
    sums
}

/// A flat square `half` metres each way about the origin at height 0 whose shading normal is
/// the unit `normal` everywhere.
fn square_facing(half: f32, normal: [f32; 3]) -> Mesh {
    let corners = [[-half, half], [half, half], [half, -half], [-half, -half]];
    let positions: Vec<f32> = corners.iter().flat_map(|[x, z]| [*x, 0.0, *z]).collect();
    let normals: Vec<f32> = (0..4).flat_map(|_| normal).collect();
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices,
        ..MeshParts::default()
    })
    .expect("a whole square")
}

#[test]
fn a_mirror_reflects_the_environment_where_it_lies_turned_by_its_rotation_on_the_gpu() {
    // ADR-892: a black mirror floor (F0 1, roughness 0) under a 64 × 32 environment that is a
    // grey 0.6 within 25° of one way and 0.05 everywhere else, seen from far off at 45°. Its
    // middle shows the patch exactly where the reflection meets it, through the environment's
    // `:rotation` counter-clockwise seen from above, at Karis's fit of its light (Intel RPL-S and
    // RTX 5060 alike: 214 where it shows the patch, 59 where not, as foretold to the level)
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let patch_way = [
        std::f32::consts::FRAC_1_SQRT_2,
        std::f32::consts::FRAC_1_SQRT_2,
        0.0,
    ];
    let patch = |way: [f32; 3]| {
        let along = way[0] * patch_way[0] + way[1] * patch_way[1] + way[2] * patch_way[2];
        [if along > 25.0f32.to_radians().cos() {
            0.6
        } else {
            0.05
        }; 3]
    };
    let mirror = Material {
        color: [0.0, 0.0, 0.0, 1.0],
        roughness: 0.0,
        specular: 1.0 / crate::host::gui::mesh::SPECULAR_TO_F0,
        double_sided: true,
        ..Material::default()
    };
    let seen = |rotation: f32, eye: [f32; 3]| {
        let mut scene = from_above(side);
        scene.ambient_sh = None;
        scene.eye = eye;
        scene.environment = Some(environment_of(64, rotation, patch));
        scene.draws = vec![flat_draw(1, mirror.clone(), 0.0)];
        scene
    };
    let far = 1000.0;
    // (each: the turn, where the eye is, whether the patch is what the middle shows)
    let cases = [
        // seen from −x the reflection leaves up and toward +x, where the patch lies
        (0.0, [-far, far, 0.0], true),
        // the environment turned half round: the patch is behind the eye
        (std::f32::consts::PI, [-far, far, 0.0], false),
        // … and seen from +x it is in front again
        (std::f32::consts::PI, [far, far, 0.0], true),
        // a quarter turn counter-clockwise from above takes the patch from +x to −z
        (std::f32::consts::FRAC_PI_2, [0.0, far, far], true),
        (std::f32::consts::FRAC_PI_2, [-far, far, 0.0], false),
        (-std::f32::consts::FRAC_PI_2, [0.0, far, far], false),
    ];
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(rotation, eye, _)| seen(*rotation, *eye))
        .collect();
    let [scale, bias] =
        crate::host::gui::mesh::environment_brdf(0.0, std::f32::consts::FRAC_1_SQRT_2);
    let fit = scale + bias;
    let (bright, dim) = (shown_grey(0.6 * fit), shown_grey(0.05 * fit));
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor)], &scenes) {
        for ((rotation, eye, shows_patch), pixels) in cases.iter().zip(&pictures) {
            let middle = grey_at(pixels, side, side / 2, side / 2);
            let green = i32::from(pixels[((side / 2) * side + side / 2) as usize * 3 + 1]);
            let wanted = if *shows_patch { bright } else { dim };
            eprintln!(
                "{name}: turned {rotation:.3}, eye {eye:?}: the middle {middle} (foretold {wanted})"
            );
            if (middle - wanted).abs() > 3 || green != middle {
                failures.push(format!(
                    "{name}: turned {rotation}, eye {eye:?}: the middle {middle} (green {green}), not {wanted}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_matte_surface_takes_the_environments_irradiance_through_its_rotation_on_the_gpu() {
    // ADR-892: a grey matte surface whose normal leans toward +x and −z, under an environment
    // brightest toward +x and a little toward −z, turned 0 and 1 radian about the vertical: it
    // shows the irradiance of the nine coefficients the GPU projects, as the same scene under
    // `:ambient-sh` of the environment's own projection in the world's frame shows it, and as
    // `sh_irradiance` foretells it, each to two levels (Intel RPL-S and RTX 5060: 188 and 178, all
    // three to the level); the turn moves it
    let side = 64u32;
    let leaning = {
        let length = (1.0f32 + 1.0 + 0.25).sqrt();
        [1.0 / length, 1.0 / length, -0.5 / length]
    };
    let surface = Arc::new(square_facing(4.0, leaning));
    let light = |way: [f32; 3]| [0.15 + 0.9 * way[0].max(0.0) + 0.4 * (-way[2]).max(0.0); 3];
    let matte = Material {
        color: [FLOOR_ALBEDO, FLOOR_ALBEDO, FLOOR_ALBEDO, 1.0],
        specular: 0.0,
        double_sided: true,
        ..Material::default()
    };
    let mut scenes = Vec::new();
    let mut foretold = Vec::new();
    let rotations = [0.0f32, 1.0];
    for rotation in rotations {
        let environment = environment_of(64, rotation, light);
        let coefficients = environment_sh(&environment);
        let mut lit = from_above(side);
        lit.ambient_sh = None;
        lit.environment = Some(environment);
        lit.draws = vec![flat_draw(1, matte.clone(), 0.0)];
        let mut harmonic = lit.clone();
        harmonic.environment = None;
        harmonic.ambient_sh = Some(coefficients);
        scenes.push(lit);
        scenes.push(harmonic);
        foretold.push(shown_grey(
            FLOOR_ALBEDO * crate::host::gui::mesh::sh_irradiance(&coefficients, leaning)[0],
        ));
    }
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &surface)], &scenes) {
        let middle = |pixels: &Vec<u8>| grey_at(pixels, side, side / 2, side / 2);
        let mut shown = Vec::new();
        for (index, rotation) in rotations.iter().enumerate() {
            let (lit, harmonic) = (
                middle(&pictures[index * 2]),
                middle(&pictures[index * 2 + 1]),
            );
            eprintln!(
                "{name}: turned {rotation}: the environment {lit}, its :ambient-sh {harmonic}, foretold {}",
                foretold[index]
            );
            if (lit - harmonic).abs() > 2 || (lit - foretold[index]).abs() > 2 {
                failures.push(format!(
                    "{name}: turned {rotation}: the environment {lit}, its :ambient-sh {harmonic}, foretold {}",
                    foretold[index]
                ));
            }
            shown.push(lit);
        }
        if (shown[0] - shown[1]).abs() < 8 {
            failures.push(format!("{name}: the turn moved nothing {shown:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A camera at the origin looking along −z with a 90° field of view, square (clip depth 0 … 1,
/// 0.1 … 100 m), as `[:scene]`'s `:camera` takes it, and the world's unit way the middle of
/// pixel `column`, `row` of a `side`-square picture looks along through it.
fn looking_along_minus_z() -> [f32; 16] {
    let (near, far) = (0.1f32, 100.0f32);
    [
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        far / (near - far),
        -1.0,
        0.0,
        0.0,
        near * far / (near - far),
        0.0,
    ]
}

fn way_through_pixel(side: u32, column: u32, row: u32) -> [f32; 3] {
    let across = (column as f32 + 0.5) / side as f32 * 2.0 - 1.0;
    let up = 1.0 - (row as f32 + 0.5) / side as f32 * 2.0;
    let length = (across * across + up * up + 1.0).sqrt();
    [across / length, up / length, -1.0 / length]
}

#[test]
fn the_environment_is_drawn_where_nothing_is_along_each_pixels_way_on_the_gpu() {
    // ADR-893: a camera looking along −z at a black unlit floor a metre below it, under a 64 × 32
    // environment whose grey rises toward +x and up. With `:background 0` each pixel above the
    // floor shows the map along the way it looks, exposed and toned as a surface's light is, to
    // the level `Environment::radiance_from` foretells (the same bilinear read), through its
    // `:rotation`; the floor covers it; without `:background` the scene's background shows; with
    // `:temporal` (its own pass's motion-writing pipeline) it is the same picture moved by the
    // frame's jitter; at `:background 1` it is blurred toward the map's mean
    let side = 64u32;
    let floor = Arc::new(square(-1.0, 4.0));
    let light = |way: [f32; 3]| [0.05 + 0.6 * way[0].max(0.0) + 0.2 * way[1].max(0.0); 3];
    let black = unlit_material([0.0, 0.0, 0.0, 1.0], false);
    let seen = |rotation: f32, background: Option<f32>, temporal: bool| {
        let mut scene = from_above(side);
        scene.view_proj = looking_along_minus_z();
        scene.eye = [0.0, 0.0, 0.0];
        scene.ambient_sh = None;
        scene.temporal = temporal;
        let mut environment = environment_of(64, rotation, light);
        environment.background = background;
        scene.environment = Some(environment);
        scene.draws = vec![flat_draw(1, black.clone(), 0.0)];
        scene
    };
    let quarter = std::f32::consts::FRAC_PI_2;
    // (each: the turn, `:background`, `:temporal`)
    let cases = [
        (0.0, Some(0.0), false),
        (quarter, Some(0.0), false),
        (0.0, None, false),
        (0.0, Some(0.0), true),
        (0.0, Some(1.0), false),
    ];
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(rotation, background, temporal)| seen(*rotation, *background, *temporal))
        .collect();
    // above the floor's far edge (its horizon is a quarter of the way down from the middle):
    // looking left, ahead and right, a little up
    let pixels = [(8u32, 16u32), (32, 16), (56, 16)];
    let floor_pixel = (32u32, 58u32);
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor)], &scenes) {
        let at =
            |case: usize, (column, row): (u32, u32)| grey_at(&pictures[case], side, column, row);
        for (case, (rotation, background, temporal)) in cases.iter().enumerate() {
            let environment = scenes[case].environment.as_ref().expect("an environment");
            let shown: Vec<i32> = pixels.iter().map(|pixel| at(case, *pixel)).collect();
            let foretold: Vec<i32> = pixels
                .iter()
                .map(|(column, row)| {
                    if background.is_none() {
                        return 0;
                    }
                    shown_grey(environment.radiance_from(way_through_pixel(side, *column, *row))[0])
                })
                .collect();
            let floor_shown = at(case, floor_pixel);
            eprintln!(
                "{name}: turned {rotation}, :background {background:?}, temporal {temporal}: {shown:?} (foretold {foretold:?}), the floor {floor_shown}"
            );
            if floor_shown > 1 {
                failures.push(format!(
                    "{name}: case {case}: the floor shows {floor_shown}"
                ));
            }
            let slack = if *temporal { 3 } else { 2 };
            let sharp = *background != Some(1.0);
            if sharp
                && shown
                    .iter()
                    .zip(&foretold)
                    .any(|(shown, foretold)| (shown - foretold).abs() > slack)
            {
                failures.push(format!("{name}: case {case}: {shown:?}, not {foretold:?}"));
            }
            if !sharp {
                // (blurred: the brightest way darker than sharp, the darkest brighter)
                let crisp: Vec<i32> = pixels.iter().map(|pixel| at(0, *pixel)).collect();
                if !(shown[2] < crisp[2] - 3 && shown[0] > crisp[0] + 3) {
                    failures.push(format!(
                        "{name}: :background 1 {shown:?} is not blurred from {crisp:?}"
                    ));
                }
            }
        }
        // the turn moved it: a quarter counter-clockwise takes the bright +x to −z, ahead
        if at(1, pixels[1]) < at(0, pixels[1]) + 20 {
            failures.push(format!(
                "{name}: the turn left ahead at {} (unturned {})",
                at(1, pixels[1]),
                at(0, pixels[1])
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A unit sphere about the origin, `rings` × `segments`, its normals outward, its poles on y.
fn unit_sphere(rings: usize, segments: usize) -> Mesh {
    let point = |ring: usize, segment: usize| {
        let polar = std::f32::consts::PI * ring as f32 / rings as f32;
        let around = std::f32::consts::TAU * segment as f32 / segments as f32;
        [
            polar.sin() * around.cos(),
            polar.cos(),
            polar.sin() * around.sin(),
        ]
    };
    let mut positions: Vec<f32> = Vec::new();
    for ring in 0..=rings {
        for segment in 0..=segments {
            positions.extend(point(ring, segment));
        }
    }
    let at = |ring: usize, segment: usize| (ring * (segments + 1) + segment) as u32;
    let mut indices: Vec<u8> = Vec::new();
    for ring in 0..rings {
        for segment in 0..segments {
            // (counter-clockwise seen from outside: the front faces)
            for index in [
                at(ring, segment),
                at(ring + 1, segment + 1),
                at(ring + 1, segment),
                at(ring, segment),
                at(ring, segment + 1),
                at(ring + 1, segment + 1),
            ] {
                indices.extend(index.to_le_bytes());
            }
        }
    }
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&positions),
        indices,
        indices_wide: true,
        ..MeshParts::default()
    })
    .expect("a whole sphere")
}

#[test]
fn a_far_curved_mirror_reads_the_environment_no_finer_than_its_pixels_and_a_near_flat_one_stays_sharp_on_the_gpu()
 {
    // ADR-894: a 64 × 32 environment of bands a row each, 0.9 and 0.05 by turns from straight up
    // to straight down, reflected by a black mirror (F0 1, roughness 0). A unit sphere seen from
    // far above (8 pixels a radius): its reflection turns 0.25 rad across half a pixel, two and a
    // half bands a pixel, which the map itself would show as a pixel bright and its neighbour dark
    // at random; read at the footprint's roughness (0.38, level 1.9) the bands are gathered and
    // neighbouring pixels differ by little. A flat mirror floor near a camera that looks across
    // it (each band three pixels tall) is read at its own roughness: its bands stay as sharp
    let side = 64u32;
    let bands = |way: [f32; 3]| {
        let row = (way[1].clamp(-1.0, 1.0).acos() / std::f32::consts::PI * 32.0) as u32;
        [if row.is_multiple_of(2) { 0.9 } else { 0.05 }; 3]
    };
    let mirror = Material {
        color: [0.0, 0.0, 0.0, 1.0],
        roughness: 0.0,
        specular: 1.0 / crate::host::gui::mesh::SPECULAR_TO_F0,
        double_sided: true,
        ..Material::default()
    };
    let sphere = Arc::new(unit_sphere(96, 192));
    let floor = Arc::new(square(-1.0, 4.0));
    let mut far = from_above(side);
    far.ambient_sh = None;
    far.environment = Some(environment_of(64, 0.0, bands));
    far.draws = vec![flat_draw(1, mirror.clone(), 0.0)];
    let mut near = far.clone();
    near.view_proj = looking_along_minus_z();
    near.eye = [0.0, 0.0, 0.0];
    near.draws = vec![flat_draw(2, mirror.clone(), 0.0)];
    let largest_step = |values: &[i32]| {
        values
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .max()
            .unwrap_or(0)
    };
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &sphere), (2, &floor)], &[far, near]) {
        // across the sphere's middle, out to 0.7 of its radius
        let across: Vec<i32> = (side / 2 - 5..=side / 2 + 5)
            .map(|column| grey_at(&pictures[0], side, column, side / 2))
            .collect();
        // down the floor below the camera's middle
        let down: Vec<i32> = (44..=60)
            .map(|row| grey_at(&pictures[1], side, side / 2, row))
            .collect();
        let (curved, flat) = (largest_step(&across), largest_step(&down));
        let flat_range = down.iter().max().unwrap_or(&0) - down.iter().min().unwrap_or(&0);
        eprintln!(
            "{name}: the far sphere {across:?} (largest step {curved}); the near floor {down:?} (largest step {flat}, range {flat_range})"
        );
        if curved > 20 {
            failures.push(format!(
                "{name}: the far sphere's neighbours differ by {curved}: {across:?}"
            ));
        }
        if flat_range < 120 {
            failures.push(format!(
                "{name}: the near floor's bands are blurred to {flat_range}: {down:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-895: what `:environment` costs on the card, one short measurement of each, by the scene
/// timer: the passes that make a 2048 × 1024 map (`:environment` in `gui/scene-gpu-times`, the
/// frame that makes it), and the colour pass (`:scene`) of a 1024-square picture of 25 glossy
/// balls over a floor lit by the map, by its `:ambient-sh` projection (the same light read as nine
/// coefficients: the reads' difference), and by the map drawn where nothing is too (the backdrop's
/// pass, which the colour pass's stamps begin at).
/// `cargo test --release -p brood --features gui-gpu --lib -- --ignored environment_cost --nocapture`
#[test]
#[ignore = "a timing, run by hand"]
fn environment_cost_on_the_gpu() {
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let side = 1024u32;
    let sphere = Arc::new(unit_sphere(48, 96));
    let floor = Arc::new(square(-1.2, 40.0));
    let map = environment_of(2048, 0.3, |way| {
        let sun = (way[0] * 0.5 + way[1] * 0.7 - way[2] * 0.5)
            .max(0.0)
            .powi(64)
            * 40.0;
        [
            0.2 + 0.5 * way[1].max(0.0) + sun,
            0.25 + 0.4 * way[1].max(0.0) + sun,
            0.3 + 0.6 * way[1].max(0.0) + sun,
        ]
    });
    let glossy = Material {
        color: [0.6, 0.5, 0.4, 1.0],
        roughness: 0.15,
        double_sided: true,
        ..Material::default()
    };
    let mut lit = from_above(side);
    lit.view_proj = looking_along_minus_z();
    lit.eye = [0.0, 0.0, 0.0];
    lit.ambient_sh = None;
    lit.draws = (0..25)
        .map(|index| {
            let mut draw = flat_draw(1, glossy.clone(), 0.0);
            draw.model[12] = (index % 5) as f32 * 2.4 - 4.8;
            draw.model[13] = (index / 5) as f32 * 2.4 - 3.6;
            draw.model[14] = -7.0;
            draw
        })
        .chain(std::iter::once(flat_draw(2, glossy.clone(), 0.0)))
        .collect();
    let mut harmonic = lit.clone();
    harmonic.ambient_sh = Some(environment_sh(&map));
    let mut mapped = lit.clone();
    mapped.environment = Some(map.clone());
    let mut backdrop = mapped.clone();
    let mut shown = map.clone();
    shown.background = Some(0.0);
    backdrop.environment = Some(shown);
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &sphere);
        gpu.upload_mesh(2, &floor);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for (label, scene) in [
            (":ambient-sh", &harmonic),
            (":environment", &mapped),
            (":environment :background 0", &backdrop),
        ] {
            let before = scene_gpu_times().len();
            // (each read-back waits for the card, so a frame a few later finds its stamps)
            for _ in 0..6 {
                gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                    .expect("painted");
                gpu.read_pixels();
            }
            let times = scene_gpu_times();
            let newest = times.last().copied().expect("timed");
            let made = times[before.min(times.len())..]
                .iter()
                .map(|sample| sample.environment_us)
                .fold(0.0f64, f64::max);
            report.push(format!(
                "{label}: scene {:.0} us, environment made in {made:.0} us",
                newest.scene_us
            ));
        }
        eprintln!("ENVIRONMENT COST {name}: {}", report.join("; "));
    }
}

/// ADR-896: a floor a metre under a camera looking along −z (`looking_along_minus_z`), lit by a
/// spot shaped `:rect` 0.8 × 0.5 m, 0.6 m over the floor 2.5 m ahead, facing down, of `colour`,
/// its cone wide, no ambient: the floor of `material`.
fn floor_under_a_rect_light(side: u32, material: &Material, colour: f32) -> Scene {
    let mut scene = from_above(side);
    scene.view_proj = looking_along_minus_z();
    scene.eye = [0.0, 0.0, 0.0];
    scene.ambient_sh = None;
    let mut light = Light::spot(
        [0.0, -0.4, -2.5],
        [0.0, -1.0, 0.0],
        [colour; 3],
        0.0,
        [80.0f32.to_radians(), 89.0f32.to_radians()],
    );
    light.shape = Some(crate::host::gui::mesh::LightShape {
        shape: crate::host::gui::mesh::EmitterShape::Rect,
        extent: [0.8, 0.5],
        up: [0.0, 0.0, -1.0],
    });
    scene.lights = vec![light];
    scene.draws = vec![flat_draw(1, material.clone(), 0.0)];
    scene
}

/// The exposed light a grey byte of the finish pass stands for: `shown_grey` undone.
fn grey_light(byte: i32) -> f32 {
    let (mut low, mut high) = (0.0f32, 16.0f32);
    let wanted = crate::host::gui::mesh::srgb_to_linear(byte as f32 / 255.0);
    for _ in 0..40 {
        let middle = 0.5 * (low + high);
        let mapped = (middle * (2.51 * middle + 0.03)) / (middle * (2.43 * middle + 0.59) + 0.14);
        if mapped < wanted {
            low = middle;
        } else {
            high = middle;
        }
    }
    0.5 * (low + high)
}

#[test]
fn a_rough_and_a_glossy_floor_under_a_rect_light_match_the_path_tracer_on_the_gpu() {
    // ADR-896: the GPU lights a shaped light's diffuse and reflects its image by linearly
    // transformed cosines; the path tracer (ADR-886) samples the same rectangle. A matte floor, a
    // rough black one and a glossy black one (F0 ½, so the fit's Fresnel share counts) under
    // `floor_under_a_rect_light`, at points under the light, toward its highlight, in it, past it
    // and beside it: each pixel's light within `SHARE` of the path tracer's (2048 samples a pixel)
    // and `ROOM` of the brightest it traced on that floor, the published fit's own error (it is
    // ten per cent bright near the rough lobe's peak, and short in its tail, which the dim points
    // are: Intel RPL-S and RTX 5060 alike, the matte within 1 %, the worst 0.351 against 0.319).
    // ADR-795's box lobe and the centre's Lambert missed by up to five times (the rough floor
    // past the highlight 0.333 against 0.061; the matte under the light 1.23 against 0.90). The
    // path tracer's pixel is the mean over its area, so the GPU draws the scene four times as fine
    // and its 4 × 4 pixels' light is averaged
    const SHARE: f32 = 0.10;
    const ROOM: f32 = 0.05;
    let side = 32u32;
    let fine = 4u32;
    let floor = Arc::new(square(-1.0, 10.0));
    let materials = [
        (
            "matte",
            Material {
                color: [0.8, 0.8, 0.8, 1.0],
                specular: 0.0,
                roughness: 1.0,
                double_sided: true,
                ..Material::default()
            },
        ),
        (
            "rough",
            Material {
                color: [0.0, 0.0, 0.0, 1.0],
                specular: 0.5 / crate::host::gui::mesh::SPECULAR_TO_F0,
                roughness: 0.7,
                double_sided: true,
                ..Material::default()
            },
        ),
        (
            "glossy",
            Material {
                color: [0.0, 0.0, 0.0, 1.0],
                specular: 0.5 / crate::host::gui::mesh::SPECULAR_TO_F0,
                roughness: 0.3,
                double_sided: true,
                ..Material::default()
            },
        ),
    ];
    // (the floor under the light's middle is row 22 of 32, its mirror image row 26)
    let points: [(u32, u32); 6] = [(16, 20), (16, 22), (16, 24), (16, 26), (16, 29), (9, 23)];
    let traced: Vec<Vec<[f32; 3]>> = materials
        .iter()
        .map(|(_, material)| {
            let settings = crate::host::gui::pathtrace::Settings {
                seed: 3,
                max_bounces: 1,
                threads: 4,
            };
            crate::host::gui::pathtrace::render(
                &floor_under_a_rect_light(side, material, 0.6),
                &|_| Some(floor.clone()),
                &|_| None,
                2048,
                settings,
            )
            .expect("an invertible camera")
            .0
            .light
        })
        .collect();
    let scenes: Vec<Scene> = materials
        .iter()
        .map(|(_, material)| floor_under_a_rect_light(side * fine, material, 0.6))
        .collect();
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side * fine, &[(1, &floor)], &scenes) {
        for (((material, _), pixels), reference) in materials.iter().zip(&pictures).zip(&traced) {
            let brightest = points
                .iter()
                .map(|(column, row)| reference[(row * side + column) as usize][0])
                .fold(0.0f32, f32::max);
            let mut shown = Vec::new();
            for (column, row) in points {
                let mut drawn = 0.0f32;
                for down in 0..fine {
                    for across in 0..fine {
                        drawn += grey_light(grey_at(
                            pixels,
                            side * fine,
                            column * fine + across,
                            row * fine + down,
                        ));
                    }
                }
                drawn /= (fine * fine) as f32;
                let wanted = reference[(row * side + column) as usize][0];
                shown.push(format!("({column}, {row}) {drawn:.4} / {wanted:.4}"));
                if (drawn - wanted).abs() > SHARE * wanted + ROOM * brightest {
                    failures.push(format!(
                        "{name}: {material} at ({column}, {row}): drawn {drawn}, traced {wanted}"
                    ));
                }
            }
            eprintln!("{name}: {material}: drawn / traced {}", shown.join(", "));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A flat square `half` each way across at `height`, facing up, cut into `cells` × `cells`.
fn grid(height: f32, half: f32, cells: u16) -> Mesh {
    let across = cells + 1;
    let place = |step: u16| -half + 2.0 * half * f32::from(step) / f32::from(cells);
    let positions: Vec<f32> = (0..across)
        .flat_map(|row| (0..across).flat_map(move |column| [place(column), height, -place(row)]))
        .collect();
    let normals: Vec<f32> = (0..across * across).flat_map(|_| [0.0, 1.0, 0.0]).collect();
    let indices: Vec<u8> = (0..cells)
        .flat_map(|row| (0..cells).map(move |column| row * across + column))
        .flat_map(|at| {
            [
                at,
                at + 1,
                at + across + 1,
                at,
                at + across + 1,
                at + across,
            ]
        })
        .flat_map(|index: u16| index.to_le_bytes())
        .collect();
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices,
        ..MeshParts::default()
    })
    .expect("a whole grid")
}

#[test]
fn a_fine_sheet_lit_at_its_vertices_is_drawn_as_one_lit_at_every_pixel_on_the_gpu() {
    // ADR-979: two softboxes over a matte floor. Cut every 12 cm, `:vertex-lit` draws it to two
    // levels of the floor lit a pixel at a time; on a floor of four corners it does not, so the
    // light really is the vertices'. And a floor that reflects nothing is not black
    let side = 64u32;
    let (fine, coarse) = (Arc::new(grid(0.0, 4.0, 64)), Arc::new(grid(0.0, 4.0, 1)));
    let softbox = |place: [f32; 3], extent: [f32; 2], level: f32| {
        let length = place.iter().map(|part| part * part).sum::<f32>().sqrt();
        let mut light = Light::spot(
            place,
            place.map(|part| -part / length),
            [level; 3],
            0.0,
            [1.2, 1.5],
        );
        light.size = 1.0;
        light.shape = Some(crate::host::gui::mesh::LightShape {
            shape: crate::host::gui::mesh::EmitterShape::Rect,
            extent,
            up: [0.0, 1.0, 0.0],
        });
        light
    };
    let floor = |mesh: u32, vertex_lit: bool| {
        let mut scene = from_above(side);
        scene.ambient_sh = None;
        scene.lights = vec![
            softbox([2.0, 2.1, 1.0], [1.1, 1.9], 2.0),
            softbox([-2.0, 1.6, 0.5], [0.45, 1.8], 0.8),
        ];
        let material = Material {
            color: [0.6, 0.6, 0.6, 1.0],
            specular: 0.0,
            double_sided: true,
            vertex_lit,
            ..Material::default()
        };
        scene.draws = vec![flat_draw(mesh, material, 0.0)];
        scene
    };
    let scenes = [floor(1, false), floor(1, true), floor(2, true)];
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &fine), (2, &coarse)], &scenes) {
        let most_apart = |which: usize| {
            pictures[0]
                .iter()
                .zip(&pictures[which])
                .map(|(one, other)| one.abs_diff(*other))
                .max()
                .unwrap_or(0)
        };
        let brightest = pictures[0].iter().max().copied().unwrap_or(0);
        let (near, far) = (most_apart(1), most_apart(2));
        eprintln!("{name}: brightest {brightest}, fine {near}, four corners {far} levels apart");
        if brightest < 60 || near > 2 || far < 8 {
            failures.push(format!(
                "{name}: brightest {brightest}, fine {near} and coarse {far} levels from a pixel's own"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_small_far_shaped_light_lights_every_surface_as_its_point_does_on_the_gpu() {
    // ADR-896: a shaped light's diffuse is its polygon's (Lambert's clipped integral on a plain
    // surface; on skin and under a cloth's sheen the way its light comes from on the whole and as
    // much as it gives), and a shape a few centimetres across, 2.5 m off, is its point: a matte
    // floor, a skin and a sheened cloth seen from above under a spot from aside are drawn as under
    // the same spot unshaped, `:rect` or `:disc`, to two levels (and lit: not black), and a
    // `:sphere` point light as the point light it is
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let materials = [
        (
            "standard",
            Material {
                color: [0.6, 0.6, 0.6, 1.0],
                specular: 0.0,
                double_sided: true,
                ..Material::default()
            },
        ),
        (
            "skin",
            Material {
                surface: Surface::Skin,
                color: [0.6, 0.45, 0.4, 1.0],
                specular: 0.0,
                double_sided: true,
                ..Material::default()
            },
        ),
        (
            "cloth",
            Material {
                color: [0.3, 0.2, 0.5, 1.0],
                specular: 0.0,
                sheen_cloth: Some([0.6, 0.6, 0.6, 0.5]),
                double_sided: true,
                ..Material::default()
            },
        ),
    ];
    let place = [1.5f32, 2.0, 0.0];
    let toward = {
        let length = (place[0] * place[0] + place[1] * place[1]).sqrt();
        [-place[0] / length, -place[1] / length, 0.0]
    };
    let shape_of = |shape: crate::host::gui::mesh::EmitterShape, extent: [f32; 2]| {
        Some(crate::host::gui::mesh::LightShape {
            shape,
            extent,
            up: [0.0, 0.0, 1.0],
        })
    };
    let spot = |shape: Option<crate::host::gui::mesh::LightShape>| {
        let mut light = Light::spot(place, toward, [1.5; 3], 0.0, [0.6, 1.2]);
        light.size = 0.03;
        light.shape = shape;
        light
    };
    let mut point_shaped = Light::point(place, [1.5; 3], 0.0);
    point_shaped.size = 0.03;
    point_shaped.shape = shape_of(crate::host::gui::mesh::EmitterShape::Sphere, [0.0, 0.0]);
    let lights = [
        ("the spot", spot(None)),
        (
            "a :rect",
            spot(shape_of(
                crate::host::gui::mesh::EmitterShape::Rect,
                [0.03, 0.03],
            )),
        ),
        (
            "a :disc",
            spot(shape_of(
                crate::host::gui::mesh::EmitterShape::Disc,
                [0.0, 0.0],
            )),
        ),
        ("the point", Light::point(place, [1.5; 3], 0.0)),
        ("a :sphere", point_shaped),
    ];
    let mut scenes = Vec::new();
    for (_, material) in &materials {
        for (_, light) in &lights {
            let mut scene = from_above(side);
            scene.ambient_sh = None;
            scene.lights = vec![light.clone()];
            scene.draws = vec![flat_draw(1, material.clone(), 0.0)];
            scenes.push(scene);
        }
    }
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor)], &scenes) {
        for (index, (material, _)) in materials.iter().enumerate() {
            let middle = |which: usize| {
                let pixels = &pictures[index * lights.len() + which];
                let at = ((side / 2) * side + side / 2) as usize * 3;
                [0, 1, 2].map(|channel| i32::from(pixels[at + channel]))
            };
            let shown: Vec<[i32; 3]> = (0..lights.len()).map(middle).collect();
            eprintln!("{name}: {material}: {shown:?}");
            for (which, (light, _)) in lights.iter().enumerate() {
                let point = if which < 3 { shown[0] } else { shown[3] };
                let near = shown[which]
                    .iter()
                    .zip(point.iter())
                    .all(|(one, other)| (one - other).abs() <= 2);
                if !near || shown[which][0] < 40 {
                    failures.push(format!(
                        "{name}: {material} under {light}: {:?}, its point {point:?}",
                        shown[which]
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-897: a card standing upright, `half_width` metres each way across x, from `bottom` to
/// `top` in y, at `depth` along z, facing +z.
fn upright_card(half_width: f32, bottom: f32, top: f32, depth: f32) -> Mesh {
    let positions = [
        -half_width,
        bottom,
        depth,
        half_width,
        bottom,
        depth,
        half_width,
        top,
        depth,
        -half_width,
        top,
        depth,
    ];
    let normals: Vec<f32> = (0..4).flat_map(|_| [0.0, 0.0, 1.0]).collect();
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices,
        ..MeshParts::default()
    })
    .expect("a whole card")
}

/// `looking_along_minus_z`'s camera at the origin turned down by `pitch` radians.
fn looking_down(pitch: f32) -> [f32; 16] {
    let projection = looking_along_minus_z();
    let (sine, cosine) = pitch.sin_cos();
    // (column-major: the camera's up is cos·y − sin·z, its depth sin·y + cos·z)
    let view = [
        1.0, 0.0, 0.0, 0.0, 0.0, cosine, sine, 0.0, 0.0, -sine, cosine, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    std::array::from_fn(|index| {
        let (column, row) = (index / 4, index % 4);
        (0..4)
            .map(|inner| projection[inner * 4 + row] * view[column * 4 + inner])
            .sum()
    })
}

/// Where `point` falls in a `side`-pixel picture seen through `view_proj`: (column, row).
fn pixel_of(view_proj: &[f32; 16], side: u32, point: [f32; 3]) -> (u32, u32) {
    let row_of = |row: usize| {
        view_proj[row] * point[0]
            + view_proj[4 + row] * point[1]
            + view_proj[8 + row] * point[2]
            + view_proj[12 + row]
    };
    let (x, y, w) = (row_of(0), row_of(1), row_of(3));
    let column = ((x / w * 0.5 + 0.5) * side as f32) as u32;
    let row = ((0.5 - y / w * 0.5) * side as f32) as u32;
    (column, row)
}

/// ADR-897's scene: a floor a metre under a camera turned 30° down, black and of `roughness`
/// (F0 1), and a red unlit card 1.2 m wide standing on it 2.5 m ahead, three metres tall so its
/// top is above the picture, under a grey environment of 0.25, no other light; `:ssr` given.
fn floor_before_a_card(
    side: u32,
    roughness: f32,
    ssr: Option<crate::host::gui::mesh::Ssr>,
) -> Scene {
    let mut scene = from_above(side);
    scene.view_proj = looking_down(30.0f32.to_radians());
    scene.eye = [0.0, 0.0, 0.0];
    scene.ambient_sh = None;
    scene.environment = Some(environment_of(64, 0.0, |_| [0.25; 3]));
    scene.ssr = ssr;
    let floor = Material {
        color: [0.0, 0.0, 0.0, 1.0],
        roughness,
        specular: 1.0 / crate::host::gui::mesh::SPECULAR_TO_F0,
        double_sided: true,
        ..Material::default()
    };
    let card = Material {
        unlit: true,
        double_sided: true,
        color: [1.0, 0.0, 0.0, 1.0],
        ..Material::default()
    };
    scene.draws = vec![flat_draw(1, floor, 0.0), flat_draw(2, card, 0.0)];
    scene
}

#[test]
fn a_mirror_floor_reflects_the_card_on_it_and_falls_back_to_the_environment_off_screen_on_the_gpu()
{
    // ADR-897: a mirror floor before a red card standing on it, seen from a metre up turned 30°
    // down. Where the floor's reflection meets the card's part in the picture (the floor 1.25 m
    // ahead reflects the card 1 m up) it shows the card's own red, read from the last frame; where
    // it meets the card above the picture's top (the floor 0.78 m ahead, the card 2.2 m up), and
    // where it meets nothing (beside the card), it shows the environment, as without the key; the
    // first frame, holding no last frame, is the picture without it. A floor of roughness 0.3 (the
    // cutoff 0.4) takes half the card's light into its reflection, and one past the cutoff none
    let side = 128u32;
    let floor = Arc::new(square(-1.0, 8.0));
    let card = Arc::new(upright_card(0.6, -1.0, 2.0, -2.5));
    let view_proj = looking_down(30.0f32.to_radians());
    let mirrored = pixel_of(&view_proj, side, [0.0, -1.0, -1.25]);
    let off_screen = pixel_of(&view_proj, side, [0.0, -1.0, -0.78]);
    let beside = pixel_of(&view_proj, side, [1.6, -1.0, -1.25]);
    let card_itself = pixel_of(&view_proj, side, [0.0, 0.0, -2.5]);
    let ssr = Some(crate::host::gui::mesh::Ssr::default());
    // (each scene drawn twice running: the second reads what the first left)
    let twice = |roughness: f32, ssr| {
        let scene = floor_before_a_card(side, roughness, ssr);
        [scene.clone(), scene]
    };
    let scenes: Vec<Scene> = [
        twice(0.0, None),
        twice(0.0, ssr),
        twice(0.3, None),
        twice(0.3, ssr),
        twice(0.45, None),
        twice(0.45, ssr),
    ]
    .into_iter()
    .flatten()
    .collect();
    let rgb = |pixels: &[u8], (column, row): (u32, u32)| {
        let at = (row * side + column) as usize * 3;
        [
            i32::from(pixels[at]),
            i32::from(pixels[at + 1]),
            i32::from(pixels[at + 2]),
        ]
    };
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &floor), (2, &card)], &scenes) {
        let at = |picture: usize, place| rgb(&pictures[picture], place);
        let red = at(3, card_itself);
        eprintln!(
            "{name}: the card {red:?}; mirrored without {:?}, first frame {:?}, with {:?}; off \
             the screen without {:?} with {:?}; beside without {:?} with {:?}; rough 0.3 without \
             {:?} with {:?}; rough 0.45 without {:?} with {:?}",
            at(1, mirrored),
            at(2, mirrored),
            at(3, mirrored),
            at(1, off_screen),
            at(3, off_screen),
            at(1, beside),
            at(3, beside),
            at(5, mirrored),
            at(7, mirrored),
            at(9, mirrored),
            at(11, mirrored),
        );
        let near = |left: [i32; 3], right: [i32; 3], room: i32| {
            left.iter()
                .zip(&right)
                .all(|(one, other)| (one - other).abs() <= room)
        };
        let grey = at(1, mirrored);
        if !(grey[0] == grey[1] && grey[1] == grey[2] && grey[0] > 40) {
            failures.push(format!(
                "{name}: without :ssr the mirror is not the grey environment {grey:?}"
            ));
        }
        if !near(at(2, mirrored), grey, 1) {
            failures.push(format!(
                "{name}: the first frame moved {grey:?} → {:?}",
                at(2, mirrored)
            ));
        }
        let reflected = at(3, mirrored);
        // (the card's own pixel and its reflection alike: Intel RPL-S and RTX 5060 [255 103 103],
        // the finish pass's curve desaturating a red of 1; the environment's grey 164 or 165)
        if !(near(reflected, red, 3) && reflected[1] + 40 < grey[1]) {
            failures.push(format!(
                "{name}: the mirror shows {reflected:?}, not the card's {red:?} (the grey {grey:?})"
            ));
        }
        for (label, place) in [("off the screen", off_screen), ("beside", beside)] {
            if !near(at(3, place), at(1, place), 2) {
                failures.push(format!(
                    "{name}: {label} moved {:?} → {:?}",
                    at(1, place),
                    at(3, place)
                ));
            }
        }
        let (rough_without, rough_with) = (at(5, mirrored), at(7, mirrored));
        if !(rough_with[0] > rough_without[0] + 20
            && rough_with[0] < reflected[0] - 10
            && rough_with[1] < rough_without[1] - 10)
        {
            failures.push(format!(
                "{name}: roughness 0.3 does not take part of the card {rough_without:?} → {rough_with:?}"
            ));
        }
        if !near(at(11, mirrored), at(9, mirrored), 1) {
            failures.push(format!(
                "{name}: past the cutoff the reflection moved {:?} → {:?}",
                at(9, mirrored),
                at(11, mirrored)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-897: what `:ssr` costs a frame: `floor_before_a_card` at 1024², its floor a mirror, with
/// `:contact-shadows` in both so the camera's depth view is drawn either way and the difference is
/// the march, its reads and the kept light's passes alone.
/// `cargo test -p brood --features gui-gpu --lib -- --ignored ssr_cost --nocapture`
#[test]
#[ignore = "a timing, run by hand"]
fn ssr_cost_on_the_gpu() {
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let side = 1024u32;
    let floor = Arc::new(square(-1.0, 8.0));
    let card = Arc::new(upright_card(0.6, -1.0, 2.0, -2.5));
    let mut without = floor_before_a_card(side, 0.0, None);
    without.contact_shadows = Some(crate::host::gui::mesh::ContactShadows::default());
    let mut with = without.clone();
    with.ssr = Some(crate::host::gui::mesh::Ssr::default());
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &card);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for (label, scene) in [("without :ssr", &without), (":ssr", &with)] {
            // (each read-back waits for the card, so a frame a few later finds its stamps)
            for _ in 0..6 {
                gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                    .expect("painted");
                gpu.read_pixels();
            }
            let newest = scene_gpu_times().last().copied().expect("timed");
            report.push(format!("{label}: scene {:.0} us", newest.scene_us));
        }
        eprintln!("SSR COST {name}: {}", report.join("; "));
    }
}

/// ADR-898's scene: a white floor (albedo 0.75) a metre under a camera turned 30° down, lit by a
/// grey sky and ground of 0.25 alone, and a red unlit card 1.2 m wide standing on it 2.5 m ahead
/// (three metres tall, its top above the picture); with `behind`, a second red card 3 m wide
/// standing 0.4 m behind the camera, out of the picture; `:ssgi` given.
fn white_floor_before_a_red_card(
    side: u32,
    ssgi: Option<crate::host::gui::mesh::Ssgi>,
    behind: bool,
) -> Scene {
    let mut scene = from_above(side);
    scene.view_proj = looking_down(30.0f32.to_radians());
    scene.eye = [0.0, 0.0, 0.0];
    scene.ambient_sh = Some(uniform_ambient(0.25));
    scene.ssgi = ssgi;
    let floor = Material {
        color: [0.75, 0.75, 0.75, 1.0],
        specular: 0.0,
        double_sided: true,
        ..Material::default()
    };
    let card = Material {
        unlit: true,
        double_sided: true,
        color: [1.0, 0.0, 0.0, 1.0],
        ..Material::default()
    };
    scene.draws = vec![flat_draw(1, floor, 0.0), flat_draw(2, card.clone(), 0.0)];
    if behind {
        scene.draws.push(flat_draw(3, card, 0.0));
    }
    scene
}

#[test]
fn ssgi_tints_a_white_floor_red_beside_a_red_card_falling_off_with_distance_and_not_from_off_screen_on_the_gpu()
 {
    // ADR-898: a white floor before a red card standing on it, lit by its sky alone. With `:ssgi`
    // the floor in front of the card's foot goes red, the more the nearer (5, 15, 40 and 80 cm
    // out), and 1.6 m out, past the radius of 1 m, it is as without the key; so is the floor 1.9 m
    // to the card's side. The first frame, holding no last frame, is the picture without it. A
    // red card behind the camera, out of the picture, sends the floor at the picture's foot (0.75
    // m from it) nothing: the screen holds no light from it
    let side = 256u32;
    let floor = Arc::new(square(-1.0, 8.0));
    let card = Arc::new(upright_card(0.6, -1.0, 2.0, -2.5));
    let behind_card = Arc::new(upright_card(1.5, -1.0, 2.0, 0.4));
    let view_proj = looking_down(30.0f32.to_radians());
    let outs = [0.05f32, 0.15, 0.4, 0.8, 1.6];
    let in_front: Vec<(u32, u32)> = outs
        .iter()
        .map(|out| pixel_of(&view_proj, side, [0.0, -1.0, -2.5 + out]))
        .collect();
    let aside = pixel_of(&view_proj, side, [2.5, -1.0, -2.4]);
    let foot = pixel_of(&view_proj, side, [0.0, -1.0, -0.35]);
    let ssgi = Some(crate::host::gui::mesh::Ssgi::default());
    // (each scene drawn twice running: the second gathers what the first left)
    let twice = |ssgi, behind| {
        let scene = white_floor_before_a_red_card(side, ssgi, behind);
        [scene.clone(), scene]
    };
    let scenes: Vec<Scene> = [
        twice(None, false),
        twice(ssgi, false),
        twice(ssgi, true),
        twice(None, true),
    ]
    .into_iter()
    .flatten()
    .collect();
    let rgb = |pixels: &[u8], (column, row): (u32, u32)| {
        let at = (row * side + column) as usize * 3;
        [
            i32::from(pixels[at]),
            i32::from(pixels[at + 1]),
            i32::from(pixels[at + 2]),
        ]
    };
    let mut failures = Vec::new();
    for (name, pictures) in
        drawn_on_every_gpu(side, &[(1, &floor), (2, &card), (3, &behind_card)], &scenes)
    {
        let at = |picture: usize, place| rgb(&pictures[picture], place);
        let without: Vec<[i32; 3]> = in_front.iter().map(|place| at(1, *place)).collect();
        let first: Vec<[i32; 3]> = in_front.iter().map(|place| at(2, *place)).collect();
        let with: Vec<[i32; 3]> = in_front.iter().map(|place| at(3, *place)).collect();
        eprintln!(
            "{name}: in front of the card without {without:?}, first frame {first:?}, with \
             {with:?}; aside without {:?} with {:?}; at the foot, the card behind, without {:?} \
             with {:?}, no card behind with {:?}",
            at(1, aside),
            at(3, aside),
            at(7, foot),
            at(5, foot),
            at(3, foot),
        );
        let near = |left: [i32; 3], right: [i32; 3], room: i32| {
            left.iter()
                .zip(&right)
                .all(|(one, other)| (one - other).abs() <= room)
        };
        // (how much redder than green a pixel is)
        let tint = |pixel: [i32; 3]| pixel[0] - pixel[1];
        if without
            .iter()
            .any(|pixel| tint(*pixel).abs() > 1 || pixel[1] < 40)
        {
            failures.push(format!(
                "{name}: without :ssgi the floor is not its grey {without:?}"
            ));
        }
        if !first
            .iter()
            .zip(&without)
            .all(|(one, other)| near(*one, *other, 1))
        {
            failures.push(format!(
                "{name}: the first frame moved {without:?} → {first:?}"
            ));
        }
        let tints: Vec<i32> = with.iter().map(|pixel| tint(*pixel)).collect();
        // (Intel RPL-S and RTX 5060 alike: red less green 40 45 35 4 0 at 5, 15, 40, 80 and 160
        // cm, the floor's grey 144. At the foot the read of the grid beside the card's
        // silhouette weighs in a texel or two of the card's own, which found less: the first two
        // are held to a floor, the rest to falling off)
        if !(tints[0] >= 20
            && tints[1] >= 20
            && tints[0].max(tints[1]) >= tints[2]
            && tints[2] >= tints[3]
            && tints[3] > tints[4])
        {
            failures.push(format!(
                "{name}: the floor is not tinted red falling off from the card {with:?}"
            ));
        }
        if !near(with[4], without[4], 2) {
            failures.push(format!(
                "{name}: past the radius the floor moved {:?} → {:?}",
                without[4], with[4]
            ));
        }
        if !near(at(3, aside), at(1, aside), 2) {
            failures.push(format!(
                "{name}: beside the card the floor moved {:?} → {:?}",
                at(1, aside),
                at(3, aside)
            ));
        }
        // the card behind the camera: nothing from it, the floor at the foot as with no card
        // there, and as without the key
        if !(near(at(5, foot), at(3, foot), 1) && near(at(5, foot), at(7, foot), 2)) {
            failures.push(format!(
                "{name}: the card off the screen moved the floor at the foot {:?} → {:?} (no \
                 card behind {:?})",
                at(7, foot),
                at(5, foot),
                at(3, foot)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-898: what `:ssgi` costs a frame: `white_floor_before_a_red_card` at 1024², with
/// `:contact-shadows` in both so the camera's depth view is drawn either way and the difference is
/// the seen light's copy, the gather, its blur and the colour pass's read alone.
/// `cargo test -p brood --features gui-gpu --lib -- --ignored ssgi_cost --nocapture`
#[test]
#[ignore = "a timing, run by hand"]
fn ssgi_cost_on_the_gpu() {
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let side = 1024u32;
    let floor = Arc::new(square(-1.0, 8.0));
    let card = Arc::new(upright_card(0.6, -1.0, 2.0, -2.5));
    let mut without = white_floor_before_a_red_card(side, None, false);
    without.contact_shadows = Some(crate::host::gui::mesh::ContactShadows::default());
    let mut with = without.clone();
    with.ssgi = Some(crate::host::gui::mesh::Ssgi::default());
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &floor);
        gpu.upload_mesh(2, &card);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for (label, scene) in [("without :ssgi", &without), (":ssgi", &with)] {
            // (each read-back waits for the card, so a frame a few later finds its stamps)
            for _ in 0..6 {
                gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                    .expect("painted");
                gpu.read_pixels();
            }
            let newest = scene_gpu_times().last().copied().expect("timed");
            report.push(format!("{label}: scene {:.0} us", newest.scene_us));
        }
        eprintln!("SSGI COST {name}: {}", report.join("; "));
    }
}

/// A flat card with one corner at `corner` and its sides along `along` and `up`, both faces
/// drawn: a pole, a long wall, a floor.
fn card(corner: [f32; 3], along: [f32; 3], up: [f32; 3]) -> Mesh {
    let at = |first: f32, second: f32| -> [f32; 3] {
        std::array::from_fn(|axis| corner[axis] + along[axis] * first + up[axis] * second)
    };
    let positions: Vec<f32> = [at(0.0, 0.0), at(1.0, 0.0), at(1.0, 1.0), at(0.0, 1.0)].concat();
    let normal = {
        let cross = [
            along[1] * up[2] - along[2] * up[1],
            along[2] * up[0] - along[0] * up[2],
            along[0] * up[1] - along[1] * up[0],
        ];
        let length = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
        cross.map(|axis| axis / length)
    };
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normal.repeat(4)),
        indices,
        ..MeshParts::default()
    })
    .expect("a whole card")
}

/// The near and far poles on the long floor (ADR-899): their left side's x and their z, and how
/// far toward the camera of each its shadow's edge is measured.
const NEAR_POLE: [f32; 2] = [-0.8, -8.0];
const FAR_POLE: [f32; 2] = [-4.8, -44.0];
const ACROSS_SHADOW: f32 = 2.0;
/// The long floor's picture's side in pixels.
const LONG_SIDE: u32 = 512;

/// ADR-899's long floor: 40 m wide and 84 m long (z 4 … −80), seen from 6 m up at z 4 looking
/// down it, a 60° view; a sun from behind the far end, 43° up, travelling toward +z and a little
/// toward −x. Two poles 6 m tall and 0.6 m wide, facing the camera (x −0.8 … −0.2 at z −8, and
/// x −4.8 … −4.2 at z −44, out from behind the first), lay their shadows toward the camera,
/// whose edges run nearly along z, so the floor's red read across x (`edge_width`) passes each
/// one's left edge 2 m in front of its pole, 0.8 m left of the pole's own;
/// a wall 2 m tall at x 3 the whole way along casts a strip x 2.2 … 3 that crosses every
/// cascade's boundary. The sun's shadow in `cascades` maps of 2048; `turn` turns the camera
/// (radians about the vertical) for the timing's frames.
fn long_floor(cascades: u32, turn: f32) -> (Scene, Vec<Arc<Mesh>>) {
    let meshes = vec![
        Arc::new(card([-20.0, 0.0, 4.0], [40.0, 0.0, 0.0], [0.0, 0.0, -84.0])),
        Arc::new(card(
            [NEAR_POLE[0], 0.0, NEAR_POLE[1]],
            [0.6, 0.0, 0.0],
            [0.0, 6.0, 0.0],
        )),
        Arc::new(card(
            [FAR_POLE[0], 0.0, FAR_POLE[1]],
            [0.6, 0.0, 0.0],
            [0.0, 6.0, 0.0],
        )),
        Arc::new(card([3.0, 0.0, 4.0], [0.0, 0.0, -82.0], [0.0, 2.0, 0.0])),
    ];
    let mut scene = self::scene();
    scene.w = LONG_SIDE as f32;
    scene.h = LONG_SIDE as f32;
    scene.eye = [0.0, 6.0, 4.0];
    let forward = [turn.sin() * 0.95, -0.3, -turn.cos() * 0.95];
    scene.view_proj =
        crate::host::gui::mesh::perspective_view(scene.eye, forward, 0.577, 0.1, 200.0);
    let mut sun = Light::directional([-0.4, -1.0, 1.0], [2.0, 2.0, 2.0]);
    sun.shadow = Some(Shadow {
        cascades,
        resolution: 2048,
        ..Shadow::default()
    });
    scene.lights = vec![sun];
    scene.ambient_sh = Some(uniform_ambient(0.1));
    let material = Material {
        double_sided: true,
        specular: 0.0,
        color: [0.5, 0.5, 0.5, 1.0],
        ..Material::default()
    };
    scene.draws = (1..=meshes.len() as u32)
        .map(|mesh| Draw {
            loose: None,
            mesh,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: None,
            morphs: vec![],
            material: material.clone(),
        })
        .collect();
    (scene, meshes)
}

/// The red of the floor at world `(x, z)` in a long-floor picture.
fn floor_red(scene: &Scene, pixels: &[u8], x: f32, z: f32) -> i32 {
    let clip = crate::host::gui::mesh::transform(&scene.view_proj, [x, 0.0, z], 1.0);
    let side = LONG_SIDE as f32;
    let column = ((clip[0] / clip[3] * 0.5 + 0.5) * side).clamp(0.0, side - 1.0) as u32;
    let row = ((0.5 - clip[1] / clip[3] * 0.5) * side).clamp(0.0, side - 1.0) as u32;
    i32::from(pixels[(row * LONG_SIDE + column) as usize * 3])
}

/// How wide a pole's shadow's left edge is on the floor `ACROSS_SHADOW` in front of the pole
/// `[left, z]` (metres along x), with the lit floor's red and the shadow's: where the floor's red,
/// read every 5 mm from 0.7 m left of the edge to 0.3 m right of it, passes from nine tenths to a
/// tenth of the way from the shadow's to the lit floor's.
fn edge_width(scene: &Scene, pixels: &[u8], [left, pole]: [f32; 2]) -> (f32, i32, i32) {
    let z = pole + ACROSS_SHADOW;
    let start = left - 0.4 * ACROSS_SHADOW - 0.7;
    let samples: Vec<(f32, i32)> = (0..=200)
        .map(|step| {
            let x = start + step as f32 * 0.005;
            (x, floor_red(scene, pixels, x, z))
        })
        .collect();
    let lit = samples[0].1;
    let dark = samples[samples.len() - 1].1;
    let level = |share: f32| dark as f32 + (lit - dark) as f32 * share;
    // (from the lit side: the last sample still above nine tenths, the first below one tenth)
    let begins = samples
        .iter()
        .rposition(|(_, red)| *red as f32 >= level(0.9))
        .map_or(start, |index| samples[index].0);
    let ends = samples
        .iter()
        .position(|(_, red)| (*red as f32) <= level(0.1))
        .map_or(start + 1.0, |index| samples[index].0);
    ((ends - begins).abs(), lit, dark)
}

/// Where the wall's strip's edge lies on the floor at `z`: the x, read every 5 mm from 1.7 to 2.7,
/// where the floor's red first falls halfway from the lit floor's to the strip's.
fn strip_edge(scene: &Scene, pixels: &[u8], z: f32) -> f32 {
    let lit = floor_red(scene, pixels, 1.7, z);
    let dark = floor_red(scene, pixels, 2.7, z);
    (0..=200)
        .map(|step| 1.7 + step as f32 * 0.005)
        .find(|x| floor_red(scene, pixels, *x, z) * 2 <= lit + dark)
        .unwrap_or(2.7)
}

/// The cascade a floor point is read from, as the shader's `cascade_pick` finds it unblended.
fn cascade_at(plan: &crate::host::gui::mesh::ShadowPlan, point: [f32; 3]) -> usize {
    let (first, count) = plan.lights[0];
    (0..count as usize)
        .find(|cascade| {
            let view = &plan.views[first as usize + cascade];
            let clip = crate::host::gui::mesh::transform(&view.view_proj, point, 1.0);
            let inside =
                1.0 - 2.0 * crate::host::gui::mesh::CASCADE_MARGIN_TEXELS / view.resolution as f32;
            clip[0].abs().max(clip[1].abs()) < inside
        })
        .unwrap_or(count as usize)
}

#[test]
fn a_suns_cascades_keep_near_and_far_shadows_sharp_with_no_seam_on_the_gpu() {
    // ADR-899: a sun over an 84 m floor, its shadow in one map of 2048 and in four cascades
    use crate::host::gui::mesh::{draw_bounds, shadow_plan, union};
    if hardware_adapters().is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let (cut, meshes) = long_floor(4, 0.0);
    let (single, _) = long_floor(1, 0.0);
    // where the cascades' boundaries cross the floor's lines, as the plan cuts them
    let world = cut
        .draws
        .iter()
        .zip(&meshes)
        .fold(None, |bounds, (draw, mesh)| {
            union(bounds, draw_bounds(&cut, draw, &mesh.bounds))
        });
    let plan = shadow_plan(&cut, world);
    assert_eq!(plan.lights[0].1, 4, "four cascades planned");
    let mut failures = Vec::new();
    for adapter in &hardware_adapters() {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, LONG_SIDE, LONG_SIDE) else {
            continue;
        };
        for (handle, mesh) in meshes.iter().enumerate() {
            gpu.upload_mesh(handle as u32 + 1, mesh);
        }
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut draw = |scene: &Scene| {
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let cut_pixels = draw(&cut);
        let single_pixels = draw(&single);
        let (near_cut, near_lit, near_dark) = edge_width(&cut, &cut_pixels, NEAR_POLE);
        let (far_cut, far_lit, far_dark) = edge_width(&cut, &cut_pixels, FAR_POLE);
        let (near_single, ..) = edge_width(&single, &single_pixels, NEAR_POLE);
        let (far_single, ..) = edge_width(&single, &single_pixels, FAR_POLE);
        eprintln!(
            "{name}: the near pole's edge {near_cut:.3} m in cascades, {near_single:.3} m in one \
             map (lit {near_lit} shadow {near_dark}); the far pole's {far_cut:.3} m and \
             {far_single:.3} m (lit {far_lit} shadow {far_dark})"
        );
        // both poles' shadows there, dark against the lit floor
        for (pole, lit, dark) in [("near", near_lit, near_dark), ("far", far_lit, far_dark)] {
            if dark + 40 > lit {
                failures.push(format!(
                    "{name}: the {pole} pole's shadow {dark} against {lit}"
                ));
            }
        }
        // sharp at both distances: the near edge within 6 cm (one map of the floor: 15 cm or so)
        // and the far within 30 cm, a few of the picture's pixels there
        if near_cut > 0.06 || near_cut * 2.0 > near_single {
            failures.push(format!(
                "{name}: the near edge {near_cut:.3} m in cascades, {near_single:.3} m in one map"
            ));
        }
        if far_cut > 0.3 {
            failures.push(format!("{name}: the far edge {far_cut:.3} m"));
        }
        // no seam: each boundary along the lit floor (x 1) and the wall's strip (x 2.6) read
        // a few pixels either side, within 3 levels (both GPUs: equal)
        let mut crossings = 0;
        let mut previous = cascade_at(&plan, [1.0, 0.0, 0.0]);
        let mut z = 0.0f32;
        while z > -76.0 {
            let next_z = z - 0.01;
            let cascade = cascade_at(&plan, [1.0, 0.0, next_z]);
            if cascade != previous && cascade < 4 {
                crossings += 1;
                let gap = 0.15f32.max(0.03 * -next_z);
                for line in [1.0f32, 2.6] {
                    let before = floor_red(&cut, &cut_pixels, line, z + gap);
                    let after = floor_red(&cut, &cut_pixels, line, next_z - gap);
                    eprintln!(
                        "{name}: cascade {previous} → {cascade} at z {next_z:.2}, x {line}: {before} | {after}"
                    );
                    if (before - after).abs() > 3 {
                        failures.push(format!(
                            "{name}: a seam at z {next_z:.2} on x {line}: {before} against {after}"
                        ));
                    }
                }
                // and the strip's edge, sharper in the nearer cascade, where it was: within one
                // of the picture's pixels there
                let (before, after) = (
                    strip_edge(&cut, &cut_pixels, z + gap),
                    strip_edge(&cut, &cut_pixels, next_z - gap),
                );
                let pixel = 2.0 * 0.577 * (36.0 + (next_z - 4.0).powi(2)).sqrt() / LONG_SIDE as f32;
                eprintln!(
                    "{name}: the strip's edge at x {before:.3} | {after:.3} (a pixel {pixel:.3} m)"
                );
                if (before - after).abs() > pixel {
                    failures.push(format!(
                        "{name}: the strip's edge steps at z {next_z:.2}: {before:.3} to {after:.3}"
                    ));
                }
            }
            previous = cascade;
            z = next_z;
        }
        if crossings < 2 {
            failures.push(format!(
                "{name}: only {crossings} cascade boundaries crossed the floor"
            ));
        }
        // the shadow passes' time (ADR-801), the camera turning a little each frame so the
        // cascades are drawn again each time (as one map, ADR-883 would keep, is not)
        if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            use crate::host::gui::scene_gpu_times::scene_gpu_times;
            let mut report = Vec::new();
            for (label, count) in [("one map", 1), ("four cascades", 4)] {
                let mut shadow = Vec::new();
                for frame in 0..8 {
                    let (scene, _) = long_floor(count, 0.02 * frame as f32);
                    let mut scene = scene;
                    // (one map kept by ADR-883 unless something moves: the wall, a tenth of a
                    // millimetre a frame)
                    scene.draws[3].model[12] = 1e-4 * frame as f32;
                    draw(&scene);
                    if frame >= 4
                        && let Some(newest) = scene_gpu_times().last()
                    {
                        shadow.push(newest.shadow_us);
                    }
                }
                let mean = shadow.iter().sum::<f64>() / shadow.len().max(1) as f64;
                report.push(format!("{label}: shadow passes {mean:.0} us"));
            }
            eprintln!("CASCADES COST {name}: {}", report.join("; "));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-900's room: a camera at the origin looking along −z (90° across), a wall six metres ahead
/// in two halves, the left `:unlit` of `left` light and the right a matte standard surface of
/// albedo `right` (lit by the scene's sky and ground alone), a floor two metres down as the left
/// half (mesh 3, `square(-2.0, 6.0)`); with `spot`, a spot light 2.5 m to
/// the left at the wall's middle depth less three metres, shining toward +x through a 20° cone
/// (15° inner) with its shadow, and a black card in its cone a metre from it, over the cone's
/// upper half (y 0.1 … 0.6 m, z ±0.6 m about the light). `:fog` given.
fn foggy_room(
    side: u32,
    left: f32,
    right: f32,
    ambient: f32,
    spot: bool,
    fog: Option<crate::host::gui::mesh::Fog>,
) -> Scene {
    let mut scene = from_above(side);
    scene.view_proj = looking_along_minus_z();
    scene.eye = [0.0, 0.0, 0.0];
    scene.ambient_sh = Some(uniform_ambient(ambient));
    scene.fog = fog;
    let wall_left = unlit_material([left, left, left, 1.0], false);
    let wall_right = Material {
        color: [right, right, right, 1.0],
        specular: 0.0,
        cast_shadow: false,
        double_sided: true,
        ..Material::default()
    };
    scene.draws = vec![
        flat_draw(1, wall_left.clone(), -5.0),
        flat_draw(1, wall_right, 5.0),
        // (a floor two metres down, as the wall's left half: depths from two metres to six)
        flat_draw(3, wall_left, 0.0),
    ];
    if spot {
        scene.lights = vec![Light {
            shadow: Some(Shadow::default()),
            ..Light::spot(
                [-2.5, 0.0, -3.0],
                [1.0, 0.0, 0.0],
                [80.0, 80.0, 80.0],
                0.0,
                [15.0f32.to_radians(), 20.0f32.to_radians()],
            )
        }];
        let blocker = Material {
            color: [0.0, 0.0, 0.0, 1.0],
            specular: 0.0,
            double_sided: true,
            ..Material::default()
        };
        // (the card turned to face along x, at x −1.5 and the light's depth)
        let mut turned = flat_draw(2, blocker, 0.0);
        turned.model = [
            0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.5, 0.0, -3.0, 1.0,
        ];
        scene.draws.push(turned);
    }
    scene
}

/// The exposed light the finish pass shows as grey `byte` (the middle of the lights it rounds
/// to that byte): `shown_grey` undone.
fn light_of_grey(byte: i32) -> f32 {
    let (mut low, mut high) = (0.0f32, 8.0f32);
    for _ in 0..40 {
        let middle = 0.5 * (low + high);
        if shown_grey(middle) as f32 >= byte as f32 - 0.5 + 1e-3 {
            high = middle;
        } else {
            low = middle;
        }
    }
    let bottom = low;
    let (mut low, mut high) = (bottom, 8.0f32);
    for _ in 0..40 {
        let middle = 0.5 * (low + high);
        if shown_grey(middle) as f32 > byte as f32 + 0.5 - 1e-3 {
            high = middle;
        } else {
            low = middle;
        }
    }
    0.5 * (bottom + low)
}

#[test]
fn fog_lights_a_spots_cone_in_the_air_leaves_its_blockers_shadow_dark_and_dims_a_far_wall_by_its_transmittance_on_the_gpu()
 {
    // ADR-900: a room through fog. A medium that only absorbs (albedo 0, 0.15 a metre) dims the
    // far wall by exp(−0.15 × its distance), the unlit half and the lit half alike, at the
    // picture's middle and off it, where the way to the wall is longer; and up the floor, from two
    // metres off to six, the grey falls off smoothly, never in steps a froxel or a slice wide. A medium that scatters (albedo
    // 1, 0.2 a metre) in the dark room shows the spot's cone in the air, bright where the light
    // passes the blocker, dark in the blocker's shadow behind it and beside the cone; without fog
    // the room is black there; and resolved over time the cone settles near what it is drawn once
    use crate::host::gui::mesh::Fog;
    let side = 256u32;
    let wall = Arc::new(upright_card(5.0, -10.0, 10.0, -6.0));
    let blocker = Arc::new(upright_card(0.6, 0.1, 0.6, 0.0));
    let floor = Arc::new(square(-2.0, 6.0));
    let view_proj = looking_along_minus_z();
    let absorbing = Fog {
        density: 0.15,
        albedo: [0.0; 3],
        anisotropy: 0.0,
        ..Fog::default()
    };
    let scattering = Fog {
        density: 0.2,
        albedo: [1.0; 3],
        anisotropy: 0.0,
        ..Fog::default()
    };
    let mut scenes = vec![
        foggy_room(side, 0.5, 0.8, 0.5, false, None),
        foggy_room(side, 0.5, 0.8, 0.5, false, Some(absorbing)),
        foggy_room(side, 0.0, 0.0, 0.0, true, None),
        foggy_room(side, 0.0, 0.0, 0.0, true, Some(scattering)),
    ];
    // (eight frames resolved over time: each froxel lit at a point moved through it frame by
    // frame and kept over the last ones)
    let mut settled = foggy_room(side, 0.0, 0.0, 0.0, true, Some(scattering));
    settled.temporal = true;
    scenes.extend(std::iter::repeat_n(settled, 8));
    let wall_points = [
        [-0.5, 0.0, -6.0],
        [-4.0, 3.0, -6.0],
        [0.5, 0.0, -6.0],
        [4.0, 3.0, -6.0],
    ];
    let lit = pixel_of(&view_proj, side, [0.5, -0.4, -3.0]);
    let shadowed = pixel_of(&view_proj, side, [0.5, 0.7, -3.0]);
    let beside = pixel_of(&view_proj, side, [0.5, 1.6, -3.0]);
    let grey = |pixels: &[u8], (column, row): (u32, u32)| {
        i32::from(pixels[(row * side + column) as usize * 3 + 1])
    };
    let mut failures = Vec::new();
    for (name, pictures) in
        drawn_on_every_gpu(side, &[(1, &wall), (2, &blocker), (3, &floor)], &scenes)
    {
        // the far wall: each point's light through the fog over its light without, against
        // exp(−0.15 × its distance from the eye)
        for point in wall_points {
            let place = pixel_of(&view_proj, side, point);
            let distance = point.iter().map(|part| part * part).sum::<f32>().sqrt();
            let expected = (-absorbing.density * distance).exp();
            let without = light_of_grey(grey(&pictures[0], place));
            let with = light_of_grey(grey(&pictures[1], place));
            let through = with / without;
            eprintln!(
                "{name}: wall at {point:?} ({distance:.2} m) grey {} → {}, let through {through:.3}, \
                 exp(−σd) {expected:.3}",
                grey(&pictures[0], place),
                grey(&pictures[1], place)
            );
            // (a grey byte is half a percent of the light or so; 3 % of room)
            if (through - expected).abs() > 0.03 * expected {
                failures.push(format!(
                    "{name}: the wall at {point:?} lets through {through:.3}, not exp(−σd) {expected:.3}"
                ));
            }
        }
        // up the floor from the picture's foot (two metres off) to just short of the wall (six):
        // each row's grey the floor's 0.5 let through by exp(−0.15 × its distance), to a grey,
        // and never falling toward the eye: no step a froxel or a slice wide
        let column = side / 4;
        let foot = pixel_of(&view_proj, side, [-1.0, -2.0, -2.05]).1;
        let back = pixel_of(&view_proj, side, [-1.0, -2.0, -5.8]).1;
        let rows: Vec<u32> = (back..=foot.min(side - 1)).collect();
        let up: Vec<i32> = rows
            .iter()
            .map(|row| grey(&pictures[1], (column, *row)))
            .collect();
        let expected: Vec<i32> = rows
            .iter()
            .map(|row| {
                let across = (column as f32 + 0.5) / side as f32 * 2.0 - 1.0;
                let down = 1.0 - (*row as f32 + 0.5) / side as f32 * 2.0;
                let distance = -2.0 / down * (across * across + down * down + 1.0).sqrt();
                shown_grey(0.5 * (-absorbing.density * distance).exp())
            })
            .collect();
        let off = up
            .iter()
            .zip(&expected)
            .map(|(seen, wanted)| (seen - wanted).abs())
            .max()
            .unwrap_or(0);
        let falls = up.windows(2).any(|pair| pair[1] < pair[0]);
        eprintln!(
            "{name}: up the floor {} → {}, at most {off} off exp(−σd)",
            up[0],
            up[up.len() - 1]
        );
        if off > 1 || falls {
            failures.push(format!(
                "{name}: up the floor the fog is {off} off exp(−σd) or falls toward the eye \
                 ({falls}): {up:?} against {expected:?}"
            ));
        }
        // the spot's cone in the air
        let at = |picture: usize, place| grey(&pictures[picture], place);
        let settled_at = pictures.len() - 1;
        eprintln!(
            "{name}: the cone lit {} shadowed {} beside {} (without fog {} {} {}); resolved over \
             time lit {} shadowed {} beside {}",
            at(3, lit),
            at(3, shadowed),
            at(3, beside),
            at(2, lit),
            at(2, shadowed),
            at(2, beside),
            at(settled_at, lit),
            at(settled_at, shadowed),
            at(settled_at, beside),
        );
        if [lit, shadowed, beside]
            .iter()
            .any(|place| at(2, *place) > 1)
        {
            failures.push(format!("{name}: without fog the dark room is not black"));
        }
        // (Intel RPL-S and RTX 5060 alike: lit 117, shadowed 0, beside 0)
        if !(at(3, lit) >= 90 && at(3, beside) <= 2 && at(3, shadowed) <= 10) {
            failures.push(format!(
                "{name}: the cone does not show: lit {} shadowed {} beside {}",
                at(3, lit),
                at(3, shadowed),
                at(3, beside)
            ));
        }
        // (resolved over time each froxel's light is its whole volume's, not its middle's: the
        // shadowed point, a froxel and a half from the shadow's edge, takes a little of the lit
        // side; 117 → 112 lit, 0 → 9 shadowed, 0 → 0 beside on Intel RPL-S and RTX 5060 alike)
        let settled_lit = at(settled_at, lit);
        if !((settled_lit - at(3, lit)).abs() <= at(3, lit) / 10
            && at(settled_at, shadowed) <= settled_lit / 4
            && at(settled_at, beside) <= 2)
        {
            failures.push(format!(
                "{name}: resolved over time the cone moved: lit {} → {}, shadowed {} → {}, beside {} → {}",
                at(3, lit),
                at(settled_at, lit),
                at(3, shadowed),
                at(settled_at, shadowed),
                at(3, beside),
                at(settled_at, beside)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-900: what `:fog` costs a frame: `foggy_room`'s lit cone at 1024² (a 128 × 128 × 64
/// grid), without and with the key; the difference is the light pass, the integration and the
/// colour pass's reads.
/// `cargo test -p brood --features gui-gpu --lib -- --ignored fog_cost --nocapture`
#[test]
#[ignore = "a timing, run by hand"]
fn fog_cost_on_the_gpu() {
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let side = 1024u32;
    let wall = Arc::new(upright_card(5.0, -10.0, 10.0, -6.0));
    let blocker = Arc::new(upright_card(0.6, 0.1, 0.6, 0.0));
    let without = foggy_room(side, 0.0, 0.0, 0.0, true, None);
    let mut with = without.clone();
    with.fog = Some(crate::host::gui::mesh::Fog {
        density: 0.2,
        ..crate::host::gui::mesh::Fog::default()
    });
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &wall);
        gpu.upload_mesh(2, &blocker);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for (label, scene) in [("without :fog", &without), (":fog", &with)] {
            // (each read-back waits for the card, so a frame a few later finds its stamps)
            for _ in 0..6 {
                gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                    .expect("painted");
                gpu.read_pixels();
            }
            let newest = scene_gpu_times().last().copied().expect("timed");
            report.push(format!("{label}: scene {:.0} us", newest.scene_us));
        }
        eprintln!("FOG COST {name}: {}", report.join("; "));
    }
}

/// How many frames the upscale tests (ADR-901) draw a still scene for before they measure it:
/// four rounds of the 32 phases the jitter takes at half size, about three and a half times the
/// history's reach there (`temporal::UPSCALE_MOST_WEIGHT` over the 0.29 a frame gathers).
const UPSCALE_FRAMES: usize = 128;

/// A flat draw of `mesh` over the ground plane, `width` across and `length` along, turned
/// `degrees` about the vertical and moved to `(x, z)`.
fn turned_draw(
    mesh: u32,
    material: Material,
    (width, length): (f32, f32),
    degrees: f32,
    (x, z): (f32, f32),
) -> Draw {
    let (sine, cosine) = degrees.to_radians().sin_cos();
    let mut draw = flat_draw(mesh, material, 0.0);
    // (column-major: the square's x turned and stretched to its width, its z to its length)
    draw.model = [
        cosine * width,
        0.0,
        -sine * width,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        sine * length,
        0.0,
        cosine * length,
        0.0,
        x,
        0.0,
        z,
        1.0,
    ];
    draw
}

/// The still scene the upscale tests rebuild (ADR-901), from above at `side` pixels over black
/// (16 pixels a metre at 128): a grey square turned 30°, whose edges cross the pixels at every
/// slope, and above it (mesh 2) a white line one picture pixel wide turned 3°, which so crosses
/// every place within a pixel down its length.
fn upscale_scene(side: u32) -> Scene {
    let mut scene = from_above(side);
    scene.background = [0.0, 0.0, 0.0, 1.0];
    let pixel = 8.0 / side as f32;
    scene.draws = vec![
        turned_draw(
            1,
            unlit_material([0.3, 0.3, 0.3, 1.0], false),
            (3.0, 3.0),
            30.0,
            (-1.5, 0.5),
        ),
        turned_draw(
            2,
            unlit_material([1.0, 1.0, 1.0, 1.0], false),
            (pixel, 6.0),
            3.0,
            (1.75, 0.0),
        ),
    ];
    scene
}

/// The mean of the bytes' differences of two pictures, and their peak signal to noise in dB.
fn picture_error(picture: &[u8], reference: &[u8]) -> (f64, f64) {
    let count = picture.len().min(reference.len()).max(1) as f64;
    let (absolute, squared) = picture.iter().zip(reference).fold(
        (0.0f64, 0.0f64),
        |(absolute, squared), (here, there)| {
            let difference = f64::from(*here) - f64::from(*there);
            (
                absolute + difference.abs(),
                squared + difference * difference,
            )
        },
    );
    let mean_squared = (squared / count).max(1e-9);
    (
        absolute / count,
        10.0 * (255.0f64 * 255.0 / mean_squared).log10(),
    )
}

/// The top left `small` × `small` of a `side`-wide RGB picture stretched bilinearly to `side`
/// square: a picture drawn at that size and scaled up, the plain answer the rebuild must beat.
fn stretched(picture: &[u8], side: usize, small: usize) -> Vec<u8> {
    let texel = |column: usize, row: usize, channel: usize| {
        f64::from(picture[(row.min(small - 1) * side + column.min(small - 1)) * 3 + channel])
    };
    let mut out = Vec::with_capacity(side * side * 3);
    for row in 0..side {
        for column in 0..side {
            let place = |at: usize| ((at as f64 + 0.5) * small as f64 / side as f64 - 0.5).max(0.0);
            let (x, y) = (place(column), place(row));
            let (left, top) = (x.floor() as usize, y.floor() as usize);
            let (across, down) = (x - x.floor(), y - y.floor());
            for channel in 0..3 {
                let upper = texel(left, top, channel) * (1.0 - across)
                    + texel(left + 1, top, channel) * across;
                let lower = texel(left, top + 1, channel) * (1.0 - across)
                    + texel(left + 1, top + 1, channel) * across;
                out.push((upper * (1.0 - down) + lower * down).round() as u8);
            }
        }
    }
    out
}

/// Along each row from `rows`, the white line's brightest red within ±6 columns of where it
/// lies in `reference`, and the red summed there as light (decoded from sRGB, a level 1 … 255):
/// the line's peak and its whole light, row by row.
fn line_profile(
    picture: &[u8],
    reference: &[u8],
    side: usize,
    rows: std::ops::Range<usize>,
) -> Vec<(i32, i32)> {
    let light = |level: i32| {
        (crate::host::gui::mesh::srgb_to_linear(level as f32 / 255.0) * 255.0).round() as i32
    };
    let red =
        |source: &[u8], column: usize, row: usize| i32::from(source[(row * side + column) * 3]);
    rows.map(|row| {
        // (the line's column in the reference: its brightest right of the middle)
        let centre = (side / 2..side)
            .max_by_key(|&column| red(reference, column, row))
            .unwrap_or(side / 2);
        let span = centre.saturating_sub(6)..(centre + 7).min(side);
        let peak = span
            .clone()
            .map(|column| red(picture, column, row))
            .max()
            .unwrap_or(0);
        let sum = span.map(|column| light(red(picture, column, row))).sum();
        (peak, sum)
    })
    .collect()
}

// ADR-901: a still scene resolved over time at half its picture's size (`:temporal {:scale 0.5}`)
// settles on the picture `:temporal true` settles on at full size, much nearer it than the same
// scene drawn at half size and stretched; its one-pixel line keeps its light and its peak down its
// length, and once settled a frame hardly differs from the one before.
#[test]
fn drawn_at_half_size_a_still_scene_rebuilds_the_full_size_picture_on_the_gpu() {
    let side = 128u32;
    let square = Arc::new(square(1.0, 0.5));
    let above = Arc::new(self::square(1.5, 0.5));
    let full = Scene {
        temporal: true,
        ..upscale_scene(side)
    };
    let half = Scene {
        temporal_scale: 0.5,
        ..full.clone()
    };
    let two_thirds = Scene {
        temporal_scale: 2.0 / 3.0,
        ..full.clone()
    };
    let small = Scene {
        w: side as f32 / 2.0,
        h: side as f32 / 2.0,
        ..upscale_scene(side)
    };
    let mut scenes = vec![full.clone(); UPSCALE_FRAMES];
    scenes.extend(std::iter::repeat_n(half, UPSCALE_FRAMES));
    scenes.push(small);
    scenes.extend(std::iter::repeat_n(two_thirds, UPSCALE_FRAMES));
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &square), (2, &above)], &scenes) {
        let reference = &pictures[UPSCALE_FRAMES - 1];
        let rebuilt = &pictures[2 * UPSCALE_FRAMES - 1];
        let before = &pictures[2 * UPSCALE_FRAMES - 2];
        let plain = stretched(
            &pictures[2 * UPSCALE_FRAMES],
            side as usize,
            side as usize / 2,
        );
        let (rebuilt_mean, rebuilt_psnr) = picture_error(rebuilt, reference);
        let (plain_mean, plain_psnr) = picture_error(&plain, reference);
        let (still_mean, _) = picture_error(rebuilt, before);
        let (reference_still, _) = picture_error(reference, &pictures[UPSCALE_FRAMES - 2]);
        let (thirds_mean, thirds_psnr) = picture_error(&pictures[pictures.len() - 1], reference);
        let rows = 16..side as usize - 16;
        let wanted = line_profile(reference, reference, side as usize, rows.clone());
        let got = line_profile(rebuilt, reference, side as usize, rows.clone());
        let stretched_line = line_profile(&plain, reference, side as usize, rows);
        let ratios = |profile: &[(i32, i32)]| {
            let peaks: Vec<f64> = profile
                .iter()
                .zip(&wanted)
                .map(|((peak, _), (wanted_peak, _))| {
                    f64::from(*peak) / f64::from((*wanted_peak).max(1))
                })
                .collect();
            let light: f64 = profile.iter().map(|(_, sum)| f64::from(*sum)).sum::<f64>()
                / wanted
                    .iter()
                    .map(|(_, sum)| f64::from(*sum))
                    .sum::<f64>()
                    .max(1.0);
            let lowest = peaks.iter().copied().fold(f64::MAX, f64::min);
            let mean = peaks.iter().sum::<f64>() / peaks.len().max(1) as f64;
            (lowest, mean, light)
        };
        let (lowest_peak, mean_peak, light) = ratios(&got);
        let (stretched_lowest, stretched_mean, stretched_light) = ratios(&stretched_line);
        eprintln!(
            "{name}: at half size rebuilt over {UPSCALE_FRAMES} frames against full size: {rebuilt_mean:.2} levels apart on average, PSNR {rebuilt_psnr:.1} dB (drawn at half size and stretched: {plain_mean:.2}, {plain_psnr:.1} dB); the last two frames {still_mean:.3} apart (at full size {reference_still:.3}); the line's peak at least {lowest_peak:.2} of full size's, {mean_peak:.2} on average, its light {light:.2} (stretched: {stretched_lowest:.2}, {stretched_mean:.2}, {stretched_light:.2}); at two thirds {thirds_mean:.2} levels apart, {thirds_psnr:.1} dB"
        );
        if !(thirds_psnr > 30.0 && thirds_mean < 1.4) {
            failures.push(format!(
                "{name}: at two thirds rebuilt {thirds_mean:.2} levels apart, {thirds_psnr:.1} dB"
            ));
        }
        if !(rebuilt_psnr > 29.0 && rebuilt_mean < 1.4) {
            failures.push(format!(
                "{name}: rebuilt {rebuilt_mean:.2} levels apart, {rebuilt_psnr:.1} dB"
            ));
        }
        if rebuilt_psnr < plain_psnr + 3.5 {
            failures.push(format!(
                "{name}: rebuilt {rebuilt_psnr:.1} dB, no better than stretched {plain_psnr:.1} dB"
            ));
        }
        if !(lowest_peak > 0.7 && mean_peak > 0.9 && (0.8..1.2).contains(&light)) {
            failures.push(format!(
                "{name}: the line's peak {lowest_peak:.2} at least, {mean_peak:.2} on average, its light {light:.2}"
            ));
        }
        if still_mean > 0.8 {
            failures.push(format!(
                "{name}: settled, a frame differs from the one before by {still_mean:.3}"
            ));
        }
        checked += 1;
    }
    eprintln!("checked on {checked} GPU(s)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ADR-901: drawn at half size a texture is read a mip level finer (`SceneU::temporal.w`), so
// stripes two texels wide, one texel off the mip chain's blocks (its first level all grey), keep
// their contrast as at full size; read at the drawn size's level they would fade to grey.
#[test]
fn drawn_at_half_size_a_texture_keeps_the_detail_of_the_full_size_picture_on_the_gpu() {
    let side = 128u32;
    // a quad over the whole picture, its UVs once across it: a texel a picture pixel
    let quad = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&[
                -4.0f32, 1.0, 4.0, 4.0, 1.0, 4.0, 4.0, 1.0, -4.0, -4.0, 1.0, -4.0,
            ]),
            normals: bytes_of(&[0.0f32, 1.0, 0.0].repeat(4)),
            uvs: bytes_of(&[0.0f32, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]),
            indices: [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            ..MeshParts::default()
        })
        .expect("a quad"),
    );
    let texture_side = side;
    let stripes: Vec<u8> = (0..texture_side * texture_side)
        .flat_map(|texel| {
            if matches!(texel % texture_side % 4, 1 | 2) {
                [230u8, 230, 230, 255]
            } else {
                [30u8, 30, 30, 255]
            }
        })
        .collect();
    // and a texel of noise a picture pixel, which only samples landing all over each pixel
    // average to what full size shows (a hash of the texel's place, so the same each run)
    let noise: Vec<u8> = (0..texture_side * texture_side)
        .flat_map(|texel| {
            let hashed = texel.wrapping_mul(2_654_435_761).rotate_left(13) ^ 0x5bd1_e995;
            let level = (hashed.wrapping_mul(0x27d4_eb2d) >> 24) as u8;
            [level, level, level, 255]
        })
        .collect();
    let mut scene = from_above(side);
    scene.background = [0.0, 0.0, 0.0, 1.0];
    scene.temporal = true;
    scene.draws = vec![flat_draw(
        1,
        Material {
            base: Some(11),
            ..unlit_material([1.0, 1.0, 1.0, 1.0], false)
        },
        0.0,
    )];
    let half = Scene {
        temporal_scale: 0.5,
        ..scene.clone()
    };
    let noisy = |scene: &Scene| {
        let mut noisy = scene.clone();
        noisy.draws[0].material.base = Some(12);
        noisy
    };
    let (noisy_full, noisy_half) = (noisy(&scene), noisy(&half));
    let mut scenes = vec![scene; UPSCALE_FRAMES / 2];
    scenes.extend(std::iter::repeat_n(half, UPSCALE_FRAMES));
    scenes.extend(std::iter::repeat_n(noisy_full, UPSCALE_FRAMES / 2));
    scenes.extend(std::iter::repeat_n(noisy_half, UPSCALE_FRAMES));
    let mut failures = Vec::new();
    for (name, pictures) in drawn_with_textures_on_every_gpu(
        side,
        &[(1, &quad)],
        &[
            (
                11,
                &stripes,
                texture_side,
                crate::host::gui::TextureFilter::Smooth,
            ),
            (
                12,
                &noise,
                texture_side,
                crate::host::gui::TextureFilter::Smooth,
            ),
        ],
        &scenes,
    ) {
        let contrast = |picture: &[u8]| {
            // the deviation of the red along the middle rows
            let values: Vec<f64> = (side as usize / 4..side as usize * 3 / 4)
                .flat_map(|row| {
                    (8..side as usize - 8)
                        .map(move |column| f64::from(picture[(row * side as usize + column) * 3]))
                })
                .collect();
            let mean = values.iter().sum::<f64>() / values.len() as f64;
            (values
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f64>()
                / values.len() as f64)
                .sqrt()
        };
        let full = contrast(&pictures[UPSCALE_FRAMES / 2 - 1]);
        let rebuilt = contrast(&pictures[UPSCALE_FRAMES * 3 / 2 - 1]);
        let noise_at = UPSCALE_FRAMES * 3 / 2;
        let (noise_mean, noise_psnr) = picture_error(
            &pictures[pictures.len() - 1],
            &pictures[noise_at + UPSCALE_FRAMES / 2 - 1],
        );
        eprintln!(
            "{name}: the stripes' deviation {full:.1} at full size, {rebuilt:.1} rebuilt from half size; the noise rebuilt {noise_mean:.2} levels from full size's, {noise_psnr:.1} dB"
        );
        if noise_psnr < 22.0 {
            failures.push(format!(
                "{name}: the noise rebuilt {noise_mean:.2} levels from full size's, {noise_psnr:.1} dB"
            ));
        }
        if !(full > 30.0 && rebuilt > 0.6 * full) {
            failures.push(format!(
                "{name}: the stripes faded: {rebuilt:.1} rebuilt against {full:.1} at full size"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-901: what drawing smaller saves a frame: `foggy_room`'s lit room at womanblend's face's
/// 900 × 1000, its surfaces lit and glossy, with `:gtao` and `:ssr` and `:temporal`, at scale 1,
/// ⅔ and ½: the GPU's stamps on the shadow passes (the camera's depth view, the occlusion's and
/// the reflections' passes among them) and the colour pass, and the wall time of a frame read
/// back (the resolve, the finish and the read-back in it too), ten frames each.
/// `cargo test -p brood --features gui-gpu --lib -- --ignored upscale_cost --nocapture`
#[test]
#[ignore = "a timing, run by hand"]
fn upscale_cost_on_the_gpu() {
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let (width, height) = (900u32, 1000u32);
    let wall = Arc::new(upright_card(5.0, -10.0, 10.0, -6.0));
    let blocker = Arc::new(upright_card(0.6, 0.1, 0.6, 0.0));
    let mut scene = foggy_room(width, 0.0, 0.0, 0.1, true, None);
    scene.w = width as f32;
    scene.h = height as f32;
    for draw in &mut scene.draws {
        draw.material.unlit = false;
        draw.material.roughness = 0.2;
        draw.material.color = [0.6, 0.6, 0.6, 1.0];
    }
    scene.gtao = Some(Gtao::default());
    scene.ssr = Some(crate::host::gui::mesh::Ssr::default());
    scene.temporal = true;
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, width, height) else {
            continue;
        };
        gpu.upload_mesh(1, &wall);
        gpu.upload_mesh(2, &blocker);
        gpu.upload_mesh(3, &wall);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for scale in [1.0f32, 2.0 / 3.0, 0.5] {
            let frame = [Op::Scene(Arc::new(Scene {
                temporal_scale: scale,
                ..scene.clone()
            }))];
            for _ in 0..4 {
                gpu.paint(&frame, &mut renderer).expect("painted");
                gpu.read_pixels();
            }
            let rounds = 10;
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                gpu.paint(&frame, &mut renderer).expect("painted");
                std::hint::black_box(gpu.read_pixels());
            }
            let wall_ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(rounds);
            let newest = scene_gpu_times().last().copied().expect("timed");
            report.push(format!(
                "scale {scale:.2}: shadow passes {:.0} us, colour pass {:.0} us, frame {wall_ms:.2} ms",
                newest.shadow_us, newest.scene_us
            ));
        }
        eprintln!("UPSCALE COST {name}: {}", report.join("; "));
    }
}

/// ADR-902: the focal scale of the lens tests' camera (a field of view of about 37°): a 54 mm lens
/// on a full-frame sensor.
const LENS_SCALE: f32 = 3.0;
/// The lens tests' picture side.
const LENS_SIDE: u32 = 256;

/// `looking_along_minus_z`'s camera narrowed to `LENS_SCALE`.
fn lens_camera() -> [f32; 16] {
    let mut view_proj = looking_along_minus_z();
    view_proj[0] = LENS_SCALE;
    view_proj[5] = LENS_SCALE;
    view_proj
}

/// The lens tests' lens: f/1 focused a metre ahead, round. A point 8 m away blurs to a radius
/// of about 9 pixels, one half a metre away to about 10 before the focus.
fn test_lens() -> crate::host::gui::mesh::DepthOfField {
    crate::host::gui::mesh::DepthOfField {
        focus: crate::host::gui::mesh::Focus::Distance(1.0),
        aperture: 1.0,
        sensor: 36.0,
        blades: 0,
    }
}

/// An unlit card's material of light `light`, drawn into the camera's depth view (it casts).
fn lens_card(light: [f32; 3]) -> Material {
    Material {
        unlit: true,
        cast_shadow: true,
        double_sided: true,
        color: [light[0], light[1], light[2], 1.0],
        ..Material::default()
    }
}

/// A scene through `lens_camera` over black, `LENS_SIDE` square, its draws `draws` (each a mesh
/// handle and its material), with `lens` or none.
fn lens_scene(
    draws: &[(u32, Material)],
    lens: Option<crate::host::gui::mesh::DepthOfField>,
) -> Scene {
    let mut scene = from_above(LENS_SIDE);
    scene.view_proj = lens_camera();
    scene.eye = [0.0; 3];
    scene.background = [0.0, 0.0, 0.0, 1.0];
    scene.ambient_sh = None;
    scene.draws = draws
        .iter()
        .map(|(mesh, material)| flat_draw(*mesh, material.clone(), 0.0))
        .collect();
    scene.depth_of_field = lens;
    scene
}

/// The x in the world at `depth` metres ahead under the boundary before picture column `column`.
fn lens_column_x(column: f32, depth: f32) -> f32 {
    (column / LENS_SIDE as f32 * 2.0 - 1.0) * depth / LENS_SCALE
}

/// Each column's light (channel `channel`, `grey_light` of its byte) averaged over the middle
/// sixteen rows of a `LENS_SIDE` picture.
fn lens_row(pixels: &[u8], channel: usize) -> Vec<f32> {
    let side = LENS_SIDE as usize;
    (0..side)
        .map(|column| {
            let rows = side / 2 - 8..side / 2 + 8;
            let count = rows.len() as f32;
            rows.map(|row| grey_light(i32::from(pixels[(row * side + column) * 3 + channel])))
                .sum::<f32>()
                / count
        })
        .collect()
}

/// Where a falling `profile` (left bright, right dark) crosses `share` of its plateau `top`
/// above its floor `bottom`, between columns.
fn crossing(profile: &[f32], top: f32, bottom: f32, share: f32) -> f32 {
    let level = bottom + share * (top - bottom);
    for column in 1..profile.len() {
        let (before, after) = (profile[column - 1], profile[column]);
        if before >= level && after < level {
            return column as f32 - 1.0 + (before - level) / (before - after).max(1e-9) + 0.5;
        }
    }
    f32::NAN
}

/// The columns a falling edge takes from nine tenths of its plateau to one tenth.
fn rise_width(profile: &[f32]) -> f32 {
    let top = profile[8..24].iter().sum::<f32>() / 16.0;
    let bottom = profile[profile.len() - 24..profile.len() - 8]
        .iter()
        .sum::<f32>()
        / 16.0;
    crossing(profile, top, bottom, 0.1) - crossing(profile, top, bottom, 0.9)
}

/// The same for an edge blurred by a disc of radius `radius`: the share `t` of the radius at
/// which the disc's area left of a line is nine tenths, both ways.
fn disc_rise_width(radius: f32) -> f32 {
    let area_left = |share: f32| {
        0.5 + (share * (1.0 - share * share).max(0.0).sqrt() + share.clamp(-1.0, 1.0).asin())
            / std::f32::consts::PI
    };
    let (mut low, mut high) = (0.0f32, 1.0f32);
    for _ in 0..40 {
        let middle = 0.5 * (low + high);
        if area_left(middle) < 0.9 {
            low = middle;
        } else {
            high = middle;
        }
    }
    2.0 * low * radius
}

#[test]
fn a_lens_keeps_its_focus_sharp_and_blurs_a_far_edge_a_bright_point_and_a_near_edge_by_the_thin_lens_on_the_gpu()
 {
    // ADR-902, f/1 at 54 mm focused a metre ahead (`test_lens`) through a 256² picture.
    // 1. White stripes on a grey card at the focus, their edges on pixel boundaries: within a
    //    byte or so of the picture without the lens, focused by distance or `:auto` alike.
    // 2. A card 8 m off, white left of the middle and black right of it: without the lens the
    //    edge rises within two columns; with it, over the width a disc of the thin lens's radius
    //    there gives (9.1 px: 12.5 columns from nine tenths to one tenth).
    // 3. A small bright card (2 × 2 px, light 30) 8 m off on black: a disc about the thin lens's
    //    diameter across, keeping its light (the sum of the picture's light against the bare
    //    card's drawn at 1/64 the exposure, so it does not clip).
    // 4. A red card half a metre ahead covering the left half over a grey card at the focus: the
    //    red spreads over the sharp grey beyond its silhouette, falling off over about the thin
    //    lens's radius there (10.4 px), with no step a column wide; far from it the grey is as
    //    without the lens. Read in green, which the grey has and the red card has none of (the
    //    finish curve clips a red that saturated, so its red channel does not read back).
    use crate::host::gui::mesh::{DepthOfField, Focus};
    let side = LENS_SIDE;
    let lens = test_lens();
    let view_proj = lens_camera();
    let far_radius = lens.blur_radius(&view_proj, side, 1.0, 8.0);
    let near_radius = -lens.blur_radius(&view_proj, side, 1.0, 0.5);
    // the meshes: the stripes' backing and its stripes, the far halves, the point, the near card
    let stripe_columns: Vec<(f32, f32)> = (0..6)
        .map(|index| (64.0 + 24.0 * index as f32, 72.0 + 24.0 * index as f32))
        .collect();
    let mut meshes: Vec<(u32, Arc<Mesh>)> = vec![(1, Arc::new(upright_card(2.0, -2.0, 2.0, -1.0)))];
    for (index, (from, to)) in stripe_columns.iter().enumerate() {
        let (left, right) = (lens_column_x(*from, 0.998), lens_column_x(*to, 0.998));
        meshes.push((
            10 + index as u32,
            Arc::new(card_across(left, right, -0.2, 0.2, -0.998)),
        ));
    }
    meshes.push((2, Arc::new(card_across(-4.0, 0.0, -4.0, 4.0, -8.0))));
    meshes.push((3, Arc::new(card_across(0.0, 4.0, -4.0, 4.0, -8.0))));
    // (the point two columns and two rows square round the middle, just before the black)
    let (point_left, point_right) = (lens_column_x(127.0, 7.99), lens_column_x(129.0, 7.99));
    meshes.push((
        4,
        Arc::new(card_across(
            point_left,
            point_right,
            point_left,
            point_right,
            -7.99,
        )),
    ));
    meshes.push((5, Arc::new(card_across(-2.0, 0.0, -2.0, 2.0, -0.5))));
    let grey = lens_card([0.25, 0.25, 0.25]);
    let white = lens_card([0.6, 0.6, 0.6]);
    let mut stripes: Vec<(u32, Material)> = vec![(1, grey.clone())];
    stripes.extend((0..6).map(|index| (10 + index, white.clone())));
    let far_edge = [(2, lens_card([0.4, 0.4, 0.4])), (3, lens_card([0.0; 3]))];
    let point = [
        (3, lens_card([0.0; 3])),
        (2, lens_card([0.0; 3])),
        (4, lens_card([30.0; 3])),
    ];
    let near_edge = [(1, grey.clone()), (5, lens_card([0.8, 0.0, 0.0]))];
    let mut bare_point = lens_scene(&point, None);
    bare_point.exposure = 1.0 / 64.0;
    let scenes = vec![
        lens_scene(&stripes, None),
        lens_scene(&stripes, Some(lens)),
        lens_scene(
            &stripes,
            Some(DepthOfField {
                focus: Focus::Auto,
                ..lens
            }),
        ),
        lens_scene(&far_edge, None),
        lens_scene(&far_edge, Some(lens)),
        bare_point,
        lens_scene(&point, Some(lens)),
        lens_scene(&near_edge, None),
        lens_scene(&near_edge, Some(lens)),
    ];
    let uploads: Vec<(u32, &Arc<Mesh>)> = meshes
        .iter()
        .map(|(handle, mesh)| (*handle, mesh))
        .collect();
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &uploads, &scenes) {
        // 1. the focus
        let differences = |one: &[u8], other: &[u8]| {
            let mean = one
                .iter()
                .zip(other)
                .map(|(left, right)| f64::from(left.abs_diff(*right)))
                .sum::<f64>()
                / one.len() as f64;
            let worst = one
                .iter()
                .zip(other)
                .map(|(left, right)| left.abs_diff(*right))
                .max()
                .unwrap_or(0);
            (mean, worst)
        };
        let (focused_mean, focused_worst) = differences(&pictures[1], &pictures[0]);
        let (auto_mean, auto_worst) = differences(&pictures[2], &pictures[0]);
        // 2. the far edge
        let bare_width = rise_width(&lens_row(&pictures[3], 0));
        let far_width = rise_width(&lens_row(&pictures[4], 0));
        let wanted_far = disc_rise_width(far_radius);
        // 3. the point: its light summed, and its disc's width at half its middle's light
        let summed = |pixels: &[u8]| -> f32 {
            pixels
                .chunks(3)
                .map(|pixel| grey_light(i32::from(pixel[1])))
                .sum()
        };
        let bare_light = summed(&pictures[5]) * 64.0;
        let spread_light = summed(&pictures[6]);
        let point_row = lens_row(&pictures[6], 1);
        let middle = point_row[124..133].iter().sum::<f32>() / 9.0;
        let disc_width = point_row
            .iter()
            .filter(|light| **light > 0.5 * middle)
            .count() as f32;
        let wanted_disc = 2.0 * far_radius;
        // 4. the near edge, in green: the grey's beyond it, the red card's (none) well inside it
        let bare_green = lens_row(&pictures[7], 1);
        let green = lens_row(&pictures[8], 1);
        let (card_green, grey_green) = (bare_green[100], bare_green[200]);
        let spread_at =
            |offset: usize| (green[128 + offset] - grey_green) / (card_green - grey_green);
        let steepest = |profile: &[f32]| {
            profile[96..170]
                .windows(2)
                .map(|pair| (pair[0] - pair[1]).abs())
                .fold(0.0f32, f32::max)
                / (card_green - grey_green).abs()
        };
        let far_grey = (green[230] - bare_green[230]).abs();
        eprintln!(
            "{name}: focus differs by {focused_mean:.3} (worst {focused_worst}), :auto {auto_mean:.3} (worst {auto_worst}); \
             far edge {bare_width:.2} columns bare, {far_width:.2} with the lens against the disc's {wanted_far:.2}; \
             point's light {spread_light:.1} against {bare_light:.1}, its disc {disc_width} columns against {wanted_disc:.1}; \
             near edge's spread {:.2} at 3 columns out, {:.2} at 7, {:.3} at {}, steepest step {:.2} (bare {:.2}), far grey off by {far_grey:.4}",
            spread_at(3),
            spread_at(7),
            spread_at(near_radius.ceil() as usize + 4),
            near_radius.ceil() as usize + 4,
            steepest(&green),
            steepest(&bare_green),
        );
        if focused_mean > 0.25 || focused_worst > 4 || auto_mean > 0.25 || auto_worst > 4 {
            failures.push(format!(
                "{name}: the focus moved: {focused_mean:.3} / {focused_worst}, :auto {auto_mean:.3} / {auto_worst}"
            ));
        }
        if bare_width > 2.0 || (far_width - wanted_far).abs() > 0.2 * wanted_far + 1.0 {
            failures.push(format!(
                "{name}: the far edge rises over {far_width:.2} columns (bare {bare_width:.2}), not the disc's {wanted_far:.2}"
            ));
        }
        if (spread_light / bare_light - 1.0).abs() > 0.12
            || (disc_width - wanted_disc).abs() > 0.15 * wanted_disc + 1.0
        {
            failures.push(format!(
                "{name}: the point's light {spread_light:.1} against {bare_light:.1}, its disc {disc_width} against {wanted_disc:.1}"
            ));
        }
        if spread_at(3) < 0.15
            || spread_at(near_radius.ceil() as usize + 4).abs() > 0.03
            || steepest(&green) > 0.3
            || steepest(&bare_green) < 0.6
            || far_grey > 0.004
        {
            failures.push(format!(
                "{name}: the near edge spreads {:.2} at 3 columns out, {:.3} past its radius, its steepest step {:.2} (bare {:.2}), the far grey off by {far_grey:.4}",
                spread_at(3),
                spread_at(near_radius.ceil() as usize + 4),
                steepest(&green),
                steepest(&bare_green),
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-902: a card upright from `left` to `right` across x and `bottom` to `top` in y, at
/// `depth` along z, facing +z.
fn card_across(left: f32, right: f32, bottom: f32, top: f32, depth: f32) -> Mesh {
    let positions = [
        left, bottom, depth, right, bottom, depth, right, top, depth, left, top, depth,
    ];
    let normals: Vec<f32> = (0..4).flat_map(|_| [0.0, 0.0, 1.0]).collect();
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        indices,
        ..MeshParts::default()
    })
    .expect("a whole card")
}

#[test]
fn the_path_tracers_thin_lens_blurs_a_far_edge_as_the_gpu_does() {
    // ADR-902: the far edge of the lens test (8 m off, white left, black right) traced through
    // the path tracer's thin lens (the aperture sampled, 64 samples a pixel) rises over the
    // width a disc of the thin lens's radius gives, and the GPU's gather over the same width
    // within a fifth; drawn at ½ under `:temporal {:scale 0.5}` (40 frames), the GPU's too
    let lens = test_lens();
    let far_radius = lens.blur_radius(&lens_camera(), LENS_SIDE, 1.0, 8.0);
    let wanted = disc_rise_width(far_radius);
    let white = Arc::new(card_across(-4.0, 0.0, -4.0, 4.0, -8.0));
    let black = Arc::new(card_across(0.0, 4.0, -4.0, 4.0, -8.0));
    let scene = lens_scene(
        &[(2, lens_card([0.4, 0.4, 0.4])), (3, lens_card([0.0; 3]))],
        Some(lens),
    );
    let settings = crate::host::gui::pathtrace::Settings {
        seed: 5,
        max_bounces: 0,
        threads: 4,
    };
    let traced = crate::host::gui::pathtrace::render(
        &scene,
        &|handle| match handle {
            2 => Some(white.clone()),
            3 => Some(black.clone()),
            _ => None,
        },
        &|_| None,
        64,
        settings,
    )
    .expect("an invertible camera")
    .0;
    let side = LENS_SIDE as usize;
    let traced_row: Vec<f32> = (0..side)
        .map(|column| {
            (side / 2 - 8..side / 2 + 8)
                .map(|row| traced.light[row * side + column][0])
                .sum::<f32>()
                / 16.0
        })
        .collect();
    let traced_width = rise_width(&traced_row);
    eprintln!(
        "path tracer: the far edge rises over {traced_width:.2} columns, the disc's {wanted:.2}"
    );
    let mut failures = Vec::new();
    if (traced_width - wanted).abs() > 0.1 * wanted + 0.5 {
        failures.push(format!(
            "the path tracer's edge rises over {traced_width:.2}, not the disc's {wanted:.2}"
        ));
    }
    let mut scenes = vec![scene.clone()];
    let halved = Scene {
        temporal: true,
        temporal_scale: 0.5,
        ..scene
    };
    scenes.extend(std::iter::repeat_n(halved, 40));
    for (name, pictures) in drawn_on_every_gpu(LENS_SIDE, &[(2, &white), (3, &black)], &scenes) {
        let drawn = rise_width(&lens_row(&pictures[0], 0));
        let halved = rise_width(&lens_row(&pictures[pictures.len() - 1], 0));
        eprintln!(
            "{name}: the far edge rises over {drawn:.2} columns, {halved:.2} drawn at ½, the path tracer's {traced_width:.2}"
        );
        for (label, width) in [("drawn whole", drawn), ("drawn at ½", halved)] {
            if (width - traced_width).abs() > 0.2 * traced_width + 1.0 {
                failures.push(format!(
                    "{name}: {label}, the edge rises over {width:.2}, the path tracer's {traced_width:.2}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn depth_of_field_cost_on_the_gpu() {
    // ADR-902: the depth of field's passes timed by the card at 1920 × 1080 (a far card, a grey
    // card at the focus and a red one before it, f/1), and the colour and shadow passes beside
    // them (the camera's depth view is drawn for it); printed, not held to a number
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let (width, height) = (1920u32, 1080u32);
    let meshes = [
        (1, Arc::new(card_across(-1.0, 1.0, -1.0, 1.0, -1.0))),
        (2, Arc::new(card_across(-4.0, 0.0, -4.0, 4.0, -8.0))),
        (3, Arc::new(card_across(0.0, 4.0, -4.0, 4.0, -8.0))),
        (5, Arc::new(card_across(-2.0, 0.0, -2.0, 2.0, -0.5))),
    ];
    let mut scene = lens_scene(
        &[
            (2, lens_card([0.4, 0.4, 0.4])),
            (3, lens_card([0.05, 0.05, 0.05])),
            (1, lens_card([0.25, 0.25, 0.25])),
            (5, lens_card([0.8, 0.0, 0.0])),
        ],
        Some(test_lens()),
    );
    scene.w = width as f32;
    scene.h = height as f32;
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, width, height) else {
            continue;
        };
        for (handle, mesh) in &meshes {
            gpu.upload_mesh(*handle, mesh);
        }
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for (label, lens) in [
            ("without", None),
            ("with :depth-of-field", Some(test_lens())),
        ] {
            let frame = [Op::Scene(Arc::new(Scene {
                depth_of_field: lens,
                ..scene.clone()
            }))];
            for _ in 0..6 {
                gpu.paint(&frame, &mut renderer).expect("painted");
                gpu.read_pixels();
            }
            let newest = scene_gpu_times().last().copied().expect("timed");
            report.push(format!(
                "{label}: depth of field {:.0} us, colour {:.0} us, shadow {:.0} us",
                newest.depth_of_field_us, newest.scene_us, newest.shadow_us
            ));
        }
        eprintln!("DEPTH OF FIELD COST {name}: {}", report.join("; "));
    }
}

/// ADR-903: how many frames the motion blur tests draw before they measure the last.
const BLUR_FRAMES: usize = 10;

/// ADR-903: frames through `lens_camera` over black, `LENS_SIDE` square: frame k draws `draws(k)`
/// (each a mesh handle, its material and its shift along x) with the camera moved `pan × k` metres
/// along x, with `blur`, and `:temporal {:scale s}` for `temporal` `Some(s)`.
fn blur_frames(
    draws: &dyn Fn(usize) -> Vec<(u32, Material, f32)>,
    pan: f32,
    blur: Option<crate::host::gui::mesh::MotionBlur>,
    temporal: Option<f32>,
) -> Vec<Scene> {
    (0..BLUR_FRAMES)
        .map(|frame| {
            let mut scene = lens_scene(&[], None);
            scene.view_proj[12] = -LENS_SCALE * pan * frame as f32;
            scene.draws = draws(frame)
                .into_iter()
                .map(|(mesh, material, shift)| flat_draw(mesh, material, shift))
                .collect();
            scene.motion_blur = blur;
            scene.temporal = temporal.is_some();
            scene.temporal_scale = temporal.unwrap_or(1.0);
            scene
        })
        .collect()
}

/// Each column's light in green (`grey_light` of its byte) averaged over `rows` of a `LENS_SIDE`
/// picture.
fn blur_row(pixels: &[u8], rows: std::ops::Range<usize>) -> Vec<f32> {
    let side = LENS_SIDE as usize;
    let count = rows.len() as f32;
    (0..side)
        .map(|column| {
            rows.clone()
                .map(|row| grey_light(i32::from(pixels[(row * side + column) * 3 + 1])))
                .sum::<f32>()
                / count
        })
        .collect()
}

/// A card's two edges in a `profile` over a floor `low` with a plateau `high`: the columns its
/// rising edge takes from a tenth of the way to nine tenths and where it crosses half, then the
/// same for its falling edge (the first rising and last falling crossing of each level).
fn card_edges(profile: &[f32], low: f32, high: f32) -> [(f32, f32); 2] {
    let at = |share: f32, rising: bool| {
        let level = low + share * (high - low);
        let mut found = Vec::new();
        for column in 1..profile.len() {
            let (before, after) = (profile[column - 1], profile[column]);
            let crosses = if rising {
                before < level && after >= level
            } else {
                before >= level && after < level
            };
            if crosses {
                found.push(column as f32 - 1.0 + (level - before) / (after - before) + 0.5);
            }
        }
        if rising {
            found.first().copied().unwrap_or(f32::NAN)
        } else {
            found.last().copied().unwrap_or(f32::NAN)
        }
    };
    [
        (at(0.9, true) - at(0.1, true), at(0.5, true)),
        (at(0.1, false) - at(0.9, false), at(0.5, false)),
    ]
}

/// The largest byte by which two pictures differ.
fn largest_difference(picture: &[u8], other: &[u8]) -> i32 {
    picture
        .iter()
        .zip(other)
        .map(|(one, two)| (i32::from(*one) - i32::from(*two)).abs())
        .max()
        .unwrap_or(0)
}

#[test]
fn a_still_scene_with_motion_blur_draws_as_without_it_on_the_gpu() {
    // ADR-903: a still scene (cards at three distances, still camera) drawn ten frames with
    // `:motion-blur {:shutter 1}` is the picture without it, bit for bit: without `:temporal`
    // (its motion then drawn for the key alone, no jitter, no turns; the pass skipped, nothing
    // having moved) and with it at scale 1 and ½. Where a small card moves at the top of the
    // picture, the still cards below it are left as they were by the gather, but the frame is
    // finished from its seen light one sample a pixel (as under `:temporal`): their edges
    // between pixels, their samples' mean toned rather than each sample, differ from the picture
    // without the key by up to 22 levels (measured; nothing else does)
    use crate::host::gui::mesh::MotionBlur;
    let meshes = [
        (1, Arc::new(card_across(-0.6, 0.2, -0.4, 0.4, -2.0))),
        (2, Arc::new(card_across(-4.0, 1.0, -4.0, 1.0, -8.0))),
        (3, Arc::new(card_across(-0.1, 0.3, -0.3, 0.1, -1.0))),
        (4, Arc::new(card_across(-0.1, 0.1, 0.55, 0.62, -2.0))),
    ];
    let meshes: Vec<(u32, &Arc<Mesh>)> = meshes.iter().map(|(id, mesh)| (*id, mesh)).collect();
    let still = |_: usize| {
        vec![
            (2, lens_card([0.4, 0.3, 0.2]), 0.0),
            (1, lens_card([0.1, 0.5, 0.3]), 0.0),
            (3, lens_card([0.6, 0.6, 0.6]), 0.0),
        ]
    };
    let mut failures = Vec::new();
    let mut checked = 0;
    for temporal in [None, Some(1.0), Some(0.5)] {
        let without = drawn_on_every_gpu(
            LENS_SIDE,
            &meshes,
            &blur_frames(&still, 0.0, None, temporal),
        );
        let with = drawn_on_every_gpu(
            LENS_SIDE,
            &meshes,
            &blur_frames(&still, 0.0, Some(MotionBlur { shutter: 1.0 }), temporal),
        );
        for ((name, plain), (_, blurred)) in without.iter().zip(&with) {
            let (plain, blurred) = (&plain[BLUR_FRAMES - 1], &blurred[BLUR_FRAMES - 1]);
            let largest = largest_difference(plain, blurred);
            let drawn = plain.iter().filter(|byte| **byte > 20).count();
            eprintln!(
                "{name}: temporal {temporal:?}: still with :motion-blur against without, {largest} at most ({drawn} bytes drawn)"
            );
            if drawn < 1000 || largest > 0 {
                failures.push(format!(
                    "{name}: temporal {temporal:?}: {largest} at most, {drawn} bytes drawn"
                ));
            }
            checked += 1;
        }
    }
    let elsewhere = |frame: usize| {
        let mut draws = still(frame);
        draws.push((
            4,
            lens_card([0.5, 0.5, 0.5]),
            0.03125 * (frame as f32 - (BLUR_FRAMES - 1) as f32),
        ));
        draws
    };
    let without = drawn_on_every_gpu(
        LENS_SIDE,
        &meshes,
        &blur_frames(&elsewhere, 0.0, None, None),
    );
    let with = drawn_on_every_gpu(
        LENS_SIDE,
        &meshes,
        &blur_frames(&elsewhere, 0.0, Some(MotionBlur { shutter: 1.0 }), None),
    );
    for ((name, plain), (_, blurred)) in without.iter().zip(&with) {
        let (plain, blurred) = (&plain[BLUR_FRAMES - 1], &blurred[BLUR_FRAMES - 1]);
        // (below the moving card's rows, 9 … 22, and its tiles' reach)
        let below = 64 * LENS_SIDE as usize * 3;
        let largest = largest_difference(&plain[below..], &blurred[below..]);
        let moved = largest_difference(&plain[..below], &blurred[..below]);
        eprintln!(
            "{name}: a card moving above: the still cards below differ from the picture without the key by {largest} at most (the moving card's rows by {moved})"
        );
        if largest > 24 || moved < 20 {
            failures.push(format!(
                "{name}: a card moving above: the still cards differ by {largest}, its rows by {moved}"
            ));
        }
        checked += 1;
    }
    eprintln!("checked {checked} case(s) on the GPU(s)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_card_moving_sideways_smears_by_the_shutter_times_its_motion_and_keeps_its_light_on_the_gpu() {
    // ADR-903: a grey card 64 px wide 2 m off (192 px a metre), moving 12 px a frame to the right
    // over black. With the shutter open s of the frame each edge is a ramp 12 s columns long
    // centred where the edge is now: from a tenth to nine tenths over 0.8 × 12 s columns (the
    // picture without the key: about one), its middle where the bare edge is, the row's light
    // kept. With `:temporal` at scale 1 and ½ too (the motion then drawn at half size)
    use crate::host::gui::mesh::MotionBlur;
    let meshes = [(
        1,
        Arc::new(card_across(-1.0 / 6.0, 1.0 / 6.0, -0.5, 0.5, -2.0)),
    )];
    let meshes: Vec<(u32, &Arc<Mesh>)> = meshes.iter().map(|(id, mesh)| (*id, mesh)).collect();
    let step = 12.0 / 192.0;
    let moving = move |frame: usize| {
        vec![(
            1,
            lens_card([0.3, 0.3, 0.3]),
            step * (frame as f32 - (BLUR_FRAMES - 1) as f32),
        )]
    };
    let mut failures = Vec::new();
    let mut checked = 0;
    for (shutter, temporal) in [
        (1.0f32, None),
        (0.5, None),
        (1.0, Some(1.0f32)),
        (1.0, Some(0.5)),
    ] {
        let mut scenes = blur_frames(&moving, 0.0, Some(MotionBlur { shutter }), temporal);
        scenes.push(
            blur_frames(&moving, 0.0, None, None)
                .pop()
                .expect("a frame"),
        );
        for (name, pictures) in drawn_on_every_gpu(LENS_SIDE, &meshes, &scenes) {
            let rows = 120..136;
            let blurred = blur_row(&pictures[BLUR_FRAMES - 1], rows.clone());
            let plain = blur_row(&pictures[BLUR_FRAMES], rows);
            let high = plain[118..138].iter().sum::<f32>() / 20.0;
            let [
                (plain_left, plain_left_middle),
                (plain_right, plain_right_middle),
            ] = card_edges(&plain, 0.0, high);
            let [(left, left_middle), (right, right_middle)] = card_edges(&blurred, 0.0, high);
            let light = blurred.iter().sum::<f32>() / plain.iter().sum::<f32>();
            let wanted = 0.8 * 12.0 * shutter;
            let slack = if temporal.is_some() { 2.5 } else { 1.5 };
            eprintln!(
                "{name}: shutter {shutter}, temporal {temporal:?}: edges rise over {left:.2} and {right:.2} columns (wanted {wanted:.2}; {plain_left:.2} and {plain_right:.2} bare), their middles at {left_middle:.2} and {right_middle:.2} ({plain_left_middle:.2} and {plain_right_middle:.2} bare), light {light:.4} of the bare row's"
            );
            if plain_left > 2.0 || plain_right > 2.0 {
                failures.push(format!("{name}: the bare card's edges are not sharp"));
            }
            if !((left - wanted).abs() <= slack && (right - wanted).abs() <= slack) {
                failures.push(format!(
                    "{name}: shutter {shutter}, temporal {temporal:?}: edges over {left:.2} and {right:.2}, not {wanted:.2}"
                ));
            }
            if !((left_middle - plain_left_middle).abs() <= 1.0
                && (right_middle - plain_right_middle).abs() <= 1.0)
            {
                failures.push(format!(
                    "{name}: shutter {shutter}, temporal {temporal:?}: the streak's middles {left_middle:.2} and {right_middle:.2} moved from {plain_left_middle:.2} and {plain_right_middle:.2}"
                ));
            }
            if (light - 1.0).abs() > 0.03 {
                failures.push(format!(
                    "{name}: shutter {shutter}, temporal {temporal:?}: the row keeps {light:.4} of its light"
                ));
            }
            checked += 1;
        }
    }
    eprintln!("checked {checked} case(s) on the GPU(s)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_still_card_before_a_moving_wall_stays_sharp_and_the_wall_blurs_behind_it_on_the_gpu() {
    // ADR-903: a wall of green stripes 8 px wide and 8 apart 4 m off (96 px a metre), moving 12 px
    // a frame, behind a still grey card a metre off covering the left half (its edge at column
    // 128). With `:motion-blur {:shutter 1}` the card's columns are as without the key (the
    // wall's streaks behind it never come through it), while the wall's stripes beside it are
    // smeared 12 columns, their contrast less than half the bare wall's
    use crate::host::gui::mesh::MotionBlur;
    let stripe = 8.0 / 96.0;
    let mut meshes = vec![(1, Arc::new(card_across(-2.0, 0.0, -2.0, 2.0, -1.0)))];
    for index in 0..40 {
        let left = -4.0 + 2.0 * stripe * index as f32;
        meshes.push((
            10 + index,
            Arc::new(card_across(left, left + stripe, -2.0, 2.0, -4.0)),
        ));
    }
    meshes.push((2, Arc::new(card_across(-6.0, 6.0, -2.0, 2.0, -4.01))));
    let meshes_ref: Vec<(u32, &Arc<Mesh>)> = meshes.iter().map(|(id, mesh)| (*id, mesh)).collect();
    let step = 12.0 / 96.0;
    let scene = move |frame: usize| {
        let shift = step * (frame as f32 - (BLUR_FRAMES - 1) as f32);
        let mut draws = vec![
            (1, lens_card([0.2, 0.2, 0.2]), 0.0),
            (2, lens_card([0.05, 0.05, 0.05]), shift),
        ];
        draws.extend((0..40).map(|index| (10 + index, lens_card([0.5, 0.5, 0.5]), shift)));
        draws
    };
    let mut scenes = blur_frames(&scene, 0.0, Some(MotionBlur { shutter: 1.0 }), None);
    scenes.push(blur_frames(&scene, 0.0, None, None).pop().expect("a frame"));
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(LENS_SIDE, &meshes_ref, &scenes) {
        let (blurred, plain) = (&pictures[BLUR_FRAMES - 1], &pictures[BLUR_FRAMES]);
        let side = LENS_SIDE as usize;
        // the card's columns, to its edge, against the bare picture's, byte by byte
        let mut largest = 0;
        for row in 100..156 {
            for column in 96..128 {
                for channel in 0..3 {
                    let at = (row * side + column) * 3 + channel;
                    largest = largest.max((i32::from(blurred[at]) - i32::from(plain[at])).abs());
                }
            }
        }
        let contrast = |picture: &[u8]| {
            let row = blur_row(picture, 120..136);
            let wall = &row[150..240];
            wall.iter().copied().fold(f32::MIN, f32::max)
                - wall.iter().copied().fold(f32::MAX, f32::min)
        };
        let (wall_blurred, wall_plain) = (contrast(blurred), contrast(plain));
        eprintln!(
            "{name}: the still card's columns differ from the bare picture's by {largest} at most; the wall's stripes' contrast {wall_blurred:.3} against {wall_plain:.3} bare"
        );
        if largest > 2 {
            failures.push(format!(
                "{name}: the still card's columns differ by {largest} from the bare picture"
            ));
        }
        if !(wall_plain > 0.2 && wall_blurred < 0.5 * wall_plain) {
            failures.push(format!(
                "{name}: the wall's contrast {wall_blurred:.3} against {wall_plain:.3} bare"
            ));
        }
        checked += 1;
    }
    eprintln!("checked {checked} GPU(s)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_card_moving_over_a_still_wall_blurs_over_it_with_no_hard_silhouette_on_the_gpu() {
    // ADR-903: a green card 2 m off moving 12 px a frame to the right over a still dim wall 4 m
    // off. With `:motion-blur {:shutter 1}` the card's light spreads over the wall past its edge
    // (a quarter of the way three columns past it), its steepest step a column a small share of
    // the contrast (the bare edge's is most of it), the wall far from it as without the key, the
    // row's light kept
    use crate::host::gui::mesh::MotionBlur;
    let meshes = [
        (
            1,
            Arc::new(card_across(-1.0 / 6.0, 1.0 / 6.0, -0.5, 0.5, -2.0)),
        ),
        (2, Arc::new(card_across(-6.0, 6.0, -3.0, 3.0, -4.0))),
    ];
    let meshes: Vec<(u32, &Arc<Mesh>)> = meshes.iter().map(|(id, mesh)| (*id, mesh)).collect();
    let step = 12.0 / 192.0;
    let scene = move |frame: usize| {
        vec![
            (2, lens_card([0.08, 0.08, 0.08]), 0.0),
            (
                1,
                lens_card([0.4, 0.4, 0.4]),
                step * (frame as f32 - (BLUR_FRAMES - 1) as f32),
            ),
        ]
    };
    let mut scenes = blur_frames(&scene, 0.0, Some(MotionBlur { shutter: 1.0 }), None);
    scenes.push(blur_frames(&scene, 0.0, None, None).pop().expect("a frame"));
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(LENS_SIDE, &meshes, &scenes) {
        let rows = 120..136;
        let blurred = blur_row(&pictures[BLUR_FRAMES - 1], rows.clone());
        let plain = blur_row(&pictures[BLUR_FRAMES], rows);
        let low = plain[20..40].iter().sum::<f32>() / 20.0;
        let high = plain[118..138].iter().sum::<f32>() / 20.0;
        let contrast = high - low;
        let [_, (_, plain_right_middle)] = card_edges(&plain, low, high);
        let edge = plain_right_middle.round() as usize;
        let steepest = |profile: &[f32]| {
            (edge - 12..edge + 12)
                .map(|column| (profile[column + 1] - profile[column]).abs())
                .fold(0.0f32, f32::max)
                / contrast
        };
        let (step_blurred, step_plain) = (steepest(&blurred), steepest(&plain));
        let past = (blurred[edge + 3] - low) / contrast;
        let far = (0..20)
            .chain(236..256)
            .map(|column| (blurred[column] - plain[column]).abs())
            .fold(0.0f32, f32::max);
        let light = blurred.iter().sum::<f32>() / plain.iter().sum::<f32>();
        eprintln!(
            "{name}: across the moving card's right edge (column {edge}) its steepest step a column {step_blurred:.3} of the contrast ({step_plain:.3} bare); three columns past it {past:.3} of the way to the card; far off it differs by {far:.5}; light {light:.4} of the bare row's"
        );
        if step_plain < 0.6 || step_blurred > 0.2 {
            failures.push(format!(
                "{name}: steepest step {step_blurred:.3} ({step_plain:.3} bare)"
            ));
        }
        if !(0.15..0.4).contains(&past) {
            failures.push(format!(
                "{name}: three columns past the edge {past:.3} of the way to the card"
            ));
        }
        if far > 1e-3 || (light - 1.0).abs() > 0.03 {
            failures.push(format!(
                "{name}: far off {far:.5}, light {light:.4} of the bare row's"
            ));
        }
        checked += 1;
    }
    eprintln!("checked {checked} GPU(s)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_panning_camera_blurs_the_whole_picture_by_its_motion_on_the_gpu() {
    // ADR-903: the camera panning 0.125 m a frame to the right over still cards: one 2 m off
    // (moving 24 px a frame to the left on the picture) above the middle, one 4 m off (12 px a
    // frame) below it. With `:motion-blur {:shutter 1}` each edge is a ramp as long as its own
    // card's motion: from a tenth to nine tenths over 19.2 and 9.6 columns
    use crate::host::gui::mesh::MotionBlur;
    let pan = 0.125f32;
    let travelled = pan * (BLUR_FRAMES - 1) as f32;
    let meshes = [
        (
            1,
            Arc::new(card_across(
                travelled - 1.0 / 6.0,
                travelled + 1.0 / 6.0,
                0.1,
                0.5,
                -2.0,
            )),
        ),
        (
            2,
            Arc::new(card_across(
                travelled - 1.0 / 3.0,
                travelled + 1.0 / 3.0,
                -1.6,
                -0.4,
                -4.0,
            )),
        ),
    ];
    let meshes: Vec<(u32, &Arc<Mesh>)> = meshes.iter().map(|(id, mesh)| (*id, mesh)).collect();
    let scene = |_: usize| {
        vec![
            (1, lens_card([0.3, 0.3, 0.3]), 0.0),
            (2, lens_card([0.3, 0.3, 0.3]), 0.0),
        ]
    };
    let mut scenes = blur_frames(&scene, pan, Some(MotionBlur { shutter: 1.0 }), None);
    scenes.push(blur_frames(&scene, pan, None, None).pop().expect("a frame"));
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, pictures) in drawn_on_every_gpu(LENS_SIDE, &meshes, &scenes) {
        for (what, rows, wanted) in [
            ("the near card", 70..86, 0.8 * 24.0f32),
            ("the far card", 180..196, 0.8 * 12.0),
        ] {
            let blurred = blur_row(&pictures[BLUR_FRAMES - 1], rows.clone());
            let plain = blur_row(&pictures[BLUR_FRAMES], rows);
            let high = plain[124..132].iter().sum::<f32>() / 8.0;
            let [(left, _), (right, _)] = card_edges(&blurred, 0.0, high);
            let [(plain_left, _), (plain_right, _)] = card_edges(&plain, 0.0, high);
            eprintln!(
                "{name}: {what}: edges rise over {left:.2} and {right:.2} columns (wanted {wanted:.2}; {plain_left:.2} and {plain_right:.2} bare)"
            );
            if plain_left > 2.0
                || plain_right > 2.0
                || (left - wanted).abs() > 2.0
                || (right - wanted).abs() > 2.0
            {
                failures.push(format!(
                    "{name}: {what}: edges over {left:.2} and {right:.2}, not {wanted:.2}"
                ));
            }
        }
        checked += 1;
    }
    eprintln!("checked {checked} GPU(s)");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn motion_blur_cost_on_the_gpu() {
    // ADR-903: the motion blur's passes timed by the card at 1920 × 1080, the camera panning so
    // every pixel moves (the gather's widest case), near and far cards and a wall; and the colour
    // pass beside them; printed, not held to a number
    use crate::host::gui::mesh::MotionBlur;
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let (width, height) = (1920u32, 1080u32);
    let meshes = [
        (1, Arc::new(card_across(-1.0, 1.0, -1.0, 1.0, -2.0))),
        (2, Arc::new(card_across(-20.0, 20.0, -20.0, 20.0, -8.0))),
        (3, Arc::new(card_across(-0.4, 0.0, -2.0, 2.0, -1.0))),
    ];
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, width, height) else {
            continue;
        };
        for (handle, mesh) in &meshes {
            gpu.upload_mesh(*handle, mesh);
        }
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        let mut report = Vec::new();
        for (label, blur) in [
            ("without", None),
            ("with :motion-blur", Some(MotionBlur { shutter: 1.0 })),
        ] {
            for frame in 0..6 {
                let mut scene = lens_scene(
                    &[
                        (2, lens_card([0.2, 0.2, 0.2])),
                        (1, lens_card([0.4, 0.4, 0.4])),
                        (3, lens_card([0.6, 0.6, 0.6])),
                    ],
                    None,
                );
                scene.w = width as f32;
                scene.h = height as f32;
                scene.view_proj[12] = -LENS_SCALE * 0.05 * frame as f32;
                scene.motion_blur = blur;
                gpu.paint(&[Op::Scene(Arc::new(scene))], &mut renderer)
                    .expect("painted");
                gpu.read_pixels();
            }
            let newest = scene_gpu_times().last().copied().expect("timed");
            report.push(format!(
                "{label}: motion blur {:.0} us, colour {:.0} us, shadow {:.0} us",
                newest.motion_blur_us, newest.scene_us, newest.shadow_us
            ));
        }
        eprintln!("MOTION BLUR COST {name}: {}", report.join("; "));
    }
}

/// ADR-904: a grey card of radiance `radiance` (unlit) filling a `side`-pixel picture from above,
/// through `camera` at `:exposure` `exposure`.
fn metered_card(
    side: u32,
    radiance: f32,
    camera: Option<crate::host::gui::mesh::PhysicalCamera>,
    exposure: f32,
) -> Scene {
    let mut scene = from_above(side);
    scene.background = [0.0, 0.0, 0.0, 1.0];
    scene.exposure = exposure;
    scene.physical_camera = camera;
    scene.draws = vec![flat_draw(
        1,
        unlit_material([radiance, radiance, radiance, 1.0], false),
        0.0,
    )];
    scene
}

#[test]
fn a_physical_camera_exposes_by_its_ev100_on_the_gpu_and_in_the_path_tracer() {
    // ADR-904: a card of known radiance seen through a physical camera is shown at that radiance
    // times 1 / (1.2 × 2^EV100), EV100 = log₂(N² / t × 100 / ISO): the byte within one of the
    // curve's and the EV100 read back from it within 0.03 stops, from f/1.4 at 1/30 s and ISO
    // 1600 to a sunny f/16 at 1/1000 s and ISO 100 (a card of 92 000 nits). An explicit
    // `:exposure` still scales the light (by 2 here, the byte that of twice the light). The path
    // tracer shows the same byte.
    use crate::host::gui::mesh::PhysicalCamera;
    let side = 32u32;
    let card = Arc::new(square(1.0, 4.0));
    let cameras = [
        (100.0, 1.0 / 60.0, 2.8),
        (400.0, 1.0 / 125.0, 8.0),
        (1600.0, 1.0 / 30.0, 1.4),
        (100.0, 1.0 / 1000.0, 16.0),
    ]
    .map(|(iso, shutter, aperture)| PhysicalCamera {
        iso,
        shutter,
        aperture,
        frame_rate: 30.0,
    });
    // (each card shown at an exposed light of 0.3, about a stop over middle grey; the last pair
    // the first camera with `:exposure 2`)
    let formula = |camera: &PhysicalCamera| {
        let ev100 =
            (camera.aperture * camera.aperture / camera.shutter * 100.0 / camera.iso).log2();
        1.0 / (1.2 * ev100.exp2())
    };
    let mut cases: Vec<(PhysicalCamera, f32, f32)> = cameras
        .iter()
        .map(|camera| (*camera, 0.3 / formula(camera), 1.0))
        .collect();
    cases.push((cameras[0], 0.3 / formula(&cameras[0]), 2.0));
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(camera, radiance, exposure)| metered_card(side, *radiance, Some(*camera), *exposure))
        .collect();
    let middle = ((side / 2 * side + side / 2) * 3) as usize;
    let mut failures = Vec::new();
    // the path tracer's byte for each case
    for ((camera, radiance, exposure), scene) in cases.iter().zip(&scenes) {
        let wanted = shown_grey(radiance * exposure * formula(camera));
        let traced = crate::host::gui::pathtrace::render(
            scene,
            &|handle| (handle == 1).then(|| card.clone()),
            &|_| None,
            1,
            crate::host::gui::pathtrace::Settings {
                seed: 1,
                max_bounces: 0,
                threads: 1,
            },
        )
        .expect("an invertible camera")
        .1;
        let byte = i32::from(traced[((side / 2 * side + side / 2) * 4) as usize + 1]);
        eprintln!("path tracer: {camera:?} × {exposure}: {byte}, the formula's {wanted}");
        if (byte - wanted).abs() > 1 {
            failures.push(format!(
                "path tracer: {camera:?} × {exposure}: {byte}, not the formula's {wanted}"
            ));
        }
    }
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &card)], &scenes) {
        for ((camera, radiance, exposure), pixels) in cases.iter().zip(&pictures) {
            let byte = i32::from(pixels[middle + 1]);
            let wanted = shown_grey(radiance * exposure * formula(camera));
            // (the EV100 the picture was exposed at, `:exposure` taking its stops off)
            let measured_ev100 = (radiance / (1.2 * grey_light(byte))).log2();
            let ev100 = camera.ev100() - exposure.log2();
            eprintln!(
                "{name}: {camera:?} × {exposure}: byte {byte} (the formula's {wanted}), EV100 {measured_ev100:.3} read back, {ev100:.3} given"
            );
            if (byte - wanted).abs() > 1 || (measured_ev100 - ev100).abs() > 0.03 {
                failures.push(format!(
                    "{name}: {camera:?} × {exposure}: byte {byte} (wanted {wanted}), EV100 {measured_ev100:.3} (wanted {ev100:.3})"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-905: the level, in stops from middle grey, of the exposed light a `side`-square picture
/// shows at its pixel (`column`, `row`), from its green byte.
fn stops_from_grey(pixels: &[u8], side: u32, column: u32, row: u32) -> f32 {
    let byte = i32::from(pixels[((row * side + column) * 3 + 1) as usize]);
    (grey_light(byte) / 0.18).log2()
}

#[test]
fn auto_exposure_meters_a_bright_and_a_dark_scene_to_middle_grey_snapping_first_and_adapting_at_its_rates_on_the_gpu()
 {
    // ADR-905: a grey card filling the picture, metered with `:auto-exposure true`. Its first
    // frame snaps to middle grey, a dark card (0.1) and a bright one (0.8, three stops over) alike,
    // drawn whole and at ½ under `:temporal {:scale 0.5}`. Switched from the dark card to the
    // bright, the picture starts three stops over and comes back toward grey by e^(−3 t) (its
    // `:brighter` rate, offscreen a frame being 1/30 s); switched back, it starts three stops under
    // and comes back by e^(−t) (`:darker`), each frame within 0.08 stops of that. `:compensation 1`
    // shows the card a stop over grey; `:min -3` holds a very dark card (0.01) under it, at the
    // exposure of EV100 −3. A small patch a thousand times brighter over a sixteenth of the
    // picture is left out of the average by `:high 0.9` (the card stays at grey) and pulls it
    // down with `:high 1`.
    use crate::host::gui::mesh::AutoExposure;
    let side = 32u32;
    let card = Arc::new(square(1.0, 4.0));
    let patch = Arc::new(square(1.01, 1.0));
    let metered = |radiance: f32, settings: AutoExposure| {
        let mut scene = metered_card(side, radiance, None, 1.0);
        scene.auto_exposure = Some(settings);
        scene
    };
    let auto = AutoExposure::default();
    let (dark, bright) = (0.1f32, 0.8f32);
    const ADAPTING: usize = 60;
    // one window: the dark card first (snapping), then the bright card, then the dark again
    let mut sequence = vec![metered(dark, auto)];
    sequence.extend(std::iter::repeat_n(metered(bright, auto), ADAPTING));
    sequence.extend(std::iter::repeat_n(metered(dark, auto), ADAPTING));
    let halved = |radiance: f32| Scene {
        temporal: true,
        temporal_scale: 0.5,
        ..metered(radiance, auto)
    };
    let patched = |high: f32| {
        let mut scene = metered(dark, AutoExposure { high, ..auto });
        scene.draws.push(flat_draw(
            2,
            unlit_material([dark * 1000.0, dark * 1000.0, dark * 1000.0, 1.0], false),
            0.0,
        ));
        scene
    };
    let singles = [
        metered(bright, auto),
        halved(dark),
        halved(bright),
        metered(
            bright,
            AutoExposure {
                compensation: 1.0,
                ..auto
            },
        ),
        metered(0.01, AutoExposure { min: -3.0, ..auto }),
        patched(0.9),
        patched(1.0),
    ];
    // (the middle of the picture, and a place on the card clear of the patch)
    let middle = side / 2;
    let clear = 3u32;
    let mut failures = Vec::new();
    let gpus = drawn_on_every_gpu(side, &[(1, &card), (2, &patch)], &sequence);
    for (name, pictures) in &gpus {
        let levels: Vec<f32> = pictures
            .iter()
            .map(|pixels| stops_from_grey(pixels, side, middle, middle))
            .collect();
        eprintln!(
            "{name}: the dark card's first frame {:.3} stops from grey",
            levels[0]
        );
        if levels[0].abs() > 0.05 {
            failures.push(format!(
                "{name}: the first frame did not snap: {:.3}",
                levels[0]
            ));
        }
        let step = 1.0f32 / 30.0;
        for (label, start, rate, sign) in [
            ("brighter", 1usize, auto.brighter, 1.0f32),
            ("darker", 1 + ADAPTING, auto.darker, -1.0),
        ] {
            let mut worst = 0.0f32;
            for frame in 0..ADAPTING {
                let wanted = sign * 3.0 * (-rate * step * (frame + 1) as f32).exp();
                let measured = levels[start + frame];
                worst = worst.max((measured - wanted).abs());
            }
            let last = levels[start + ADAPTING - 1];
            eprintln!(
                "{name}: {label}: frames 1, 10, 30, 60 at {:.3} {:.3} {:.3} {:.3} stops from grey; worst off e^(−{rate} t) by {worst:.3}",
                levels[start],
                levels[start + 9],
                levels[start + 29],
                last
            );
            if worst > 0.08 {
                failures.push(format!(
                    "{name}: {label}: adapting off e^(−{rate} t) by {worst:.3} stops"
                ));
            }
        }
    }
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &card), (2, &patch)], &singles[..1]) {
        let level = stops_from_grey(&pictures[0], side, middle, middle);
        eprintln!("{name}: the bright card's first frame {level:.3} stops from grey");
        if level.abs() > 0.05 {
            failures.push(format!(
                "{name}: the bright card's first frame at {level:.3}"
            ));
        }
    }
    // each of the rest drawn first in a window of its own (so each snaps)
    let wanted = [
        ("dark at ½", 0.0f32),
        ("bright at ½", 0.0),
        ("compensated a stop", 1.0),
        // (EV100 −3: an exposure of 1 / (1.2 × 2^−3), the card's 0.01 shown at 0.0667)
        ("held by :min -3", (0.01f32 / (1.2 * 0.125) / 0.18).log2()),
        ("a bright patch left out", 0.0),
    ];
    for (single, (label, level_wanted)) in singles[1..6].iter().zip(wanted) {
        for (name, pictures) in drawn_on_every_gpu(
            side,
            &[(1, &card), (2, &patch)],
            std::slice::from_ref(single),
        ) {
            let level = stops_from_grey(&pictures[0], side, clear, clear);
            eprintln!("{name}: {label}: {level:.3} stops from grey, {level_wanted:.3} wanted");
            if (level - level_wanted).abs() > 0.05 {
                failures.push(format!(
                    "{name}: {label}: {level:.3} stops from grey, not {level_wanted:.3}"
                ));
            }
        }
    }
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &card), (2, &patch)], &singles[6..]) {
        let level = stops_from_grey(&pictures[0], side, clear, clear);
        eprintln!(
            "{name}: the bright patch counted (:high 1): the card {level:.3} stops from grey"
        );
        if level > -0.3 {
            failures.push(format!(
                "{name}: with :high 1 the bright patch did not pull the card down: {level:.3}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_cut_draws_the_new_scene_as_its_first_frame_on_the_gpu() {
    // ADR-907: a window shows a dark card resolved over time and metered (`:temporal true`,
    // `:auto-exposure true`) for three frames, then a bright card. With `:cut true` on the bright
    // card's first frame it is drawn byte for byte as the bright card's first frame in a window of
    // its own (its history and its adapted exposure dropped); without it, its picture differs
    // (three stops over, and the dark card's history blended in), so the test can tell.
    use crate::host::gui::mesh::AutoExposure;
    let side = 32u32;
    let card = Arc::new(square(1.0, 4.0));
    let metered = |radiance: f32, cut: bool| Scene {
        temporal: true,
        auto_exposure: Some(AutoExposure::default()),
        cut,
        ..metered_card(side, radiance, None, 1.0)
    };
    let (dark, bright) = (0.1f32, 0.8f32);
    let before = std::iter::repeat_n(metered(dark, false), 3);
    let cut: Vec<Scene> = before.clone().chain([metered(bright, true)]).collect();
    let uncut: Vec<Scene> = before.chain([metered(bright, false)]).collect();
    let mut failures = Vec::new();
    let alone = drawn_on_every_gpu(side, &[(1, &card)], &[metered(bright, false)]);
    let after_cut = drawn_on_every_gpu(side, &[(1, &card)], &cut);
    let after_switch = drawn_on_every_gpu(side, &[(1, &card)], &uncut);
    for (((name, first), (_, with_cut)), (_, without)) in
        alone.iter().zip(&after_cut).zip(&after_switch)
    {
        let first = &first[0];
        let with_cut = with_cut.last().expect("the cut frame");
        let without = without.last().expect("the switched frame");
        let differing = |picture: &[u8]| {
            first
                .iter()
                .zip(picture)
                .filter(|(a, b)| a.abs_diff(**b) > 1)
                .count()
        };
        eprintln!(
            "{name}: bytes off the bright card's first frame: after a cut {}, switched without one {}",
            differing(with_cut),
            differing(without)
        );
        if differing(with_cut) > 0 {
            failures.push(format!(
                "{name}: the cut frame differs from a first frame in {} bytes",
                differing(with_cut)
            ));
        }
        if differing(without) == 0 {
            failures.push(format!(
                "{name}: switched without a cut it drew as a first frame: the test cannot tell"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn auto_exposure_cost_on_the_gpu() {
    // ADR-905: the auto exposure's histogram and adaptation timed by the card at 1920 × 1080 over
    // a grey card filling the picture; printed, not held to a number
    use crate::host::gui::mesh::AutoExposure;
    use crate::host::gui::scene_gpu_times::scene_gpu_times;
    let (width, height) = (1920u32, 1080u32);
    let card = Arc::new(square(1.0, 8.0));
    for adapter in &hardware_adapters() {
        if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            continue;
        }
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, width, height) else {
            continue;
        };
        gpu.upload_mesh(1, &card);
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        for _ in 0..6 {
            let mut scene = metered_card(64, 0.3, None, 1.0);
            scene.w = width as f32;
            scene.h = height as f32;
            scene.auto_exposure = Some(AutoExposure::default());
            gpu.paint(&[Op::Scene(Arc::new(scene))], &mut renderer)
                .expect("painted");
            gpu.read_pixels();
        }
        let newest = scene_gpu_times().last().copied().expect("timed");
        eprintln!(
            "AUTO EXPOSURE COST {name}: {:.0} us (colour {:.0} us)",
            newest.auto_exposure_us, newest.scene_us
        );
    }
}

/// ADR-906: a `side`-square picture's green channel as displayed linear light (its byte decoded)
/// over the rows and columns `inside` of it.
fn displayed_green(pixels: &[u8], side: u32, inside: std::ops::Range<u32>) -> Vec<f32> {
    let mut values = Vec::new();
    for row in inside.clone() {
        for column in inside.clone() {
            let byte = pixels[((row * side + column) * 3 + 1) as usize];
            values.push(crate::host::gui::mesh::srgb_to_linear(
                f32::from(byte) / 255.0,
            ));
        }
    }
    values
}

/// The mean and the standard deviation of `values`.
fn mean_and_deviation(values: &[f32]) -> (f32, f32) {
    let count = values.len() as f32;
    let mean = values.iter().sum::<f32>() / count;
    let variance = values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f32>()
        / count;
    (mean, variance.sqrt())
}

#[test]
fn film_grain_keeps_the_mean_moves_each_pixel_by_its_intensity_and_changes_every_frame_on_the_gpu()
{
    // ADR-906: a grey card (displayed at about 0.2) under `:film-grain {:intensity 0.1
    // :response 0}`: over its middle 48² pixels the displayed light's mean is the bare card's
    // within 1 %, its standard deviation 0.1 of it within a tenth (the bytes' rounding adds
    // under 1 %); with `:response 1` it is 0.1 × (1 − the luminance); two frames' grain are not
    // the same (their correlation under 0.1); at `:intensity 0` (and the other keys at theirs) the
    // picture is the bare one to the byte
    use crate::host::gui::mesh::{ChromaticAberration, FilmGrain, LensFlare, Vignette};
    let side = 64u32;
    let card = Arc::new(square(1.0, 4.0));
    let bare = metered_card(side, 0.35, None, 1.0);
    let grained = |response: f32| Scene {
        film_grain: Some(FilmGrain {
            intensity: 0.1,
            response,
            size: 1.0,
        }),
        ..bare.clone()
    };
    let nothing = Scene {
        film_grain: Some(FilmGrain {
            intensity: 0.0,
            ..FilmGrain::default()
        }),
        chromatic_aberration: Some(ChromaticAberration { intensity: 0.0 }),
        vignette: Some(Vignette { intensity: 0.0 }),
        lens_flare: Some(LensFlare {
            intensity: 0.0,
            ..LensFlare::default()
        }),
        ..bare.clone()
    };
    let scenes = [
        bare.clone(),
        grained(0.0),
        grained(0.0),
        grained(1.0),
        nothing,
    ];
    let inside = 8..56;
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &card)], &scenes) {
        let values: Vec<Vec<f32>> = pictures
            .iter()
            .map(|pixels| displayed_green(pixels, side, inside.clone()))
            .collect();
        let (bare_mean, bare_deviation) = mean_and_deviation(&values[0]);
        let (mean, deviation) = mean_and_deviation(&values[1]);
        let (_, deviation_next) = mean_and_deviation(&values[2]);
        let (mean_responding, deviation_responding) = mean_and_deviation(&values[3]);
        let (relative, relative_next, relative_responding) = (
            deviation / mean,
            deviation_next / mean,
            deviation_responding / mean_responding,
        );
        let wanted_responding = 0.1 * (1.0 - bare_mean);
        // the two frames' grain against each other
        let next_mean = mean_and_deviation(&values[2]).0;
        let correlation = values[1]
            .iter()
            .zip(&values[2])
            .map(|(one, other)| (one - mean) * (other - next_mean))
            .sum::<f32>()
            / values[1].len() as f32
            / (deviation * deviation_next);
        let untouched = largest_difference(&pictures[0], &pictures[4]);
        eprintln!(
            "{name}: bare mean {bare_mean:.4} (deviation {bare_deviation:.5}); grained mean {mean:.4}, relative deviation {relative:.4} and {relative_next:.4} next frame (correlation {correlation:.3}); responding {relative_responding:.4}, {wanted_responding:.4} wanted; every key at nothing {untouched} levels off bare"
        );
        if (mean / bare_mean - 1.0).abs() > 0.01
            || (relative - 0.1).abs() > 0.01
            || (relative_next - 0.1).abs() > 0.01
            || (relative_responding - wanted_responding).abs() > 0.1 * wanted_responding
            || correlation.abs() > 0.1
            || untouched != 0
        {
            failures.push(format!(
                "{name}: mean {mean:.4} against {bare_mean:.4}, relative deviation {relative:.4} / {relative_next:.4} (0.1), responding {relative_responding:.4} ({wanted_responding:.4}), correlation {correlation:.3}, nothing {untouched} levels off"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Where along `row` of a `side`-square picture `channel`'s bytes first rise through half of the
/// way from `low` to `high`, in pixels (a pixel's centre at its index + 0.5).
fn rising_edge(pixels: &[u8], side: u32, row: u32, channel: usize, low: f32, high: f32) -> f32 {
    let level = 0.5 * (low + high);
    let value = |column: u32| f32::from(pixels[((row * side + column) * 3) as usize + channel]);
    for column in 1..side {
        let (before, after) = (value(column - 1), value(column));
        if before < level && after >= level {
            return column as f32 - 1.0 + (level - before) / (after - before) + 0.5;
        }
    }
    f32::NAN
}

#[test]
fn chromatic_aberration_moves_red_out_and_blue_in_by_the_distance_from_the_middle_on_the_gpu() {
    // ADR-906: a grey card on black, its left edge 16 and then 28 pixels left of the middle of a
    // 64-pixel picture, under `:chromatic-aberration {:intensity 8}`: along the middle row a pixel
    // p reads red from p − 8 (p − c) / 45.25 (c the middle, 45.25 half the diagonal) and blue from
    // p + as much, so the red edge lies where that read reaches the edge E, at
    // (E − 8 c / 45.25) / (1 − 8 / 45.25), farther out than green by 3.43 px at 16 px from the
    // middle and 5.15 at 24, and the blue edge in by 2.40 and 3.60, each within 0.35 px (the
    // curve tones a red-only fringe a little brighter than the grey); without the key the three
    // edges lie together; and drawn at ½ under `:temporal {:scale 0.5}` (the finish then reads
    // the rebuilt picture) the same
    use crate::host::gui::mesh::ChromaticAberration;
    let side = 64u32;
    let near = Arc::new(square(1.0, 2.0));
    let far = Arc::new(square(1.0, 3.0));
    let card = |mesh: u32, aberration: Option<f32>, temporal: bool| {
        let mut scene = metered_card(side, 0.5, None, 1.0);
        scene.draws[0].mesh = mesh;
        scene.chromatic_aberration = aberration.map(|intensity| ChromaticAberration { intensity });
        scene.temporal = temporal;
        scene.temporal_scale = if temporal { 0.5 } else { 1.0 };
        scene
    };
    let half_diagonal = 0.5 * side as f32 * 2.0f32.sqrt();
    let cases = [
        (1u32, 16.0f32, false),
        (2, 24.0, false),
        (1, 16.0, true),
        (2, 24.0, true),
    ];
    let mut failures = Vec::new();
    for (mesh, distance, temporal) in cases {
        let mut scenes = vec![card(mesh, None, temporal), card(mesh, Some(8.0), temporal)];
        if temporal {
            // (the rebuild settles over frames: its last drawn)
            scenes = std::iter::repeat_n(scenes[0].clone(), 24)
                .chain(std::iter::repeat_n(scenes[1].clone(), 24))
                .collect();
        }
        for (name, pictures) in drawn_on_every_gpu(side, &[(1, &near), (2, &far)], &scenes) {
            let (bare, aberrated) = if temporal {
                (&pictures[23], &pictures[47])
            } else {
                (&pictures[0], &pictures[1])
            };
            let row = side / 2;
            let high = |pixels: &[u8], channel: usize| {
                f32::from(pixels[((row * side + side / 2) * 3) as usize + channel])
            };
            let edge = |pixels: &[u8], channel: usize| {
                rising_edge(pixels, side, row, channel, 0.0, high(pixels, channel))
            };
            let (middle, edge_at, scale) = (
                side as f32 / 2.0,
                side as f32 / 2.0 - distance,
                8.0 / half_diagonal,
            );
            let red_wanted = edge_at - (edge_at - scale * middle) / (1.0 - scale);
            let blue_wanted = (edge_at + scale * middle) / (1.0 + scale) - edge_at;
            let (red, green, blue) = (edge(aberrated, 0), edge(aberrated, 1), edge(aberrated, 2));
            let (bare_red, bare_green, bare_blue) = (edge(bare, 0), edge(bare, 1), edge(bare, 2));
            let label = if temporal { "at ½" } else { "whole" };
            eprintln!(
                "{name}: {label}, an edge {distance} px from the middle: red {:.2} green {green:.2} blue {:.2} from green ({red_wanted:.2} and {blue_wanted:.2} wanted); bare {:.2} {bare_green:.2} {:.2}",
                green - red,
                blue - green,
                bare_red,
                bare_blue
            );
            if ((green - red) - red_wanted).abs() > 0.35
                || ((blue - green) - blue_wanted).abs() > 0.35
                || (bare_red - bare_green).abs() > 0.1
                || (bare_blue - bare_green).abs() > 0.1
            {
                failures.push(format!(
                    "{name}: {label}, {distance} px out: red {:.2} out, blue {:.2} in, {red_wanted:.2} and {blue_wanted:.2} wanted (bare {bare_red:.2} {bare_green:.2} {bare_blue:.2})",
                    green - red,
                    blue - green
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_vignette_darkens_toward_the_corners_by_cos_to_the_fourth_on_the_gpu() {
    // ADR-906: a grey card filling a 64-pixel picture, its middle shown at 0.5 of exposed light,
    // under `:vignette {:intensity 1}`: along the diagonal each pixel's light (its byte's
    // undone) over the middle's is 1 / (1 + d²)² within 3 %, d its distance from the middle over
    // half the diagonal (a corner 1: a quarter); `:intensity 0.6` the same at its own rate
    use crate::host::gui::mesh::Vignette;
    let side = 64u32;
    let card = Arc::new(square(1.0, 4.0));
    let vignetted = |intensity: f32| Scene {
        vignette: Some(Vignette { intensity }),
        ..metered_card(side, 0.5, None, 1.0)
    };
    let half_diagonal = 0.5 * side as f32 * 2.0f32.sqrt();
    let mut failures = Vec::new();
    for (name, pictures) in
        drawn_on_every_gpu(side, &[(1, &card)], &[vignetted(1.0), vignetted(0.6)])
    {
        for (intensity, pixels) in [1.0f32, 0.6].iter().zip(&pictures) {
            let light =
                |at: u32| grey_light(i32::from(pixels[((at * side + at) * 3 + 1) as usize]));
            let middle = light(side / 2);
            let mut report = Vec::new();
            for at in [32u32, 40, 48, 56, 63] {
                let offset = at as f32 + 0.5 - side as f32 / 2.0;
                let distance = offset * 2.0f32.sqrt() / half_diagonal;
                let tangent = intensity * distance;
                let wanted = 1.0 / (1.0 + tangent * tangent).powi(2);
                let measured = light(at) / middle;
                report.push(format!("{distance:.2}: {measured:.3} ({wanted:.3})"));
                if (measured / wanted - 1.0).abs() > 0.03 {
                    failures.push(format!(
                        "{name}: :intensity {intensity}, at {distance:.2} the light is {measured:.3} of the middle's, not {wanted:.3}"
                    ));
                }
            }
            eprintln!("{name}: :intensity {intensity}: {}", report.join(", "));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_lens_flare_throws_a_ghost_through_the_middle_and_a_halo_from_the_glow_on_the_gpu() {
    // ADR-906: a small bright card (2 px square, 10 stops over grey) 16 px right of the middle of
    // a black 128-pixel picture, with no `:bloom`. With `:lens-flare {:intensity 0.05 :ghosts 1
    // :halo 0}` the first ghost (scale 1) lights the card's point reflection through the middle,
    // where the bare picture is black, its brightest in that row's left half within two pixels of
    // it; with `:ghosts 0 :halo 1` the halo lights the row the halo's radius (0.45 of half the
    // diagonal, 40.7 px) right of the card, more than it lights the reflection; with no ghost and
    // no halo the picture is the bare one to the byte (the glow the flare reads is not itself
    // added without `:bloom`)
    use crate::host::gui::mesh::LensFlare;
    let side = 128u32;
    let small = Arc::new(square(1.0, 0.0625));
    let mut bare = from_above(side);
    bare.background = [0.0, 0.0, 0.0, 1.0];
    // (moved 1 m along x: 16 px at 16 px a metre)
    bare.draws = vec![flat_draw(
        1,
        unlit_material([184.0, 184.0, 184.0, 1.0], false),
        1.0,
    )];
    let flared = |intensity: f32, ghosts: u32, halo: f32| Scene {
        lens_flare: Some(LensFlare {
            intensity,
            ghosts,
            halo,
        }),
        ..bare.clone()
    };
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(
        side,
        &[(1, &small)],
        &[
            bare.clone(),
            flared(0.05, 1, 0.0),
            flared(0.05, 0, 1.0),
            flared(1.0, 0, 0.0),
        ],
    ) {
        let row = side / 2;
        let red =
            |pixels: &[u8], column: u32| i32::from(pixels[((row * side + column) * 3) as usize]);
        // (the card covers columns 79 and 80; its reflection 47 and 48; the halo near 121)
        let (reflection, halo_at, beside) = (48u32, 121u32, 86u32);
        let brightest_left = (0..side / 2)
            .max_by_key(|column| {
                (
                    red(&pictures[1], *column),
                    std::cmp::Reverse(column.abs_diff(48)),
                )
            })
            .unwrap_or(0);
        eprintln!(
            "{name}: at the reflection bare {} ghost {} halo {}; at the halo's place bare {} ghost {} halo {}; beside the card {} {} {}; the ghost's brightest left of the middle at column {brightest_left}",
            red(&pictures[0], reflection),
            red(&pictures[1], reflection),
            red(&pictures[2], reflection),
            red(&pictures[0], halo_at),
            red(&pictures[1], halo_at),
            red(&pictures[2], halo_at),
            red(&pictures[0], beside),
            red(&pictures[1], beside),
            red(&pictures[2], beside),
        );
        let untouched = largest_difference(&pictures[0], &pictures[3]);
        eprintln!("{name}: no ghost and no halo: {untouched} levels off bare");
        if red(&pictures[0], reflection) != 0
            || red(&pictures[1], reflection) < 20
            || !(46..=50).contains(&brightest_left)
            || red(&pictures[0], halo_at) != 0
            || red(&pictures[2], halo_at) < 10
            || red(&pictures[2], halo_at) <= red(&pictures[2], reflection)
            || untouched != 0
        {
            failures.push(format!(
                "{name}: the ghost {} at the reflection (brightest at {brightest_left}), the halo {} at its place and {} at the reflection, beside the card {}",
                red(&pictures[1], reflection),
                red(&pictures[2], halo_at),
                red(&pictures[2], reflection),
                red(&pictures[1], beside)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A relit grid's patches as the card works them out (ADR-948), here on the CPU: from none,
/// `frames` times, each patch's light its own plus its albedo (held under
/// `RELIGHT_MOST_ALBEDO`) times its `falling` light and what the grid lights it with where it
/// stands, gathered into each probe by its entries; `dark` the grid's place, reach and the game's
/// own coefficients (added).
fn relit_here(
    dark: &crate::host::gui::mesh::Probes,
    relight: &crate::host::gui::mesh::Relight,
    falling: &[[f32; 3]],
    frames: usize,
) -> crate::host::gui::mesh::Probes {
    relit_here_in_turn(dark, &[(relight, falling, frames)])
}

/// `relit_here` through `turns` one after another, each relight its count of frames, each going
/// on from the grid the last left (as the card keeps it across a new bake of the same room).
fn relit_here_in_turn(
    dark: &crate::host::gui::mesh::Probes,
    turns: &[(&crate::host::gui::mesh::Relight, &[[f32; 3]], usize)],
) -> crate::host::gui::mesh::Probes {
    use crate::host::gui::mesh::{RELIGHT_MOST_ALBEDO, probe_coefficients, sh_irradiance};
    let probe_count = dark.count();
    let mut relit = vec![0.0f32; probe_count * 27];
    for (relight, falling, frames) in turns {
        for _ in 0..*frames {
            // (each patch's lookup weighed by the grid's moments as the card's is, ADR-950)
            let grid = crate::host::gui::mesh::Probes {
                sh: Arc::from(relit.clone()),
                relight: None,
                ..dark.clone()
            };
            let leaving: Vec<[f32; 3]> = relight
                .patches
                .iter()
                .zip(falling.iter())
                .map(|(patch, falling)| {
                    let centre = [patch[0], patch[1], patch[2]];
                    let normal = [patch[3], patch[4], patch[5]];
                    let got = sh_irradiance(
                        &probe_coefficients(&grid, centre, normal).unwrap_or([[0.0; 3]; 9]),
                        normal,
                    );
                    [0, 1, 2].map(|channel| {
                        let albedo = patch[6 + channel].clamp(0.0, RELIGHT_MOST_ALBEDO);
                        patch[9 + channel] + albedo * (falling[channel] + got[channel].max(0.0))
                    })
                })
                .collect();
            let mut next = vec![0.0f32; probe_count * 27];
            for probe in 0..probe_count {
                let entries = relight.offsets[probe] as usize..relight.offsets[probe + 1] as usize;
                for (patch, weights) in &relight.entries[entries] {
                    for coefficient in 0..9 {
                        for channel in 0..3 {
                            next[probe * 27 + coefficient * 3 + channel] +=
                                leaving[*patch as usize][channel] * weights[coefficient];
                        }
                    }
                }
            }
            relit = next;
        }
    }
    let summed: Vec<f32> = relit
        .iter()
        .zip(dark.sh.iter())
        .map(|(relit, game)| relit + game)
        .collect();
    crate::host::gui::mesh::Probes {
        sh: Arc::from(summed),
        relight: None,
        ..dark.clone()
    }
}

/// The nine basis values toward unit `way` times a share `share` of the sphere's 4π: the weights a
/// game's rays give a patch they met that way.
fn basis_weights(way: [f32; 3], share: f32) -> [f32; 9] {
    let [x, y, z] = way;
    [
        0.282_095,
        0.488_603 * y,
        0.488_603 * z,
        0.488_603 * x,
        1.092_548 * x * y,
        1.092_548 * y * z,
        0.315_392 * (3.0 * z * z - 1.0),
        1.092_548 * x * z,
        0.546_274 * (x * x - y * y),
    ]
    .map(|value| value * 4.0 * std::f32::consts::PI * share)
}

/// `drawn_on_every_gpu`, each scene painted `frames` times running before its picture is read:
/// what a scene that carries state from frame to frame (a relit grid, ADR-948) settles to.
fn drawn_after_frames_on_every_gpu(
    side: u32,
    meshes: &[(u32, &Arc<Mesh>)],
    scenes: &[Scene],
    frames: usize,
) -> Vec<(String, Vec<Vec<u8>>)> {
    let turns: Vec<(Scene, usize)> = scenes.iter().map(|scene| (scene.clone(), frames)).collect();
    drawn_in_turn_on_every_gpu(side, meshes, &turns)
}

/// Each scene of `turns` painted its count of frames running, one after another on the same
/// card (what one leaves on it the next finds), the picture read after each.
fn drawn_in_turn_on_every_gpu(
    side: u32,
    meshes: &[(u32, &Arc<Mesh>)],
    turns: &[(Scene, usize)],
) -> Vec<(String, Vec<Vec<u8>>)> {
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
    }
    let mut out = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        for (handle, mesh) in meshes {
            gpu.upload_mesh(*handle, mesh);
        }
        let pictures = turns
            .iter()
            .map(|(seen, frames)| {
                let seen = Arc::new(seen.clone());
                for _ in 0..*frames {
                    let mut renderer = Renderer::new(1.0, default_families(), 15.0);
                    renderer.set_bg(Some([0, 0, 0]));
                    gpu.paint(&[Op::Scene(seen.clone())], &mut renderer)
                        .expect("an offscreen frame is never skipped");
                }
                gpu.read_pixels()
            })
            .collect();
        out.push((name, pictures));
    }
    out
}

#[test]
fn a_probe_grid_relit_on_the_card_settles_to_every_bounce_worked_out_here_on_the_gpu() {
    // ADR-948: two probes half a metre over a grey floor, 6 m apart along x, the game's own grid
    // dark. One patch under the floor near the left probe faces down into a light from below,
    // which lights the floor's top not at all, and gives off a light of its own. The left
    // probe's rays saw that patch; the right probe's saw nothing. Relit on the card frame after
    // frame, each frame one bounce more, the floor draws as every bounce worked out here (the
    // series run to its end) and handed in as a plain grid, within a level, and brighter at its
    // left than unlit; and on its first frame already so: a grid made that frame does all its
    // settling at once, never drawn short of its bounces.
    use crate::host::gui::mesh::{Probes, Relight};
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    // (its reach down past the patch: the card holds a patch past the grid to its edge probes,
    // as the game's bake does, and `probe_coefficients` lights only inside the reach)
    let dark = Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0],
        ..grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |_| 0.0)
    };
    let colour = [3.0f32, 3.0, 3.0];
    let relight = Relight {
        patches: vec![[
            -3.0, -0.5, 0.0, 0.0, -1.0, 0.0, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1,
        ]]
        .into(),
        offsets: vec![0u32, 1, 1].into(),
        entries: vec![(0u32, basis_weights([0.0, -1.0, 0.0], 0.25))].into(),
    };
    let settled = relit_here(&dark, &relight, &[colour], 400);
    let relit = Probes {
        relight: Some(Arc::new(relight)),
        moments: None,
        ..dark.clone()
    };
    let lit_from_below = |probes: &Probes| {
        let mut scene = ambient_floor(side, 0.0);
        scene.lights = vec![Light::directional([0.0, 1.0, 0.0], colour)];
        scene.probes = Some(probes.clone());
        scene
    };
    let row = 32u32;
    let mut failures = Vec::new();
    let first_frame = drawn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[lit_from_below(&relit), lit_from_below(&settled)],
    );
    for (name, pictures) in drawn_after_frames_on_every_gpu(
        side,
        &[(1, &floor)],
        &[
            lit_from_below(&relit),
            lit_from_below(&settled),
            lit_from_below(&dark),
        ],
        60,
    ) {
        let across = |picture: &[u8]| -> Vec<i32> {
            (0..side)
                .map(|column| grey_at(picture, side, column, row))
                .collect()
        };
        let (seen, wanted, unlit) = (
            across(&pictures[0]),
            across(&pictures[1]),
            across(&pictures[2]),
        );
        eprintln!("{name}: relit {seen:?}\n  worked out {wanted:?}\n  unlit {unlit:?}");
        let off = seen
            .iter()
            .zip(&wanted)
            .map(|(seen, wanted)| (seen - wanted).abs())
            .max()
            .unwrap_or(0);
        if off > 1 || seen[2] - unlit[2] < 20 {
            failures.push(format!(
                "{name}: off by {off}; its left {} against unlit {}",
                seen[2], unlit[2]
            ));
        }
        if let Some((_, first)) = first_frame
            .iter()
            .find(|(first_name, _)| *first_name == name)
        {
            let (once, settled_first) = (across(&first[0]), across(&first[1]));
            let off = once
                .iter()
                .zip(&settled_first)
                .map(|(once, wanted)| (once - wanted).abs())
                .max()
                .unwrap_or(0);
            eprintln!("{name}: first frame {:?}", &once[..6]);
            if off > 1 {
                failures.push(format!(
                    "{name}: its first frame off the settled grid by {off}: its left {} first against {}",
                    once[2], settled_first[2]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_relit_grids_bounce_does_not_pass_a_thin_wall_its_moments_close_on_the_gpu() {
    // ADR-950: ADR-861's thin wall (the floor's plane, seen from above), a probe half a metre
    // under it and one over it, with their moments, the game's own grid dark. Under the wall a
    // patch faces down into a light from below, seen by the probe under; over the wall a patch
    // lies just above it facing up, seen by the probe over, lit by nothing but the grid. Relit on
    // the card, the top patch's lookup weighs the probe under by its moments as the drawn light
    // does, so the bounce does not pass the wall: the floor's top draws as every bounce worked
    // out here with the moments in every lookup, within a level, and darker than the same
    // relight with its patches' lookups blind to them
    use crate::host::gui::mesh::{Probes, Relight};
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let dark = walled_probes(0.0, 0.0);
    let colour = [40.0f32, 40.0, 40.0];
    let relight = Relight {
        patches: vec![
            [0.0, -0.3, 0.0, 0.0, -1.0, 0.0, 0.6, 0.6, 0.6, 0.0, 0.0, 0.0],
            [0.0, 0.05, 0.0, 0.0, 1.0, 0.0, 0.6, 0.6, 0.6, 0.0, 0.0, 0.0],
        ]
        .into(),
        offsets: vec![0u32, 1, 2].into(),
        entries: vec![
            (0u32, basis_weights([0.0, 1.0, 0.0], 0.25)),
            (1u32, basis_weights([0.0, -1.0, 0.0], 0.25)),
        ]
        .into(),
    };
    let falling = [colour, [0.0; 3]];
    let settled = relit_here(&dark, &relight, &falling, 400);
    // (the same bounces with every patch's lookup blind to the moments, the drawn light not)
    let blind = Probes {
        moments: dark.moments.clone(),
        ..relit_here(
            &Probes {
                moments: None,
                ..dark.clone()
            },
            &relight,
            &falling,
            400,
        )
    };
    let relit = Probes {
        relight: Some(Arc::new(relight)),
        ..dark.clone()
    };
    let lit_from_below = |probes: &Probes| {
        let mut scene = ambient_floor(side, 0.0);
        scene.lights = vec![Light::directional([0.0, 1.0, 0.0], colour)];
        scene.probes = Some(probes.clone());
        scene
    };
    let (wanted_top, blind_top) = (probed_floor(&settled, 0.0), probed_floor(&blind, 0.0));
    assert!(
        blind_top - wanted_top >= 5,
        "the wall's top: {wanted_top} with moments in every lookup, {blind_top} blind to them in the patches'"
    );
    let mut failures = Vec::new();
    for (name, pictures) in drawn_after_frames_on_every_gpu(
        side,
        &[(1, &floor)],
        &[lit_from_below(&relit), lit_from_below(&settled)],
        60,
    ) {
        let across = |picture: &[u8]| -> Vec<i32> {
            (0..side)
                .map(|column| grey_at(picture, side, column, 32))
                .collect()
        };
        let (seen, wanted) = (across(&pictures[0]), across(&pictures[1]));
        let off = seen
            .iter()
            .zip(&wanted)
            .map(|(seen, wanted)| (seen - wanted).abs())
            .max()
            .unwrap_or(0);
        eprintln!(
            "{name}: relit {} worked out {} (blind {blind_top}); across, off by at most {off}",
            seen[32], wanted[32]
        );
        if off > 1 {
            failures.push(format!(
                "{name}: off by {off}: the top {} against {}",
                seen[32], wanted[32]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ADR-948: a relight works only when there is work. A patch lit from below settles (60 frames:
// `relight_settle`'s at its albedo 0.6, after which nothing is relit), then the light is made
// half as strong: the grid is relit again, the floor drawn as the bounces worked out here for the
// new light, not kept at the old.
#[test]
fn a_light_changed_after_the_grid_settled_relights_it_on_the_gpu() {
    use crate::host::gui::mesh::{Probes, Relight};
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let dark = Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0],
        ..grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |_| 0.0)
    };
    let relight = Relight {
        patches: vec![[
            -3.0, -0.5, 0.0, 0.0, -1.0, 0.0, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1,
        ]]
        .into(),
        offsets: vec![0u32, 1, 1].into(),
        entries: vec![(0u32, basis_weights([0.0, -1.0, 0.0], 0.25))].into(),
    };
    let (strong, weak) = ([3.0f32, 3.0, 3.0], [1.5f32, 1.5, 1.5]);
    let settled_weak = relit_here(&dark, &relight, &[weak], 400);
    let settled_strong = relit_here(&dark, &relight, &[strong], 400);
    let relit = Probes {
        relight: Some(Arc::new(relight)),
        moments: None,
        ..dark.clone()
    };
    let lit_from_below = |probes: &Probes, colour: [f32; 3]| {
        let mut scene = ambient_floor(side, 0.0);
        scene.lights = vec![Light::directional([0.0, 1.0, 0.0], colour)];
        scene.probes = Some(probes.clone());
        scene
    };
    let row = 32u32;
    let mut failures = Vec::new();
    for (name, pictures) in drawn_in_turn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[
            (lit_from_below(&relit, strong), 80),
            (lit_from_below(&relit, weak), 80),
            (lit_from_below(&settled_strong, weak), 1),
            (lit_from_below(&settled_weak, weak), 1),
        ],
    ) {
        let left = |index: usize| grey_at(&pictures[index], side, 2, row);
        let (before, after, kept, wanted) = (left(0), left(1), left(2), left(3));
        eprintln!(
            "{name}: settled strong {before}, then weak {after}; the old grid kept {kept}, the new worked out {wanted}"
        );
        if (after - wanted).abs() > 1 || (kept - wanted).abs() < 3 {
            failures.push(format!(
                "{name}: weak {after} against {wanted} worked out (the old grid kept: {kept})"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ADR-907 and ADR-948: an accumulated still (and a cut) drops the relit grid the frames before
// it kept, as it drops the temporal history, and settles it whole from the lights as they are.
// Kept, the still went on from wherever the slices had reached, so a still taken cold under load,
// with fewer frames drawn on the way to it, was another picture each time (womanblend's
// same-still check, 2026-12-13: five stills, five pictures, at most a level apart)
#[test]
fn an_accumulated_still_is_the_same_picture_however_its_relit_grid_was_reached_on_the_gpu() {
    use crate::host::gui::mesh::{Probes, Relight};
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let dark = Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0],
        ..grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |_| 0.0)
    };
    let relight = Relight {
        patches: vec![[
            -3.0, -0.5, 0.0, 0.0, -1.0, 0.0, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1,
        ]]
        .into(),
        offsets: vec![0u32, 1, 1].into(),
        entries: vec![(0u32, basis_weights([0.0, -1.0, 0.0], 0.25))].into(),
    };
    let relit = Probes {
        relight: Some(Arc::new(relight)),
        moments: None,
        ..dark
    };
    let lit_from_below = |colour: [f32; 3], accumulate: u32| {
        let mut scene = ambient_floor(side, 0.0);
        scene.lights = vec![Light::directional([0.0, 1.0, 0.0], colour)];
        scene.probes = Some(relit.clone());
        scene.accumulate = accumulate;
        scene
    };
    let (strong, weak) = ([3.0f32, 3.0, 3.0], [1.5f32, 1.5, 1.5]);
    // (settled under the strong light, then two frames into settling under the weak one, then
    // the still; and the same still drawn first)
    let reached = drawn_in_turn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[
            (lit_from_below(strong, 1), 80),
            (lit_from_below(weak, 1), 2),
            (lit_from_below(weak, 4), 1),
        ],
    );
    let first = drawn_in_turn_on_every_gpu(side, &[(1, &floor)], &[(lit_from_below(weak, 4), 1)]);
    let mut failures = Vec::new();
    for ((name, pictures), (_, alone)) in reached.iter().zip(&first) {
        let (still, wanted) = (&pictures[2], &alone[0]);
        let differing = still.iter().zip(wanted).filter(|(a, b)| a != b).count();
        eprintln!(
            "{name}: the still after frames against the still drawn first: {differing} bytes differ (left {} against {})",
            grey_at(still, side, 2, 32),
            grey_at(wanted, side, 2, 32)
        );
        if differing > 0 {
            failures.push(format!("{name}: {differing} bytes differ"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ADR-948: a relit grid is the scene's whatever size the scene is drawn at. A film draws its
// frames as the live loop does (`:temporal` at half size) and its stills whole (`:accumulate`,
// ADR-869): the target made again for the other size kept the grid, so the still and the frame
// after it show the bounces settled, as the same grid handed in settled does, not the grid
// begun again from none (womanblend's lag films, 2026-12-12: a still 6% darker than its room).
#[test]
fn a_relit_grid_goes_on_when_its_scene_is_drawn_at_another_size_on_the_gpu() {
    use crate::host::gui::mesh::{Probes, Relight};
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let dark = Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0],
        ..grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |_| 0.0)
    };
    let relight = Relight {
        patches: vec![[
            -3.0, -0.5, 0.0, 0.0, -1.0, 0.0, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1,
        ]]
        .into(),
        offsets: vec![0u32, 1, 1].into(),
        entries: vec![(0u32, basis_weights([0.0, -1.0, 0.0], 0.25))].into(),
    };
    let colour = [3.0f32, 3.0, 3.0];
    let settled = relit_here(&dark, &relight, &[colour], 400);
    let relit = Probes {
        relight: Some(Arc::new(relight)),
        moments: None,
        ..dark.clone()
    };
    let drawn = |probes: &Probes, still: bool| {
        let mut scene = ambient_floor(side, 0.0);
        scene.lights = vec![Light::directional([0.0, 1.0, 0.0], colour)];
        scene.probes = Some(probes.clone());
        scene.temporal = true;
        scene.temporal_scale = 0.5;
        if still {
            scene.accumulate = 16;
        }
        scene
    };
    let row = 32u32;
    let mut failures = Vec::new();
    let wanted = drawn_in_turn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[
            (drawn(&settled, false), 60),
            (drawn(&settled, true), 1),
            (drawn(&settled, false), 60),
        ],
    );
    for (name, pictures) in drawn_in_turn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[
            (drawn(&relit, false), 60),
            (drawn(&relit, true), 1),
            (drawn(&relit, false), 60),
        ],
    ) {
        let Some((_, wanted)) = wanted.iter().find(|(wanted_name, _)| *wanted_name == name) else {
            continue;
        };
        for (index, label) in ["live", "still", "live again"].iter().enumerate() {
            let (seen, worked_out) = (
                grey_at(&pictures[index], side, 2, row),
                grey_at(&wanted[index], side, 2, row),
            );
            eprintln!("{name}: {label} {seen}, settled handed in {worked_out}");
            if (seen - worked_out).abs() > 1 {
                failures.push(format!(
                    "{name}: {label} {seen} against {worked_out} settled handed in"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_new_bake_of_the_same_room_goes_on_from_the_bounces_the_card_has_on_the_gpu() {
    // ADR-948: a game bakes its room again (a minute's sky: its patches' own light changed, the
    // patches and rays as many). The card writes it over the last in place and keeps its relit
    // grid: one frame after, the floor is the old bake's bounces taken one step on by the new,
    // worked out here, not the new bake's settled at once as a grid made anew draws its first
    // frame (the relit grid goes on from what it had; a new grid has nothing to go on from).
    use crate::host::gui::mesh::{Probes, Relight};
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let dark = Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 1.0, 4.0],
        ..grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |_| 0.0)
    };
    let colour = [3.0f32, 3.0, 3.0];
    let room = |own: f32| Relight {
        patches: vec![[
            -3.0, -0.5, 0.0, 0.0, -1.0, 0.0, 0.6, 0.5, 0.4, own, own, own,
        ]]
        .into(),
        offsets: vec![0u32, 1, 1].into(),
        entries: vec![(0u32, basis_weights([0.0, -1.0, 0.0], 0.25))].into(),
    };
    let (before, after) = (room(0.3), room(0.6));
    // (the card's own course: 60 frames of the old bake, then one of the new, going on from it)
    let settled = relit_here_in_turn(&dark, &[(&before, &[colour], 60), (&after, &[colour], 1)]);
    let lit_from_below = |probes: Probes| {
        let mut scene = ambient_floor(side, 0.0);
        scene.lights = vec![Light::directional([0.0, 1.0, 0.0], colour)];
        scene.probes = Some(probes);
        scene
    };
    let relit = |relight: Relight| Probes {
        relight: Some(Arc::new(relight)),
        moments: None,
        ..dark.clone()
    };
    let row = 32u32;
    let mut failures = Vec::new();
    for (name, pictures) in drawn_in_turn_on_every_gpu(
        side,
        &[(1, &floor)],
        &[
            (lit_from_below(relit(before)), 60),
            (lit_from_below(relit(after.clone())), 1),
            (lit_from_below(settled), 1),
            (lit_from_below(relit(after)), 1),
        ],
    ) {
        let left = |index: usize| grey_at(&pictures[index], side, 2, row);
        let (old, next, wanted, fresh) = (left(0), left(1), left(2), left(3));
        eprintln!(
            "{name}: settled on the old bake {old}, a frame on the new {next}, worked out here \
             {wanted}, a fresh grid's first frame {fresh}"
        );
        if (next - wanted).abs() > 1 || (fresh - wanted).abs() < 3 {
            failures.push(format!(
                "{name}: a frame on the new bake {next}, worked out here {wanted}, a fresh first frame {fresh}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_white_room_relit_on_the_card_settles_and_does_not_grow_on_the_gpu() {
    // ADR-948: a probe walled in by six white patches (albedo 1, held under
    // `RELIGHT_MOST_ALBEDO`), each giving off a light of its own, its rays seeing a sixth of the
    // sphere each: every bounce feeds the next, the series' limit 1 / (1 − 0.95) of its own
    // light. Relit on the card it settles there, the floor the same at 480 frames as at 960 and as
    // the limit worked out here, not growing without end (a bounce is a sweep of the four slices,
    // four frames; past `relight_settle`'s 544 the relight stops, and the grid keeps its light).
    use crate::host::gui::mesh::{Probes, Relight};
    let side = 64u32;
    let floor = Arc::new(square(0.0, 4.0));
    let dark = Probes {
        reach: [-4.0, -1.0, -4.0, 4.0, 2.0, 4.0],
        ..grey_probes([-3.0, 0.5, 0.0], [6.0, 1.0, 1.0], [2, 1, 1], |_| 0.0)
    };
    let own = 0.004f32;
    let probe = [-3.0f32, 0.5, 0.0];
    let ways: [[f32; 3]; 6] = [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
    ];
    let patches: Vec<[f32; 12]> = ways
        .iter()
        .map(|way| {
            [
                probe[0] + way[0],
                probe[1] + way[1],
                probe[2] + way[2],
                -way[0],
                -way[1],
                -way[2],
                1.0,
                1.0,
                1.0,
                own,
                own,
                own,
            ]
        })
        .collect();
    let relight = Relight {
        patches: patches.into(),
        offsets: vec![0u32, 6, 6].into(),
        entries: ways
            .iter()
            .enumerate()
            .map(|(index, way)| (index as u32, basis_weights(*way, 1.0 / 6.0)))
            .collect(),
    };
    let limit = relit_here(&dark, &relight, &[[0.0; 3]; 6], 2000);
    let early = relit_here(&dark, &relight, &[[0.0; 3]; 6], 10);
    let relit = Probes {
        relight: Some(Arc::new(relight)),
        moments: None,
        ..dark.clone()
    };
    let lit = |probes: &Probes| {
        let mut scene = ambient_floor(side, 0.0);
        scene.probes = Some(probes.clone());
        scene
    };
    let row = 32u32;
    let mut failures = Vec::new();
    let at_left = |pictures: &[Vec<u8>], index: usize| grey_at(&pictures[index], side, 4, row);
    let longer = drawn_after_frames_on_every_gpu(side, &[(1, &floor)], &[lit(&relit)], 960);
    for (name, pictures) in drawn_after_frames_on_every_gpu(
        side,
        &[(1, &floor)],
        &[lit(&relit), lit(&limit), lit(&early)],
        480,
    ) {
        let (settled, wanted, early) = (
            at_left(&pictures, 0),
            at_left(&pictures, 1),
            at_left(&pictures, 2),
        );
        let later = longer
            .iter()
            .find(|(longer_name, _)| *longer_name == name)
            .map(|(_, pictures)| at_left(pictures, 0));
        eprintln!(
            "{name}: 480 frames {settled}, 960 {later:?}, the limit {wanted}, ten bounces {early}"
        );
        if (settled - wanted).abs() > 1
            || later.is_some_and(|later| (later - settled).abs() > 1)
            || wanted - early < 10
        {
            failures.push(format!(
                "{name}: 480 frames {settled}, 960 {later:?}, the limit {wanted}, ten bounces {early}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ADR-951: Delta Mush over the skinned surface, on a tube with a cage of its own (each ring vertex
// a base point, a vertex at each base edge's middle its edge point, drawn by no triangle: so the
// relax after it, which works along the triangles' rings, never moves an edge point, and each is
// where Delta Mush put it). Bent 90° on blended matrices, each edge point lies where a fit made here
// on the CPU puts it: the same field smoothed over the cage, its turn found by Horn's quaternion
// method (not the kernel's iteration), trusted by its quality. A rigid motion is drawn the same with
// it or without, and `:mush-joints` of 0 leaves the skin as its bones put it.
#[test]
fn delta_mush_places_a_bent_tube_as_its_fit_on_the_gpu() {
    // (it draws pressed skin, and a frame that does serves whatever read-back is asked for that
    // draw (ADR-841, ADR-847, ADR-848): it takes its turn even if it asks for none)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use crate::host::gui::mesh::Contact;
    use crate::host::gui::scene_posed;
    let (rings, sides) = (25usize, 16usize);
    let radius = 0.1f32;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut joints = Vec::new();
    let mut weights = Vec::new();
    let mut parents = Vec::new();
    let mut shares = Vec::new();
    // (a blend over the tube's middle third, as a joint's skin is weighted)
    let upper = |y: f32| ((y + 0.2) / 0.4).clamp(0.0, 1.0);
    let mut vertex = |position: [f32; 3], normal: [f32; 3], cage: ([f32; 4], [f32; 4])| {
        positions.extend_from_slice(&position);
        normals.extend_from_slice(&normal);
        joints.extend_from_slice(&[0u8, 1, 0, 0]);
        let share = upper(position[1]);
        weights.extend_from_slice(&[1.0 - share, share, 0.0, 0.0]);
        parents.extend_from_slice(&cage.0);
        shares.extend_from_slice(&cage.1);
    };
    let at = |ring: usize, around: usize| {
        let y = ring as f32 / (rings - 1) as f32 * 1.2 - 0.6;
        let angle = around as f32 / sides as f32 * std::f32::consts::TAU;
        (
            [radius * angle.cos(), y, radius * angle.sin()],
            [angle.cos(), 0.0, angle.sin()],
        )
    };
    let base = |ring: usize, around: usize| (ring * sides + around % sides) as f32;
    for ring in 0..rings {
        for around in 0..sides {
            let (position, normal) = at(ring, around);
            vertex(
                position,
                normal,
                ([base(ring, around), 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]),
            );
        }
    }
    // (the edge points: around each ring, and along the tube; drawn by no triangle)
    let middle_of = |a: ([f32; 3], [f32; 3]), b: ([f32; 3], [f32; 3])| {
        (
            [0, 1, 2].map(|axis| (a.0[axis] + b.0[axis]) / 2.0),
            [0, 1, 2].map(|axis| (a.1[axis] + b.1[axis]) / 2.0),
        )
    };
    for ring in 0..rings {
        for around in 0..sides {
            let (position, normal) = middle_of(at(ring, around), at(ring, around + 1));
            vertex(
                position,
                normal,
                (
                    [base(ring, around), base(ring, around + 1), 0.0, 0.0],
                    [0.5, 0.5, 0.0, 0.0],
                ),
            );
            if ring + 1 < rings {
                let (position, normal) = middle_of(at(ring, around), at(ring + 1, around));
                vertex(
                    position,
                    normal,
                    (
                        [base(ring, around), base(ring + 1, around), 0.0, 0.0],
                        [0.5, 0.5, 0.0, 0.0],
                    ),
                );
            }
        }
    }
    let count = positions.len() / 3;
    let mut indices: Vec<u32> = Vec::new();
    for ring in 0..rings - 1 {
        for around in 0..sides {
            let a = (ring * sides + around) as u32;
            let b = (ring * sides + (around + 1) % sides) as u32;
            let (c, d) = (a + sides as u32, b + sides as u32);
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    let tube = |joint_strengths: &[f32]| {
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&positions),
                normals: bytes_of(&normals),
                joints: joints.clone(),
                weights: bytes_of(&weights),
                indices: indices
                    .iter()
                    .flat_map(|index| index.to_le_bytes())
                    .collect(),
                indices_wide: true,
                softness: bytes_of(&vec![1.0; count]),
                cage_parents: bytes_of(&parents),
                cage_shares: bytes_of(&shares),
                mush_joints: bytes_of(joint_strengths),
                ..MeshParts::default()
            })
            .expect("a tube with a cage"),
        )
    };
    let identity: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    // (the upper bone turned 90° about z through the joint; for the rigid case both turned 40° and
    // moved)
    let bent: [f32; 16] = [
        0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let (sine, cosine) = 40f32.to_radians().sin_cos();
    let moved: [f32; 16] = [
        cosine, sine, 0.0, 0.0, -sine, cosine, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.3, -0.1, 0.2, 1.0,
    ];
    let shot = |mesh: u32, palette: [[f32; 16]; 2], mush: u32| {
        let mut scene = self::scene();
        scene.w = 32.0;
        scene.h = 32.0;
        scene.palettes = vec![Arc::from(&palette.concat()[..])];
        scene.draws = vec![Draw {
            loose: None,
            mesh,
            model: identity,
            palette: Some(0),
            morphs: vec![],
            material: Material {
                deform: true,
                mush,
                double_sided: true,
                ..Material::default()
            },
        }];
        // (a contact far off, so the tube is posed by the contact passes and presses nothing)
        scene.contacts = vec![Contact::Sphere {
            centre: [0.0, 0.0, 50.0],
            radius: 0.1,
        }];
        scene
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    // (one window for every shot: each window compiles every pipeline)
    let posed = |gpu: &mut GpuWindow, scene: &Scene| -> Option<Vec<f32>> {
        scene_posed::request(0);
        for _ in 0..8 {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            std::thread::sleep(std::time::Duration::from_millis(20));
            if let Some(sample) = scene_posed::latest()
                && scene_posed::requested().is_none()
            {
                return Some(sample.positions);
            }
        }
        None
    };
    // the fit made on the CPU, in f64: each vertex skinned by its blended matrices, each base point's
    // field from its own vertex (base point b is vertex b), smoothed `steps` times over the cage's
    // edges (from the edge points), each vertex placed by its parents' blend; with how far its
    // trusted fit moved it
    let base_points = rings * sides;
    let reference = |palette: [[f32; 16]; 2], steps: usize| -> Vec<([f64; 3], f64)> {
        let skinned = |vertex: usize| -> [f64; 3] {
            let p = [0, 1, 2].map(|axis| f64::from(positions[vertex * 3 + axis]));
            let mut out = [0.0; 3];
            for (joint, matrix) in palette.iter().enumerate() {
                let weight = f64::from(weights[vertex * 4 + joint]);
                for row in 0..3 {
                    let m = |column: usize| f64::from(matrix[column * 4 + row]);
                    out[row] += weight * (m(0) * p[0] + m(1) * p[1] + m(2) * p[2] + m(3));
                }
            }
            out
        };
        let rest = |vertex: usize| [0, 1, 2].map(|axis| f64::from(positions[vertex * 3 + axis]));
        let mut neighbours = vec![Vec::new(); base_points];
        for vertex in base_points..count {
            let (a, b) = (
                parents[vertex * 4] as usize,
                parents[vertex * 4 + 1] as usize,
            );
            neighbours[a].push(b);
            neighbours[b].push(a);
        }
        let smooth = |mut field: Vec<Vec<f64>>| {
            for _ in 0..steps {
                field = (0..base_points)
                    .map(|point| {
                        let near = &neighbours[point];
                        (0..field[point].len())
                            .map(|slot| {
                                let mean =
                                    near.iter().map(|&other| field[other][slot]).sum::<f64>()
                                        / near.len() as f64;
                                0.5 * field[point][slot] + 0.5 * mean
                            })
                            .collect()
                    })
                    .collect();
            }
            field
        };
        let posed_field = smooth(
            (0..base_points)
                .map(|point| {
                    let (x, u) = (skinned(point), rest(point));
                    let mut values: Vec<f64> =
                        (0..9).map(|slot| x[slot / 3] * u[slot % 3]).collect();
                    values.extend_from_slice(&x);
                    values.push(x.iter().map(|value| value * value).sum());
                    values
                })
                .collect(),
        );
        let rest_field = smooth(
            (0..base_points)
                .map(|point| {
                    let u = rest(point);
                    vec![u[0], u[1], u[2], u.iter().map(|value| value * value).sum()]
                })
                .collect(),
        );
        (0..count)
            .map(|vertex| {
                let blend = |field: &Vec<Vec<f64>>, slot: usize| {
                    (0..4)
                        .map(|k| {
                            f64::from(shares[vertex * 4 + k])
                                * field[parents[vertex * 4 + k] as usize][slot]
                        })
                        .sum::<f64>()
                };
                let mean_x = [9, 10, 11].map(|slot| blend(&posed_field, slot));
                let mean_u = [0, 1, 2].map(|slot| blend(&rest_field, slot));
                // (S[a][b] = Σ (u − mean u)_a (x − mean x)_b, Horn's, from source to target)
                let s = |a: usize, b: usize| blend(&posed_field, b * 3 + a) - mean_x[b] * mean_u[a];
                let n = [
                    [
                        s(0, 0) + s(1, 1) + s(2, 2),
                        s(1, 2) - s(2, 1),
                        s(2, 0) - s(0, 2),
                        s(0, 1) - s(1, 0),
                    ],
                    [
                        s(1, 2) - s(2, 1),
                        s(0, 0) - s(1, 1) - s(2, 2),
                        s(0, 1) + s(1, 0),
                        s(2, 0) + s(0, 2),
                    ],
                    [
                        s(2, 0) - s(0, 2),
                        s(0, 1) + s(1, 0),
                        -s(0, 0) + s(1, 1) - s(2, 2),
                        s(1, 2) + s(2, 1),
                    ],
                    [
                        s(0, 1) - s(1, 0),
                        s(2, 0) + s(0, 2),
                        s(1, 2) + s(2, 1),
                        -s(0, 0) - s(1, 1) + s(2, 2),
                    ],
                ];
                // (its largest eigenvector by power iteration, shifted so every eigenvalue is positive)
                let shift: f64 = n
                    .iter()
                    .flatten()
                    .map(|value| value * value)
                    .sum::<f64>()
                    .sqrt();
                let mut q = [1.0, 0.0, 0.0, 0.0];
                for _ in 0..2000 {
                    let next: Vec<f64> = (0..4)
                        .map(|row| {
                            (0..4).map(|column| n[row][column] * q[column]).sum::<f64>()
                                + shift * q[row]
                        })
                        .collect();
                    let length = next.iter().map(|value| value * value).sum::<f64>().sqrt();
                    q = [0, 1, 2, 3].map(|slot| next[slot] / length);
                }
                let largest: f64 = (0..4)
                    .map(|row| {
                        q[row] * (0..4).map(|column| n[row][column] * q[column]).sum::<f64>()
                    })
                    .sum();
                let [w, x, y, z] = q;
                let turn = [
                    [
                        1.0 - 2.0 * (y * y + z * z),
                        2.0 * (x * y - w * z),
                        2.0 * (x * z + w * y),
                    ],
                    [
                        2.0 * (x * y + w * z),
                        1.0 - 2.0 * (x * x + z * z),
                        2.0 * (y * z - w * x),
                    ],
                    [
                        2.0 * (x * z - w * y),
                        2.0 * (y * z + w * x),
                        1.0 - 2.0 * (x * x + y * y),
                    ],
                ];
                let posed_spread =
                    blend(&posed_field, 12) - mean_x.iter().map(|value| value * value).sum::<f64>();
                let rest_spread =
                    blend(&rest_field, 3) - mean_u.iter().map(|value| value * value).sum::<f64>();
                let quality = largest / (posed_spread * rest_spread).max(1e-30).sqrt();
                let ramp = ((quality - 0.85) / 0.1).clamp(0.0, 1.0);
                let trust = ramp * ramp * (3.0 - 2.0 * ramp);
                let (u, bones) = (rest(vertex), skinned(vertex));
                let fitted: [f64; 3] = [0, 1, 2].map(|row| {
                    (0..3)
                        .map(|column| turn[row][column] * (u[column] - mean_u[column]))
                        .sum::<f64>()
                        + mean_x[row]
                });
                let moved = (0..3)
                    .map(|axis| (fitted[axis] - bones[axis]).powi(2))
                    .sum::<f64>()
                    .sqrt()
                    * trust;
                (
                    [0, 1, 2].map(|axis| bones[axis] + trust * (fitted[axis] - bones[axis])),
                    moved,
                )
            })
            .collect()
    };
    let apart = |a: &[f32], b: &[f32]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max)
    };
    // (mesh 1 wholly mushed, mesh 2 with `:mush-joints` of 0)
    let whole = tube(&[]);
    let unmushed = tube(&[0.0, 0.0]);
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, 32, 32) else {
            continue;
        };
        gpu.upload_mesh(1, &whole);
        gpu.upload_mesh(2, &unmushed);
        let (Some(blended), Some(mushed), Some(rigid), Some(rigid_mushed), Some(held)) = (
            posed(&mut gpu, &shot(1, [identity, bent], 0)),
            posed(&mut gpu, &shot(1, [identity, bent], 10)),
            posed(&mut gpu, &shot(1, [moved, moved], 0)),
            posed(&mut gpu, &shot(1, [moved, moved], 10)),
            posed(&mut gpu, &shot(2, [identity, bent], 10)),
        ) else {
            failures.push(format!("{name}: never read back"));
            continue;
        };
        // (the edge points, which the relax never moves: each where the CPU's fit puts it)
        let wanted = reference([identity, bent], 10);
        let off = (base_points..count)
            .map(|vertex| {
                (0..3)
                    .map(|axis| {
                        (f64::from(mushed[vertex * 3 + axis]) - wanted[vertex].0[axis]).powi(2)
                    })
                    .sum::<f64>()
                    .sqrt()
            })
            .fold(0.0f64, f64::max);
        let most_moved = wanted[base_points..]
            .iter()
            .map(|(_, moved)| *moved)
            .fold(0.0f64, f64::max);
        eprintln!(
            "{name}: the bent tube's edge points {:.3} mm at most from the CPU's fit, which moves them {:.1} mm at most; rigid {:.6}, strength 0 {:.6}",
            off * 1000.0,
            most_moved * 1000.0,
            apart(&rigid, &rigid_mushed),
            apart(&blended, &held)
        );
        if most_moved < 0.003 {
            failures.push(format!(
                "{name}: the fit moves the bend's skin too little to judge ({most_moved})"
            ));
        }
        if off > 0.0005 {
            failures.push(format!(
                "{name}: Delta Mush placed an edge point {off} m from the CPU's fit"
            ));
        }
        if apart(&rigid, &rigid_mushed) > 1.0e-4 {
            failures.push(format!("{name}: a rigid motion moved under Delta Mush"));
        }
        if apart(&blended, &held) > 1.0e-6 {
            failures.push(format!("{name}: strength 0 moved the skin"));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// b3d's `cord_solved` (`b3d/native/src/cords.rs`) in f32, ends carried or sewn as given: what the
/// GPU's solve is held to (ADR-955).
fn cord_reference(
    begun: &[[f32; 3]],
    near: &[Vec<[f32; 6]>],
    passes: u32,
    pull: f32,
    step: f32,
    radius: f32,
    tries: u32,
) -> Vec<[f32; 3]> {
    let add = |a: [f32; 3], b: [f32; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
    let subtract = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let scale = |a: [f32; 3], factor: f32| [a[0] * factor, a[1] * factor, a[2] * factor];
    let length = |a: [f32; 3]| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let out_of_skin = |mut point: [f32; 3], candidates: &[[f32; 6]]| {
        if candidates.is_empty() {
            return point;
        }
        for _ in 0..tries {
            let place = |vertex: &[f32; 6]| [vertex[0], vertex[1], vertex[2]];
            let nearest = candidates.iter().fold(candidates[0], |best, vertex| {
                if length(subtract(point, place(vertex))) < length(subtract(point, place(&best))) {
                    *vertex
                } else {
                    best
                }
            });
            let normal = [nearest[3], nearest[4], nearest[5]];
            let depth = radius - dot(subtract(point, place(&nearest)), normal);
            if depth <= 1.0e-7 {
                return point;
            }
            point = add(point, scale(normal, depth));
        }
        point
    };
    let last = begun.len() - 1;
    let mut points = begun.to_vec();
    for _ in 0..passes {
        points[0] = begun[0];
        points[last] = begun[last];
        for k in 1..last {
            let point = points[k];
            let toward = subtract(scale(add(points[k - 1], points[k + 1]), 0.5), point);
            let distance = length(toward);
            if distance < 1.0e-9 {
                continue;
            }
            let moved = (pull * distance).min(step);
            points[k] = add(point, scale(toward, moved / distance));
        }
        for k in 0..=last {
            points[k] = out_of_skin(points[k], &near[k]);
        }
        for k in 1..last.saturating_sub(1) {
            let (a, b) = (points[k], points[k + 1]);
            let middle = scale(add(a, b), 0.5);
            let both: Vec<[f32; 6]> = near[k].iter().chain(&near[k + 1]).copied().collect();
            let moved = subtract(out_of_skin(middle, &both), middle);
            points[k] = add(a, moved);
            points[k + 1] = add(b, moved);
        }
    }
    points
}

#[test]
fn a_cord_is_solved_on_the_gpu_against_the_posed_skin() {
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // ADR-955: a pressed dome facing -z, z 0.5 at its middle and curving away (so each vertex is a
    // half-space of its own and the wrong nearest one shows), a cord of nine points lying 2 cm
    // inside it, each kept out of its nearest 200 vertices (more than the solve's 64 searchers), with
    // one end sewn to a vertex of the dome; solved, every point is cleared out of the dome by
    // the cord's radius and pulled taut, as b3d's solve does. Its bones are read through a pressed
    // pointer mesh on the cord's palette, a vertex at each joint's rest head: posed again after the
    // solve, each lies where the solve put its point.
    use crate::host::gui::mesh::{Cord, CordEnd};
    use crate::host::gui::scene_posed;
    let side = 64u32;
    let cells = 24usize;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    for row in 0..=cells {
        for column in 0..=cells {
            let x = column as f32 / cells as f32 - 0.5;
            let y = row as f32 / cells as f32 - 0.5;
            positions.extend_from_slice(&[x, y, 0.5 + 0.3 * (x * x + y * y)]);
            let size = (0.36 * (x * x + y * y) + 1.0).sqrt();
            normals.extend_from_slice(&[0.6 * x / size, 0.6 * y / size, -1.0 / size]);
        }
    }
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let corner = (row * (cells + 1) + column) as u32;
            let next = corner + (cells + 1) as u32;
            indices.extend_from_slice(&[corner, corner + 1, next, corner + 1, next + 1, next]);
        }
    }
    let skin_count = (cells + 1) * (cells + 1);
    let skin = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&positions),
            normals: bytes_of(&normals),
            indices: indices
                .iter()
                .flat_map(|index| index.to_le_bytes())
                .collect(),
            indices_wide: true,
            softness: bytes_of(&vec![0.0; skin_count]),
            ..MeshParts::default()
        })
        .expect("a slab"),
    );
    let points = 9usize;
    let bones = points - 1;
    let rest: Vec<[f32; 3]> = (0..points)
        .map(|k| {
            [
                -0.2 + 0.4 * k as f32 / bones as f32,
                0.03 * (k as f32 - 4.0).abs(),
                0.52,
            ]
        })
        .collect();
    // (the pointer mesh: vertex k at point k, on joint k, the last on the last joint)
    let pointer = Arc::new(
        Mesh::from_parts(MeshParts {
            positions: bytes_of(&rest.iter().flatten().copied().collect::<Vec<_>>()),
            normals: bytes_of(&[0.0, 0.0, -1.0].repeat(points)),
            joints: (0..points)
                .flat_map(|k| [k.min(bones - 1) as u8, 0, 0, 0])
                .collect(),
            weights: bytes_of(&[1.0, 0.0, 0.0, 0.0].repeat(points)),
            softness: bytes_of(&vec![0.0; points]),
            ..MeshParts::default()
        })
        .expect("a pointer mesh"),
    );
    // each point's dome vertices: the nearest 200 by place
    let slab_vertex = |vertex: usize| -> [f32; 6] {
        [
            positions[vertex * 3],
            positions[vertex * 3 + 1],
            positions[vertex * 3 + 2],
            normals[vertex * 3],
            normals[vertex * 3 + 1],
            normals[vertex * 3 + 2],
        ]
    };
    let near: Vec<Vec<u32>> = rest
        .iter()
        .map(|point| {
            let mut by_gap: Vec<(f32, u32)> = (0..skin_count)
                .map(|vertex| {
                    let place = slab_vertex(vertex);
                    let gap = (place[0] - point[0]).powi(2) + (place[1] - point[1]).powi(2);
                    (gap, vertex as u32)
                })
                .collect();
            by_gap.sort_by(|a, b| a.0.total_cmp(&b.0));
            by_gap.iter().take(200).map(|&(_, vertex)| vertex).collect()
        })
        .collect();
    let sewn_vertex = near[0][0];
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0f32,
    ];
    let translated = |by: [f32; 3]| {
        let mut matrix = identity;
        matrix[12] = by[0];
        matrix[13] = by[1];
        matrix[14] = by[2];
        matrix
    };
    let (passes, pull, step, radius, tries) = (12u32, 0.5f32, 0.01f32, 0.0022f32, 4u32);
    let cord = Cord {
        palette: 1,
        joints: (0..bones as u32).collect(),
        inverse_binds: rest[..bones]
            .iter()
            .map(|head| translated([-head[0], -head[1], -head[2]]))
            .collect(),
        rotations: vec![[0.0, 0.0, 0.0, 1.0]; bones],
        rest: rest.clone(),
        skins: vec![std::array::from_fn(|slot| (0, if slot == 0 { 1.0 } else { 0.0 })); points],
        carried_by: 0,
        ends: [
            Some(CordEnd {
                draw: 0,
                vertices: [sewn_vertex, sewn_vertex, sewn_vertex],
                weights: [1.0, 0.0, 0.0],
                offset: [0.0, 0.0, -0.001],
            }),
            None,
        ],
        skin: 0,
        near: near.clone(),
        passes,
        pull,
        step,
        radius,
        tries,
    };
    let mut begun = rest.clone();
    let sewn = slab_vertex(sewn_vertex as usize);
    begun[0] = [sewn[0], sewn[1], sewn[2] - 0.001];
    let expected = cord_reference(
        &begun,
        &near
            .iter()
            .map(|list| {
                list.iter()
                    .map(|&vertex| slab_vertex(vertex as usize))
                    .collect()
            })
            .collect::<Vec<_>>(),
        passes,
        pull,
        step,
        radius,
        tries,
    );
    let mut scene = self::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.palettes = vec![
        Arc::from(identity.to_vec()),
        Arc::from(identity.repeat(bones)),
    ];
    let pressed = Material {
        deform: true,
        double_sided: true,
        ..Material::default()
    };
    scene.draws = vec![
        Draw {
            loose: None,
            mesh: 1,
            model: identity,
            palette: None,
            morphs: vec![],
            material: pressed.clone(),
        },
        Draw {
            loose: None,
            mesh: 2,
            model: identity,
            palette: Some(1),
            morphs: vec![],
            material: pressed,
        },
    ];
    scene.cords = vec![cord];
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let mut failures = Vec::new();
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &skin);
        gpu.upload_mesh(2, &pointer);
        scene_posed::request(1);
        let sample = (0..8).find_map(|_| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            std::thread::sleep(std::time::Duration::from_millis(20));
            scene_posed::latest()
                .filter(|sample| sample.draw == 1 && scene_posed::requested().is_none())
        });
        let Some(sample) = sample else {
            failures.push(format!("{name}: the pointer mesh was never read back"));
            continue;
        };
        let worst = (0..bones)
            .map(|k| {
                (0..3)
                    .map(|axis| (sample.positions[k * 3 + axis] - expected[k][axis]).abs())
                    .fold(0.0f32, f32::max)
            })
            .fold(0.0f32, f32::max);
        eprintln!(
            "{name}: the cord's first point at {:?}, its middle at z {:.5} (b3d's {:.5}), the worst {worst:e} m from b3d's solve",
            &sample.positions[0..3],
            sample.positions[4 * 3 + 2],
            expected[4][2]
        );
        if worst > 1.0e-5 {
            failures.push(format!(
                "{name}: the GPU's cord is {worst} m from b3d's solve (points {:?}, b3d's {:?})",
                sample.positions.chunks(3).take(bones).collect::<Vec<_>>(),
                &expected[..bones]
            ));
        }
        // (and gui/posed's palettes, ADR-954: the cord's bones as solved, each carrying its joint's
        // rest head to its point)
        match gpu.posed(&scene, &[1]) {
            Ok(posed) => {
                let palette = &posed.palettes[1];
                let worst = (0..bones)
                    .map(|k| {
                        let matrix = &palette[k * 16..k * 16 + 16];
                        let head = rest[k];
                        (0..3)
                            .map(|axis| {
                                let carried = matrix[axis] * head[0]
                                    + matrix[4 + axis] * head[1]
                                    + matrix[8 + axis] * head[2]
                                    + matrix[12 + axis];
                                (carried - expected[k][axis]).abs()
                            })
                            .fold(0.0f32, f32::max)
                    })
                    .fold(0.0f32, f32::max);
                if worst > 1.0e-5 {
                    failures.push(format!(
                        "{name}: gui/posed's cord bones carry their heads {worst} m from b3d's solve"
                    ));
                }
            }
            Err(why) => failures.push(format!("{name}: gui/posed refused: {why}")),
        }
        // (cleared out of the dome: every inner point in front of it by at least half the cord's
        // radius, the vertices' half-spaces standing in for the curve)
        for (k, point) in expected.iter().enumerate().take(points - 1).skip(1) {
            let surface = 0.5 + 0.3 * (point[0] * point[0] + point[1] * point[1]);
            if surface - point[2] < 0.5 * radius {
                failures.push(format!(
                    "{name}: b3d's solve left point {k} {} m in front of the dome, not out of it",
                    surface - point[2]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ADR-969: a texture larger than 1024² drawn far away is held from its far level down, and the
// picture does not change; asked for near again it is whole, a share of it a frame when paced.
#[test]
fn a_far_draws_map_is_held_smaller_and_comes_back_whole_on_the_gpu() {
    let side = 128u32;
    // a quad over the whole picture, its UVs `span` of the map across it
    let quad = |span: f32| {
        Arc::new(
            Mesh::from_parts(MeshParts {
                positions: bytes_of(&[
                    -4.0f32, 1.0, 4.0, 4.0, 1.0, 4.0, 4.0, 1.0, -4.0, -4.0, 1.0, -4.0,
                ]),
                normals: bytes_of(&[0.0f32, 1.0, 0.0].repeat(4)),
                uvs: bytes_of(&[0.0f32, span, span, span, span, 0.0, 0.0, 0.0]),
                indices: [0u16, 1, 2, 0, 2, 3]
                    .iter()
                    .flat_map(|index| index.to_le_bytes())
                    .collect(),
                ..MeshParts::default()
            })
            .expect("a quad"),
        )
    };
    let texture_side = 2048u32;
    // (blocks of 16 texels and noise in them, so every level has a picture of its own)
    let map: Vec<u8> = (0..texture_side * texture_side)
        .flat_map(|texel| {
            let (row, column) = (texel / texture_side, texel % texture_side);
            let hash = |value: u32| (value.wrapping_mul(2_654_435_761) >> 25) as u8;
            let level = hash(row / 16 * 977 + column / 16 + 1) + hash(texel + 1);
            [level, level / 2, 255 - level, 255]
        })
        .collect();
    let seen = |mesh: u32, map_level: u8| {
        let mut scene = from_above(side);
        scene.background = [0.0, 0.0, 0.0, 1.0];
        scene.draws = vec![flat_draw(
            mesh,
            Material {
                base: Some(11),
                map_level,
                ..unlit_material([1.0, 1.0, 1.0, 1.0], false)
            },
            0.0,
        )];
        scene
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
    }
    for adapter in &adapters {
        let name = adapter.get_info().name;
        let Ok(mut gpu) = GpuWindow::offscreen(adapter, side, side) else {
            continue;
        };
        gpu.upload_mesh(1, &quad(1.0));
        gpu.upload_mesh(2, &quad(1.0 / 16.0));
        gpu.upload_texture(
            11,
            &map,
            texture_side,
            texture_side,
            crate::host::gui::TextureFilter::Smooth,
        );
        let draw = |gpu: &mut GpuWindow, scene: &Scene| {
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            gpu.paint(&[Op::Scene(Arc::new(scene.clone()))], &mut renderer)
                .expect("an offscreen frame is never skipped");
            gpu.read_pixels()
        };
        let whole = draw(&mut gpu, &seen(1, 0));
        let close = draw(&mut gpu, &seen(2, 0));
        // held whole while the far draw is new, and let go after it
        for _ in 0..119 {
            draw(&mut gpu, &seen(1, 3));
        }
        assert_eq!(gpu.resident_side_of(11), Some(2048), "{name}");
        let far = draw(&mut gpu, &seen(1, 3));
        assert_eq!(gpu.resident_side_of(11), Some(256), "{name}");
        assert!(far == whole, "{name}: the far picture changed");
        // (seen close it has lost its detail, which is what coming back must return)
        assert!(
            draw(&mut gpu, &seen(2, 3)) != close,
            "{name}: the close picture should need the finest level"
        );
        // back a step, then whole, a 2 MB share a frame: 1024² is 4 MB and 512² 1 MB
        gpu.pace_maps(2 << 20);
        let frames_to = |gpu: &mut GpuWindow, map_level: u8, wanted: u32| {
            (1..40).find(|_| {
                draw(gpu, &seen(2, map_level));
                gpu.resident_side_of(11) == Some(wanted)
            })
        };
        assert_eq!(frames_to(&mut gpu, 1, 1024), Some(3), "{name}");
        assert_eq!(frames_to(&mut gpu, 0, 2048), Some(8), "{name}");
        assert!(
            draw(&mut gpu, &seen(2, 0)) == close,
            "{name}: the close picture did not come back"
        );
        assert!(
            draw(&mut gpu, &seen(1, 0)) == whole,
            "{name}: the whole picture did not come back"
        );
    }
}

// ADR-822: the skin relax on a tube bent 90°, whose passes write squeezed points alone, a still
// neighbour read from whichever half of the work a pass reads. So both halves must hold it: the
// same tube bent and moved is relaxed as the first, moved (a half left unfilled pulls the squeezed
// skin toward the world's origin); the skin off the bend stays where its bones put it, and the
// bend's inside is moved.
#[test]
fn a_bent_tubes_squeezed_skin_is_relaxed_the_same_wherever_it_stands_on_the_gpu() {
    // (it asks for a read-back: one test at a time, ADR-841)
    let _turn = READBACK_TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use crate::host::gui::mesh::Contact;
    use crate::host::gui::scene_posed;
    let (rings, sides) = (49usize, 24usize);
    let radius = 0.1f32;
    // (a blend over the tube's middle third, as a joint's skin is weighted)
    let upper = |height: f32| ((height + 0.2) / 0.4).clamp(0.0, 1.0);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut joints = Vec::new();
    let mut weights = Vec::new();
    for ring in 0..rings {
        for around in 0..sides {
            let height = ring as f32 / (rings - 1) as f32 * 1.2 - 0.6;
            let angle = around as f32 / sides as f32 * std::f32::consts::TAU;
            positions.extend_from_slice(&[radius * angle.cos(), height, radius * angle.sin()]);
            normals.extend_from_slice(&[angle.cos(), 0.0, angle.sin()]);
            joints.extend_from_slice(&[0u8, 1, 0, 0]);
            weights.extend_from_slice(&[1.0 - upper(height), upper(height), 0.0, 0.0]);
        }
    }
    let count = rings * sides;
    let mut indices: Vec<u8> = Vec::new();
    for ring in 0..rings - 1 {
        for around in 0..sides {
            let corner = (ring * sides + around) as u32;
            let beside = (ring * sides + (around + 1) % sides) as u32;
            let (above, across) = (corner + sides as u32, beside + sides as u32);
            for index in [corner, above, beside, beside, above, across] {
                indices.extend(index.to_le_bytes());
            }
        }
    }
    let tube = Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        joints,
        weights: bytes_of(&weights),
        indices,
        indices_wide: true,
        softness: bytes_of(&vec![1.0; count]),
        ..MeshParts::default()
    })
    .expect("a tube");
    let shift = [0.3f32, -0.1, 0.2];
    // (the upper bone turned 90° about z through the joint, then both moved)
    let palette = |by: [f32; 3]| -> [[f32; 16]; 2] {
        [
            [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, by[0], by[1], by[2],
                1.0,
            ],
            [
                0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, by[0], by[1], by[2],
                1.0,
            ],
        ]
    };
    let shot = |by: [f32; 3]| {
        let mut scene = self::scene();
        scene.w = 32.0;
        scene.h = 32.0;
        scene.palettes = vec![Arc::from(&palette(by).concat()[..])];
        scene.draws = vec![Draw {
            loose: None,
            mesh: 1,
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            palette: Some(0),
            morphs: vec![],
            material: Material {
                deform: true,
                double_sided: true,
                ..Material::default()
            },
        }];
        // (a contact far off, so the tube is posed by the contact passes and presses nothing)
        scene.contacts = vec![Contact::Sphere {
            centre: [0.0, 0.0, 50.0],
            radius: 0.1,
        }];
        Arc::new(scene)
    };
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
        return;
    }
    let apart = |one: &[f32], other: &[f32]| -> f32 {
        (0..3)
            .map(|axis| (one[axis] - other[axis]).powi(2))
            .sum::<f32>()
            .sqrt()
    };
    for adapter in &adapters {
        let info = adapter.get_info();
        let name = format!("{} ({:?})", info.name, info.backend);
        let mut gpu = match GpuWindow::offscreen(adapter, 32, 32) {
            Ok(gpu) => gpu,
            Err(error) => {
                eprintln!("skipped {name}: {error}");
                continue;
            }
        };
        gpu.upload_mesh(1, &tube);
        let mut posed = |by: [f32; 3]| -> Vec<f32> {
            let frame = [Op::Scene(shot(by))];
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            scene_posed::request(0);
            for _ in 0..20 {
                gpu.paint(&frame, &mut renderer)
                    .expect("an offscreen frame is never skipped");
                std::thread::sleep(std::time::Duration::from_millis(20));
                if let Some(sample) = scene_posed::latest()
                    && scene_posed::requested().is_none()
                {
                    return sample.positions;
                }
            }
            panic!("{name}: the posed skin was never read back");
        };
        let here = posed([0.0; 3]);
        let there = posed(shift);
        assert_eq!((here.len(), there.len()), (count * 3, count * 3), "{name}");
        let mut most_relaxed = 0.0f32;
        for vertex in 0..count {
            let rest = &positions[vertex * 3..vertex * 3 + 3];
            let share = upper(rest[1]);
            let bones = [
                (1.0 - share) * rest[0] - share * rest[1],
                (1.0 - share) * rest[1] + share * rest[0],
                rest[2],
            ];
            let relaxed = &here[vertex * 3..vertex * 3 + 3];
            let moved = apart(relaxed, &bones);
            most_relaxed = most_relaxed.max(moved);
            if rest[1].abs() > 0.3 {
                assert!(
                    moved < 1e-5,
                    "{name}: vertex {vertex} off the bend moved {moved} m"
                );
            }
            let back = [0, 1, 2].map(|axis| there[vertex * 3 + axis] - shift[axis]);
            let strayed = apart(relaxed, &back);
            assert!(
                strayed < 2e-5,
                "{name}: vertex {vertex} is relaxed {strayed} m apart where the tube is moved"
            );
        }
        eprintln!("{name}: the bend's skin relaxed by up to {most_relaxed} m");
        assert!(
            most_relaxed > 1e-3,
            "{name}: the bend's inside was not relaxed ({most_relaxed} m)"
        );
    }
}
