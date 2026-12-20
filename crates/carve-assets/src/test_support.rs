//! Tiny original binary fixtures for reader, scene, audio and GPU tests.
use crate::Assets;
use anyhow::{Context, Result};
use std::{fs, io::Write, path::PathBuf};

/// Mount a v1 directory archive with inline payloads through the real reader.
/// Drop all asset readers before removing the returned file on Windows.
pub fn archive(entries: &[(&str, &[u8])]) -> Result<(Assets, PathBuf)> {
    let mut index = vec![];
    let mut payload = vec![];
    for &(key, data) in entries {
        let (stem, ext) = key.rsplit_once('.').context("fixture extension")?;
        let (dir, name) = stem.rsplit_once('/').unwrap_or((" ", stem));
        index.extend(format!("{ext}\0{dir}\0{name}\0").as_bytes());
        index.extend(crc32fast::hash(data).to_le_bytes());
        index.extend(0u16.to_le_bytes());
        index.extend(0x7fffu16.to_le_bytes());
        index.extend(u32::try_from(payload.len())?.to_le_bytes());
        index.extend(u32::try_from(data.len())?.to_le_bytes());
        index.extend([255, 255, 0, 0]);
        payload.extend_from_slice(data);
    }
    index.push(0);
    let root = std::env::temp_dir();
    let mut tag = 0u32;
    let (path, mut file) = loop {
        let path = root.join(format!(
            "carve-fixture-{}-{tag}_dir.vpk",
            std::process::id()
        ));
        match fs::File::create_new(&path) {
            Ok(f) => break (path, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => tag += 1,
            Err(e) => return Err(e.into()),
        }
    };
    for v in [0x55aa1234, 1, u32::try_from(index.len())?] {
        file.write_all(&v.to_le_bytes())?;
    }
    file.write_all(&index)?;
    file.write_all(&payload)?;
    drop(file);
    let mut assets = Assets::default();
    assets.mount_vpk(&path)?;
    Ok((assets, path))
}

pub fn rgba(pixels: &[[u8; 4]], width: u16) -> Vec<u8> {
    let mut data = vec![0; 80];
    data[..4].copy_from_slice(b"VTF\0");
    data[4] = 7;
    data[8] = 2;
    data[12] = 80;
    data[16..18].copy_from_slice(&width.to_le_bytes());
    data[18..20].copy_from_slice(&((pixels.len() / usize::from(width)) as u16).to_le_bytes());
    data[24] = 1;
    data[56] = 1;
    data[57] = 13;
    data.extend_from_slice(pixels.as_flattened());
    data
}

pub fn ints(b: &mut [u8], start: usize, fields: &[u32]) {
    for (n, v) in fields.iter().enumerate() {
        let pos = start + 4 * n;
        b[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
    }
}

pub fn studio() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut m = vec![0; 720];
    m[..4].copy_from_slice(b"IDST");
    ints(&mut m, 4, &[48, 123]);
    ints(&mut m, 76, &[720]);
    ints(&mut m, 204, &[1, 240, 1, 304, 1, 1, 308, 1, 312]);
    ints(&mut m, 240, &[420]);
    ints(&mut m, 304, &[666]);
    m[660..666].copy_from_slice(b"brick\0");
    m[666..672].copy_from_slice(b"test\\\0");
    ints(&mut m, 316, &[1, 1, 16]);
    ints(&mut m, 328 + 72, &[1, 148, 4, 0]);
    ints(&mut m, 476, &[0, 0, 4, 0]);
    let mut v = vec![0; 280];
    v[..4].copy_from_slice(b"IDSV");
    ints(&mut v, 4, &[4, 123, 1, 4]);
    ints(&mut v, 48, &[2, 64, 88]);
    ints(&mut v, 64, &[0, 2, 2, 0, 0, 2]);
    for (idx, [a, b]) in [[1_f32, 0.], [1., 1.], [0., 0.], [0., 1.]]
        .into_iter()
        .enumerate()
    {
        ints(&mut v, 88 + idx * 48 + 16, &[a.to_bits(), b.to_bits()]);
    }
    let mut x = vec![0; 169];
    ints(&mut x, 0, &[7, 0, 0, 3, 123, 1, 0, 1, 36]);
    ints(&mut x, 36, &[1, 8, 1, 8, 1, 12, 0, 1, 9]);
    ints(&mut x, 73, &[4, 52, 4, 88, 1, 25]);
    ints(&mut x, 98, &[4, 0, 4, 0]);
    x[116] = 2;
    for i in 0..4 {
        x[125 + 9 * i + 4] = i as u8;
        x[161 + 2 * i] = i as u8;
    }
    (m, v, x)
}

/// Original one-leaf test arena, with no textures or external assets.
pub fn floor() -> Vec<u8> {
    use carve_bsp::lump::*;
    let mut dst = vec![0u8; 1036];
    dst[..4].copy_from_slice(b"VBSP");
    dst[4] = 20;
    let mut lump = |id: usize, data: &[u8]| {
        let at = 8 + id * 16;
        let pos = dst.len() as u32;
        dst[at..at + 4].copy_from_slice(&pos.to_le_bytes());
        dst[at + 4..at + 8].copy_from_slice(&(data.len() as u32).to_le_bytes());
        dst.extend(data);
    };
    lump(
        ENTITIES,
        br#"{"classname" "worldspawn"}{"classname" "info_player_terrorist" "origin" "0 0 1"}"#,
    );
    let mut model = vec![0; 48];
    for i in 0..6 {
        let edge = if i < 3 { -256f32 } else { 256. };
        model[i * 4..i * 4 + 4].copy_from_slice(&edge.to_le_bytes());
    }
    model[36..40].copy_from_slice(&(-1i32).to_le_bytes());
    lump(MODELS, &model);
    let mut leaf = [0; 56];
    leaf[26] = 1;
    lump(LEAVES, &leaf);
    lump(LEAF_BRUSHES, &[0, 0]);
    let mut brush = [0; 12];
    brush[4] = 6;
    brush[8] = 1;
    lump(BRUSHES, &brush);
    let mut planes = [0; 120];
    let mut sides = [0; 48];
    for i in 0..6 {
        let at = i * 20 + (i / 2) * 4;
        let sign = if i % 2 == 0 { 1f32 } else { -1. };
        let distance = if i == 4 { 0f32 } else { 256. };
        planes[at..at + 4].copy_from_slice(&sign.to_le_bytes());
        planes[i * 20 + 12..i * 20 + 16].copy_from_slice(&distance.to_le_bytes());
        sides[i * 8] = i as u8;
    }
    lump(PLANES, &planes);
    lump(BRUSH_SIDES, &sides);
    dst
}
