use anyhow::{Result, ensure};
use fontdue::Font;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Face {
    Small,
    Body,
    Label,
    Time,
    Speed,
    Mono,
    Link,
    Title,
    Brand,
}

#[derive(Clone, Copy, Default)]
pub struct Glyph {
    pub uv: [f32; 4],
    pub offset: [f32; 2],
    pub size: [f32; 2],
    pub advance: f32,
}

const GLYPHS: usize = 384 + 0x100;
pub struct Atlas {
    pub scale: f32,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    glyphs: Vec<[Glyph; GLYPHS]>,
}
fn index(c: char) -> usize {
    match c {
        '…' => 0,
        '›' => 1,
        '•' => 2,
        '—' => 3,
        '↑' => 4,
        '↓' => 5,
        '→' => 6,
        '←' => 7,
        'Δ' => 8,
        ' '..='~' | '\u{a0}'..='\u{17f}' => c as usize,
        '\u{400}'..='\u{4ff}' => 384 + c as usize - 0x400,
        _ => b'?' as usize,
    }
}
pub fn scale(width: u32, height: u32) -> f32 {
    let s = (height as f32 / 920.)
        .clamp(0.78, 2.25)
        .min(width as f32 / 910.);
    (s * 16.).round().max(8.) / 16.
}

pub fn menu_scale(width: u32, height: u32) -> f32 {
    let (w, h) = (width as f32, height as f32);
    let s = (h / 870.).clamp(0.86, 2.25).min(w / 1060.).min(h / 620.);
    ((s * 16.).floor() / 16.).max(0.25)
}

impl Atlas {
    pub fn new(scale: f32, menu: bool) -> Result<Self> {
        let face = |bytes: &'static [u8]| {
            Font::from_bytes(bytes, fontdue::FontSettings::default()).map_err(anyhow::Error::msg)
        };
        let sans = face(uzor_fonts::INTER_700)?;
        let mono = face(uzor_fonts::JETBRAINS_MONO_REGULAR)?;
        let width = if scale <= 1.5 { 1024 } else { 2048 };
        let mut data = vec![0; 2 * width];
        let mut glyphs = vec![[Glyph::default(); GLYPHS]; if menu { 9 } else { 6 }];
        let (mut x, mut y, mut h) = (1usize, 1usize, 0usize);
        for (f, px, font) in [
            (Face::Small, 12., &sans),
            (Face::Body, 15., &sans),
            (Face::Label, 18., &sans),
            (Face::Time, 25., &sans),
            (Face::Speed, 38., &sans),
            (Face::Mono, 15., &mono),
            (Face::Link, 21., &sans),
            (Face::Title, 36., &sans),
            (Face::Brand, 76., &sans),
        ] {
            if f as usize >= glyphs.len() {
                break;
            }
            let size = f32::round(px * scale).max(8.);
            let center = font.metrics('H', size).height as f32 * 0.5;
            let number = ('0'..='9')
                .map(|c| font.metrics(c, size).advance_width)
                .fold(0., f32::max);
            for c in (' '..='~')
                .chain('\u{a0}'..='\u{17f}')
                .chain('\u{400}'..='\u{4ff}')
                .chain("…›•—↑↓→←Δ".chars())
            {
                if matches!(f, Face::Time | Face::Speed) && !"0123456789:.+-".contains(c) {
                    continue;
                }
                if f == Face::Brand && !"carve".contains(c) {
                    continue;
                }
                let selected = if font.lookup_glyph_index(c) == 0 {
                    &sans
                } else {
                    font
                };
                if selected.lookup_glyph_index(c) == 0 && c != '?' {
                    glyphs[f as usize][index(c)] = glyphs[f as usize][index('?')];
                    continue;
                }
                let (m, p) = selected.rasterize(c, size);
                let advance = if c.is_ascii_digit() {
                    number
                } else {
                    m.advance_width
                };
                if x + m.width + 2 > width {
                    x = 1;
                    y += h + 2;
                    h = 0;
                }
                ensure!(y + m.height < 4096, "HUD atlas size");
                data.resize(data.len().max((y + m.height + 1) * width), 0);
                if m.width != 0 {
                    for (dy, r) in p.chunks_exact(m.width).enumerate() {
                        let start = (y + dy) * width + x;
                        data[start..start + m.width].copy_from_slice(r);
                    }
                }
                glyphs[f as usize][index(c)] = Glyph {
                    uv: [x as f32, y as f32, m.width as f32, m.height as f32],
                    offset: [
                        m.xmin as f32 + (advance - m.advance_width) * 0.5,
                        center - (m.ymin as f32 + m.height as f32),
                    ],
                    size: [m.width as f32, m.height as f32],
                    advance,
                };
                x += m.width + 2;
                h = h.max(m.height);
            }
        }
        let height = data.len() / width;
        for table in &mut glyphs {
            for g in table {
                g.uv[0] /= width as f32;
                g.uv[1] /= height as f32;
                g.uv[2] /= width as f32;
                g.uv[3] /= height as f32;
            }
        }
        Ok(Self {
            scale,
            width,
            height,
            pixels: data,
            glyphs,
        })
    }
    pub fn glyph(&self, f: Face, c: char) -> Glyph {
        self.glyphs[f as usize][index(c)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extended_names_have_real_glyphs_at_menu_and_hud_scales() -> Result<()> {
        for (size, menu) in [(0.8, false), (1.2, true), (2.25, true)] {
            let atlas = Atlas::new(size, menu)?;
            for c in "ČŁœŠŤŽБегунЯяЁёЇ".chars() {
                for face in [Face::Body, Face::Mono] {
                    let g = atlas.glyph(face, c);
                    assert!(g.advance > 0. && g.size[0] > 0.);
                    assert_ne!(g.uv, atlas.glyph(face, '?').uv, "{c}");
                }
            }
        }
        Ok(())
    }
}
