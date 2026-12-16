//! A hair bench: a ball of `:fibres` hair on a head-sized sphere, drawn by the GPU painter and by
//! the path tracer (ADR-886) at the same camera, under a key from the front, a light from behind
//! and a sky, for matching the GPU's fibre shading to the path tracer's hair BSDF (ADR-913).
//!
//! The strands grow from the sphere's cap and lie along it toward its equator and past it, those
//! rooted higher lying further out, each waving a little its own way; their self-shadow is baked
//! as b3d's groom bakes it (hair counted on an 8 mm grid, the hairs crossed along 26 rays from
//! each cell fitted by `a + b·L`). Two hairs: a light ginger and a dark brown, each with the keys
//! womanblend's looks set (`:density`, `:shadow-keep`, `:scatter-through`), `:back-scatter` at its
//! default (all the fibres send, ADR-914; womanblend's 0.4 was set against ADR-882's sum) and a
//! neutral `:specular` (0.5, R's own strength: the path tracer has no such dial).
//!
//! [`hair_bench_sheet`] writes each case's two pictures (`BROOD_HAIR_BENCH_OUT`, a directory) as
//! PPM; it is a tool, run by hand. The tests below it check the GPU's fibre shading against
//! what the path tracer draws of a sheet of strands.

use std::sync::Arc;

use super::{drawn_on_every_gpu, drawn_with_textures_on_every_gpu, hemisphere_ambient};
use crate::host::gui::mesh::{
    Draw, Light, Material, Mesh, MeshParts, Scene, Shadow, Surface, Tone, display_tone,
    display_untone, linear_to_srgb, perspective_view, srgb_to_linear,
};

/// The head's radius, metres.
const HEAD: f32 = 0.1;
/// The polar angle (from +y) the hair is rooted down to, and the one its strands reach.
const ROOTED_TO: f32 = 1.2;
const REACHES: f32 = 1.95;
/// Points along a strand.
const POINTS: usize = 24;
/// The strands' width at the root and at the tip, metres (b3d's styles' widths).
const WIDTHS: [f32; 2] = [0.0003, 0.00012];

/// A light hair and a dark one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hair {
    Ginger,
    Dark,
}

/// How the bench is lit and seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Lighting {
    /// A key from the front, above and to the left, and the sky; seen from the front.
    Front,
    /// A light from behind and above, and a dim sky; seen from the front.
    Behind,
    /// The key and the sky, seen from above: the crown.
    Crown,
}

fn subtract(first: [f32; 3], second: [f32; 3]) -> [f32; 3] {
    [
        first[0] - second[0],
        first[1] - second[1],
        first[2] - second[2],
    ]
}

fn normalized(vector: [f32; 3]) -> [f32; 3] {
    let length = (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt();
    if length <= 0.0 {
        return [0.0, 1.0, 0.0];
    }
    [vector[0] / length, vector[1] / length, vector[2] / length]
}

fn bytes_of(values: &[f32]) -> Vec<u8> {
    super::bytes_of(values)
}

/// A small deterministic random stream (xorshift), numbers 0 … 1.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// The head: a sphere of `HEAD`, `rings` × `segments`.
pub(super) fn head_mesh(rings: u32, segments: u32) -> Mesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    for ring in 0..=rings {
        let polar = std::f32::consts::PI * ring as f32 / rings as f32;
        for segment in 0..=segments {
            let around = std::f32::consts::TAU * segment as f32 / segments as f32;
            let normal = [
                polar.sin() * around.cos(),
                polar.cos(),
                polar.sin() * around.sin(),
            ];
            positions.extend_from_slice(&normal.map(|axis| axis * HEAD));
            normals.extend_from_slice(&normal);
        }
    }
    let mut indices: Vec<u32> = Vec::new();
    let row = segments + 1;
    for ring in 0..rings {
        for segment in 0..segments {
            let first = ring * row + segment;
            let below = first + row;
            indices.extend_from_slice(&[first, first + 1, below, first + 1, below + 1, below]);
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
    .expect("a whole sphere")
}

/// `count` strands over the head, each `POINTS` points from root to tip.
pub(super) fn strands(count: usize) -> Vec<Vec<[f32; 3]>> {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let lowest = ROOTED_TO.cos();
    (0..count)
        .map(|_| {
            // (rooted evenly over the cap's area)
            let rooted = (1.0 - random.next() * (1.0 - lowest)).acos();
            let around = std::f32::consts::TAU * random.next();
            let layer = random.next();
            let phase = std::f32::consts::TAU * random.next();
            let reach = REACHES + 0.15 * (random.next() - 0.5);
            // (the higher a strand is rooted, the further out it lies once it has left its root)
            let outer = 1.0 - rooted / ROOTED_TO;
            (0..POINTS)
                .map(|point| {
                    let along = point as f32 / (POINTS - 1) as f32;
                    let polar = rooted + (reach - rooted) * along;
                    let left = ((polar - rooted) / 0.25).clamp(0.0, 1.0);
                    let eased = left * left * (3.0 - 2.0 * left);
                    let lift = 0.0006 + (0.009 * outer + 0.003 * layer) * eased;
                    let radius = HEAD + lift;
                    let turned = around + 0.025 * (phase + 9.0 * polar).sin() * eased;
                    [
                        radius * polar.sin() * turned.cos(),
                        radius * polar.cos(),
                        radius * polar.sin() * turned.sin(),
                    ]
                })
                .collect()
        })
        .collect()
}

/// Metres a side of the bake's grid cells, and the grid: `CELLS` a side about the origin.
const VOXEL: f32 = 0.008;
const CELLS: usize = 36;
const FEW_HAIRS: f32 = 8.0;
const MOST_HAIRS: f32 = 100.0;

fn cell_place(point: [f32; 3]) -> [f32; 3] {
    point.map(|axis| (axis / VOXEL + CELLS as f32 * 0.5 - 0.5).clamp(0.0, CELLS as f32 - 1.0))
}

fn blended_cells<const WIDTH: usize>(field: &[[f32; WIDTH]], point: [f32; 3]) -> [f32; WIDTH] {
    let place = cell_place(point);
    let low = place.map(|axis| (axis.floor() as usize).min(CELLS - 2));
    let share: [f32; 3] = std::array::from_fn(|axis| place[axis] - low[axis] as f32);
    let mut out = [0.0f32; WIDTH];
    for corner in 0..8usize {
        let offset = [corner & 1, (corner >> 1) & 1, (corner >> 2) & 1];
        let weight: f32 = (0..3)
            .map(|axis| {
                if offset[axis] == 1 {
                    share[axis]
                } else {
                    1.0 - share[axis]
                }
            })
            .product();
        let cell =
            (low[0] + offset[0]) + CELLS * ((low[1] + offset[1]) + CELLS * (low[2] + offset[2]));
        for (slot, value) in out.iter_mut().zip(field[cell]) {
            *slot += value * weight;
        }
    }
    out
}

/// Each strand point's baked self-shadow `[a bx by bz]`, as b3d's groom bakes it
/// (`strands_visibility`): metres of hair a cell, blurred, the hairs crossed along 26 rays from
/// each cell fitted by weighted least squares, blended to each point from the cells round it.
pub(super) fn baked(strands: &[Vec<[f32; 3]>], width: f32) -> Vec<[f32; 4]> {
    let total = CELLS * CELLS * CELLS;
    let index_of = |place: [usize; 3]| place[0] + CELLS * (place[1] + CELLS * place[2]);
    let mut own = vec![[0.0f32; 1]; total];
    for strand in strands {
        for pair in strand.windows(2) {
            let middle: [f32; 3] =
                std::array::from_fn(|axis| 0.5 * (pair[0][axis] + pair[1][axis]));
            let step = subtract(pair[1], pair[0]);
            let length = (step[0] * step[0] + step[1] * step[1] + step[2] * step[2]).sqrt();
            let place = cell_place(middle).map(|axis| axis.round() as usize);
            own[index_of(place)][0] += length;
        }
    }
    // (two passes of a three-cell box on each axis)
    for axis in 0..3 {
        for _ in 0..2 {
            let mut next = own.clone();
            for index in 0..total {
                let place = [
                    index % CELLS,
                    (index / CELLS) % CELLS,
                    index / (CELLS * CELLS),
                ];
                let mut before = place;
                let mut after = place;
                before[axis] = place[axis].saturating_sub(1);
                after[axis] = (place[axis] + 1).min(CELLS - 1);
                next[index][0] =
                    (own[index_of(before)][0] + own[index][0] + own[index_of(after)][0]) / 3.0;
            }
            own = next;
        }
    }
    let per_cell = width / (VOXEL * VOXEL);
    let golden = std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
    let directions: Vec<[f32; 3]> = (0..26)
        .map(|index| {
            let y = 1.0 - 2.0 * (index as f32 + 0.5) / 26.0;
            let ring = (1.0 - y * y).max(0.0).sqrt();
            let angle = golden * index as f32;
            [ring * angle.sin(), y, ring * angle.cos()]
        })
        .collect();
    let half = CELLS as f32 * 0.5 * VOXEL;
    let mut fits = vec![[0.0f32; 4]; total];
    for (index, fit) in fits.iter_mut().enumerate() {
        let place = [
            index % CELLS,
            (index / CELLS) % CELLS,
            index / (CELLS * CELLS),
        ];
        let centre = place.map(|axis| (axis as f32 + 0.5) * VOXEL - half);
        if (centre[0] * centre[0] + centre[1] * centre[1] + centre[2] * centre[2]).sqrt()
            > HEAD + 0.03
        {
            continue;
        }
        let mut matrix = [[0.0f32; 4]; 4];
        let mut right = [0.0f32; 4];
        for direction in &directions {
            let mut count = 0.0f32;
            let mut distance = 0.5 * VOXEL;
            loop {
                let point: [f32; 3] =
                    std::array::from_fn(|axis| centre[axis] + distance * direction[axis]);
                if point.iter().any(|axis| axis.abs() > half) || count >= MOST_HAIRS {
                    break;
                }
                count += blended_cells(&own, point)[0] * per_cell;
                distance += VOXEL;
            }
            let count = count.min(MOST_HAIRS);
            let weight = 1.0 / (1.0 + count / FEW_HAIRS).powi(2);
            let row = [1.0, direction[0], direction[1], direction[2]];
            for first in 0..4 {
                right[first] += weight * count * row[first];
                for second in 0..4 {
                    matrix[first][second] += weight * row[first] * row[second];
                }
            }
        }
        for pivot in 0..4 {
            for below in pivot + 1..4 {
                let factor = matrix[below][pivot] / matrix[pivot][pivot];
                for column in pivot..4 {
                    matrix[below][column] -= factor * matrix[pivot][column];
                }
                right[below] -= factor * right[pivot];
            }
        }
        for row in (0..4).rev() {
            let known: f32 = (row + 1..4)
                .map(|column| matrix[row][column] * fit[column])
                .sum();
            fit[row] = (right[row] - known) / matrix[row][row];
        }
    }
    strands
        .iter()
        .flat_map(|strand| strand.iter().map(|point| blended_cells(&fits, *point)))
        .collect()
}

/// The strands as a `:strands` mesh: a ribbon a strand, two vertices a point (side −1, +1; `uv.y`
/// 1 at the root … 0 at the tip), its normal the strand's direction, each strand its own value
/// (`_STRAND`), and the bake where one is given. Each strand's points are listed from its root,
/// or with `root_first` false from its tip: the same strands, their segments the other way round.
pub(super) fn strand_mesh(
    strands: &[Vec<[f32; 3]>],
    bake: Option<&[[f32; 4]]>,
    root_first: bool,
) -> Mesh {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut values = Vec::new();
    let mut visibility = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut point_index = 0usize;
    for strand in strands {
        let value = random.next();
        // (the strand's first vertex: three numbers a vertex)
        let first = (positions.len() / 3) as u32;
        let last = strand.len() - 1;
        for listed in 0..=last {
            let index = if root_first { listed } else { last - listed };
            let point = &strand[index];
            // (root to tip, however the points are listed)
            let direction = normalized(subtract(
                strand[(index + 1).min(last)],
                strand[index.saturating_sub(1)],
            ));
            let along = 1.0 - index as f32 / last as f32;
            for side in [-1.0f32, 1.0] {
                positions.extend_from_slice(point);
                normals.extend_from_slice(&direction);
                uvs.extend_from_slice(&[side, along]);
                values.push(value);
                if let Some(bake) = bake {
                    visibility.extend_from_slice(&bake[point_index + index]);
                }
            }
        }
        point_index += strand.len();
        for segment in 0..last as u32 {
            let corner = first + 2 * segment;
            indices.extend_from_slice(&[
                corner,
                corner + 1,
                corner + 2,
                corner + 1,
                corner + 3,
                corner + 2,
            ]);
        }
    }
    Mesh::from_parts(MeshParts {
        positions: bytes_of(&positions),
        normals: bytes_of(&normals),
        uvs: bytes_of(&uvs),
        strand: bytes_of(&values),
        visibility: bytes_of(&visibility),
        indices: indices
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect(),
        indices_wide: true,
        ..MeshParts::default()
    })
    .expect("whole strands")
}

/// `hair`'s `:fibres` material: womanblend's looks' keys (Amy's ginger, Krotua's dark brown), its
/// R at its own strength (`:specular` 0.5).
pub(super) fn hair_material(hair: Hair) -> Material {
    let (color, density) = match hair {
        Hair::Ginger => ([0.32, 0.1, 0.035], 0.2),
        Hair::Dark => ([0.018, 0.011, 0.007], 0.35),
    };
    Material {
        surface: Surface::Strands,
        fibres: true,
        double_sided: true,
        strand_width: WIDTHS,
        roughness: 0.4,
        specular: 0.5,
        color: [color[0], color[1], color[2], 1.0],
        cast_shadow: true,
        fibre_density: density,
        fibre_shadow_keep: 0.35,
        fibre_look: [0.2, 0.5, 0.06, 0.0],
        fibre_cut: [0.035, 0.5, 40.0, 0.3],
        ..Material::default()
    }
}

/// The bench's scene: the head (mesh 1) and `hair`'s strands (mesh 2) under `lighting`, seen in a
/// `side`-pixel square.
pub(super) fn bench_scene(side: u32, hair: Hair, lighting: Lighting) -> Scene {
    let mut scene = super::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    let (eye, target) = match lighting {
        Lighting::Crown => ([0.0, 0.42, 0.16], [0.0, 0.03, 0.0]),
        _ => ([0.0, 0.1, 0.44], [0.0, 0.0, 0.0]),
    };
    scene.eye = eye;
    scene.view_proj = perspective_view(eye, normalized(subtract(target, eye)), 0.29, 0.05, 5.0);
    let shadow = Shadow {
        resolution: 2048,
        ..Shadow::default()
    };
    let mut key = Light::directional(normalized([0.45, -0.55, -0.7]), [2.5, 2.5, 2.5]);
    key.shadow = Some(shadow.clone());
    let mut behind = Light::directional(normalized([0.1, -0.45, 1.0]), [4.0, 4.0, 4.0]);
    behind.shadow = Some(shadow);
    match lighting {
        Lighting::Behind => {
            scene.lights = vec![behind];
            scene.ambient_sh = Some(hemisphere_ambient(0.08, 0.02));
        }
        _ => {
            scene.lights = vec![key];
            scene.ambient_sh = Some(hemisphere_ambient(0.35, 0.08));
        }
    }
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
            // (the scalp painted in the hair's colour under it, as womanblend paints hers)
            material: Material {
                color: hair_material(hair).color,
                roughness: 0.7,
                specular: 0.3,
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
                // (`BROOD_HAIR_BENCH_DENSITY` tries another `:density`)
                fibre_density: std::env::var("BROOD_HAIR_BENCH_DENSITY")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(hair_material(hair).fibre_density),
                // (and `BROOD_HAIR_BENCH_BACK_SCATTER` another `:back-scatter`)
                back_scatter: std::env::var("BROOD_HAIR_BENCH_BACK_SCATTER")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(hair_material(hair).back_scatter),
                ..hair_material(hair)
            },
        },
    ];
    scene
}

/// The path tracer's picture of `scene` as the painters show it over black, RGB bytes.
pub(super) fn traced(scene: &Scene, head: &Arc<Mesh>, hair: &Arc<Mesh>, samples: u32) -> Vec<u8> {
    let settings = crate::host::gui::pathtrace::Settings {
        seed: 7,
        max_bounces: 16,
        threads: 6,
    };
    let (picture, _) = crate::host::gui::pathtrace::render(
        scene,
        &|handle| match handle {
            1 => Some(head.clone()),
            2 => Some(hair.clone()),
            _ => None,
        },
        &|_| None,
        samples,
        settings,
    )
    .expect("an invertible camera");
    picture
        .light
        .iter()
        .zip(&picture.coverage)
        .flat_map(|(light, coverage)| {
            let coverage = coverage.clamp(0.0, 1.0);
            let shown = if coverage > 0.0 {
                display_tone(
                    light.map(|channel| channel / coverage * scene.exposure),
                    scene.tone,
                )
            } else {
                [0.0; 3]
            };
            shown.map(|channel| (linear_to_srgb(channel * coverage) * 255.0).round() as u8)
        })
        .collect()
}

fn write_ppm(path: &std::path::Path, side: u32, pixels: &[u8]) {
    let mut bytes = format!("P6\n{side} {side}\n255\n").into_bytes();
    bytes.extend_from_slice(pixels);
    std::fs::write(path, bytes).expect("the bench's picture written");
}

#[test]
#[ignore = "a tool, run by hand: BROOD_HAIR_BENCH_OUT=dir (BROOD_HAIR_BENCH_TRACE=0 draws the GPU's alone)"]
fn hair_bench_sheet() {
    let Ok(out) = std::env::var("BROOD_HAIR_BENCH_OUT") else {
        eprintln!("BROOD_HAIR_BENCH_OUT names no directory: nothing drawn");
        return;
    };
    let out = std::path::PathBuf::from(out);
    std::fs::create_dir_all(&out).expect("the bench's directory");
    let trace = std::env::var("BROOD_HAIR_BENCH_TRACE").map_or(true, |value| value != "0");
    let samples: u32 = std::env::var("BROOD_HAIR_BENCH_SAMPLES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(128);
    let side = 256u32;
    let head = Arc::new(head_mesh(48, 96));
    let grown = strands(12_000);
    let bake = baked(&grown, 0.5 * (WIDTHS[0] + WIDTHS[1]));
    let hair = Arc::new(strand_mesh(&grown, Some(&bake), true));
    let cases = [
        (Hair::Ginger, Lighting::Front, "ginger-front"),
        (Hair::Ginger, Lighting::Behind, "ginger-behind"),
        (Hair::Ginger, Lighting::Crown, "ginger-crown"),
        (Hair::Dark, Lighting::Front, "dark-front"),
        (Hair::Dark, Lighting::Behind, "dark-behind"),
        (Hair::Dark, Lighting::Crown, "dark-crown"),
    ];
    // the GPU draws twice as fine, its 2 × 2 pixels' light averaged
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(hair, lighting, _)| bench_scene(side * 2, *hair, *lighting))
        .collect();
    let drawn = drawn_on_every_gpu(side * 2, &[(1, &head), (2, &hair)], &scenes);
    if let Some((name, pictures)) = drawn.first() {
        eprintln!("the bench drawn on {name}");
        for ((_, _, label), pixels) in cases.iter().zip(pictures) {
            let fine = side * 2;
            let mut halved = Vec::with_capacity((side * side * 3) as usize);
            for row in 0..side {
                for column in 0..side {
                    for channel in 0..3 {
                        let mut sum = 0.0f32;
                        for (down, across) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                            let byte = pixels[(((row * 2 + down) * fine + column * 2 + across) * 3
                                + channel) as usize];
                            sum += crate::host::gui::mesh::srgb_to_linear(f32::from(byte) / 255.0);
                        }
                        halved.push((linear_to_srgb(sum * 0.25) * 255.0).round() as u8);
                    }
                }
            }
            write_ppm(&out.join(format!("{label}-gpu.ppm")), side, &halved);
        }
    }
    if trace {
        for (scene, (_, _, label)) in cases
            .iter()
            .map(|(hair, lighting, _)| bench_scene(side, *hair, *lighting))
            .zip(&cases)
        {
            let pixels = traced(&scene, &head, &hair, samples);
            write_ppm(&out.join(format!("{label}-traced.ppm")), side, &pixels);
        }
    }
}

/// A sheet of `count` strands hanging straight down side by side in the plane z = 0, 10 cm long,
/// their roots at y 5 cm, 5 mm apart.
fn sheet_strands(count: usize) -> Vec<Vec<[f32; 3]>> {
    (0..count)
        .map(|strand| {
            let x = (strand as f32 - 0.5 * (count - 1) as f32) * 0.005;
            (0..12)
                .map(|point| [x, 0.05 - 0.1 * point as f32 / 11.0, 0.0])
                .collect()
        })
        .collect()
}

/// The sheet (mesh 2) seen square on from 30 cm in a `side`-pixel square under one shadowed
/// directional light coming along `direction`, no sky; its strands `color`, `tilt` their
/// cuticle's.
fn sheet_scene(side: u32, direction: [f32; 3], color: [f32; 3], tilt: f32) -> Scene {
    let mut scene = super::scene();
    scene.w = side as f32;
    scene.h = side as f32;
    scene.eye = [0.0, 0.0, 0.3];
    scene.view_proj = perspective_view(scene.eye, [0.0, 0.0, -1.0], 0.25, 0.05, 5.0);
    let mut light = Light::directional(normalized(direction), [1.0, 1.0, 1.0]);
    light.shadow = Some(Shadow::default());
    scene.lights = vec![light];
    scene.ambient_sh = None;
    // (opaque, black: the finish pass mixes a strand finer than a pixel with it as light, before the
    // tone curve. Over a clear one it tones the strand's colour and weighs that by its coverage,
    // which the curve undone reads as another light: too much where dim, too little where bright)
    scene.background = [0.0, 0.0, 0.0, 1.0];
    let identity = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    scene.draws = vec![Draw {
        loose: None,
        mesh: 2,
        model: identity,
        palette: None,
        morphs: vec![],
        material: Material {
            surface: Surface::Strands,
            fibres: true,
            double_sided: true,
            strand_width: [0.0005, 0.0005],
            roughness: 0.4,
            specular: 0.5,
            color: [color[0], color[1], color[2], 1.0],
            fibre_look: [0.0, 0.0, 0.0, 0.0],
            fibre_cut: [tilt, 0.0, 40.0, 0.0],
            // (none of its strands stands between the light and another: no cast shadow, which
            // would shade each strand by its own share in the hair's opacity maps; and no fibres
            // behind any to send light back, ADR-914)
            cast_shadow: false,
            back_scatter: 0.0,
            ..Material::default()
        },
    }];
    scene
}

/// The light the path tracer finds in `scene` (the sheet, `sheet`), each channel summed over its
/// `side`-pixel picture.
fn traced_light(scene: &Scene, sheet: &Arc<Mesh>, samples: u32) -> [f32; 3] {
    let (picture, _) = crate::host::gui::pathtrace::render(
        scene,
        &|handle| (handle == 2).then(|| sheet.clone()),
        &|_| None,
        samples,
        crate::host::gui::pathtrace::Settings {
            seed: 5,
            max_bounces: 4,
            threads: 4,
        },
    )
    .expect("an invertible camera");
    picture.light.iter().fold([0.0f32; 3], |sum, light| {
        [sum[0] + light[0], sum[1] + light[1], sum[2] + light[2]]
    })
}

#[test]
fn a_fibres_shine_leans_toward_its_root_however_its_mesh_lists_its_points_in_the_path_tracer() {
    // ADR-913: the path tracer wrote a fibre's BSDF along its segment as the mesh listed its two
    // ends, so a cuticle's tilt leaned R toward whichever end came first. A dark sheet (R and TRT
    // alone show) under a light from 2α toward the strands' roots and from 2α toward their tips, of
    // a tilt of 0.15 rad: R's peak lies toward the root, so the first is the brighter (by 1.39), and
    // the sheet listed tip first draws as listed root first
    let side = 24u32;
    let tilt = 0.15f32;
    let strands = sheet_strands(24);
    let dark = [0.01, 0.01, 0.01];
    let lit = |root_first: bool, toward_root: bool| {
        let sheet = Arc::new(strand_mesh(&strands, None, root_first));
        let slant = if toward_root { -2.0 * tilt } else { 2.0 * tilt };
        // (travelling down and into the sheet when it comes from the root's side, above)
        let scene = sheet_scene(side, [0.0, slant.sin(), -slant.cos()], dark, tilt);
        traced_light(&scene, &sheet, 256)[1]
    };
    let root_side = lit(true, true);
    let tip_side = lit(true, false);
    let listed_from_tip = lit(false, true);
    eprintln!(
        "lit from the root's side {root_side}, from the tip's {tip_side}; listed from the tip, \
         from the root's side {listed_from_tip}"
    );
    assert!(
        root_side > 1.2 * tip_side,
        "R does not lean toward the root: {root_side} from the root's side, {tip_side} from the tip's"
    );
    assert!(
        (listed_from_tip - root_side).abs() <= 0.02 * root_side,
        "the sheet listed from its tips draws otherwise: {listed_from_tip} against {root_side}"
    );
}

/// The exposed light a drawn pixel stands for, its colour taken whole: the default curve scales a
/// colour by its luminance (ADR-830), so `super::grey_light` a channel at a time, right for a grey,
/// reads a coloured pixel's dim channels brighter than they were drawn and its bright ones dimmer.
fn shown_light(pixel: [u8; 3]) -> [f32; 3] {
    display_untone(
        pixel.map(|byte| srgb_to_linear(f32::from(byte) / 255.0)),
        Tone::AcesLuminance,
    )
}

#[test]
fn a_sheet_of_fibres_shines_and_glows_from_behind_as_the_path_tracer_draws_it_on_the_gpu() {
    // ADR-913: a ginger sheet under a light from the front, 0.35 rad above its strands' normal
    // (R and TRT), and under one from behind, 0.4 rad above (TT): the light the GPU draws within a
    // factor of `FACTOR` of the path tracer's, each channel (Intel TGL, 2026-12-16: front 0.98, 1.01,
    // 1.02 of it, behind 0.90, 0.89, 0.78). Behind, the GPU's R gives nothing straight on (Karis's
    // ¼ cos ½φ) where the path tracer's fibre reflects a little at its edges, and its TT passes a
    // little less blue. Over a clear background, as this once drew it, the front read 1.47, 1.51 and
    // 1.54: the reading, not the hair (`sheet_scene`). Karis's lobes, as wide as roughness², took
    // nothing from the light behind (TT five widths off), and his colour to a power took the hair's
    // albedo for a fibre's transmittance (blue 0.19 through a fibre whose melanins pass 0.5)
    const FACTOR: f32 = 1.35;
    let side = 32u32;
    let fine = 4u32;
    let strands = sheet_strands(24);
    let sheet = Arc::new(strand_mesh(&strands, None, true));
    let ginger = [0.32, 0.1, 0.035];
    let cases = [
        ("front", [0.0, -(0.35f32.sin()), -(0.35f32.cos())]),
        ("behind", [0.0, -(0.4f32.sin()), 0.4f32.cos()]),
    ];
    let traced: Vec<[f32; 3]> = cases
        .iter()
        .map(|(_, direction)| {
            traced_light(&sheet_scene(side, *direction, ginger, 0.035), &sheet, 1024)
        })
        .collect();
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(_, direction)| sheet_scene(side * fine, *direction, ginger, 0.035))
        .collect();
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side * fine, &[(2, &sheet)], &scenes) {
        for (((case, _), pixels), wanted) in cases.iter().zip(&pictures).zip(&traced) {
            let mut drawn = [0.0f32; 3];
            for pixel in pixels.as_chunks::<3>().0 {
                let light = shown_light(*pixel);
                for channel in 0..3 {
                    drawn[channel] += light[channel] / (fine * fine) as f32;
                }
            }
            eprintln!("{name}: {case}: drawn {drawn:?}, traced {wanted:?}");
            for channel in 0..3 {
                if !(drawn[channel] <= FACTOR * wanted[channel]
                    && drawn[channel] * FACTOR >= wanted[channel])
                {
                    failures.push(format!(
                        "{name}: {case}: channel {channel} drawn {}, traced {}",
                        drawn[channel], wanted[channel]
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn light_from_past_her_hairs_side_passes_as_the_path_tracer_draws_it_on_the_gpu() {
    // ADR-981: the sheet at a real hair's roughness (0.22) lit from behind its plane, 100°, 120° and
    // 140° round the strands from the eye: the light the GPU draws within `FACTOR` of the path
    // tracer's, each channel, for ginger and for dark hair. TT's Gaussian was fitted to rough fibres:
    // at this roughness it drew about two thirds of that light
    const FACTOR: f32 = 1.2;
    let side = 32u32;
    let fine = 4u32;
    let strands = sheet_strands(24);
    let sheet = Arc::new(strand_mesh(&strands, None, true));
    let cases: Vec<(&str, f32, Scene)> = [
        ("ginger", [0.32f32, 0.1, 0.035]),
        ("dark", [0.06, 0.035, 0.02]),
    ]
    .into_iter()
    .flat_map(|(hair, colour)| {
        [100.0f32, 120.0, 140.0].map(|degrees| {
            let round = degrees.to_radians();
            // (toward the light: round from +z, where the eye is)
            let direction = [-round.sin(), 0.0, -round.cos()];
            let mut scene = sheet_scene(side, direction, colour, 0.035);
            scene.draws[0].material.roughness = 0.22;
            (hair, degrees, scene)
        })
    })
    .collect();
    let traced: Vec<[f32; 3]> = cases
        .iter()
        .map(|(_, _, scene)| traced_light(scene, &sheet, 1024))
        .collect();
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(_, _, scene)| {
            let mut scene = scene.clone();
            scene.w = (side * fine) as f32;
            scene.h = (side * fine) as f32;
            scene
        })
        .collect();
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side * fine, &[(2, &sheet)], &scenes) {
        for (((hair, degrees, _), pixels), wanted) in cases.iter().zip(&pictures).zip(&traced) {
            let mut drawn = [0.0f32; 3];
            for pixel in pixels.as_chunks::<3>().0 {
                let light = shown_light(*pixel);
                for channel in 0..3 {
                    drawn[channel] += light[channel] / (fine * fine) as f32;
                }
            }
            let share: Vec<f32> = (0..3)
                .map(|channel| drawn[channel] / wanted[channel])
                .collect();
            eprintln!("{name}: {hair} at {degrees}: {share:?} of the traced {wanted:?}");
            if share
                .iter()
                .any(|share| !(*share <= FACTOR && *share * FACTOR >= 1.0))
            {
                failures.push(format!(
                    "{name}: {hair} at {degrees}: {share:?} of the traced"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A round lock 15 mm across of `count` strands 0.13 mm wide, upright, 10 cm long, scattered evenly
/// over its section.
fn lock_strands(count: usize, which: usize) -> Vec<Vec<[f32; 3]>> {
    (0..count)
        .map(|strand| {
            // (any leading share of them as even as the whole: the shadow maps draw an eighth)
            let even = |step: f64| (((strand + which * count) as f64 + 0.5) * step).fract() as f32;
            let radius = 0.0075 * even(0.754_877_666).sqrt();
            let angle = std::f32::consts::TAU * even(0.569_840_291);
            (0..12)
                .map(|point| {
                    [
                        radius * angle.cos(),
                        0.05 - 0.1 * point as f32 / 11.0,
                        radius * angle.sin(),
                    ]
                })
                .collect()
        })
        .collect()
}

/// The light the path tracer finds in locks of `count` strands (`lock_strands`, the mean of four: a
/// lock has two edges, and what passes them is chance) lit from `degrees` round from the eye, of 16
/// bounces and of one, and the GPUs' of the same, as it is and with no `back_scatter`. `None` where no
/// GPU draws.
fn lock_light(count: usize, degrees: f32, samples: u32) -> Option<[[f32; 3]; 4]> {
    let side = 32u32;
    let fine = 4u32;
    // (a tenth of the light: at the whole of it the brightest pixels clip, red before blue)
    let strength = 0.1f32;
    let locks = 4usize;
    let mut means = [[0.0f32; 3]; 4];
    for which in 0..locks {
        let lock = Arc::new(strand_mesh(&lock_strands(count, which), None, true));
        let round = degrees.to_radians();
        let mut scene = sheet_scene(
            side,
            [-round.sin(), 0.0, -round.cos()],
            [0.32, 0.1, 0.035],
            0.035,
        );
        let material = &mut scene.draws[0].material;
        material.roughness = 0.24;
        material.strand_width = [0.00013, 0.00013];
        material.cast_shadow = true;
        material.back_scatter = 1.0;
        scene.lights[0].color = [strength; 3];
        let traced = |max_bounces: u32| {
            let (picture, _) = crate::host::gui::pathtrace::render(
                &scene,
                &|handle| (handle == 2).then(|| lock.clone()),
                &|_| None,
                samples,
                crate::host::gui::pathtrace::Settings {
                    seed: 5,
                    max_bounces,
                    threads: 4,
                },
            )
            .expect("an invertible camera");
            picture.light.iter().fold([0.0f32; 3], |sum, light| {
                [0, 1, 2].map(|channel| sum[channel] + light[channel] / strength)
            })
        };
        let mut large = scene.clone();
        large.w = (side * fine) as f32;
        large.h = (side * fine) as f32;
        let mut no_back = large.clone();
        no_back.draws[0].material.back_scatter = 0.0;
        let gpus = drawn_on_every_gpu(side * fine, &[(2, &lock)], &[large, no_back]);
        if gpus.is_empty() {
            return None;
        }
        let drawn = |scene: usize| {
            let mut sum = [0.0f32; 3];
            for (_, pictures) in &gpus {
                for pixel in pictures[scene].as_chunks::<3>().0 {
                    let light = shown_light(*pixel);
                    for channel in 0..3 {
                        sum[channel] +=
                            light[channel] / strength / (fine * fine) as f32 / gpus.len() as f32;
                    }
                }
            }
            sum
        };
        for (mean, sum) in means
            .iter_mut()
            .zip([traced(16), traced(1), drawn(0), drawn(1)])
        {
            for channel in 0..3 {
                mean[channel] += sum[channel] / locks as f32;
            }
        }
    }
    Some(means)
}

#[test]
fn a_dense_lock_stops_light_from_behind_it_nearly_as_the_path_tracer_draws_it_on_the_gpu() {
    // ADR-982: light 140° round from the eye, through locks 15 mm thick. They lay within the opacity
    // maps' first slice of 2 cm, so their far side was shaded by a part of the hair before it, and
    // was drawn 1.9 and 2.2 times as bright in red and green as it is traced
    const FACTOR: f32 = 1.75;
    let Some([traced, _, drawn, _]) = lock_light(1200, 140.0, 64) else {
        return;
    };
    for channel in 0..2 {
        let share = drawn[channel] / traced[channel];
        assert!(
            (1.0 / FACTOR..FACTOR).contains(&share),
            "channel {channel}: drawn {drawn:.2?}, traced {traced:.2?}"
        );
    }
}

#[test]
#[ignore = "a measurement: a lock's light from every side, drawn and traced"]
fn measure_the_light_a_lock_passes_on_the_gpu() {
    for count in [300usize, 1200] {
        for degrees in [0.0f32, 50.0, 80.0, 110.0, 140.0, 180.0] {
            let Some([whole, direct, drawn, no_back]) = lock_light(count, degrees, 128) else {
                return;
            };
            eprintln!(
                "LOCK {count} at {degrees}: traced {whole:.2?} direct {direct:.2?} drawn {drawn:.2?} without back {no_back:.2?}"
            );
        }
    }
}

/// A strand's bake (ADR-952's form, `gui/strand-visibility-format` 2: `[T̄(1) T̄(¼) open crossed]`)
/// that says no hair and nothing opaque lies about it: every ray open, none crossed. (These tests'
/// bakes were ADR-813's `[crossings, toward …]`: `[1e-3 0 0 0]` read in the new form saw nothing
/// open, and the sheets drew near black.)
const OPEN_BAKE: [f32; 4] = [1.0, 1.0, 1.0, 0.0];

#[test]
fn a_strand_with_no_hair_behind_it_takes_no_back_scatter_on_the_gpu() {
    // ADR-914: dual scattering's backscatter is the light the fibres behind a strand send back,
    // so a strand with none behind it takes none: the ginger sheet lit from the front, its bake
    // saying no hair lies about it, draws the same at `:back-scatter` 1 and 0; with a bake saying
    // twenty hairs lie behind it (none toward the light) it draws brighter, and redder. Before,
    // the sum came whole however little hair lay behind: thin strands over her skin at her
    // hairline drew paler than the hair beside them
    let side = 128u32;
    let strands = sheet_strands(24);
    let to_light = [0.0f32, 0.35f32.sin(), 0.35f32.cos()];
    let points: usize = strands.iter().map(Vec::len).sum();
    // (bakes in ADR-952's form, `[T̄(1) T̄(¼) open crossed]`: alone, every ray open; backed,
    // the half of the sphere behind it through twenty hairs, e^(−20) and e^(−5) of it, the side
    // toward the light open)
    let alone = Arc::new(strand_mesh(&strands, Some(&vec![OPEN_BAKE; points]), true));
    let backed = Arc::new(strand_mesh(
        &strands,
        Some(&vec![
            [
                0.5 * (1.0 + (-20.0f32).exp()),
                0.5 * (1.0 + (-5.0f32).exp()),
                1.0,
                0.0
            ];
            points
        ]),
        true,
    ));
    let ginger = [0.32, 0.1, 0.035];
    let lit = |mesh: u32, back_scatter: f32| {
        let mut scene = sheet_scene(side, to_light.map(|axis| -axis), ginger, 0.035);
        scene.draws[0].mesh = mesh;
        scene.draws[0].material.back_scatter = back_scatter;
        scene
    };
    let scenes = [lit(2, 0.0), lit(2, 1.0), lit(3, 0.0), lit(3, 1.0)];
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(2, &alone), (3, &backed)], &scenes) {
        let sums: Vec<[f32; 3]> = pictures
            .iter()
            .map(|pixels| {
                let mut sum = [0.0f32; 3];
                for (index, byte) in pixels.iter().enumerate() {
                    sum[index % 3] += super::grey_light(i32::from(*byte));
                }
                sum
            })
            .collect();
        eprintln!(
            "{name}: alone {:?} at 0, {:?} at 1; twenty hairs behind {:?} at 0, {:?} at 1",
            sums[0], sums[1], sums[2], sums[3]
        );
        for channel in 0..3 {
            if (sums[1][channel] - sums[0][channel]).abs() > 0.02 * sums[0][channel] + 0.5 {
                failures.push(format!(
                    "{name}: a strand with no hair behind it takes back-scatter: channel {channel} {} against {}",
                    sums[1][channel], sums[0][channel]
                ));
            }
        }
        if !(sums[3][0] > 1.2 * sums[2][0] && sums[3][0] / sums[3][1] > sums[2][0] / sums[2][1]) {
            failures.push(format!(
                "{name}: twenty hairs behind a strand send it no red: {:?} against {:?}",
                sums[3], sums[2]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_dyed_fibre_keeps_its_dye_in_its_light_on_the_gpu() {
    // ADR-914's fit of a fibre's absorption to its two melanins is for a hair's own pigment: a
    // dyed fibre (`:dye-color`, its dye's absorption added to its colour by its melanin map)
    // keeps all of its absorption, or its dye goes and it draws the brown of the melanin under
    // it. A bright orange no melanins make, under the sky's light alone (where her room's window
    // light showed it): dyed, it draws far redder against its green than undyed, whose colour the
    // melanins' fit made brown
    let side = 128u32;
    let strands = sheet_strands(24);
    let to_light = [0.0f32, 0.35f32.sin(), 0.35f32.cos()];
    let points: usize = strands.iter().map(Vec::len).sum();
    let sheet = Arc::new(strand_mesh(&strands, Some(&vec![OPEN_BAKE; points]), true));
    let orange = [0.6, 0.15, 0.015];
    let lit = |dye: Option<[f32; 3]>| {
        let mut scene = sheet_scene(side, to_light.map(|axis| -axis), orange, 0.035);
        scene.lights.clear();
        scene.ambient_sh = Some(super::uniform_ambient(1.0));
        scene.draws[0].material.dye_color = dye;
        scene
    };
    let scenes = [lit(None), lit(Some(orange))];
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(2, &sheet)], &scenes) {
        let sums: Vec<[f32; 3]> = pictures
            .iter()
            .map(|pixels| {
                let mut sum = [0.0f32; 3];
                for (index, byte) in pixels.iter().enumerate() {
                    sum[index % 3] += super::grey_light(i32::from(*byte));
                }
                sum
            })
            .collect();
        let undyed = sums[0][0] / sums[0][1].max(1e-3);
        let dyed = sums[1][0] / sums[1][1].max(1e-3);
        eprintln!("{name}: red against green undyed {undyed}, dyed {dyed}");
        if dyed <= 1.3 * undyed {
            failures.push(format!(
                "{name}: a dyed fibre lost its dye: red against green {dyed}, undyed {undyed}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_fibre_with_a_melanin_map_keeps_what_its_melanins_cannot_make_on_the_gpu() {
    // ADR-920: a fibre with a melanin map has its colour made of its melanins already by
    // `fibre_pigmented`, which keeps what they cannot make (ADR-880); fitted to them again in
    // `shade`, that went, and womanblend's ginger, asked brighter and redder than the melanins
    // make, drew brown. A bright orange under the sky's light alone, its map neutral (a texel
    // that changes nothing): with the map it draws far redder against its green than without,
    // whose colour the melanins' fit made brown
    let side = 128u32;
    let strands = sheet_strands(24);
    let to_light = [0.0f32, 0.35f32.sin(), 0.35f32.cos()];
    let points: usize = strands.iter().map(Vec::len).sum();
    let sheet = Arc::new(strand_mesh(&strands, Some(&vec![OPEN_BAKE; points]), true));
    let neutral: Vec<u8> = [128u8, 128, 0, 128].repeat(16);
    let orange = [0.6, 0.15, 0.015];
    let lit = |map: Option<u32>| {
        let mut scene = sheet_scene(side, to_light.map(|axis| -axis), orange, 0.035);
        scene.lights.clear();
        scene.ambient_sh = Some(super::uniform_ambient(1.0));
        scene.draws[0].material.melanin_map = map;
        scene
    };
    let scenes = [lit(None), lit(Some(31))];
    let textures = [(
        31u32,
        neutral.as_slice(),
        4u32,
        crate::host::gui::TextureFilter::Data,
    )];
    let mut failures = Vec::new();
    for (name, pictures) in
        drawn_with_textures_on_every_gpu(side, &[(2, &sheet)], &textures, &scenes)
    {
        let sums: Vec<[f32; 3]> = pictures
            .iter()
            .map(|pixels| {
                let mut sum = [0.0f32; 3];
                for (index, byte) in pixels.iter().enumerate() {
                    sum[index % 3] += super::grey_light(i32::from(*byte));
                }
                sum
            })
            .collect();
        let fitted = sums[0][0] / sums[0][1].max(1e-3);
        let mapped = sums[1][0] / sums[1][1].max(1e-3);
        eprintln!("{name}: red against green with no map {fitted}, with a neutral map {mapped}");
        if mapped <= 1.3 * fitted {
            failures.push(format!(
                "{name}: a mapped fibre lost what its melanins cannot make: red against green {mapped}, unmapped {fitted}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hair_lit_from_behind_glows_over_its_crest_and_fades_down_its_front_on_the_gpu() {
    // ADR-914: the bench's hairs under the light from behind, seen from the front. Down the
    // middle, where the hair leaves the crest and the light reaches it through more of it (rows
    // 48 … 60 of 256, 41° … 46° from the top of the head) against the crest itself (rows 24 …
    // 32): the path tracer's falls to about a tenth of it, ginger's and dark's. Karis's lobes
    // along the strand, Gaussians in sin θi + sin θo, kept all of it (1.18 and 1.12): the light
    // and the eye both run nearly along the strands there, where d'Eon's lobe, the path tracer's,
    // is a Gaussian in the angles, far narrower in their sines. (Intel RPL-S: 0.51 and 0.11;
    // ginger's is the light the bake lets through many hairs at `:density` 0.2, ADR-914)
    let side = 256u32;
    let head = Arc::new(head_mesh(48, 96));
    let grown = strands(12_000);
    let bake = baked(&grown, 0.5 * (WIDTHS[0] + WIDTHS[1]));
    let hair = Arc::new(strand_mesh(&grown, Some(&bake), true));
    let cases = [(Hair::Ginger, "ginger", 0.75f32), (Hair::Dark, "dark", 0.3)];
    let scenes: Vec<Scene> = cases
        .iter()
        .map(|(hair, _, _)| bench_scene(side, *hair, Lighting::Behind))
        .collect();
    let band = |pixels: &[u8], rows: std::ops::Range<u32>| {
        let mut sum = 0.0f32;
        let mut count = 0u32;
        for row in rows {
            for column in 104..152u32 {
                let at = ((row * side + column) * 3) as usize;
                let light: f32 = [0.2126, 0.7152, 0.0722]
                    .iter()
                    .zip(&pixels[at..at + 3])
                    .map(|(weight, byte)| weight * super::grey_light(i32::from(*byte)))
                    .sum();
                // (the pixels the hair covers)
                if light > 1e-3 {
                    sum += light;
                    count += 1;
                }
            }
        }
        sum / count.max(1) as f32
    };
    let mut failures = Vec::new();
    for (name, pictures) in drawn_on_every_gpu(side, &[(1, &head), (2, &hair)], &scenes) {
        for ((_, hair, most), pixels) in cases.iter().zip(&pictures) {
            let crest = band(pixels, 24..32);
            let below = band(pixels, 48..60);
            eprintln!("{name}: {hair}: the crest {crest}, below it {below}");
            if !(crest > 0.5 && below < most * crest) {
                failures.push(format!(
                    "{name}: {hair}'s glow from behind reaches down its front: {below} against the \
                     crest's {crest}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
