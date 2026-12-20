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
    pub(crate) fn dropped(&self) -> usize {
        self.dropped
    }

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
    pub(crate) fn check_scoreboard(&self) -> Result<()> {
        let [w, h] = self.logical.map(|v| v * self.atlas.scale);
        let [x, y, a, b] = self
            .data
            .iter()
            .find(|q| q.color == theme::alpha(theme::SURFACE, 242))
            .context("scoreboard panel")?
            .rect;
        ensure!(
            (x - w / 2.).abs() < 1. && (y - h / 2.).abs() < 1. && a < w && b < h,
            "centered scoreboard"
        );
        let text = self.data.iter().filter(|q| q.style[0] == -1.);
        ensure!(
            text.clone().count() > 100
                && text.clone().any(|q| q.color == theme::MINT)
                && self.halos() == 0,
            "scoreboard ink"
        );
        ensure!(
            text.map(|q| q.rect)
                .all(|[cx, cy, _, _]| (cx - x).abs() <= a / 2. && (cy - y).abs() <= b / 2.),
            "scoreboard overflow"
        );
        Ok(())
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
        let [width, height] = self.logical;
        let center = width * 0.5;
        let edge = x + w;
        let console = y < height * 0.05;
        if console {
            ensure!(
                ((x + w / 2.) - center).abs() < 0.5
                    && (y - 0.024 * height).abs() < 0.5
                    && x >= 0.
                    && edge <= width
                    && y + h < height,
                "console must stay centered at the top"
            );
        } else {
            ensure!(
                edge < center && (y + h - 0.968 * height).abs() < 0.5,
                "chat must stay bottom left"
            );
            for q in &self.data[..start] {
                let [u, v, a, b] = q.rect.map(|f| f / scale);
                if (u - center).abs() < 130. && v > 0.48 * height {
                    ensure!(
                        u - a * 0.5 >= edge || v - b * 0.5 >= y + h,
                        "chat overlaps central telemetry"
                    );
                }
            }
        }
        println!("HANDS modal=[{x},{y},{w},{h}] modal_halos=0 top_console={console}");
        Ok(())
    }

    pub(crate) fn check_pause(&self, frame: &[u8]) -> Result<()> {
        let [w, h] = self.viewport.map(|v| v as usize);
        let s = self.atlas.scale;
        let [x, y, width, height] = self
            .data
            .iter()
            .find(|q| q.color == lobby::GLASS)
            .context("translucent floating shell")?
            .rect;
        ensure!(
            (x - w as f32 / 2.).abs() < 1. && (y - h as f32 / 2.).abs() < 1.,
            "centered shell"
        );
        ensure!(
            width < w as f32
                && height < h as f32
                && width <= 1100. * s + 1.
                && height <= 720. * s + 1.,
            "shell covers play"
        );
        ensure!(
            self.data.iter().all(|q| q.style[0] != -3.) && frame.len() == w * h * 4,
            "overlay geometry"
        );
        let glyphs = self
            .data
            .iter()
            .filter(|q| q.style[0] == -1. && q.color == theme::MINT)
            .count();
        let pixels = frame
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px.iter().zip(theme::MINT).all(|(&x, y)| x.abs_diff(y) <= 1))
            .count();
        ensure!(glyphs > 2 && pixels > 40, "missing active tab ink");
        println!("HANDS shell={width}x{height} mint_ink={pixels} glyphs={glyphs} halos=0");
        Ok(())
    }

    /// The diagnostic frame keeps the exact 3D view and all panel fills,
    /// suppressing only non-halo text. Submitted independently of timing.
    #[cfg(feature = "audio")]
    pub(crate) fn plate(&self, gpu: &Gpu) {
        let mut quads = self.data.clone();
        for q in &mut quads {
            if q.style[0] == -1. {
                q.color[3] = 0;
            }
        }
        gpu.write_buffer(&self.buffer, 0, cast_slice(&quads));
    }

    #[cfg(feature = "audio")]
    pub(crate) fn check_ink(&self, tag: &str, frame: &[u8], plate: &[u8]) -> Result<f64> {
        let [w, h] = self.viewport.map(|v| v as usize);
        ensure!(
            frame.len() == w * h * 4 && plate.len() == frame.len(),
            "invalid readback"
        );
        ensure!(
            self.data.len() < LIMIT && !self.data.is_empty(),
            "HUD instance count"
        );
        ensure!(
            self.atlas.missing.get().is_none(),
            "missing glyph {tag} {:?}",
            self.atlas.missing.take()
        );
        let mut minimum = 21.0_f64;
        let mut worst = (0, 0, [0; 4]);
        let mut checked = 0usize;
        let mut glyphs = 0usize;
        for q in self
            .data
            .iter()
            .filter(|q| q.style[0] == -1. && q.color[3] == 255)
        {
            let [x, y, a, b] = q.rect;
            let mut ink = false;
            for row in ((y - b / 2.) as usize)..((y + b / 2.) as usize).min(h) {
                for col in ((x - a / 2.) as usize)..((x + a / 2.) as usize).min(w) {
                    let i = 4 * (row * w + col);
                    let pixel = &frame[i..i + 3];
                    if !pixel.iter().zip(q.color).all(|(&c, v)| c.abs_diff(v) <= 1)
                        || pixel == &plate[i..i + 3]
                    {
                        continue;
                    }
                    let a = luminance(pixel);
                    let b = luminance(&plate[i..i + 3]);
                    let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    if contrast < minimum {
                        minimum = contrast;
                        worst = (col, row, q.color);
                    }
                    ink = true;
                    checked += 1;
                }
            }
            glyphs += usize::from(ink);
        }
        println!(
            "INK {tag} min={minimum:.4} samples={checked} glyphs={glyphs} missing=0 worst={worst:?}"
        );
        ensure!(
            checked > 100 && glyphs > 10,
            "insufficient contrast samples"
        );
        Ok(minimum)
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
        let mut hud = Hud::new(&gpu, Target::FORMAT, [w, h], 1.)?;
        let source = Atlas::new(hud.atlas.scale, false)?;
        for (label, bg) in [("white", [255; 4]), ("night", HALO)] {
            let [width, height] = hud.logical;
            hud.data.clear();
            let mut canvas = Canvas {
                dropped: &mut hud.dropped,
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
