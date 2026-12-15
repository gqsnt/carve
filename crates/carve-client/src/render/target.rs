use super::gpu::{Gpu, extent};
use anyhow::{Result, ensure};
use std::{io::BufWriter, path::Path, sync::mpsc};
use wgpu::*;

pub struct Target {
    pub texture: Texture,
    pub color: TextureView,
    pub depth: TextureView,
}
impl Target {
    pub const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;
    pub fn new(gpu: &Gpu, width: u32, height: u32) -> Result<Self> {
        ensure!(
            (1..=8192).contains(&width)
                && (1..=8192).contains(&height)
                && width * height <= 32 * 1024 * 1024,
            "unsupported render size"
        );
        let texture = gpu.texture(
            "Offscreen",
            extent(width, height),
            1,
            Self::FORMAT,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        );
        let color = texture.create_view(&Default::default());
        let depth = gpu.depth(width, height);
        gpu.check()?;
        Ok(Self {
            texture,
            color,
            depth,
        })
    }

    pub fn pixels(&self, gpu: &Gpu) -> Result<Vec<u8>> {
        let size = self.texture.size();
        let stride = (4 * size.width).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let transfer = gpu.device.create_buffer(&BufferDescriptor {
            label: Some("Readback"),
            size: u64::from(stride) * u64::from(size.height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &transfer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(stride),
                    ..Default::default()
                },
            },
            size,
        );
        gpu.submit(encoder)?;
        let (tx, rx) = mpsc::channel();
        transfer.slice(..).map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        gpu.drain()?;
        rx.recv()??;
        let mapped = transfer.slice(..).get_mapped_range()?;
        let mut pixels = Vec::with_capacity((size.width * size.height * 4) as usize);
        for row in mapped.chunks_exact(stride as usize) {
            pixels.extend_from_slice(&row[..4 * size.width as usize]);
        }
        Ok(pixels)
    }

    pub fn save(&self, gpu: &Gpu, path: &Path) -> Result<()> {
        let pixels = self.pixels(gpu)?;
        ensure!(
            pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
            "transparent pixels in the final frame"
        );
        let size = self.texture.size();
        let file = std::fs::File::create(path)?;
        let mut png = png::Encoder::new(BufWriter::new(file), size.width, size.height);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        png.set_compression(png::Compression::Fast);
        let mut out = png.write_header()?;
        out.write_image_data(&pixels)?;
        out.finish()?;
        Ok(())
    }
}
