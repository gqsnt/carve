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
        '⚠' => 14,
        '▾' => 15,
        '▸' => 16,
        '▶' => 17,
        '✓' => 18,
        '⚙' => 19,
        ' '..='~' | '\u{a0}'..='\u{17f}' => c as usize,
        '\u{400}'..='\u{4ff}' => 384 + c as usize - 0x400,
        _ => 20,
    }
}
// Rasterize the small UI marks at atlas creation. Both typefaces and
// both atlases use the same coverage, regardless of platform fonts.
fn symbol(c: char, size: f32, center: f32) -> (fontdue::Metrics, Vec<u8>) {
    let n = (size * if matches!(c, '▸' | '▾') { 0.64 } else { 1. }).round() as usize;
    let metrics = fontdue::Metrics {
        width: n,
        height: n,
        ymin: (center - n as f32 * 0.5).round() as i32,
        advance_width: n as f32 + 1.,
        ..Default::default()
    };
    let inside = |x: f32, y: f32| match c {
        '▾' => y > -0.55 && y < 0.86 - 1.5 * x.abs(),
        '▸' | '▶' => x > -0.65 && x < 0.94 - 1.7 * y.abs(),
        '✓' => ((x + 0.33).abs() * 1.15 + y - 0.57).abs() < 0.21 && (-0.88..0.87).contains(&x),
        '⚠' => {
            y < 0.81
                && y > x.abs() * 1.85 - 0.95
                && !(x.abs() < 0.097 && ((-0.31..0.25).contains(&y) || (0.4..0.59).contains(&y)))
        }
        '\u{fffd}' => {
            let r = x.abs() + y.abs();
            (0.66..0.97).contains(&r)
        }
        '⚙' => {
            let r = x.hypot(y);
            r > 0.34 && (r < 0.72 || r < 0.97 && (y.atan2(x) * 8.).cos() > 0.)
        }
        _ => false,
    };
    let mut pixels = vec![0u8; n * n];
    for (i, p) in pixels.iter_mut().enumerate() {
        let at = |pixel: usize, sub: usize| {
            (pixel as f32 + (sub as f32 + 0.5) * 0.25) * 2. / n as f32 - 1.
        };
        let coverage = (0..16)
            .filter(|s| inside(at(i % n, s % 4), at(i / n, s / 4)))
            .count();
        *p = (coverage * 255 / 16) as u8;
    }
    (metrics, pixels)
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
            // Unknown external characters occupy one visible cell. Use a
            // neutral outline, preserving the original string for copy.
            for c in std::iter::once('\u{fffd}')
                .chain(' '..='~')
                .chain('\u{a0}'..='\u{17f}')
                .chain('\u{400}'..='\u{4ff}')
                .chain("…›•—↑↓→←Δ−◆◀◇–⚠▾▸▶✓⚙".chars())
            {
                // The same 25 px face serves clocks and overlay headings.
                // Keep the large speed face numeric and names on the multilingual faces.
                if (f == Face::Speed || f == Face::Time && !c.is_ascii())
                    && !"0123456789:.+-−↑↓…·–—\u{fffd}".contains(c)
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
                let icon = "⚠▾▸▶✓⚙\u{fffd}".contains(c);
                if selected.lookup_glyph_index(c) == 0 && c != '?' && !icon {
                    glyphs[f as usize][index(c)] = glyphs[f as usize][index('\u{fffd}')];
                    continue;
                }
                let (m, p) = if icon {
                    symbol(c, size, center)
                } else {
                    selected.rasterize(c, size)
                };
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

#[test]
fn system_symbols_in_both_atlases() -> Result<()> {
    for menu in [false, true] {
        let a = Atlas::new(1.0, menu)?;
        for f in [Face::Small, Face::Body, Face::Label, Face::Mono] {
            let external = a.glyph(f, '界');
            assert_ne!(external.uv, a.glyph(f, '?').uv);
            assert!(external.advance > 0. && external.size[0] > 0.);
            for c in ('!'..='~').chain("…›•—↑↓→←Δ−◆◀◇–⚠▾▸▶✓⚙×·".chars())
            {
                let g = a.glyph(f, c);
                assert!(g.size[0] > 0. && g.size[1] > 0.);
                if c != '?' {
                    assert_ne!(g.uv, a.glyph(f, '?').uv, "{c}");
                }
                assert_ne!(g.uv, a.glyph(f, '\u{fffd}').uv, "{c}");
            }
        }
    }
    Ok(())
}
