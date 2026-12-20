use super::*;
use crate::{
    interface::Intent,
    loading::{LoadScope, Phase},
    lobby::{Confirm, CopyState, SystemDialog},
};
use theme::{AMBER, SURFACE_HI};

// Keep every character of an endpoint, digest or path. The whole detail
// text remains available to copy, including lines outside the viewport.
fn lines<'a>(a: &'a Atlas, f: Face, text: &'a str, width: f32) -> impl Iterator<Item = &'a str> {
    text.lines().flat_map(move |mut line| {
        std::iter::from_fn(move || {
            if line.is_empty() {
                return None;
            }
            let mut px = 0.;
            let mut space = 0;
            let mut end = line.len();
            for (i, ch) in line.char_indices() {
                px += a.glyph(f, ch).advance;
                if px > width * a.scale && i != 0 {
                    end = if space != 0 { space } else { i };
                    break;
                }
                if ch == ' ' && f == Body {
                    space = i + 1;
                }
            }
            let (row, rest) = line.split_at(end);
            line = rest;
            Some(row)
        })
    })
}

struct Panel {
    left: f32,
    width: f32,
    top: f32,
    foot: f32,
}
impl Panel {
    fn end(&self) -> f32 {
        self.left + self.width
    }
}

impl Canvas<'_> {
    fn dialog_panel(&mut self, size: [f32; 2], kicker: &str, badge: &str, color: Color) -> Panel {
        let [w, h] = self.size;
        let [width, height] = size;
        let x = (w - width) * 0.5;
        let y = (h - height) * 0.5;
        self.rect([0., 0., w, h], 0., [2, 8, 18, 157]);
        self.rect(
            [x - 3., y + 6., width + 6., height + 5.],
            16.,
            [0, 3, 10, 78],
        );
        self.panel([x, y, width, height], [8, 21, 36, 250]);
        let left = x + 24.;
        let end = x + width - 24.;
        self.text(Small, kicker, left, y + 26., color);
        if !badge.is_empty() {
            let bw = self.width(Small, badge) + 22.;
            self.rect([end - bw, y + 14., bw, 24.], 12., theme::alpha(color, 24));
            self.center(Small, badge, end - bw * 0.5, y + 26., color);
        }
        for at in [y + 51., y + height - 71.] {
            self.rect([x + 1., at, width - 2., 1.], 0., LINE);
        }
        Panel {
            left,
            width: width - 48.,
            top: y + 84.,
            foot: y + height - 35.,
        }
    }

    fn dialog_buttons(&mut self, m: &mut Menu<'_>, p: &Panel, back: &str, primary: &str) {
        let bw = self.width(Body, back) + 36.;
        let pw = (self.width(Label, primary) + 64.).max(142.);
        self.button(
            m,
            [p.left, p.foot - 19., bw, 38.],
            Action::Back,
            back,
            false,
        );
        if !primary.is_empty() {
            self.button(
                m,
                [p.end() - pw, p.foot - 19., pw, 38.],
                Action::Confirm(true),
                primary,
                true,
            );
        }
    }

    pub(super) fn system_dialog(&mut self, m: &mut Menu<'_>, dialog: &SystemDialog) {
        match dialog {
            SystemDialog::Loading {
                scope,
                label,
                meter,
                committing,
                cancelling,
                ..
            } => {
                let transfer = *scope == LoadScope::Transfer;
                let p = self.dialog_panel(
                    [540., 288.],
                    "CARVE    /    LOADING",
                    if transfer {
                        "Hub transfer"
                    } else {
                        "Connecting"
                    },
                    MINT,
                );
                let v = meter.value;
                let phase = if *committing {
                    "Entering…"
                } else if *cancelling {
                    if transfer {
                        "Hub connection preserved"
                    } else {
                        "Returning to Hubs"
                    }
                } else {
                    match v.phase {
                        Phase::Connecting => "Connecting…",
                        Phase::Downloading => "Downloading map files",
                        Phase::Verifying => "Verifying SHA-256",
                        Phase::Building => "Building the map",
                        Phase::Uploading => "Loading textures",
                        Phase::Joining => "Joining the server",
                    }
                };
                let (x, y) = (p.left, p.top);
                let face = if *cancelling { Label } else { Time };
                self.text(face, self.fit(face, label, p.width), x, y, WHITE);
                self.text(Body, phase, x, y + 45., WHITE);
                self.rect([x, y + 67., p.width, 6.], 3., SURFACE_HI);
                let counted = v.total_bytes > 0 && !*cancelling;
                if counted {
                    let fraction = v.done_bytes as f32 / v.total_bytes as f32;
                    self.rect([x, y + 67., p.width * fraction, 6.], 3., MINT);
                    self.right(
                        Mono,
                        &caption!("{:.0}%", fraction * 100.),
                        p.end(),
                        y + 45.,
                        MINT,
                    );
                    let amount = caption!(
                        "{:.1} / {:.1} MB",
                        v.done_bytes as f64 / 1e6,
                        v.total_bytes as f64 / 1e6
                    );
                    self.text(Mono, &amount, x, y + 100., DULL);
                    if let Some(rate) = meter.mb_per_second {
                        self.right(Mono, &caption!("{rate:.1} MB/s"), p.end(), y + 100., MINT);
                    }
                } else if !*cancelling {
                    self.rect([x, y + 67., p.width * 0.22, 6.], 3., MINT);
                    self.text(Small, "Preparing session", x, y + 100., DULL);
                }
                if !*committing && !*cancelling {
                    self.button(
                        m,
                        [p.end() - 142., p.foot - 19., 142., 38.],
                        Action::Back,
                        "Esc   Cancel",
                        false,
                    );
                } else {
                    self.right(
                        Body,
                        if *committing {
                            "Entering…"
                        } else {
                            "Cancelling…"
                        },
                        p.end(),
                        p.foot,
                        DULL,
                    );
                }
            }
            SystemDialog::MapIssue(d) => {
                let issue = &d.issue;
                let file = caption!("{}.bsp", issue.map);
                let extra = lines(self.a, Mono, &file, 492.).count().saturating_sub(1) as f32 * 20.;
                let rows = lines(self.a, Mono, &d.technical, 458.).count();
                let visible =
                    rows.min(((self.size[1] - 346. - extra) / 20.).clamp(2., 13.) as usize);
                let more = if d.expanded {
                    visible as f32 * 20. + 33.
                } else {
                    0.
                };
                let p = self.dialog_panel(
                    [540., 298. + extra + more],
                    "CARVE    /    MAP LIBRARY",
                    if issue.mismatch {
                        "SHA-256 differs"
                    } else {
                        "Missing locally"
                    },
                    AMBER,
                );
                let (x, y) = (p.left, p.top);
                self.text(Time, issue.title(), x, y, WHITE);
                for (i, row) in lines(self.a, Mono, &file, p.width).enumerate() {
                    self.text(Mono, row, x, y + 35. + i as f32 * 20., AMBER);
                }
                let y = y + extra;
                let why = if issue.mismatch {
                    "Replace the local file with the version used by this Hub."
                } else {
                    "Add this map to your library, then try again."
                };
                self.text(Body, why, x, y + 66., DULL);
                let hot = self.hit(m, [x, y + 91., 236., 38.], Action::Details);
                self.text(
                    Body,
                    if d.expanded {
                        "▾  Technical details"
                    } else {
                        "▸  Technical details"
                    },
                    x,
                    y + 110.,
                    if hot { WHITE } else { MINT },
                );
                if d.expanded {
                    let label = match d.copy {
                        CopyState::Idle => "Copy details",
                        CopyState::Copying(_) => "Copying…",
                        CopyState::Copied => "Copied ✓",
                        CopyState::Logged => "Logged details",
                    };
                    self.button(
                        m,
                        [p.end() - 145., y + 94., 145., 32.],
                        Action::CopyDetails,
                        label,
                        false,
                    );
                    let h = visible as f32 * 20. + 20.;
                    self.rect([x, y + 137., p.width, h], 8., [3, 13, 23, 255]);
                    m.out.max_scroll = rows.saturating_sub(visible);
                    let start = d.scroll.offset.min(m.out.max_scroll);
                    for (i, line) in lines(self.a, Mono, &d.technical, 458.)
                        .skip(start)
                        .take(visible)
                        .enumerate()
                    {
                        let head =
                            matches!(line, "Map SHA-256" | "Collision SHA-256" | "Searched paths");
                        self.text(
                            if head { Small } else { Mono },
                            line,
                            x + 12.,
                            y + 157. + i as f32 * 20.,
                            if head { MINT } else { DULL },
                        );
                    }
                    if rows > visible {
                        let unit = (h - 12.) / rows as f32;
                        self.rect(
                            [
                                p.end() - 7.,
                                y + 143. + unit * start as f32,
                                3.,
                                unit * visible as f32,
                            ],
                            1.,
                            MINT,
                        );
                    }
                }
                self.dialog_buttons(m, &p, "Esc   Back", "Retry");
            }
            SystemDialog::Invite {
                link,
                endpoint,
                known,
                active,
                solo,
                ..
            } => {
                let count = lines(self.a, Mono, endpoint, 462.).count();
                let extra = (count.saturating_sub(1)) as f32 * 21.;
                let (badge, accent) = if *known {
                    ("Known Hub", MINT)
                } else {
                    ("⚠  Unknown host", AMBER)
                };
                let p = self.dialog_panel(
                    [510., 311. + extra],
                    "CARVE    /    INVITATION",
                    badge,
                    accent,
                );
                let (x, y) = (p.left, p.top);
                self.text(Time, link.label(), x, y, WHITE);
                for (i, row) in lines(self.a, Mono, endpoint, 462.).enumerate() {
                    self.text(Mono, row, x, y + 38. + 21. * i as f32, WHITE);
                }
                let y = y + extra;
                self.rect([x, y + 66., p.width, 65.], 7., theme::alpha(AMBER, 17));
                let (first, second) = if *solo {
                    (
                        "Connecting closes your Solo Room.",
                        "Your run, saved locations and ghosts will be lost.",
                    )
                } else if *active {
                    (
                        "Connecting will leave your current session.",
                        if *known {
                            "Check the destination before joining."
                        } else {
                            "Join only if you trust this host."
                        },
                    )
                } else {
                    (
                        "This address is outside your trusted Hubs.",
                        "Join only if you trust this host.",
                    )
                };
                self.text(Body, first, x + 14., y + 87., AMBER);
                self.text(Body, second, x + 14., y + 110., DULL);
                self.dialog_buttons(m, &p, "Esc   Cancel", "Connect");
            }
            SystemDialog::Confirm(kind) => {
                let (title, msg, action) = match kind {
                    Confirm::Bindings => (
                        "Reset all bindings?",
                        "This replaces all keys, including custom bindings.",
                        "Reset Defaults",
                    ),
                    Confirm::Checkpoints => (
                        "Clear all checkpoints?",
                        "This removes every saved location on this map.",
                        "Clear All",
                    ),
                    Confirm::Room(intent, _) => {
                        let (title, button) = match intent.as_ref() {
                            Intent::Browse(carve_net::browse::Ask::Solo(_)) => {
                                ("Change room map?", "Set Room Map")
                            }
                            Intent::Browse(carve_net::browse::Ask::Leave) => {
                                ("Close Solo Room?", "Close Solo Room")
                            }
                            Intent::Disconnect => ("Close room and disconnect?", "Disconnect"),
                            Intent::Quit => ("Close room and quit?", "Quit"),
                            _ => ("Leaving closes your Solo Room", "Continue"),
                        };
                        (
                            title,
                            "Your run, checkpoints and saved ghosts will be cleared.",
                            button,
                        )
                    }
                };
                let p = self.dialog_panel([510., 234.], "CARVE    /    CONFIRM", "", AMBER);
                self.text(Time, title, p.left, p.top, WHITE);
                self.text(Body, msg, p.left, p.top + 41., DULL);
                self.dialog_buttons(m, &p, "Esc   Cancel", action);
            }
            SystemDialog::Error { failure, scroll } => {
                let rows = lines(self.a, Body, failure.message(), 442.).count();
                let visible = rows.min(10);
                let p = self.dialog_panel(
                    [490., 211. + 22. * visible as f32],
                    "CARVE    /    CONNECTION",
                    "Error",
                    ALERT,
                );
                self.text(Time, failure.title(), p.left, p.top, WHITE);
                m.out.max_scroll = rows.saturating_sub(visible);
                let start = scroll.offset.min(m.out.max_scroll);
                for (i, line) in lines(self.a, Body, failure.message(), 442.)
                    .skip(start)
                    .take(visible)
                    .enumerate()
                {
                    self.text(Body, line, p.left, p.top + 40. + 22. * i as f32, DULL);
                }
                self.dialog_buttons(
                    m,
                    &p,
                    "Esc   Close",
                    if failure.retryable() { "Retry" } else { "" },
                );
            }
        }
    }
}
