use super::gpu::{Gpu, binding, extent};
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

pub(super) fn lightmap(gpu: &Gpu, a: &Atlas) -> TextureView {
    let size = extent(a.width, a.height);
    let tex = gpu.texture("Lightmap", size, 1, TextureFormat::Rgba8Unorm, sampled());
    upload(gpu, &tex, &a.data, a.width * 4, size, 0, 0);
    tex.create_view(&Default::default())
}

/// Upload a whole native BC mip chain when available. Small mips still
/// occupy a complete compression block, including a 1 by 1 tail.
pub(super) fn array(
    gpu: &Gpu,
    layout: &BindGroupLayout,
    s: &Sheets,
    total: &mut usize,
) -> Result<BindGroup> {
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
    for (z, l) in s.layers.iter().enumerate() {
        for level in 0..d.mips {
            let image = l
                .vtf
                .image(l.start + level, l.frame, 0, 0)
                .context("missing texture level")?;
            let mip = u32::from(level);
            let z = z as u32;
            if blocks.0 == 4 {
                let size = extent(
                    image.width().next_multiple_of(4),
                    image.height().next_multiple_of(4),
                );
                upload(
                    gpu,
                    &tex,
                    image.bytes(),
                    image.row_bytes() as u32,
                    size,
                    mip,
                    z,
                );
            } else {
                let size = extent(image.width(), image.height());
                upload(gpu, &tex, &image.rgba8()?, image.width() * 4, size, mip, z);
            }
        }
        // Limit pending CPU staging memory on large texture arrays.
        if (z + 1) % 32 == 0 {
            gpu.queue.submit([]);
            gpu.check()?;
        }
    }
    let view = tex.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    gpu.check()?;
    Ok(gpu.device.create_bind_group(&BindGroupDescriptor {
        label: Some("Layered surfaces"),
        layout,
        entries: &[binding(0, BindingResource::TextureView(&view))],
    }))
}
