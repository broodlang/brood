//! A package's native kernel (ADR-987) drawn by the GPU painter on a real device with no window. A
//! machine without a hardware GPU (CI) skips them, and says so. The table itself is tested in
//! `crates/gpu-table`; here the kernel is this program's own, so no library is built.

use std::sync::Arc;

use brood_gpu_table::data::Answer;
use brood_gpu_table::guest::{Gpu, Kernel, wgpu};

use super::fonts::default_families;
use super::render::Renderer;
use crate::core::blob::SharedBlob;
use crate::host::gui::gpu::{GpuWindow, hardware_adapters};
use crate::host::gui::packed_texture::tests::plain_block;
use crate::host::gui::{KernelRun, Op, TextureFilter, TexturePixels};
use crate::host::native::Drawing;

const SIDE: u32 = 16;
const LIBRARY: u64 = 7;

/// Clears its picture to the colour it is given; answers how many times it has run.
struct Clears {
    picture: wgpu::Texture,
    runs: u8,
}

impl Kernel for Clears {
    fn new(gpu: &Gpu) -> Result<Clears, String> {
        let picture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Ok(Clears { picture, runs: 0 })
    }

    fn frame(&mut self, gpu: &Gpu, data: &[u8], lent: &[wgpu::Texture]) -> Result<(), String> {
        self.runs += 1;
        gpu.answer(&told(self.runs, lent.len() as u8));
        if let [lent] = lent {
            gpu.show(lent);
            return Ok(());
        }
        let &[r, g, b] = data else {
            return Err("no colour to clear to".to_string());
        };
        let view = self.picture.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let [r, g, b] = [r, g, b].map(|part| f64::from(part) / 255.0);
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        gpu.queue.submit([encoder.finish()]);
        gpu.show(&self.picture);
        Ok(())
    }
}

/// How often it ran, and how many pictures it was lent.
fn told(runs: u8, pictures: u8) -> Answer {
    Answer::Bytes(vec![runs, pictures])
}

brood_gpu_table::export!(clears, Clears);

fn run(data: &[u8], pictures: &[u32]) -> KernelRun {
    KernelRun {
        library: LIBRARY,
        entry: "clears".to_string(),
        data: SharedBlob::new(data),
        lent: Default::default(),
        pictures: pictures.to_vec(),
    }
}

/// The kernel's picture over the frame's left half, blue over its right.
fn frame(data: &[u8], pictures: &[u32]) -> Vec<Op> {
    vec![
        Op::Kernel {
            x: 0.0,
            y: 0.0,
            w: 8.0,
            h: 16.0,
            run: Arc::new(run(data, pictures)),
        },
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
    ]
}

/// `work` with a window on each hardware adapter, the kernel added, and what paints a frame and
/// reads the middle of its left and right halves.
fn each(work: impl Fn(&mut GpuWindow, &mut dyn FnMut(&mut GpuWindow, &[Op]) -> [[u8; 3]; 2])) {
    let adapters = hardware_adapters();
    if adapters.is_empty() {
        eprintln!("skipped the GPU: no hardware GPU adapter here (a software one does not count)");
    }
    for adapter in &adapters {
        let mut gpu = GpuWindow::offscreen(adapter, SIDE, SIDE).expect("an offscreen window");
        gpu.add_kernel(LIBRARY, "clears", Drawing::of(clears));
        let mut renderer = Renderer::new(1.0, default_families(), 15.0);
        renderer.set_bg(Some([0, 0, 0]));
        work(&mut gpu, &mut |gpu, ops| {
            gpu.paint(ops, &mut renderer)
                .expect("an offscreen frame is never skipped");
            let pixels = gpu.read_pixels();
            [4, 12].map(|column| {
                let at = (8 * SIDE as usize + column) * 3;
                [pixels[at], pixels[at + 1], pixels[at + 2]]
            })
        });
    }
}

#[test]
fn a_kernels_picture_stands_where_its_op_does_on_the_gpu() {
    each(|gpu, painted| {
        assert_eq!(
            painted(gpu, &frame(&[255, 102, 0], &[])),
            [[255, 102, 0], [0, 0, 255]]
        );
        assert_eq!(
            painted(gpu, &frame(&[0, 102, 255], &[])),
            [[0, 102, 255], [0, 0, 255]]
        );
    });
}

#[test]
fn a_kernel_asked_outside_a_frame_is_the_one_the_frames_run_on_the_gpu() {
    each(|gpu, painted| {
        painted(gpu, &frame(&[1, 2, 3], &[]));
        assert_eq!(gpu.kernel(&run(&[1, 2, 3], &[])), Ok(told(2, 0).written()));
        painted(gpu, &frame(&[3, 2, 1], &[]));
        assert_eq!(gpu.kernel(&run(&[1, 2, 3], &[])), Ok(told(4, 0).written()));
    });
}

#[test]
fn a_windows_texture_is_lent_to_a_kernel_on_the_gpu() {
    each(|gpu, painted| {
        let green = [0u8, 255, 0, 255].repeat(4);
        gpu.upload_texture(3, &green, 2, 2, TextureFilter::Smooth);
        assert_eq!(painted(gpu, &frame(&[], &[3])), [[0, 255, 0], [0, 0, 255]]);
        let why = gpu.kernel(&run(&[], &[4])).expect_err("no such texture");
        assert!(why.contains("no texture 4"), "{why}");
    });
}

/// A packed texture is drawn as a whole one of the same colours is, one whose sides are no whole
/// blocks too: what fills it up to them is not shown, nor mixed in at its edge (ADR-1040).
#[test]
fn a_packed_texture_is_drawn_as_a_whole_one_on_the_gpu() {
    let (red, green) = ([255, 0, 0, 255], [0, 255, 0, 255]);
    let sprite = [Op::Sprite {
        tex: 3,
        x: 0.0,
        y: 0.0,
        w: 16.0,
        h: 16.0,
        uv: [0.0, 0.0, 1.0, 1.0],
        tint: [255; 4],
        rot: 0.0,
    }];
    each(|gpu, painted| {
        // (six by two: four texels of red, two of green, and two more that fill the block)
        let blocks = [plain_block(red), plain_block(green)].concat();
        gpu.upload_pixels(
            3,
            &TexturePixels::Packed(blocks),
            6,
            2,
            TextureFilter::Smooth,
        );
        let packed = painted(gpu, &sprite);
        let row = [red, red, red, red, green, green].concat();
        gpu.upload_texture(3, &row.repeat(2), 6, 2, TextureFilter::Smooth);
        let whole = painted(gpu, &sprite);
        assert_eq!(packed, whole);
        // (were the filling shown, the middle of the right half would be half red)
        assert!(whole[1][1] > 200, "{whole:?}");
        // (blocks that are not the picture's are not kept)
        gpu.upload_pixels(
            3,
            &TexturePixels::Packed(vec![0; 16]),
            6,
            2,
            TextureFilter::Smooth,
        );
        assert_eq!(painted(gpu, &sprite), whole);
    });
}

/// A texture the card refuses (here for its size; one it has no memory for is caught by the same
/// scopes) ends no thread: it is not kept, a kernel that names it is told so, and the window
/// draws on. Uncaught, wgpu panics on the window's thread, and every window goes with it.
#[test]
fn a_texture_the_card_does_not_make_is_not_kept_and_ends_nothing_on_the_gpu() {
    each(|gpu, painted| {
        let green = [0u8, 255, 0, 255].repeat(4);
        gpu.upload_texture(3, &green, 2, 2, TextureFilter::Smooth);
        // (wider than any card takes)
        let wide = vec![0u8; 4 * 100_000];
        gpu.upload_texture(3, &wide, 100_000, 1, TextureFilter::Smooth);
        let why = gpu.kernel(&run(&[], &[3])).expect_err("it was not kept");
        assert!(why.contains("no texture 3"), "{why}");
        assert_eq!(
            painted(gpu, &frame(&[9, 8, 7], &[])),
            [[9, 8, 7], [0, 0, 255]]
        );
    });
}

#[test]
fn a_kernel_that_fails_draws_nothing_and_the_frame_goes_on_on_the_gpu() {
    each(|gpu, painted| {
        assert_eq!(painted(gpu, &frame(&[], &[])), [[0, 0, 0], [0, 0, 255]]);
        let why = gpu.kernel(&run(&[], &[])).expect_err("it has no colour");
        assert!(why.contains("no colour to clear to"), "{why}");
        assert_eq!(
            painted(gpu, &frame(&[9, 8, 7], &[])),
            [[9, 8, 7], [0, 0, 255]]
        );
    });
}
