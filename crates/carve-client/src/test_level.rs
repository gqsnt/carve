//! Synthetic levels shared by content and session tests.
use anyhow::Result;
use carve_bsp::lump::*;
use std::{fs, path::PathBuf};

/// Original one-leaf test arena, with no textures or external assets.
pub(crate) fn floor() -> Vec<u8> {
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
pub(crate) fn directory() -> Result<PathBuf> {
    let base = std::env::temp_dir();
    let path = base.join(format!(
        "carve-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir(&path)?;
    fs::create_dir(path.join("empty"))?;
    Ok(path)
}
