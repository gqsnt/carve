use super::*;
use crate::lobby::Section;

impl Canvas<'_> {
    pub(super) fn settings(&mut self, m: &mut Menu<'_>, mut a: Area) {
        let binds = m.page == Page::Binds;
        let section = if binds { Section::Binds } else { m.section };
        let outer = a;
        let mut x = a.x;
        for tab in Section::ALL {
            let width = (a.w / 7.).min(132.);
            self.chip(
                m,
                [x, a.top - 58., width - 4., 38.],
                Action::Section(tab),
                tab.label(),
                tab == section,
            );
            x += width;
        }
        if section == Section::Game {
            self.panel([a.x, a.top, a.w, 88.], UNDER);
            self.text(Label, "Account", a.x + 16., a.top + 27., WHITE);
            self.account(m, a.x + 122., a.end() - 10., a.top + 27.);
            self.text(Label, "CS:S", a.x + 16., a.top + 66., WHITE);
            let path = match &m.options.game {
                Some(path) => caption!("{}", path.display()),
                None => caption!("Not detected — set game path in client.toml"),
            };
            self.text(
                Body,
                self.fit(Body, &path, a.w - 138.),
                a.x + 122.,
                a.top + 66.,
                DULL,
            );
            a.top += 96.;
        }
        if binds {
            self.field(
                m,
                [a.x, a.top, a.w.min(430.), 38.],
                &m.source.bind_query,
                "Search actions, commands or keys",
            );
            self.button(
                m,
                [a.end() - 168., a.top, 168., 38.],
                Action::Defaults,
                "Reset Defaults",
                false,
            );
            a.top += 51.;
        } else if matches!(section, Section::Hud | Section::Crosshair) {
            let side = (a.w * 0.25).clamp(207., 270.);
            a.w -= side + 23.;
            let l = a.end() + 23.;
            let cx = l + side / 2.;
            let h = (a.bottom - a.top).min(456.);
            self.panel([l, a.top, side, h], UNDER);
            if section == Section::Crosshair {
                self.center(Label, "2× preview", cx, a.top + 30., WHITE);
                let half = (h - 52.) / 2.;
                for (i, (title, bg)) in [
                    ("Dark", theme::SURFACE_HI),
                    ("Bright", [225, 233, 237, 255]),
                ]
                .into_iter()
                .enumerate()
                {
                    let t = a.top + 50. + half * i as f32;
                    let cy = t + (half - 35.) / 2.;
                    self.rect([l + 12., t, side - 24., half - 35.], 7., bg);
                    if m.options.crosshair {
                        self.reticle(m.options.profile.data.hud.options.reticle, [cx, cy], 2.);
                    }
                    self.center(Small, title, cx, t + half - 18., DULL);
                }
            } else {
                self.center(Label, "HUD Studio", cx, a.top + 33., WHITE);
                let t = a.top + 62.;
                self.rect([l + 15., t, side - 30., 122.], 8., theme::SURFACE_HI);
                self.rect([cx, t, 1., 122.], 0., LINE);
                self.rect([l + 15., t + 61., side - 30., 1.], 0., LINE);
                for r in [
                    [l + 26., t + 12., 54., 18.],
                    [cx - 36., t + 82., 72., 26.],
                    [l + side - 66., t + 12., 38., 32.],
                ] {
                    self.rect(r, 4., ACTIVE);
                    self.shape(r, 4., 1., 0., MINT);
                }
                if m.has_session() {
                    self.center(Small, "Position your HUD widgets", cx, t + 151., DULL);
                    self.button(
                        m,
                        [l + 17., t + 172., side - 34., 40.],
                        Action::Studio,
                        "HUD Studio",
                        true,
                    );
                } else {
                    self.center(Body, "Available during play", cx, t + 155., DULL);
                }
            }
        }
        let fields = section.fields(&m.options);
        let group = |i: usize| {
            if binds {
                m.source.rows[i].group
            } else {
                fields[i].group()
            }
        };
        let groups = (0..m.count())
            .filter(|&i| i == 0 || group(i) != group(i - 1))
            .count();
        let height = a.bottom - a.top;
        let available = height - 30. * groups.min(3) as f32;
        m.out.visible = (available / 40.).floor().clamp(1., 16.) as usize;
        (m.out.selected, m.out.offset) = m.bounded(m.out.visible);
        let range = m.out.offset..(m.out.offset + m.out.visible).min(m.count());
        let headers = range
            .clone()
            .filter(|&i| i == m.out.offset || group(i) != group(i - 1))
            .count();
        let rh = ((height - 30. * headers as f32) / range.len().max(1) as f32).min(if binds {
            48.
        } else {
            63.
        });
        let mut y = a.top;
        for i in range {
            if i == m.out.offset || group(i) != group(i - 1) {
                self.text(Small, group(i), a.x + 2., y + 15., theme::SKY);
                y += 30.;
            }
            let cy = y + rh / 2.;
            let rect = [a.x, y, a.w - 16., rh - 2.];
            let right = a.end() - 31.;
            let action = if binds {
                Action::Bind(i)
            } else {
                Action::Setting(i)
            };
            let disabled = !binds && fields[i] == Setting::TurnSpeed && m.live.bhop;
            let hot = !disabled && self.hit(m, rect, action);
            let selected = i == m.out.selected;
            self.rect(
                rect,
                6.,
                if hot {
                    RAISED
                } else if selected {
                    [17, 49, 61, 240]
                } else {
                    [6, 17, 29, 150]
                },
            );
            if selected {
                self.rect([a.x, cy - 11., 3., 22.], 1., MINT);
            }
            let tx = a.x + 17.;
            let col = if disabled { SLATE } else { WHITE };
            if binds {
                let row = &m.source.rows[i];
                self.text(Body, &row.label, tx, cy, col);
                let mid = tx + a.w * 0.26;
                let hint = match row.cmd.as_str() {
                    "+left" | "+right" => "Surf only · disabled in Bhop",
                    "!save" | "!saveloc" => "Works in Run & Practice",
                    "!tele" => "Enters Practice",
                    "hudview" => "Full / Normal / Clean",
                    _ => "",
                };
                self.text(
                    Mono,
                    &row.cmd,
                    mid,
                    cy - if hint.is_empty() { 0. } else { 8. },
                    DULL,
                );
                if !hint.is_empty() {
                    self.text(Small, hint, mid, cy + 10., SLATE);
                }
                let active = m.capture == Some(i);
                let label = if active {
                    "Press a key…"
                } else {
                    &row.key_name
                };
                let len = (self.width(Body, label) + 25.).max(95.);
                self.rect(
                    [right - 149. - len, cy - 15., len, 30.],
                    5.,
                    if active { MINT } else { RAISED },
                );
                self.center(
                    Body,
                    label,
                    right - 149. - len / 2.,
                    cy,
                    if active { INK } else { WHITE },
                );
                if row.first {
                    let hot = self.hit(m, [right - 135., cy - 16., 140., 32.], Action::AddBind(i));
                    self.right(
                        Body,
                        "+ Add binding",
                        right,
                        cy,
                        if hot { WHITE } else { MINT },
                    );
                }
            } else {
                let s = fields[i];
                let hint = if matches!(
                    s,
                    Setting::Volume(_)
                        | Setting::Preset
                        | Setting::Color
                        | Setting::Crosshair
                        | Setting::Palette
                        | Setting::Safe
                ) {
                    ""
                } else {
                    s.hint()
                };
                self.text(
                    Body,
                    s.label(),
                    tx,
                    cy - if hint.is_empty() { 0. } else { 9. },
                    col,
                );
                if !hint.is_empty() {
                    self.text(Small, self.fit(Small, hint, a.w - 365.), tx, cy + 11., DULL);
                }
                if !disabled {
                    self.setting_control(m, s, right, cy);
                }
            }
            y += rh;
        }
        if m.count() == 0 {
            self.center(
                Label,
                "No matching bindings",
                a.x + a.w / 2.,
                a.top + 54.,
                DULL,
            );
        }
        self.scrollbar(m, a, a.top + 12.);
        let help = if m.capture.is_some() {
            "Press a key, chord, mouse button or wheel     Delete  Clear     Esc  Cancel"
        } else if m.edit.is_some() {
            "Enter  Save     Esc  Cancel"
        } else if binds {
            "Enter  Rebind     Delete  Clear"
        } else {
            "Select a value to edit     ↑ ↓  Navigate"
        };
        self.footer(m, outer, help);
        if m.conflict.is_some() {
            self.binding_dialog(m);
        }
    }
    fn binding_dialog(&mut self, m: &mut Menu<'_>) {
        let [w, h] = self.size;
        let x = w / 2. - 234.;
        let y = h / 2. - 80.;
        self.rect([0., 0., w, h], 0., [0, 6, 14, 177]);
        self.panel([x, y, 468., 160.], theme::SURFACE);
        m.out.hits.clear();
        self.text(Label, "Key already in use", x + 22., y + 33., WHITE);
        let text = m.note.as_ref().map_or("", |n| &n.0);
        self.text(Body, self.fit(Body, text, 418.), x + 22., y + 68., DULL);
        if !m.adding
            && m.capture
                .and_then(|i| m.rows.get(i))
                .is_some_and(|r| r.key.is_some())
        {
            self.button(
                m,
                [x + 22., y + 99., 124., 38.],
                Action::Conflict(true),
                "S   Swap",
                false,
            );
        }
        self.button(
            m,
            [x + 155., y + 99., 140., 38.],
            Action::Conflict(false),
            "R   Replace",
            false,
        );
        self.button(
            m,
            [x + 304., y + 99., 142., 38.],
            Action::Back,
            "Esc   Cancel",
            false,
        );
    }

    fn setting_control(&mut self, m: &mut Menu<'_>, s: Setting, right: f32, cy: f32) {
        let active = m.edit == Some(s);
        let val = if active { m.value } else { s.value(&m.options) };
        let choices = s.choices();
        if !choices.is_empty() {
            let mut end = right;
            for (i, &label) in choices.iter().enumerate().rev() {
                let on = label == val.as_str();
                let action = Action::Choice(s, i);
                if s == Setting::Color {
                    let r = [end - 30., cy - 15., 30., 30.];
                    let hot = self.hit(m, r, action);
                    self.rect(r, 15., [MINT, WHITE, theme::SKY, GOLD, theme::CORAL][i]);
                    if hot || on {
                        self.shape([end - 34., cy - 19., 38., 38.], 19., 2., 0., WHITE);
                    }
                    end -= 46.;
                } else {
                    let width = self.width(Body, label) + 20.;
                    self.chip(m, [end - width, cy - 16., width, 32.], action, label, on);
                    end -= width + 3.;
                }
            }
        } else if s.toggle() {
            let on = val.as_str() == "On";
            self.rect(
                [right - 48., cy - 12., 48., 24.],
                12.,
                if on { MINT } else { [63, 86, 108, 255] },
            );
            self.rect(
                [right - if on { 22. } else { 45. }, cy - 9., 18., 18.],
                9.,
                if on { INK } else { WHITE },
            );
        } else {
            let width = if s == Setting::Name { 260. } else { 105. };
            if let Some((lo, hi, _)) = s.range() {
                let w = 175.;
                let x = right - width - w - 16.;
                let mut muted = false;
                if let Setting::Volume(ch) = s {
                    muted = ch.muted(m.options.profile.data.audio);
                    self.chip(
                        m,
                        [x - 90., cy - 15., 76., 30.],
                        Action::Mute(ch),
                        if muted { "Unmute" } else { "Mute" },
                        muted,
                    );
                }
                let fraction = ((val.parse::<f32>().unwrap_or(lo) - lo) / (hi - lo)).clamp(0., 1.);
                let hot = self.hit(m, [x, cy - 16., w, 32.], Action::Slider(s));
                self.rect([x, cy - 2., w, 4.], 2., SLATE);
                if fraction > 0. {
                    self.rect(
                        [x, cy - 2., w * fraction, 4.],
                        2.,
                        if muted { DULL } else { MINT },
                    );
                }
                self.rect(
                    [x + w * fraction - 5., cy - 8., 10., 16.],
                    4.,
                    if hot { MINT } else { WHITE },
                );
            }
            let r = [right - width, cy - 15., width, 30.];
            self.rect(
                r,
                6.,
                if active && m.highlighted() {
                    ACTIVE
                } else {
                    UNDER
                },
            );
            self.shape(r, 6., 1., 0., if active { MINT } else { LINE });
            let mut text = val.as_str();
            while self.width(Mono, text) > width - 16. {
                let Some(c) = text.chars().next() else {
                    break;
                };
                text = &text[c.len_utf8()..];
            }
            self.right(Mono, text, right - 9., cy, WHITE);
            if active {
                self.rect([right - 6., cy - 10., 2., 20.], 0., MINT);
            }
        }
    }
}
