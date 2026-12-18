//! The smallest library a package draws with (ADR-987): `cargo build -p brood-gpu-table --features
//! guest --example tint`, then in a window's frame
//!
//! ```text
//! [:kernel 0 0 400 300 {:library (native/open "…/libtint.so") :entry "tint"
//!                       :data {:colour [1.0 0.5 0.0]}}]
//! ```

use brood_gpu_table::data::{Answer, Value, kw};
use brood_gpu_table::guest::{Gpu, Kernel, wgpu};

struct Tint(wgpu::Texture);

impl Kernel for Tint {
    fn new(gpu: &Gpu) -> Result<Tint, String> {
        Ok(Tint(gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("tint"),
            size: wgpu::Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })))
    }

    /// `{:colour [red green blue]}`, each 0 to 1; answered as the bytes drawn.
    fn frame(&mut self, gpu: &Gpu, data: &[u8], _: &[wgpu::Texture]) -> Result<(), String> {
        let (heap, given) = gpu.read(data)?;
        let colour = match given {
            Value::Map(map) => heap.map_get(map, kw("colour")).unwrap_or(Value::Nil),
            _ => Value::Nil,
        };
        let parts: Vec<f64> = match colour {
            Value::Vector(parts) => heap
                .vector(parts)
                .iter()
                .filter_map(|part| match part {
                    Value::Int(part) => Some(*part as f64),
                    Value::Float(part) => Some(*part),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let &[r, g, b] = &parts[..] else {
            return Err(format!(
                ":colour is three numbers, not {}",
                heap.print(colour)
            ));
        };
        let [r, g, b] = [r, g, b].map(|part| (part * 255.0).round() as u8);
        let texel = [r, g, b, 255];
        gpu.queue.write_texture(
            self.0.as_image_copy(),
            &texel,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            self.0.size(),
        );
        gpu.show(&self.0);
        gpu.answer(&Answer::Bytes(texel.to_vec()));
        Ok(())
    }
}

brood_gpu_table::export!(tint, Tint);
