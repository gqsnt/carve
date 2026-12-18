use super::*;
use carve_assets::vtf::Block;
use materials::Surface;

pub(super) fn write(l: &Library) -> Result<Vec<u8>> {
    let mut w = Writer::default();
    w.word(l.limit);
    for v in l.blend_sheets {
        w.short(v)
    }
    w.word(l.groups.len() as u32);
    for sheet in &l.groups {
        let d = sheet.dimensions;
        w.word(d.width);
        w.word(d.height);
        w.byte(d.mips);
        w.byte(match d.block {
            None => 0,
            Some(Block::Bc1) => 1,
            Some(Block::Bc2) => 2,
            Some(Block::Bc3) => 3,
            _ => bail!("unsupported block"),
        });
        w.short(u16::try_from(sheet.layers.len())?);
        for layer in &sheet.layers {
            w.string(&layer.path)?;
            w.short(layer.frame)
        }
    }
    w.word(l.entries.len() as u32);
    ensure!(
        l.references.len() == l.entries.len() && l.fallback.len() == l.entries.len(),
        "inconsistent materials"
    );
    for ((m, reference), fallback) in l.entries.iter().zip(&l.references).zip(&l.fallback) {
        w.string(&reference.path)?;
        w.byte(reference.semantic as u8);
        w.byte(u8::from(m.skip));
        w.batch(m.batch);
        w.floats(*fallback);
        let p = m.paint;
        w.floats(p.tint);
        for n in p.params {
            w.word(n);
        }
        for a in [p.u, p.v, p.u2, p.v2] {
            w.floats(a);
        }
    }
    Ok(w.0)
}

pub(super) fn read(bytes: &[u8]) -> Result<(Library, u64)> {
    let mut r = Reader(bytes);
    let limit = r.word()?;
    ensure!((64..=4096).contains(&limit), "invalid texture limit");
    let mut l = Library::new(limit);
    for v in &mut l.blend_sheets {
        *v = r.short()?;
    }
    let groups = r.records(4097, 12)?;
    ensure!(
        l.blend_sheets.iter().all(|&id| usize::from(id) < groups),
        "blend table out of bounds"
    );
    l.groups.clear();
    let mut vram = 0u64;
    for i in 0..groups {
        let (width, height, mips) = (r.word()?, r.word()?, r.byte()?);
        ensure!(
            (1..=4096).contains(&width)
                && (1..=4096).contains(&height)
                && mips > 0
                && u32::from(mips) <= 1 + width.max(height).ilog2(),
            "invalid texture dimensions"
        );
        let block = match r.byte()? {
            0 => None,
            1 => Some(Block::Bc1),
            2 => Some(Block::Bc2),
            3 => Some(Block::Bc3),
            _ => bail!("invalid compression"),
        };
        ensure!(
            block.is_none() || (width.is_multiple_of(4) && height.is_multiple_of(4)),
            "unaligned blocks"
        );
        let n = usize::from(r.short()?);
        ensure!(
            if i == 0 {
                n == 0 && width == 1 && height == 1 && mips == 1
            } else {
                (1..=256).contains(&n)
            },
            "invalid texture array"
        );
        l.stats.textures += n;
        ensure!(l.stats.textures <= 4096, "visual texture count");
        for j in 0..mips {
            let (w, h) = (
                u64::from((width >> j).max(1)),
                u64::from((height >> j).max(1)),
            );
            let size = block.map_or(w * h * 4, |b| {
                w.div_ceil(4) * h.div_ceil(4) * b.bytes() as u64
            });
            vram += size * n.max(1) as u64;
            ensure!(vram <= 512 << 20, "texture VRAM exceeds 512 MiB");
        }
        let mut layers = Vec::with_capacity(n);
        for _ in 0..n {
            let path = r.string()?;
            ensure!(
                carve_assets::normalize(&path).is_some() && path.ends_with(".vtf"),
                "invalid texture reference"
            );
            layers.push(Layer {
                path,
                frame: r.short()?,
                vtf: None,
            });
        }
        l.groups.push(Sheets {
            dimensions: Dimensions {
                width,
                height,
                mips,
                block,
            },
            layers,
        });
    }
    let materials = r.records(65536, 121)?;
    ensure!(materials > 0, "empty library");
    for _ in 0..materials {
        let path = r.string()?;
        ensure!(
            carve_assets::normalize(&path).is_some(),
            "invalid material reference"
        );
        let semantic = Semantic::ALL
            .get(usize::from(r.byte()?))
            .copied()
            .context("unknown semantic class")?;
        let skip = r.flag()?;
        let batch = r.batch(groups)?;
        let fallback = r.floats()?;
        let paint = Paint {
            tint: r.floats()?,
            params: [r.word()?, r.word()?, r.word()?, r.word()?],
            u: r.floats()?,
            v: r.floats()?,
            u2: r.floats()?,
            v2: r.floats()?,
        };
        let [a, b, flags, cutoff] = paint.params;
        let slot = (a >> 16) as usize;
        ensure!(
            slot == 0 || (slot <= BLEND_SHEETS && l.blend_sheets[slot - 1] == batch.primary),
            "blend slot"
        );
        ensure!(
            (flags & !materials::BENEATH) >> 12 == semantic as u32
                && (flags & materials::BENEATH == 0 || flags & 64 != 0)
                && f32::from_bits(cutoff).is_finite(),
            "bad material flags"
        );
        for (i, (sheet, layer)) in [(batch.primary, a & 0xffff), (batch.secondary, b)]
            .into_iter()
            .enumerate()
        {
            let depth = l.groups[usize::from(sheet)].layers.len().max(1);
            ensure!(
                (layer as usize) < depth && (flags & (1 << i) != 0) == (sheet != 0),
                "bad array layer"
            );
        }
        l.stats.fallbacks += usize::from(batch.primary == 0 && !skip);
        l.references.push(MaterialRef { path, semantic });
        l.fallback.push(fallback);
        l.entries.push(Surface { paint, batch, skip });
    }
    l.stats.materials = materials;
    r.finish()?;
    Ok((l, vram))
}
