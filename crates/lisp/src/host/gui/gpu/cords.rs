//! A scene's cords solved on the GPU against its posed skin (ADR-955): `cords.wgsl`'s
//! `cs_cord_solve`, one invocation a cord, run once every pressed draw is posed, its bones written
//! into the palette buffer before the colour, shadow and depth passes read it.

use crate::host::gui::mesh::{MAX_CORD_NEAR, MAX_CORD_POINTS, Scene};

pub(super) const CORDS_SRC: &str = include_str!("cords.wgsl");

/// The solve's pipeline and the layout of its one group: the posed buffer, the palette buffer
/// (written) and the cords' words.
pub(super) struct CordPipelines {
    pub(super) solve: wgpu::ComputePipeline,
    pub(super) layout: wgpu::BindGroupLayout,
}

impl CordPipelines {
    pub(super) fn new(device: &wgpu::Device) -> CordPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cords"),
            source: wgpu::ShaderSource::Wgsl(CORDS_SRC.into()),
        });
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cords"),
            entries: &[
                storage(0, true),
                storage(1, false),
                storage(2, true),
                storage(3, false),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cords"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let solve = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cords"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_cord_solve"),
            compilation_options: Default::default(),
            cache: super::pipeline_cache::of(device).as_ref(),
        });
        CordPipelines { solve, layout }
    }
}

/// The words `cs_cord_solve` reads for `scene`'s cords (`cords.wgsl`'s header), with each
/// palette's first matrix among the frame's (`palette_starts`) and each draw's range of the posed
/// buffer (`ranges`, by its index in `:draws`; None where it is not pressed): the cords whose skin
/// and sewn ends are posed, the rest left out and named once. None when no cord is solved. The
/// palettes the solve writes come back with it, for the draws posed again after it, and the cords
/// solved (each one's palette and joints: `same_cords`). With `previous` (where each palette of last
/// frame lies, when those were these cords'), each cord first puts its bones of last frame back
/// over them.
pub(super) fn cord_words(
    scene: &Scene,
    palette_starts: &[u32],
    ranges: &[Option<(u32, u32)>],
    previous: Option<&[u32]>,
) -> Option<(Vec<u32>, Vec<usize>, Vec<(usize, Vec<u32>)>)> {
    let float = f32::to_bits;
    let mut blocks: Vec<Vec<u32>> = Vec::new();
    let mut written = Vec::new();
    let mut signature = Vec::new();
    for (index, cord) in scene.cords.iter().enumerate() {
        let skipped = |why: String| {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| eprintln!("brood gui: cord {index} is not solved: {why} (ADR-955)"));
        };
        let points = cord.rest.len();
        if points < 2 || points > MAX_CORD_POINTS {
            skipped(format!("{points} points"));
            continue;
        }
        let (Some(&palette_start), Some(&carrier_start)) = (
            palette_starts.get(cord.palette),
            palette_starts.get(cord.carried_by),
        ) else {
            skipped("its palette is not the scene's".to_string());
            continue;
        };
        let Some((skin_start, skin_count)) = ranges.get(cord.skin).copied().flatten() else {
            skipped(format!("its skin, draw {}, is not pressed", cord.skin));
            continue;
        };
        let previous_start = previous
            .and_then(|starts| starts.get(cord.palette).copied())
            .unwrap_or(NONE);
        let mut block = vec![
            palette_start,
            previous_start,
            points as u32,
            cord.passes,
            cord.tries,
            float(cord.pull),
            float(cord.step),
            float(cord.radius),
        ];
        let mut sewn_well = true;
        for end in &cord.ends {
            match end {
                Some(end) => match ranges.get(end.draw).copied().flatten() {
                    Some((start, count)) if end.vertices.iter().all(|&vertex| vertex < count) => {
                        block.push(1);
                        block.extend(end.vertices.map(|vertex| start + vertex));
                        block.extend(end.weights.map(float));
                        block.extend(end.offset.map(float));
                    }
                    _ => sewn_well = false,
                },
                None => block.extend([0; 10]),
            }
        }
        if !sewn_well {
            skipped("an end's draw is not pressed, or its vertices are past it".to_string());
            continue;
        }
        block.extend(&cord.joints);
        for inverse in &cord.inverse_binds {
            block.extend(inverse.map(float));
        }
        for rotation in &cord.rotations {
            block.extend(rotation.map(float));
        }
        for rest in &cord.rest {
            block.extend(rest.map(float));
        }
        for skin in &cord.skins {
            block.extend(skin.map(|(joint, _)| carrier_start + joint));
            block.extend(skin.map(|(_, weight)| float(weight)));
        }
        let mut inside = true;
        for near in &cord.near {
            let kept: Vec<u32> = near.iter().take(MAX_CORD_NEAR).copied().collect();
            inside &= kept.iter().all(|&vertex| vertex < skin_count);
            block.push(kept.len() as u32);
            block.extend(kept.iter().map(|vertex| skin_start + vertex));
            block.extend(std::iter::repeat_n(0, MAX_CORD_NEAR - kept.len()));
        }
        if !inside {
            skipped("a :near vertex is past its skin's".to_string());
            continue;
        }
        if !written.contains(&cord.palette) {
            written.push(cord.palette);
        }
        signature.push((cord.palette, cord.joints.clone()));
        blocks.push(block);
    }
    if blocks.is_empty() {
        return None;
    }
    let mut words = vec![blocks.len() as u32];
    let mut at = 1 + blocks.len();
    for block in &blocks {
        words.push(at as u32);
        at += block.len();
    }
    for block in blocks {
        words.extend(block);
    }
    Some((words, written, signature))
}

/// No palette of last frame to put a cord's bones back over (`cord_words`' header word 1).
const NONE: u32 = u32::MAX;

/// Whether `kept` (the cords last solved, each one's palette and joints) are `scene`'s cords:
/// only then are their bones of last frame put back.
pub(super) fn same_cords(kept: &[(usize, Vec<u32>)], scene: &Scene) -> bool {
    kept.len() == scene.cords.len()
        && kept
            .iter()
            .zip(&scene.cords)
            .all(|((palette, joints), cord)| *palette == cord.palette && *joints == cord.joints)
}
