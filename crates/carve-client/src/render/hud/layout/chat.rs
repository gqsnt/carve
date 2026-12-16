use super::*;
use crate::chat::{Geometry, Line};
use carve_net::chat;

impl Canvas<'_> {
    /// Channel, sender and body have independent bounds. A player's text
    /// cannot draw into the channel column or supply a second header.
    pub(super) fn chat_line(
        &mut self,
        ui: &Interface,
        line: &Line,
        [x, bottom, w, top]: [f32; 4],
        plate: bool,
    ) -> f32 {
        let tag = line.span;
        let color = match tag.channel {
            chat::SYSTEM => SAND,
            chat::PARTY => [185, 164, 255, 255],
            chat::DIRECT => [255, 157, 200, 255],
            chat::STAFF => RED,
            chat::RECORDS => MINT,
            chat::HUB => [122, 212, 255, 255],
            _ => [148, 190, 242, 255],
        };
        let label = ui.chat.channels.name(tag.channel).unwrap_or("channel");
        let (sender, mut body) = tag.parts(&line.text).unwrap_or(("", line.as_str()));
        let sender = self.fit(Body, sender, (w * 0.28).min(128.));
        let offset = if sender.is_empty() {
            0.
        } else {
            self.width(Body, sender) + 11.
        };
        let pad = if plate { 12. } else { 2. };
        let left = x + 92.;
        let mut pieces = [""; 8];
        let mut count = 0;
        for (i, piece) in pieces.iter_mut().enumerate() {
            if body.is_empty() || bottom - pad - (i + 1) as f32 * 21. < top {
                break;
            }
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
        if plate {
            self.plate([x, y, w, height]);
        }
        let cy = y + pad * 0.5 + 10.;
        self.text(Small, self.fit(Small, label, 67.), x + 15., cy, color);
        self.rect([left - 9., cy - 7., 1.5, 14.], 0., LINE);
        self.text(Body, sender, left, cy, color);
        for (i, s) in pieces[..count].iter().enumerate() {
            self.text(
                Body,
                s,
                left + if i == 0 { offset } else { 0. },
                cy + i as f32 * 21.,
                PAPER,
            );
        }
        height
    }
    pub(super) fn chat_panel(&mut self, ui: &Interface) {
        let g = Geometry::new(self.size);
        let [x, y, w, h] = g.rect;
        let chat = &ui.chat;
        self.plate(g.rect);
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
        for (i, (id, name)) in chat.channels.all().skip(chat.page * 8).take(8).enumerate() {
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
        let top = y + 96.;
        self.rect([x + 14., top - 4., w - 28., 1.], 0., LINE);
        self.rect([x + 14., y + h - 47., w - 28., 1.], 0., LINE);
        let mut bottom = y + h - 54.;
        let skip = ui
            .text
            .scroll
            .min(ui.visible_lines().count().saturating_sub(1));
        for line in ui.visible_lines().skip(skip) {
            if bottom - top < 23. {
                break;
            }
            bottom -= self.chat_line(ui, line, [x, bottom, w, top], false);
        }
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
        if ui.studio.active {
            self.text(Body, prompt, x + 18., y + h - 24., MINT);
            self.text(Body, "Press Y to write", x + 102., y + h - 24., SUB);
        } else {
            self.text_entry(ui, [x, y + h - 24., w], prompt);
        }
    }
}
