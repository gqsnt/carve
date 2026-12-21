use super::*;
use crate::chat::{Geometry, LOCAL_SSJ, Line, SsjTone};
use carve_net::chat;

impl Canvas<'_> {
    /// Channel, sender and body have independent bounds. A player's text
    /// cannot draw into the channel column or supply a second header.
    pub(super) fn chat_line(
        &mut self,
        ui: &Interface,
        line: &Line,
        [x, bottom, w, top]: [f32; 4],
    ) -> f32 {
        let tag = line.span;
        let color = match tag.channel {
            chat::SYSTEM => SUB,
            chat::STAFF => theme::AMBER,
            chat::RECORDS => MINT,
            chat::DIRECT | LOCAL_SSJ => theme::SKY,
            _ => SUB,
        };
        let label = if tag.channel == LOCAL_SSJ {
            "ssj"
        } else {
            ui.chat.channels.name(tag.channel).unwrap_or("channel")
        };
        let (sender, mut body) = tag.parts(&line.text).unwrap_or(("", line.as_str()));
        let sender = self.fit(Body, sender, (w * 0.28).min(128.));
        let offset = if sender.is_empty() {
            0.
        } else {
            self.width(Body, sender) + 11.
        };
        let pad = 2.;
        let left = x + 92.;
        let mut pieces = [""; 8];
        let mut starts = [0; 8];
        let mut count = 0;
        for (i, piece) in pieces.iter_mut().enumerate() {
            if body.is_empty() || bottom - pad - (i + 1) as f32 * 21. < top {
                break;
            }
            starts[i] = line.text.len() - body.len();
            *piece = self.fit(Body, body, w - 108. - if i == 0 { offset } else { 0. });
            if piece.len() < body.len()
                && let Some((head, _)) = piece.rsplit_once(' ')
                && !head.is_empty()
            {
                *piece = head
            }
            if piece.is_empty() {
                break;
            }
            body = body[piece.len()..].trim_start();
            count += 1;
        }
        if count == 0 {
            return bottom - top;
        }
        let height = pad + count as f32 * 21.;
        let y = bottom - height;
        let cy = y + pad * 0.5 + 10.;
        self.text(Small, self.fit(Small, label, 67.), x + 15., cy, color);
        self.rect([left - 9., cy - 7., 1.5, 14.], 0., LINE);
        self.text(Body, sender, left, cy, theme::SKY);
        for (i, s) in pieces[..count].iter().enumerate() {
            let y = cy + i as f32 * 21.;
            if tag.channel == LOCAL_SSJ {
                self.ssj_text(Body, line, starts[i], s, left, y);
            } else {
                self.text(Body, s, left + if i == 0 { offset } else { 0. }, y, PAPER);
            }
        }
        height
    }
    pub(in crate::render::hud) fn ssj_text(
        &mut self,
        f: super::super::Face,
        line: &Line,
        at: usize,
        s: &str,
        mut x: f32,
        y: f32,
    ) {
        let mut cursor = 0;
        for &(start, end, tone) in &line.colors {
            if end == 0 || usize::from(start) >= at + s.len() {
                break;
            }
            let a = usize::from(start).saturating_sub(at).max(cursor);
            let b = usize::from(end).saturating_sub(at).min(s.len());
            if b <= a {
                continue;
            }
            let Some(label) = s.get(cursor..a) else { break };
            let Some(token) = s.get(a..b) else { break };
            self.text(f, label, x, y, SUB);
            x += self.width(f, label);
            let ink = match tone {
                SsjTone::Paper => PAPER,
                SsjTone::Mint => MINT,
                SsjTone::Amber => theme::AMBER,
                SsjTone::Coral => RED,
                SsjTone::Sub => SUB,
            };
            self.text(f, token, x, y, ink);
            x += self.width(f, token);
            cursor = b;
        }
        self.text(f, &s[cursor..], x, y, SUB);
    }
    /// Clip translated glyphs in the instance stream. This keeps smooth
    /// scrolling inside the panel without a scissor pass or another draw.
    pub(super) fn crop_lines(&mut self, start: usize, top: f32, bottom: f32) {
        let scale = self.a.scale;
        for q in &mut self.data[start..] {
            let h = q.rect[3];
            let y = q.rect[1] - h * 0.5;
            let a = y.max((top * scale).round());
            let b = (y + h).min((bottom * scale).round());
            if b <= a {
                q.color[3] = 0;
                continue;
            }
            if a > y || b < y + h {
                q.uv[1] += q.uv[3] * ((a - y) / h);
                q.uv[3] *= (b - a) / h;
                q.rect[1] = (a + b) * 0.5;
                q.rect[3] = b - a;
            }
        }
    }

    pub(super) fn chat_panel(&mut self, ui: &Interface) {
        let g = Geometry::chat(self.size, ui.options.chat_height);
        let [x, y, w, h] = g.rect;
        let chat = &ui.chat;
        self.modal(g.rect);
        for (i, tab) in chat.cfg.tabs.iter().enumerate() {
            let rect = g.tab(i, chat.cfg.tabs.len());
            let [tx, ty, tw, th] = rect;
            let active = i == chat.cfg.active;
            if active {
                self.rect(rect, 5., [24, 60, 65, 255]);
                self.rect([tx + 6., ty + th - 2., tw - 12., 2.], 1., MINT);
            }
            self.center(
                Body,
                self.fit(Body, &tab.title, tw - 10.),
                tx + tw * 0.5,
                ty + th * 0.5,
                if active { MINT } else { SUB },
            );
        }
        self.right(
            Small,
            &label!("Ctrl+H   {:?}", ui.options.chat_height),
            x + w - 15.,
            y + 23.,
            SUB,
        );
        let [gx, gy, gw, gh] = g.gear();
        let center = [gx + gw / 2., gy + gh / 2.];
        let ink = if chat.filters_open { MINT } else { SUB };
        self.shape([center[0] - 7., center[1] - 7., 14., 14.], 7., 3., 0., ink);
        for i in 0..8 {
            let angle = i as f32 * std::f32::consts::FRAC_PI_4;
            let (s, c) = angle.sin_cos();
            self.shape(
                [center[0] + 7. * c - 2., center[1] + 7. * s - 1.6, 4., 3.2],
                0.5,
                0.,
                angle,
                ink,
            );
        }
        if chat.filters_open {
            for (i, (id, name)) in chat.catalog().skip(chat.page * 8).take(8).enumerate() {
                let [cx, cy, cw, ch] = g.check(i);
                let cy = cy + ch * 0.5;
                let on = chat.active().shows(name);
                let ink = if id == chat::SYSTEM {
                    SAND
                } else if on {
                    MINT
                } else {
                    KEY
                };
                self.rect([cx, cy - 5., 10., 10.], 2., ink);
                self.rect([cx + 1.5, cy - 3.5, 7., 7.], 1., INK);
                if on {
                    self.rect([cx + 3., cy - 2., 4., 4.], 0.7, ink);
                }
                self.text(
                    Small,
                    self.fit(Small, name, cw - 19.),
                    cx + 16.,
                    cy,
                    if on { PAPER } else { SUB },
                );
            }
            if chat.pages() > 1 {
                let [bx, by, bw, bh] = g.more();
                self.center(
                    Small,
                    &label!("{}/{}", chat.page + 1, chat.pages()),
                    bx + bw * 0.5,
                    by + bh * 0.5,
                    MINT,
                );
            }
        }
        let top = y + if chat.filters_open { 96. } else { 50. };
        self.rect([x + 14., top - 4., w - 28., 1.], 0., LINE);
        self.rect([x + 14., y + h - 47., w - 28., 1.], 0., LINE);
        let mut bottom = y + h - 54.;
        let offset = ui
            .text
            .scroll_offset()
            .min(ui.visible_lines().count().saturating_sub(1) as f32);
        let start = self.data.len();
        let mut shift = 0.;
        for (i, line) in ui.visible_lines().skip(offset as usize).enumerate() {
            if bottom + shift <= top {
                break;
            }
            let used = self.chat_line(ui, line, [x, bottom, w, top - shift - 23.]);
            if i == 0 {
                shift = (offset.fract() * used * self.a.scale).round() / self.a.scale;
            }
            bottom -= used;
        }
        for q in &mut self.data[start..] {
            q.rect[1] += shift * self.a.scale;
        }
        self.crop_lines(start, top, y + h - 54.);
        if ui.visible_lines().next().is_none() {
            self.text(
                Body,
                "/pm name message      /ignore name      !commands",
                x + 17.,
                top + 17.,
                SUB,
            );
        }
        let prompt = chat.active().send.label();
        if ui.in_studio() {
            self.text(Body, prompt, x + 18., y + h - 24., MINT);
            self.text(Body, "Press Y to write", x + 102., y + h - 24., SUB);
        } else {
            self.rect(g.target(), 7., theme::SURFACE_HI);
            self.text(Body, prompt, x + 18., y + h - 24., MINT);
            self.line([x + 77., y + h - 26.], [x + 81., y + h - 22.], 1.6, MINT);
            self.line([x + 81., y + h - 22.], [x + 85., y + h - 26.], 1.6, MINT);
            self.text_entry(&ui.text, [x + 74., y + h - 24., w - 148.], "");
            self.rect(g.send(), 7., MINT);
            self.center(Body, "Send", x + w - 42., y + h - 24., DARK);
        }
    }
}
