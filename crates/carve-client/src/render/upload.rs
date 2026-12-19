use super::gpu::{Gpu, extent};
use crate::scene::{Atlas, Sheets};
use anyhow::{Context, Result, ensure};
use carve_assets::vtf::Block;
use wgpu::*;

fn sampled() -> TextureUsages {
    TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST
}
pub(super) fn upload(
    gpu: &Gpu,
    texture: &Texture,
    bytes: &[u8],
    row: u32,
    size: Extent3d,
    mip: u32,
    z: u32,
) {
    let mut dst = texture.as_image_copy();
    dst.mip_level = mip;
    dst.origin.z = z;
    gpu.queue.write_texture(
        dst,
        bytes,
        TexelCopyBufferLayout {
            bytes_per_row: Some(row),
            ..Default::default()
        },
        size,
    );
}

pub(super) fn lut(gpu: &Gpu, data: Option<&[u8]>, total: &mut usize) -> TextureView {
    // Red is X, green Y and blue Z. The identity cube is always bound so
    // maps without grading use the same frame layout and pipelines.
    const IDENTITY: [[u8; 4]; 8] = [
        [0, 0, 0, 255],
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [255, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 0, 255, 255],
        [0, 255, 255, 255],
        [255, 255, 255, 255],
    ];
    let (n, bytes) = match data {
        Some(bytes) => (crate::scene::LUT_EDGE as u32, bytes),
        None => (2, IDENTITY.as_flattened()),
    };
    *total += bytes.len();
    let size = Extent3d {
        width: n,
        height: n,
        depth_or_array_layers: n,
    };
    let texture = gpu.device.create_texture(&TextureDescriptor {
        label: Some("Map color correction"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D3,
        format: TextureFormat::Rgba8Unorm,
        usage: sampled(),
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(n * 4),
            rows_per_image: Some(n),
        },
        size,
    );
    texture.create_view(&Default::default())
}

pub(super) fn lightmap(gpu: &Gpu, a: &Atlas) -> TextureView {
    let size = extent(a.width, a.height);
    let tex = gpu.texture("Lightmap", size, 1, TextureFormat::Rgba8Unorm, sampled());
    upload(gpu, &tex, &a.data, a.width * 4, size, 0, 0);
    tex.create_view(&Default::default())
}

/// Reserve the array. The decoder only publishes completed layers.
pub(super) fn array(gpu: &Gpu, s: &Sheets, total: &mut usize) -> Result<(Texture, TextureView)> {
    let d = s.dimensions;
    let format = match d.block.filter(|_| gpu.bc()) {
        Some(Block::Bc1) => TextureFormat::Bc1RgbaUnormSrgb,
        Some(Block::Bc2) => TextureFormat::Bc2RgbaUnormSrgb,
        Some(Block::Bc3) => TextureFormat::Bc3RgbaUnormSrgb,
        _ => TextureFormat::Rgba8UnormSrgb,
    };
    let array = s.layers.len().max(1) as u32;
    let size = Extent3d {
        depth_or_array_layers: array,
        ..extent(d.width, d.height)
    };
    let blocks = format.block_dimensions();
    let unit = format
        .block_copy_size(None)
        .context("invalid image format")?;
    for level in 0..d.mips {
        let w = (d.width >> level).max(1).div_ceil(blocks.0);
        let h = (d.height >> level).max(1).div_ceil(blocks.1);
        let bytes = u64::from(w * h * unit) * u64::from(array);
        ensure!(
            bytes + (*total as u64) <= 512 * 1024 * 1024,
            "scene exceeds 512 MiB image budget"
        );
        *total += bytes as usize;
    }
    let tex = gpu.texture("Surface array", size, u32::from(d.mips), format, sampled());
    if s.layers.is_empty() {
        upload(gpu, &tex, &[255; 4], 4, size, 0, 0);
    }
    let view = tex.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    gpu.check()?;
    Ok((tex, view))
}
