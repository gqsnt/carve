//! Pixel checks run through the production pipeline, including sRGB
//! attachment blending. The CPU mask identifies fully covered and neighboring
//! flat halo texels. Luminances come exclusively from the GPU readback.
use super::*;
use crate::render::{Target, view_pass};
use anyhow::ensure;
use std::path::PathBuf;

impl Hud {
    #[cfg(feature = "audio")]
    pub(crate) fn quads(&self) -> usize {
        self.data.len()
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
