use super::*;
use crate::interface::studio::{NAMES, Region, Regions, StudioButton};

impl Canvas<'_> {
    pub(super) fn group(
        &mut self,
        ui: &Interface,
        boxes: &mut Regions,
        region: Region,
        draw: impl FnOnce(&mut Self),
    ) {
        let start = self.data.len();
        let i = region as usize;
        self.field = None;
        draw(self);
        let layout = ui.mode_hud.layout;
        let mut placement = layout.all()[i];
        if region == Region::Vertical {
            placement.percent = (100. * layout.vertical_scale()).round() as u16;
        }
        if self.data.len() == start
            || (region != Region::Speed && !ui.in_studio() && placement == Default::default())
        {
            return;
        }
        let scale = self.a.scale;
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for q in &self.data[start..] {
            for axis in 0..2 {
                let center = q.rect[axis] / scale;
                let half = q.rect[axis + 2] * 0.5 / scale;
                lo[axis] = lo[axis].min(center - half);
                hi[axis] = hi[axis].max(center + half);
            }
        }
        if let Some([x, y, w, h]) = self.field {
            lo = [x, y];
            hi = [x + w, y + h];
        }
        let bounds = [lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]];
        let (rect, factor) = placement.resolve(self.size, ui.options.safe_zone, bounds);
        for axis in 0..2 {
            let pivot = (lo[axis] + hi[axis]) * 0.5;
            let next = rect[axis] + rect[axis + 2] * 0.5;
            for q in &mut self.data[start..] {
                q.rect[axis] = next * scale + (q.rect[axis] - pivot * scale) * factor;
                q.rect[axis + 2] *= factor;
                if q.style[0] >= 0. {
                    q.style[axis] *= factor;
                } else {
                    let half = q.rect[axis + 2] * 0.5;
                    q.rect[axis] = (q.rect[axis] - half).round() + half;
                }
            }
        }
        if region == Region::Speed {
            // Centre the two ink edges after pixel snapping. Equal advances
            // alone do not compensate for the side bearings of a leading 1.
            let center = ((2. * rect[0] + rect[2]) * scale).round() * 0.5;
            let digits = &mut self.data[start..];
            if let (Some(first), Some(last)) = (digits.first(), digits.last()) {
                let left = first.rect[0] - first.rect[2] * 0.5;
                let right = last.rect[0] + last.rect[2] * 0.5;
                let shift = (center - (left + right) * 0.5).round_ties_even();
                for q in &mut *digits {
                    q.rect[0] += shift;
                }

                // A fixed anchor can bisect a pixel when ink width changes
                // parity. Absorb at most one pixel in the trailing transparent
                // gutter. Keep every origin and the atlas texel pitch intact.
                if let Some(q) = digits.last_mut() {
                    let pad = 2. * (center - shift) - left - right;
                    q.style[1] = pad / q.rect[2];
                    q.rect[0] += pad * 0.5;
                    q.rect[2] += pad;
                }
            }
        }
        boxes[i] = rect;
    }

    pub(super) fn studio(&mut self, ui: &Interface, boxes: &Regions) {
        let s = &ui.studio;
        if s.snapped {
            self.rect([self.size[0] * 0.5 - 0.75, 0., 1.5, self.size[1]], 0., MINT);
        }
        for (i, &[x, y, w, h]) in boxes.iter().enumerate() {
            if w == 0. {
                continue;
            }
            let color = if s.selected == i {
                MINT
            } else {
                theme::alpha(SUB, 205)
            };
            self.shape([x - 4., y - 4., w + 8., h + 8.], 10., 1.5, 0., color);
            self.rect([x + w - 7., y + h - 7., 12., 12.], 3., color);
        }
        let panel = s.panel(self.size);
        let [x, y, width, height] = panel;
        self.modal(panel);
        let stance = if s.watching() { "Watch" } else { "Play" };
        let mode = if s.mode() == Some(carve_sim::Mode::Bhop) {
            "Bhop"
        } else {
            "Surf"
        };
        self.text(
            Label,
            &label!("{stance} HUD Studio   ·   {mode}"),
            x + 19.,
            y + 23.,
            PAPER,
        );
        self.right(
            Small,
            "Editing Normal",
            x + width - 19.,
            y + 23.,
            theme::SKY,
        );
        self.text(
            Small,
            "Drag to move or snap to center   ·   Corner or wheel to scale",
            x + 19.,
            y + 46.,
            SUB,
        );
        let placement = ui.mode_hud.layout.all()[s.selected];
        self.right(
            Body,
            &label!("{}    {}%", NAMES[s.selected], placement.percent),
            x + width - 19.,
            y + 76.,
            MINT,
        );
        let mut mode = ui.mode_hud;
        for (i, item) in s.toggles().enumerate() {
            let on = *item.setting(&mut mode);
            let bounds = s.cell(self.size, i);
            let [u, v, _, h] = bounds;
            let mid = v + h * 0.5;
            self.rect(bounds, 5., if on { KEY } else { theme::SURFACE });
            self.rect(
                [u + 9., mid - 2.5, 5., 5.],
                2.5,
                if on { MINT } else { theme::INK_3 },
            );
            self.text(
                Small,
                item.label(),
                u + 21.,
                mid,
                if on { PAPER } else { theme::INK_3 },
            );
        }
        self.rect([x + 18., y + height - 55., width - 36., 1.], 0., LINE);
        for button in StudioButton::ALL {
            let rect = button.bounds(panel);
            let [u, v, w, h] = rect;
            let (bg, fg) = if button == StudioButton::Save {
                (MINT, DARK)
            } else {
                (KEY, PAPER)
            };
            self.rect(rect, 6., bg);
            let text = match button {
                StudioButton::Preview => label!("Preview State   ·   {}   ▾", s.preview.label()),
                StudioButton::Reset => label!("Home   Reset"),
                StudioButton::Cancel => label!("Esc   Cancel"),
                StudioButton::Save => label!("Enter   Save"),
            };
            self.center(Small, &text, u + w * 0.5, v + h * 0.5, fg);
        }
    }
}

#[test]
fn suffixes_do_not_jitter_across_digit_counts_and_studio_transforms() -> anyhow::Result<()> {
    use super::super::atlas;
    use crate::{config::SafeZone, interface::studio::Placement};
    let mut quads = Vec::new();
    let mut ui = Interface::default();
    let mut comparisons = 0;
    for [w, h] in [[1920, 1080], [2560, 1440], [3440, 1440]] {
        let scale = atlas::scale(w, h);
        let a = atlas::Atlas::new(scale, false)?;
        for zone in [SafeZone::Wide, SafeZone::Full] {
            ui.options.safe_zone = zone;
            let mut canvas = Canvas {
                dropped: &mut 0,
                halo: true,
                field: None,
                a: &a,
                data: &mut quads,
                size: [w as f32 / scale, h as f32 / scale],
            };
            let inset = canvas.anchor(&ui, 0.025) * scale;
            let safe_w = if zone == SafeZone::Wide {
                w.min(16 * h / 9)
            } else {
                w
            };
            let expected = (w - safe_w) as f32 / 2. + 0.025 * safe_w as f32;
            assert!((inset - expected).abs() < 0.001);
            for (face, digits) in [
                (Speed, 4),
                (Speed, 5),
                (Label, 5),
                (Time, 6),
                (Body, 5),
                (Small, 6),
            ] {
                let width = canvas.width(face, "0") * digits as f32;
                let right = if face == Speed {
                    canvas.size[0] * 0.5 + width * 0.5
                } else {
                    canvas.anchor(&ui, 0.975)
                };
                let y = canvas.size[1] * 0.61;
                for percent in [60, 100, 115, 137, 200] {
                    ui.mode_hud.layout.timer = Placement {
                        x: if percent == 100 { 0 } else { -32 },
                        y: 0,
                        percent,
                    };
                    let mut bounds = Regions::default();
                    for c in '0'..='9' {
                        let mut reference = None;
                        for prefix in ["", "1", "12", "999", "1234", "−10", "↑45", "↓0", "+5"]
                        {
                            let s = label!("{prefix}{c}");
                            if s.chars().count() > digits {
                                continue;
                            }
                            canvas.data.clear();
                            canvas.group(&ui, &mut bounds, Region::Timer, |c| {
                                c.field = Some([right - width, y - 20., width, 40.]);
                                c.right(face, &s, right, y, PAPER);
                            });
                            let q = canvas.data.last().unwrap();
                            assert_eq!(q.uv, a.glyph(face, c).uv);
                            let origin = [q.rect[0] - 0.5 * q.rect[2], q.rect[1] - 0.5 * q.rect[3]];
                            assert!(
                                origin
                                    .into_iter()
                                    .all(|px| (px - px.round()).abs() < 0.00025)
                            );
                            assert_eq!(*reference.get_or_insert(origin), origin, "{s} {percent}%");
                            comparisons += 1;
                        }
                    }
                }
            }
        }
    }
    println!("fixed numerical fields samples={comparisons} horizontal_jitter_px=0");
    Ok(())
}
