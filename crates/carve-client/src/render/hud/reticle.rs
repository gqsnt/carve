use super::*;
use crate::config::{Reticle, Sight, Tint};

impl Canvas<'_> {
    /// Physical pixel dimensions at every UI scale. The optional keyline
    /// shares the same batch and geometry as the center mark.
    pub(super) fn reticle(&mut self, r: Reticle, [x, y]: [f32; 2], zoom: f32) {
        if r.style == Sight::Off || r.opacity == 0 {
            return;
        }
        let color = match r.color {
            Tint::Mint => theme::MINT,
            Tint::White => theme::INK,
            Tint::Sky => theme::SKY,
            Tint::Gold => theme::GOLD,
            Tint::Coral => theme::CORAL,
        };
        let px = zoom / self.a.scale;
        let size = f32::from(r.size);
        let t = f32::from(r.thickness);
        let gap = f32::from(r.gap);
        let opacity = f32::from(r.opacity) / 100.;
        for outline in [true, false] {
            if outline && !r.outline {
                continue;
            }
            let pad = if outline { 1. } else { 0. };
            let ink = theme::fade(if outline { [0, 0, 0, 210] } else { color }, opacity);
            let mut part = |dx: f32, dy: f32, w: f32, h: f32, radius: f32| {
                self.rect(
                    [
                        x + (dx - pad) * px,
                        y + (dy - pad) * px,
                        (w + 2. * pad) * px,
                        (h + 2. * pad) * px,
                    ],
                    radius * px,
                    ink,
                );
            };
            if matches!(r.style, Sight::Dot | Sight::Both) {
                let d = if r.style == Sight::Dot { size } else { t };
                part(-d / 2., -d / 2., d, d, d / 2. + pad);
            }
            if matches!(r.style, Sight::Cross | Sight::Both) {
                for edge in [-gap - size, gap] {
                    part(edge, -t / 2., size, t, 0.);
                    part(-t / 2., edge, t, size, 0.);
                }
            }
        }
    }
}
