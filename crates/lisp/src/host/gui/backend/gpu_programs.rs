//! GPU programs (ADR-984) drawn by the GPU painter on a real device with no window, each picture
//! checked against what its program says. A machine without a hardware GPU (CI) skips them, and
//! says so; what needs no device is tested in `gpu_program.rs`.

use std::sync::Arc;

use super::fonts::default_families;
use super::render::Renderer;
use crate::host::gui::Op;
use crate::host::gui::gpu::{GpuWindow, hardware_adapters};
use crate::host::gui::gpu_program::{
    Bound, Buffer, FINISH_GIVEN, Format, Pass, Texture, Work, find, program,
};

const SIDE: u32 = 16;

const SOURCE: &str = "
struct Settings { tint: vec4<f32> };
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var nearest_sampler: sampler;
@group(0) @binding(2) var<uniform> settings: Settings;
@group(0) @binding(3) var<storage, read_write> sums: array<u32>;
@group(0) @binding(4) var made: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(5) var<storage, read> seen: array<u32>;
@vertex fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((index << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(index & 2u) * 2.0, 0.0, 1.0);
}
// the tint, its green on the right half alone
@fragment fn fs_tint(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(settings.tint.r, select(0.0, settings.tint.g, at.x > 8.0), settings.tint.b, 1.0);
}
// the picture before it mirrored, the halves exchanged
@fragment fn fs_mirror(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return textureSampleLevel(picture, nearest_sampler, vec2<f32>(1.0 - at.x / 16.0, at.y / 16.0), 0.0);
}
// one added to what the buffer holds, then the sum written as a grey
@compute @workgroup_size(1) fn cs_add() { sums[0] = sums[0] + 1u; }
@compute @workgroup_size(16, 16) fn cs_grey(@builtin(global_invocation_id) at: vec3<u32>) {
    let grey = f32(seen[0]) / 255.0;
    textureStore(made, vec2<i32>(at.xy), vec4<f32>(grey, grey, grey, 1.0));
}
// an input no vertex entry point gives: the device's to refuse
@fragment fn fs_wants(@location(3) missing: f32) -> @location(0) vec4<f32> {
    return vec4<f32>(missing);
}
";

fn draw(fragment: &str, to: usize, bind: &[(u32, Bound)]) -> Pass {
    Pass::Draw {
        vertex: "vs_full".into(),
        fragment: fragment.into(),
        to,
        clear: None,
        vertices: 3,
        instances: 1,
        bind: bind.iter().copied().collect(),
    }
}

fn compute(entry: &str, bind: &[(u32, Bound)]) -> Pass {
    Pass::Compute {
        entry: entry.into(),
        groups: [1, 1, 1],
        bind: bind.iter().copied().collect(),
    }
}

fn work(textures: &[Format], buffers: &[&[u8]], passes: Vec<Pass>, show: usize) -> Op {
    let buffers = buffers
        .iter()
        .map(|bytes| Buffer::Stated(Arc::from(*bytes)));
    work_on(textures, false, buffers.collect(), passes, show)
}

fn work_on(
    textures: &[Format],
    kept: bool,
    buffers: Vec<Buffer>,
    passes: Vec<Pass>,
    show: usize,
) -> Op {
    let work = Work {
        program: find(program(SOURCE).expect("a good program")).expect("it is kept"),
        textures: textures
            .iter()
            .map(|format| Texture {
                width: SIDE,
                height: SIDE,
                format: *format,
                kept,
            })
            .collect(),
        buffers,
        passes,
        show,
    };
    assert_eq!(work.refusal(FINISH_GIVEN), None);
    Op::Gpu {
        x: 0.0,
        y: 0.0,
        w: SIDE as f32,
        h: SIDE as f32,
        work: Arc::new(work),
    }
}

/// The pixel a quarter of the way in from the left, and from the right, of each of `frames`
/// drawn in turn by one window, on every hardware adapter.
fn drawn(frames: &[Vec<Op>]) -> Vec<Vec<[[u8; 3]; 2]>> {
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
    }
    adapters
        .iter()
        .filter_map(|adapter| {
            let mut gpu = GpuWindow::offscreen(adapter, SIDE, SIDE).ok()?;
            let mut renderer = Renderer::new(1.0, default_families(), 15.0);
            renderer.set_bg(Some([0, 0, 0]));
            Some(
                frames
                    .iter()
                    .map(|frame| {
                        gpu.paint(frame, &mut renderer)
                            .expect("an offscreen frame is never skipped");
                        let pixels = gpu.read_pixels();
                        [4, 12].map(|column| {
                            let at = (8 * SIDE as usize + column) * 3;
                            [pixels[at], pixels[at + 1], pixels[at + 2]]
                        })
                    })
                    .collect(),
            )
        })
        .collect()
}

fn floats(values: [f32; 4]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

#[test]
fn a_chain_of_draws_reads_the_picture_before_it_on_the_gpu() {
    let frame = |tint| {
        vec![work(
            &[Format::Rgba16Float, Format::Rgba8],
            &[&floats(tint)],
            vec![
                draw("fs_tint", 0, &[(2, Bound::Buffer(0))]),
                draw(
                    "fs_mirror",
                    1,
                    &[(0, Bound::Texture(0)), (1, Bound::Nearest)],
                ),
            ],
            1,
        )]
    };
    // (the second frame's buffer alone is new: what was made is kept, and draws it)
    for frames in drawn(&[frame([1.0, 1.0, 0.0, 1.0]), frame([0.0, 1.0, 1.0, 1.0])]) {
        assert_eq!(frames[0], [[255, 255, 0], [255, 0, 0]]);
        assert_eq!(frames[1], [[0, 255, 255], [0, 0, 255]]);
    }
}

#[test]
fn a_buffer_holds_what_the_frame_states_whatever_a_pass_wrote_in_it_on_the_gpu() {
    let frame = vec![work(
        &[Format::Rgba8],
        &[&100u32.to_le_bytes()],
        vec![
            compute("cs_add", &[(3, Bound::Buffer(0))]),
            compute("cs_add", &[(3, Bound::Buffer(0))]),
            compute("cs_grey", &[(4, Bound::Texture(0)), (5, Bound::Buffer(0))]),
        ],
        0,
    )];
    for frames in drawn(&[frame.clone(), frame]) {
        assert_eq!(frames, [[[102; 3]; 2]; 2], "each frame starts from 100");
    }
}

#[test]
fn a_pass_the_device_refuses_draws_nothing_and_the_frame_goes_on_on_the_gpu() {
    let frame = vec![
        work(&[Format::Rgba8], &[], vec![draw("fs_wants", 0, &[])], 0),
        Op::Quad {
            x: 8.0,
            y: 0.0,
            w: 8.0,
            h: 16.0,
            color: [0, 0, 255, 255],
            rot: 0.0,
            radius: 0.0,
            outline: 0.0,
        },
    ];
    for frames in drawn(&[frame]) {
        assert_eq!(frames[0], [[0, 0, 0], [0, 0, 255]]);
    }
}

#[test]
fn a_scenes_finish_is_the_picture_its_program_makes_of_its_light_on_the_gpu() {
    // the scene's light, an even backdrop, given to the program; what it shows is linear light,
    // its tint over the right half alone, the same drawn once and as the mean of three rounds
    let scene = |finish, accumulate| {
        Op::Scene(Arc::new(crate::host::gui::mesh::Scene {
            background: [0.1, 0.1, 0.1, 1.0],
            finish,
            accumulate,
            ..super::gpu_scene::empty_scene(SIDE)
        }))
    };
    let finish = |fragment: &str, bind: &[(u32, Bound)]| {
        let Op::Gpu { work, .. } = work(
            &[Format::Rgba16Float],
            &[&floats([0.0, 0.5, 0.0, 1.0])],
            vec![draw(fragment, 0, bind)],
            0,
        ) else {
            unreachable!()
        };
        assert_eq!(work.finish_refusal(), None);
        Some(work)
    };
    let tinted = || finish("fs_tint", &[(2, Bound::Buffer(0))]);
    let given = || {
        finish(
            "fs_mirror",
            &[(0, Bound::Given("light")), (1, Bound::Nearest)],
        )
    };
    for frames in drawn(&[
        vec![scene(tinted(), 1)],
        vec![scene(tinted(), 3)],
        vec![scene(None, 1)],
        vec![scene(given(), 1)],
    ]) {
        assert_eq!(frames[0][0], [0, 0, 0], "the program's own black");
        // (linear 0.5, encoded)
        assert!(frames[0][1][1].abs_diff(188) <= 1, "{frames:?}");
        for (once, averaged) in frames[0].iter().zip(&frames[1]) {
            for (once, averaged) in once.iter().zip(averaged) {
                assert!(once.abs_diff(*averaged) <= 1, "{frames:?}");
            }
        }
        assert_ne!(
            frames[2][0],
            [0, 0, 0],
            "brood's own finish shows the backdrop"
        );
        assert!(frames[3][0][0] > 20, "the light it is given: {frames:?}");
        assert_eq!(frames[3][0], frames[3][1], "{frames:?}");
    }
}

#[test]
fn what_is_kept_goes_on_from_frame_to_frame_on_the_gpu() {
    // one added to the kept buffer by each frame's pass, and shown in steps of a grey level
    let frame = |adds: usize| {
        let mut passes = vec![compute("cs_add", &[(3, Bound::Buffer(0))]); adds];
        passes.push(compute(
            "cs_grey",
            &[(4, Bound::Texture(0)), (5, Bound::Buffer(0))],
        ));
        vec![work_on(
            &[Format::Rgba8],
            false,
            vec![Buffer::Kept(4)],
            passes,
            0,
        )]
    };
    // (the third asks for other passes: its buffer goes on)
    for frames in drawn(&[frame(10), frame(10), frame(5)]) {
        let greys: Vec<u8> = frames.iter().map(|frame| frame[0][0]).collect();
        assert_eq!(greys, [10, 20, 25]);
    }
    // the tint drawn once into a kept texture is there when nothing draws it
    let tinted = |passes| {
        let tint = Buffer::Stated(Arc::from(floats([1.0, 1.0, 0.0, 1.0])));
        vec![work_on(&[Format::Rgba8], true, vec![tint], passes, 0)]
    };
    let draws = vec![draw("fs_tint", 0, &[(2, Bound::Buffer(0))])];
    for frames in drawn(&[tinted(draws), tinted(Vec::new())]) {
        assert_eq!(frames[0], frames[1]);
        assert_eq!(frames[1], [[255, 0, 0], [255, 255, 0]]);
    }
}
