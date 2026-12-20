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
    #[cfg(test)]
    pub(super) missing: std::cell::Cell<Option<char>>,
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
        '−' => 9,
        '◆' => 10,
        '◀' => 11,
        '◇' => 12,
        '–' => 13,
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

impl Face {
    fn halo(self) -> (f32, f32) {
        match self {
            Self::Speed | Self::Brand | Self::Title => (1.5, 4.5),
            Self::Time | Self::Link => (1.2, 3.5),
            _ => (1., 3.),
        }
    }
}

/// Exact squared Euclidean distance to the nearest covered texel, truncated
/// only outside the visible halo. Two sweeps give the nearest horizontal
/// seed. The vertical minimum of dx² + dy² needs at most 11 rows here.
fn bake(coverage: &[u8], width: usize, face: Face) -> (Vec<[u8; 2]>, usize) {
    let (inner, outer) = face.halo();
    let radius = outer.ceil() as usize;
    let pad = radius + 1;
    let w = width + 2 * pad;
    let h = coverage.len() / width + 2 * pad;
    let mut pixels = vec![[0u8; 2]; w * h];
    let mut dx = vec![pad as u8; w * h];
    for (row, src) in coverage.chunks_exact(width).enumerate() {
        let start = (row + pad) * w;
        let line = &mut dx[start..start + w];
        for (i, &v) in src.iter().enumerate() {
            pixels[start + pad + i][0] = v;
            if v > 0 {
                line[pad + i] = 0;
            }
        }
        for i in 1..w {
            line[i] = line[i].min(line[i - 1] + 1);
        }
        for i in (0..w - 1).rev() {
            line[i] = line[i].min(line[i + 1] + 1);
        }
    }
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let mut sq = pad * pad;
            for j in y.saturating_sub(radius).max(pad)..=(y + radius).min(h - pad - 1) {
                let d = usize::from(dx[j * w + x]);
                let v = y.abs_diff(j);
                sq = sq.min(d * d + v * v);
            }
            let t = (((sq as f32).sqrt() - inner) / (outer - inner)).clamp(0., 1.);
            pixels[y * w + x][1] = (255. * 0.94 * (1. - t * t * (3. - 2. * t))).round() as u8;
        }
    }
    (pixels, pad)
}

impl Atlas {
    pub fn new(scale: f32, menu: bool) -> Result<Self> {
        let face = |bytes: &'static [u8]| {
            Font::from_bytes(bytes, fontdue::FontSettings::default()).map_err(anyhow::Error::msg)
        };
        let sans = face(uzor_fonts::INTER_700)?;
        let mono = face(uzor_fonts::JETBRAINS_MONO_REGULAR)?;
        let width = if scale > 1.5 && menu { 4096 } else { 2048 };
        let mut data = vec![0; 4 * width];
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
                .fold(0., f32::max)
                .round();
            for c in (' '..='~')
                .chain('\u{a0}'..='\u{17f}')
                .chain('\u{400}'..='\u{4ff}')
                .chain("…›•—↑↓→←Δ−◆◀◇–".chars())
            {
                // The same 25 px face serves clocks and overlay headings.
                // Keep the large speed face numeric and names on the multilingual faces.
                if (f == Face::Speed || f == Face::Time && !c.is_ascii())
                    && !"0123456789:.+-−↑↓…·–—".contains(c)
                {
                    continue;
                }
                if f == Face::Brand && !"carve0123456789+−↑↓".contains(c) {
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
                let advance = if c.is_ascii_digit() || "+−↑↓".contains(c) {
                    number
                } else {
                    m.advance_width
                };
                if m.width == 0 || m.height == 0 {
                    glyphs[f as usize][index(c)].advance = advance;
                    continue;
                }
                let (cell, pad) = bake(&p, m.width, f);
                let (cw, ch) = (m.width + 2 * pad, m.height + 2 * pad);
                if x + cw >= width {
                    x = 1;
                    y += h;
                    h = 0;
                }
                ensure!(y + ch < 4096 && x + cw < width, "HUD atlas size");
                data.resize(data.len().max((y + ch + 1) * width * 2), 0);
                for (dy, r) in cell.chunks_exact(cw).enumerate() {
                    let start = ((y + dy) * width + x) * 2;
                    data[start..start + cw * 2].copy_from_slice(r.as_flattened());
                }
                glyphs[f as usize][index(c)] = Glyph {
                    uv: [x as f32, y as f32, cw as f32, ch as f32],
                    offset: [
                        m.xmin as f32 + (advance - m.advance_width) * 0.5 - pad as f32,
                        center - (m.ymin as f32 + m.height as f32) - pad as f32,
                    ],
                    size: [cw as f32, ch as f32],
                    advance,
                };
                x += cw;
                h = h.max(ch);
            }
        }
        let height = data.len() / (2 * width);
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
            #[cfg(test)]
            missing: Default::default(),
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
            for c in "carveChannelsPlayMapsRecordsPracticebhop_lego2…".chars() {
                let g = atlas.glyph(Face::Time, c);
                assert!(g.advance > 0. && g.size[0] > 0., "heading {c}");
                assert_ne!(g.uv, atlas.glyph(Face::Time, '?').uv, "{c}");
            }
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

#[cfg(test)]
mod halo_tests {
    use super::*;
    #[test]
    fn exact_euclidean_halo_extents() {
        let mask = [0, 0, 254, 0, 0, 0, 0, 0, 0, 0, 0, 17];
        for f in [
            Face::Small,
            Face::Body,
            Face::Mono,
            Face::Label,
            Face::Time,
            Face::Speed,
        ] {
            let (inner, outer) = f.halo();
            let (pixels, pad) = bake(&mask, 4, f);
            assert_eq!(pad, outer.ceil() as usize + 1);
            let w = 4 + 2 * pad;
            for (i, &[r, g]) in pixels.iter().enumerate() {
                let x = (i % w) as f32 - pad as f32;
                let y = (i / w) as f32 - pad as f32;
                let dist = (x - 2.).hypot(y).min((x - 3.).hypot(y - 2.));
                let t = ((dist - inner) / (outer - inner)).clamp(0., 1.);
                let sr = if (x, y) == (2., 0.) {
                    254
                } else if (x, y) == (3., 2.) {
                    17
                } else {
                    0
                };
                assert_eq!(r, sr);
                assert_eq!(
                    g,
                    (0.94 * 255. * (1. - t * t * (3. - 2. * t))).round() as u8
                );
            }
        }
    }

    #[test]
    fn tabular_advances_include_signed_arrows_in_every_face() -> Result<()> {
        for scale in [0.5, 1., 1.1875, 1.5625, 2.25] {
            let a = Atlas::new(scale, true)?;
            assert_eq!(a.pixels.len(), a.width * a.height * 2);
            for f in [
                Face::Small,
                Face::Body,
                Face::Mono,
                Face::Label,
                Face::Time,
                Face::Speed,
                Face::Link,
                Face::Title,
                Face::Brand,
            ] {
                let advance = a.glyph(f, '0').advance;
                for c in "0123456789+−↑↓".chars() {
                    let g = a.glyph(f, c);
                    assert!(g.size[0] > 0.);
                    assert_eq!(g.advance, advance);
                }
            }
        }
        Ok(())
    }
}

#[test]
fn state_markers_have_distinct_glyphs() -> Result<()> {
    let a = Atlas::new(1., false)?;
    for c in "◆◀◇↑↓−→·".chars() {
        let g = a.glyph(Face::Small, c);
        assert!(g.size[0] > 0.);
        assert_ne!(
            g.uv,
            a.glyph(Face::Small, '?').uv,
            "{c} fell back to a question mark"
        );
    }
    Ok(())
}
