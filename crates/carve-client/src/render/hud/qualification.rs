//! Pixel checks run through the production pipeline, including sRGB
//! attachment blending. The CPU mask identifies fully covered and neighboring
//! flat halo texels. Luminances come exclusively from the GPU readback.
use super::*;
#[cfg(feature = "audio")]
mod broadcast;
use crate::render::{Target, view_pass};
use anyhow::{Context, ensure};
use std::path::PathBuf;

impl Hud {
    #[cfg(feature = "audio")]
    pub(crate) fn quads(&self) -> usize {
        self.data.len()
    }

    #[cfg(feature = "audio")]
    pub(crate) fn halos(&self) -> usize {
        self.data.iter().filter(|q| q.style[0] == -3.).count()
    }

    #[cfg(feature = "audio")]
    pub(crate) fn check_strip(&self, surf: bool, left: bool, linear: bool) -> Result<()> {
        let scale = self.atlas.scale;
        let cx = self.logical[0] * 0.5 + if linear { 78. } else { 0. };
        let bottom = self.logical[1];
        let mut keys = 0;
        let mut dot = false;
        let mut turns = 0;
        let mut lit = 0;
        let mut rims = 0;
        for q in &self.data {
            let [u, v, w, h] = q.rect.map(|f| f / scale);
            if (u - cx).abs() > 84. || !(bottom - 160. ..=bottom - 96.).contains(&v) {
                continue;
            }
            ensure!(q.style[0] >= 0. && q.uv == [0.; 4], "text in strip");
            ensure!(w < 30. || h < 6., "card behind actions");
            if w == 25. && h == 22. {
                ensure!(q.color == theme::HALO, "key rim");
                rims += 1;
            }
            if w == 22. && h == 19. {
                ensure!(
                    [theme::INK_2, theme::MINT, theme::CORAL].contains(&q.color),
                    "key contrast"
                );
                keys += 1;
            }
            if w == 8. && h == 8. && q.color == theme::MINT {
                ensure!(
                    (u < cx) == left && (u - cx).abs() >= 12.,
                    "turn dot direction"
                );
                dot = true;
            }
            if (u - cx).abs() > 60.
                && (v - bottom + 125.).abs() < 5.
                && q.style[3].abs() > 0.1
                && q.color != theme::HALO
            {
                turns += 1;
                if q.color == theme::MINT {
                    ensure!((u < cx) == left, "wrong turn icon");
                    lit += 1;
                }
            }
        }
        ensure!(
            dot && keys == 6 && rims == 6,
            "keys={keys} rims={rims} dot={dot}"
        );
        ensure!(
            (turns, lit) == if surf { (8, 4) } else { (0, 0) },
            "turns {turns} lit {lit}"
        );
        println!(
            "HANDS strip keys={keys} rims={rims} glyphs=0 dot={dot} surf_turns={} active={}",
            turns / 4,
            lit / 4
        );
        Ok(())
    }

    /// Bound the complete vertex coverage, including the shader's 1px AA
    /// expansion, rotations and padded halo cells, even on ultrawide.
    #[cfg(feature = "audio")]
    pub(crate) fn broadcast(&self, scrub: bool) -> Result<Vec<[f32; 4]>> {
        let scale = self.atlas.scale;
        let h = self.logical[1];
        let mut shelf = Vec::new();
        let mut low = 0f32;
        let mut lane = h;
        let mut deltas = [false; 2];
        for q in &self.data {
            let [_, y, w, b] = q.rect;
            let [radius, _, cos, sin] = q.style;
            let pad = if radius >= 0. { 1. } else { 0. };
            let half = (b * 0.5 + pad) * cos.abs() + (w * 0.5 + pad) * sin.abs();
            let top = (y - half) / scale;
            let end = (y + half) / scale;
            ensure!(
                end <= 0.14 * h || top >= 0.81 * h,
                "middle {top}..{end} / {h}"
            );
            if end <= 0.14 * h {
                for (i, color) in [theme::MINT, theme::CORAL].into_iter().enumerate() {
                    if q.color == color && q.style[0] == -3. && y / scale > h * 0.035 + 48. {
                        deltas[i] = true;
                    }
                }
            } else if top < h - 90. {
                ensure!(
                    top >= h - 160. && end <= h - 96.,
                    "shelf bounds {top}..{end} / {h}"
                );
                ensure!(
                    q.style[0] < 0. || w < 30. * scale || b < 6. * scale,
                    "shelf panel"
                );
                ensure!(
                    !['↑', '↓']
                        .iter()
                        .any(|&c| q.uv == self.atlas.glyph(Face::Label, c).uv),
                    "stock vertical"
                );
                low = low.max(end);
                shelf.push(q.rect);
            } else {
                lane = lane.min(top);
            }
        }
        ensure!(deltas == [true, true], "missing opaque comparison");
        ensure!(
            shelf.len() > 30 && (lane < h) == scrub && lane - low >= 12.,
            "lane={lane} low={low} scrub={scrub}"
        );
        println!(
            "BAND middle=0 shelf={} clearance={:.3} scrub={scrub} card=0 deltas=2",
            shelf.len(),
            lane - low
        );
        Ok(shelf)
    }

    #[cfg(feature = "audio")]
    pub(crate) fn check_clear_center(&self) -> Result<()> {
        let [w, h] = self.logical.map(|v| v * self.atlas.scale);
        ensure!(self.data.len() > 20, "empty corner UI");
        for q in &self.data {
            let [x, y, a, b] = q.rect;
            ensure!(
                x + a * 0.5 <= 0.3 * w
                    || x - a * 0.5 >= 0.7 * w
                    || y + b * 0.5 <= 0.2 * h
                    || y - b * 0.5 >= 0.8 * h,
                "corner UI covers aim at {x},{y}"
            );
        }
        Ok(())
    }

    #[cfg(feature = "audio")]
    pub(crate) fn check_editor(&self, geometry: crate::chat::Geometry) -> Result<()> {
        let scale = self.atlas.scale;
        let [x, y, w, h] = geometry.rect;
        let start = self
            .data
            .iter()
            .position(|q| {
                q.rect
                    == [
                        (x + w * 0.5) * scale,
                        (y + h * 0.5) * scale,
                        w * scale,
                        h * scale,
                    ]
            })
            .context("modal panel")?;
        ensure!(
            self.data[start..].iter().all(|q| q.style[0] != -3.),
            "halo on modal chrome"
        );
        let center = self.logical[0] * 0.5;
        let edge = x + w;
        ensure!(
            edge < center - 120. && y + h < self.logical[1] * 0.90,
            "modal overlaps speed"
        );
        // Check the actual timer, speed and vz quads too, including atlas padding.
        for q in &self.data[..start] {
            let [u, v, a, b] = q.rect.map(|f| f / scale);
            if (u - center).abs() < 130. && v > 0.48 * self.logical[1] {
                ensure!(
                    u - a * 0.5 >= edge || v - b * 0.5 >= y + h,
                    "modal overlaps central telemetry"
                );
            }
        }
        println!("HANDS modal=[{x},{y},{w},{h}] modal_halos=0 center_clear=true");
        Ok(())
    }

    pub(crate) fn check_pause(&self, frame: &[u8]) -> Result<()> {
        let w = (self.logical[0] * self.atlas.scale).round() as usize;
        let source = Atlas::new(self.atlas.scale, false)?;
        let mut glyphs = 0;
        let mut ink = 0;
        let mut mint = 0;
        assert!(self.data.iter().all(|q| q.style[0] != -3.));
        let button = self
            .data
            .iter()
            .find(|q| q.color == theme::MINT && q.rect[2] > 250. * self.atlas.scale)
            .context("selected button")?;
        for q in self.data.iter().filter(|q| q.color == theme::BADGE_INK) {
            assert_eq!(q.style[0], -1.);
            assert!((q.rect[1] - button.rect[1]).abs() < button.rect[3] * 0.5);
            glyphs += 1;
            let [x, y, a, b] = q.rect;
            let u = (q.uv[0] * source.width as f32).round() as usize;
            let v = (q.uv[1] * source.height as f32).round() as usize;
            for dy in 0..b as usize {
                for dx in 0..a as usize {
                    let j = 2 * ((v + dy) * source.width + u + dx);
                    let px = (x - a * 0.5) as usize + dx;
                    let py = (y - b * 0.5) as usize + dy;
                    let off = 4 * (py * w + px);
                    let matches = |c: Color| {
                        frame[off..off + 4]
                            .iter()
                            .zip(c)
                            .all(|(&x, y)| x.abs_diff(y) <= 1)
                    };
                    match source.pixels[j..j + 2] {
                        [255, _] => {
                            assert!(matches(theme::BADGE_INK));
                            ink += 1;
                        }
                        // Probe just above/below each glyph, away from the adjacent letter.
                        [0, 240] if dx >= 5 && dx + 5 < a as usize => {
                            assert!(matches(theme::MINT), "dark halo at {px},{py}");
                            mint += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(glyphs, "ResumeESC".len());
        assert!(ink > 30 && mint > 20);
        println!(
            "paused glyphs={glyphs} dark_ink_pixels={ink} pristine_mint_halo_samples={mint} halo_quads=0"
        );
        Ok(())
    }

    pub(crate) fn check_speed(&self, frame: &[u8], speed: i32, bhop: bool) -> Result<()> {
        let [w, h] = self
            .logical
            .map(|v| (v * self.atlas.scale).round() as usize);
        let face = if bhop { Face::Label } else { Face::Speed };
        let glyph = |q: &Quad| ('0'..='9').any(|d| q.uv == self.atlas.glyph(face, d).uv);
        let y = if bhop { 0.914 } else { 0.61 };
        let speed_quads = self
            .data
            .iter()
            .filter(|q| {
                glyph(q)
                    && (q.rect[1] / h as f32 - y).abs() < 0.015
                    && (q.rect[0] / w as f32 - 0.5).abs() < 0.1
            })
            .collect::<Vec<_>>();
        assert_eq!(speed_quads.len(), speed.to_string().len());
        let mut left = w;
        let mut right = 0;
        for (q, c) in speed_quads.iter().zip(speed.to_string().chars()) {
            assert_eq!(q.uv, self.atlas.glyph(face, c).uv);
            assert_eq!(q.style[0], -3.);
            let [x, y, a, b] = q.rect;
            for py in (y - b * 0.5) as usize..(y + b * 0.5) as usize {
                for px in (x - a * 0.5) as usize..(x + a * 0.5) as usize {
                    let off = 4 * (py * w + px);
                    if frame[off..off + 3]
                        .iter()
                        .zip(q.color)
                        .all(|(&x, y)| x.abs_diff(y) <= 2)
                    {
                        left = left.min(px);
                        right = right.max(px + 1);
                    }
                }
            }
        }
        let offset = (left as f32 + right as f32 - w as f32) * 0.5;
        println!("speed={speed} {w}x{h} ink=[{left},{right}) offset_px={offset} bhop={bhop}");
        assert!(left < right && offset.abs() <= 1.);
        if bhop {
            for y in [0.88, 0.944] {
                assert!(
                    self.data
                        .iter()
                        .any(|q| (q.rect[1] / h as f32 - y).abs() < 0.012
                            && (q.rect[0] / w as f32 - 0.5).abs() < 0.03)
                );
            }
        } else {
            let arrow = self.atlas.glyph(Face::Label, '↓');
            let vz = self
                .data
                .iter()
                .find(|q| q.uv == arrow.uv)
                .context("vertical readout")?;
            assert!(vz.rect[0] - vz.rect[2] * 0.5 > right as f32);
        }
        Ok(())
    }

    pub(crate) fn check_history(&self) -> Result<()> {
        let [w, h] = self.logical.map(|v| v * self.atlas.scale);
        let row = self
            .data
            .iter()
            .filter(|q| q.rect[0] < w * 0.35 && (q.rect[1] / h - 0.66).abs() < 0.02);
        let mut accents = 0;
        let mut neutral = 0;
        for q in row {
            let mut ink = q.color;
            ink[3] = 255;
            if theme::BANDS.contains(&ink) {
                accents += 1
            } else {
                assert!([theme::INK, theme::INK_2].contains(&ink));
                neutral += 1;
            }
        }
        println!("ssj neutral={neutral} gain_sync_accent={accents}");
        ensure!(accents == 6 && neutral > accents, "unexpected SSJ accents");
        Ok(())
    }

    pub(crate) fn check_flow(&self, bhop: bool) -> Result<()> {
        ensure!(
            self.data.capacity() == LIMIT && self.data.len() < LIMIT,
            "HUD capacity"
        );
        let [w, h] = self.logical.map(|v| v * self.atlas.scale);
        let mut intrusion = 0;
        let mut plates = 0;
        for q in &self.data {
            let [x, y, a, b] = q.rect;
            if q.style[0] == -4. || (q.style[0] >= 0. && a > 8. && b > 8.) {
                plates += 1;
            }
            if x + 0.5 * a > 0.35 * w
                && x - 0.5 * a < 0.65 * w
                && y + 0.5 * b > 0.45 * h
                && y - 0.5 * b < 0.85 * h
            {
                intrusion += 1;
            }
            if q.style[0] == -3. {
                ensure!(
                    (x - a * 0.5).fract() == 0. && (y - b * 0.5).fract() == 0.,
                    "unsnapped glyph"
                );
            }
        }
        println!(
            "flow quads={} plates={plates} center={intrusion} bhop={bhop}",
            self.data.len()
        );
        ensure!(plates == 0 && (!bhop || intrusion == 0), "flow obstruction");
        Ok(())
    }
}

fn luminance(rgb: &[u8]) -> f64 {
    let c = |b: u8| {
        let v = f64::from(b) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    c(rgb[0]) * 0.2126 + c(rgb[1]) * 0.7152 + c(rgb[2]) * 0.0722
}

#[test]
#[ignore = "Vulkan offscreen contrast and PNG receipts"]
fn flow_contrast() -> Result<()> {
    use theme::*;
    const TOKENS: [(&str, Color); 16] = [
        ("INK", INK),
        ("INK_2", INK_2),
        ("INK_3", INK_3),
        ("MINT", MINT),
        ("CORAL", CORAL),
        ("AMBER", AMBER),
        ("GOLD", GOLD),
        ("VIOLET", VIOLET),
        ("SAND", SAND),
        ("SKY", SKY),
        ("UP", UP),
        ("DOWN", DOWN),
        ("POOR", CVD[0]),
        ("OKAY", CVD[1]),
        ("GOOD", CVD[2]),
        ("ELITE", CVD[3]),
    ];
    let out = PathBuf::from(std::env::var("CARVE_CAPTURE_DIR")?);
    std::fs::create_dir_all(&out)?;
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let info = gpu.adapter.get_info();
    println!(
        "contrast {} {:?} {}",
        info.name, info.backend, info.driver_info
    );
    for [w, h] in [[1920, 1080], [2560, 1440], [3440, 1440]] {
        let target = Target::new(&gpu, w, h)?;
        let mut hud = Hud::new(&gpu, Target::FORMAT, [w, h], Default::default(), 1.)?;
        let source = Atlas::new(hud.atlas.scale, false)?;
        for (label, bg) in [("white", [255; 4]), ("night", HALO)] {
            let [width, height] = hud.logical;
            hud.data.clear();
            let mut canvas = Canvas {
                halo: true,
                field: None,
                a: &hud.atlas,
                data: &mut hud.data,
                size: hud.logical,
            };
            canvas.rect([0., 0., width, height], 0., bg);
            let mut specimens = Vec::new();
            for (i, (name, color)) in TOKENS.into_iter().enumerate() {
                let x = (0.5 + (i % 4) as f32) * width / 4.;
                let y = (0.5 + (i / 4) as f32) * height / 4.;
                canvas.center(Face::Label, name, x, y - 50., color);
                for (j, face) in [
                    Face::Small,
                    Face::Body,
                    Face::Label,
                    Face::Time,
                    Face::Speed,
                ]
                .into_iter()
                .enumerate()
                {
                    let index = canvas.data.len();
                    canvas.center(face, "8", x + (j as f32 - 2.) * 52., y + 5., color);
                    specimens.push((index, i));
                }
                canvas.center(Face::Mono, "+42   −16   ↑860", x, y + 54., color);
            }
            gpu.write_buffer(&hud.buffer, 0, cast_slice(&hud.data));
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let calls = hud.calls.get();
            {
                let mut pass = view_pass(&mut encoder, &target.color, &target.depth, None);
                hud.draw(&mut pass);
            }
            gpu.wait(gpu.submit(encoder)?)?;
            assert_eq!(hud.calls.get() - calls, 1);
            let frame = target.pixels(&gpu)?;
            assert_eq!(
                frame[4 * (10 * w + 10) as usize..4 * (10 * w + 11) as usize],
                bg
            );
            let mut results = [(1_f64, 0_f64, 0, 0); 16];
            for (index, i) in specimens {
                let q = hud.data[index];
                let [x, y, a, b] = q.rect;
                let left = (x - a / 2.).round() as usize;
                let top = (y - b / 2.).round() as usize;
                let u = (q.uv[0] * source.width as f32).round() as usize;
                let v = (q.uv[1] * source.height as f32).round() as usize;
                let (fg, halo, ink_pixels, halo_pixels) = &mut results[i];
                for dx in 0..a as usize {
                    for dy in 0..b as usize {
                        let j = 2 * ((v + dy) * source.width + u + dx);
                        let off = 4 * ((top + dy) * w as usize + left + dx);
                        let rgb = &frame[off..off + 3];
                        match source.pixels[j..j + 2] {
                            [255, _] => {
                                assert!(
                                    rgb.iter()
                                        .zip(TOKENS[i].1)
                                        .all(|(&x, y)| x.abs_diff(y) <= 1)
                                );
                                *fg = fg.min(luminance(rgb));
                                *ink_pixels += 1;
                            }
                            [0, 240] => {
                                *halo = halo.max(luminance(rgb));
                                *halo_pixels += 1;
                            }
                            _ => (),
                        }
                    }
                }
            }
            for (i, (fg, halo, a, b)) in results.into_iter().enumerate() {
                let ratio = (fg + 0.05) / (halo + 0.05);
                let name = TOKENS[i].0;
                println!(
                    "wcag {w}x{h} {label} {name} fg={fg:.5} halo={halo:.5} solid_n={a} halo_n={b} ratio={ratio:.4}"
                );
                ensure!(a > 0 && b > 0 && ratio >= 4.5, "contrast {name}: {ratio}");
            }
            target.save(&gpu, &out.join(format!("{w}x{h}-contrast-{label}.png")))?;
            gpu.check()?;
            println!("{w}x{h} {label} opaque draws=1 validation={}", gpu.errors());
            assert_eq!(gpu.errors(), 0);
        }
    }
    Ok(())
}
