//! Authored colors stay in sRGB bytes through the instance buffer. The
//! overlay vertex shader performs the IEC 61966-2-1 transfer before blending.
use super::Color;

const fn rgb(value: u32) -> Color {
    let [_, r, g, b] = value.to_be_bytes();
    [r, g, b, 255]
}
pub const INK: Color = rgb(0xf5f8fc);
pub const INK_2: Color = rgb(0xb4c5d3);
pub const INK_3: Color = rgb(0x8a9bad);
pub const MINT: Color = rgb(0x58efc9);
pub const CORAL: Color = rgb(0xff8f85);
pub const AMBER: Color = rgb(0xf8ca76);
pub const GOLD: Color = rgb(0xffd166);
#[cfg(test)]
pub const VIOLET: Color = rgb(0xc9a2ff);
pub const SKY: Color = rgb(0x8cc8ff);
pub const SAND: Color = rgb(0xffb27a);
pub const HALO: Color = rgb(0x05080d);
pub const BACKDROP: Color = HALO;
pub const SURFACE: Color = rgb(0x0b1827);
pub const SURFACE_HI: Color = rgb(0x13253a);
pub const BADGE_INK: Color = rgb(0x07101a);
/// Ordinal badge fills, from WR and Top 10 through groups 1–6.
pub const BADGES: [Color; 8] = [
    rgb(0xffd86b),
    rgb(0xf3e9d1),
    rgb(0xb1d7ff),
    rgb(0xa0c2ee),
    rgb(0x90aedb),
    rgb(0x829fc7),
    rgb(0x758fb3),
    rgb(0x6982a3),
];
pub const UP: Color = rgb(0x7ed8ff);
pub const DOWN: Color = rgb(0xffb486);
pub const BANDS: [Color; 4] = [rgb(0xd9b7ac), rgb(0xd4d0b9), rgb(0xa6d7cd), rgb(0x9ec8ea)];
pub const CVD: [Color; 4] = [rgb(0xe69f00), rgb(0xf0e442), rgb(0x6cc3f0), rgb(0xffffff)];

pub const fn alpha(mut color: Color, opacity: u8) -> Color {
    color[3] = opacity;
    color
}
pub fn fade(mut color: Color, opacity: f32) -> Color {
    color[3] = (color[3] as f32 * opacity).round() as u8;
    color
}
pub fn tint(value: f32) -> Color {
    let target = if value < 0. { CORAL } else { MINT };
    std::array::from_fn(|i| {
        let v = f32::from(INK[i]);
        (v + (f32::from(target[i]) - v) * value.abs()).round() as u8
    })
}
