use super::*;

fn rgb565(c: u16) -> [u8; 4] {
    let r = (c >> 11) as u8;
    let g = ((c >> 5) & 63) as u8;
    let b = (c & 31) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
        255,
    ]
}

fn colors(b: &[u8], alpha: bool) -> [[u8; 4]; 16] {
    let a = u16::from_le_bytes([b[0], b[1]]);
    let c = u16::from_le_bytes([b[2], b[3]]);
    let mut palette = [rgb565(a), rgb565(c), [0; 4], [0; 4]];
    for i in 0..4 {
        let x = u16::from(palette[0][i]);
        let y = u16::from(palette[1][i]);
        if alpha && a <= c {
            palette[2][i] = ((x + y) / 2) as u8;
        } else {
            palette[2][i] = ((2 * x + y) / 3) as u8;
            palette[3][i] = ((x + 2 * y) / 3) as u8;
        }
    }
    std::array::from_fn(|i| palette[((b[4 + i / 4] >> (2 * (i % 4))) & 3) as usize])
}

fn channel(b: &[u8]) -> [u8; 16] {
    let (a, c) = (u16::from(b[0]), u16::from(b[1]));
    let mut palette = [b[0], b[1], 0, 0, 0, 0, 0, 255];
    let divisor = if a > c { 7 } else { 5 };
    for i in 1..divisor {
        palette[i as usize + 1] = (((divisor - i) * a + i * c) / divisor) as u8;
    }
    let bits = u64::from_le_bytes([b[2], b[3], b[4], b[5], b[6], b[7], 0, 0]);
    std::array::from_fn(|i| palette[((bits >> (3 * i)) & 7) as usize])
}

fn tile(kind: Block, b: &[u8]) -> [[u8; 4]; 16] {
    match kind {
        Block::Bc1 => colors(b, true),
        Block::Bc2 | Block::Bc3 => {
            let mut out = colors(&b[8..], false);
            let alpha = if kind == Block::Bc2 {
                std::array::from_fn(|i| ((b[i / 2] >> (4 * (i % 2))) & 15) * 17)
            } else {
                channel(b)
            };
            for (p, a) in out.iter_mut().zip(alpha) {
                p[3] = a;
            }
            out
        }
        Block::Bc4 | Block::Bc5 => {
            let r = channel(b);
            let g = if kind == Block::Bc5 {
                channel(&b[8..])
            } else {
                [0; 16]
            };
            std::array::from_fn(|i| [r[i], g[i], 0, 255])
        }
    }
}
fn unorm(v: f32) -> u8 {
    (v * 255. + 0.5).clamp(0., 255.) as u8
}
fn half(v: u16) -> u8 {
    if v >= 0x8000 {
        return 0;
    }
    let exp = (v >> 10) & 31;
    if exp == 0 {
        return 0;
    }
    if exp == 31 {
        return if v == 0x7c00 { 255 } else { 0 };
    }
    unorm(f32::from_bits(
        ((u32::from(exp) + 112) << 23) | (u32::from(v & 1023) << 13),
    ))
}

fn pixel(kind: u32, v: &[u8]) -> [u8; 4] {
    let word = |i: usize| u16::from_le_bytes([v[i * 2], v[i * 2 + 1]]);
    let float = |i: usize| {
        unorm(f32::from_le_bytes([
            v[i * 4],
            v[i * 4 + 1],
            v[i * 4 + 2],
            v[i * 4 + 3],
        ]))
    };
    match kind {
        0 | 23 | 26 => [v[0], v[1], v[2], v[3]],
        1 => [v[3], v[2], v[1], v[0]],
        2 | 3 | 9 | 10 => {
            let (r, b) = if kind == 2 || kind == 9 {
                (v[0], v[2])
            } else {
                (v[2], v[0])
            };
            if kind >= 9 && [r, v[1], b] == [0, 0, 255] {
                [0; 4]
            } else {
                [r, v[1], b, 255]
            }
        }
        4 => {
            let [b, g, r, _] = rgb565(word(0));
            [r, g, b, 255]
        }
        5 => [v[0], v[0], v[0], 255],
        6 => [v[0], v[0], v[0], v[1]],
        8 => [255, 255, 255, v[0]],
        11 => [v[1], v[2], v[3], v[0]],
        12 => [v[2], v[1], v[0], v[3]],
        16 => [v[2], v[1], v[0], 255],
        17 => rgb565(word(0)),
        18 | 21 => {
            let w = word(0);
            let five = |n: u16| {
                let v = ((w >> n) & 31) as u8;
                (v << 3) | (v >> 2)
            };
            [
                five(10),
                five(5),
                five(0),
                if kind == 18 || w & 0x8000 != 0 {
                    255
                } else {
                    0
                },
            ]
        }
        19 => [v[1] & 15, v[0] >> 4, v[0] & 15, v[1] >> 4].map(|n| n * 17),
        22 => [v[0], v[1], 255, 255],
        24 => std::array::from_fn(|i| half(word(i))),
        25 => std::array::from_fn(|i| v[2 * i + 1]),
        27 => [float(0), 0, 0, 255],
        28 => [float(0), float(1), float(2), 255],
        29 => std::array::from_fn(float),
        _ => [0; 4], // Unsupported input is rejected when determining stride.
    }
}

pub(super) fn rgba(image: Image<'_>) -> Result<Vec<u8>> {
    let w = image.width as usize;
    let h = image.height as usize;
    ensure!(
        w * h <= LIMIT / 4,
        "RGBA conversion exceeds 64 MiB, use a smaller mip"
    );
    let mut out = vec![0u8; w * h * 4];
    if let Some(b) = image.block() {
        for (i, payload) in image.bytes.chunks_exact(b.bytes()).enumerate() {
            let (x, y) = (i % w.div_ceil(4) * 4, i / w.div_ceil(4) * 4);
            let pixels = tile(b, payload);
            for row in 0..4.min(h - y) {
                let offset = (w * (y + row) + x) * 4;
                let n = 4.min(w - x) * 4;
                out[offset..offset + n]
                    .copy_from_slice(&pixels[row * 4..row * 4 + 4].as_flattened()[..n]);
            }
        }
    } else {
        let size = stride(image.format)?;
        for (dst, src) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(image.bytes.chunks_exact(size))
        {
            dst.copy_from_slice(&pixel(image.format, src));
        }
    }
    Ok(out)
}
