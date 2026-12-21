//! Transport geometry, availability and hit tests all use the same action
//! list. Only the cursor's latest requested tick waits behind an ACK.
use super::*;
use crate::interface::{Scrub, scrub::stages};
#[cfg(test)]
use crate::{input::InputOwner, interface::Intent};
use arrayvec::ArrayVec;
use carve_net::ReplayTimeline;
#[cfg(test)]
use carve_net::Text;

type Rect = [f32; 4];

fn inside([x, y, w, h]: Rect, [u, v]: [f32; 2]) -> bool {
    (x..x + w).contains(&u) && (y..y + h).contains(&v)
}

#[derive(Clone)]
struct Bar {
    frame: Rect,
    track: Rect,
    actions: ArrayVec<(Scrub, Rect), 11>,
}

impl Bar {
    fn new(g: &Game, [w, h]: [f32; 2]) -> Self {
        use Scrub::*;
        let width = (w * 0.92).min(780.);
        let x = (w - width) / 2.;
        let y = h - 96.;
        let mut items = ArrayVec::<_, 11>::new();
        items.extend([Back, Pause, Step, Speed(1), Speed(2), Speed(4), Speed(8)]);
        if !stages(g).is_empty() {
            items.extend([Stage(-1), Stage(1)]);
        }
        let practice = g.features().practice;
        if practice {
            items.push(Practice);
        }
        items.push(Exit);
        let unit = (width - 22.) / (items.len() as f32 + if practice { 0.72 } else { 0. });
        let mut left = x + 11.;
        let mut actions = ArrayVec::new();
        for action in items {
            let span = if action == Practice {
                unit * 1.72
            } else {
                unit
            };
            actions.push((action, [left + 2., y + 37., span - 4., 30.]));
            left += span;
        }
        let margin = 105_f32.min(width * 0.25);
        Self {
            frame: [x, y, width, 78.],
            track: [x + margin, y + 5., width - 2. * margin, 30.],
            actions,
        }
    }

    fn tick(&self, x: f32, last: u32) -> u32 {
        let start = f64::from(self.track[0]);
        let len = f64::from(self.track[2].max(1.));
        (((f64::from(x) - start) / len).clamp(0., 1.) * f64::from(last)).round() as u32
    }
}

#[derive(Clone)]
struct Switcher {
    frame: Rect,
    buttons: [(Scrub, Rect); 3],
}

impl Switcher {
    fn visible(g: &Game) -> bool {
        g.controls.scores()
            && g.controls.modal() == ClientModal::Play
            && g.view.focus.is_some()
            && g.view.playback.is_none()
    }
    fn new([w, h]: [f32; 2]) -> Self {
        let width = (w * 0.92).min(720.);
        let x = (w - width) / 2.;
        let y = h - 74.;
        Self {
            frame: [x, y, width, 56.],
            buttons: [
                (Scrub::Cycle(false), [x + 10., y + 10., 116., 36.]),
                (Scrub::Cycle(true), [x + width - 206., y + 10., 116., 36.]),
                (Scrub::Exit, [x + width - 82., y + 10., 72., 36.]),
            ],
        }
    }
}

/// The displayed transport owns the exact bounds used for hit testing.
/// New stage metadata cannot shift active buttons before submission.
#[derive(Clone, Default)]
pub(crate) struct Transport {
    bar: Option<(Bar, u32)>,
    switcher: Option<Switcher>,
    focus: Option<u64>,
}

impl Transport {
    pub(crate) fn new(g: &Game, ui: &Interface, size: [f32; 2]) -> Self {
        Self {
            bar: g
                .view
                .playback
                .filter(|_| Scrub::visible(g, ui))
                .map(|t| (Bar::new(g, size), t.last)),
            switcher: Switcher::visible(g).then(|| Switcher::new(size)),
            focus: g.watch_meta().map(|m| m.focus_epoch),
        }
    }
    pub(crate) fn current(&self, g: &Game, ui: &Interface) -> bool {
        self.focus == g.watch_meta().map(|m| m.focus_epoch)
            && if let Some((_, last)) = self.bar {
                Scrub::visible(g, ui) && g.view.playback.is_some_and(|p| p.last == last)
            } else {
                self.switcher.is_some() && Switcher::visible(g)
            }
    }
    pub(crate) fn tick(&self, x: f32) -> Option<u32> {
        self.bar.as_ref().map(|(bar, last)| bar.tick(x, *last))
    }
    pub(crate) fn hit(&self, p: [f32; 2]) -> Option<Scrub> {
        let actions = if let Some((bar, last)) = &self.bar {
            if inside(bar.track, p) {
                return Some(Scrub::Tick(bar.tick(p[0], *last)));
            }
            bar.actions.as_slice()
        } else {
            &self.switcher.as_ref()?.buttons[..]
        };
        actions.iter().find(|(_, r)| inside(*r, p)).map(|(a, _)| *a)
    }
}

impl Scrub {
    pub(super) fn top(g: &Game, ui: &Interface, size: [f32; 2]) -> Option<f32> {
        Self::visible(g, ui).then_some(size[1] - 96.)
    }
    #[cfg(test)]
    pub(crate) fn hit(g: &Game, ui: &Interface, size: [f32; 2], p: [f32; 2]) -> Option<Self> {
        Transport::new(g, ui, size).hit(p)
    }

    fn label(self, paused: bool) -> &'static str {
        match self {
            Self::Cycle(false) => "◀ Prev (←)",
            Self::Cycle(true) => "Next (→) ▶",
            Self::Back => "−1",
            Self::Pause => {
                if paused {
                    "PLAY"
                } else {
                    "PAUSE"
                }
            }
            Self::Step => "+1",
            Self::Speed(1) => "0.25×",
            Self::Speed(2) => "0.5×",
            Self::Speed(4) => "1×",
            Self::Speed(_) => "2×",
            Self::Stage(-1) => "STG −",
            Self::Stage(_) => "STG +",
            Self::Practice => "!p Practice",
            Self::Exit => "Exit",
            Self::Tick(_) => "",
        }
    }
}

impl Canvas<'_> {
    pub(super) fn dock(&mut self, g: &Game, ui: &Interface) -> Transport {
        let halo = self.halo;
        self.halo = false;
        let dock = Transport::new(g, ui, self.size);
        if let Some((bar, _)) = &dock.bar
            && let Some(t) = g.view.playback
        {
            self.transport(g, ui, t, bar);
        } else if let Some(switcher) = &dock.switcher {
            self.switcher(g, switcher);
        }
        self.halo = halo;
        dock
    }

    fn switcher(&mut self, g: &Game, dock: &Switcher) {
        let [x, y, w, _] = dock.frame;
        self.modal(dock.frame);
        for (a, r) in dock.buttons {
            self.transport_button(g, a, r, 0);
        }
        let m = g.watch_meta();
        let name = m
            .map(|m| m.holder_name.as_str())
            .or_else(|| g.session_name(g.view.focus?))
            .unwrap_or("Runner");
        let h = g.view.hud;
        let pr = m
            .and_then(|m| m.pr_ns)
            .map_or_else(|| label!("—"), |ns| telemetry::clock(ns, None));
        let ping = m
            .and_then(|m| m.ping_ms)
            .map_or_else(|| label!("—"), |ms| label!("{ms} ms"));
        let stage = if h.stages > 1 {
            label!("S{}/{}", h.stage.max(1), h.stages)
        } else {
            label!("Linear")
        };
        let info = label!("  ·  {stage}  ·  PR {pr}  ·  {ping}");
        let inner = w - 352.;
        let iw = self.width(Small, &info);
        let name = self.fit(Body, name, inner - iw);
        let nw = self.width(Body, name);
        let left = x + 136. + (inner - iw - nw) * 0.5;
        self.text(Body, name, left, y + 28., theme::SKY);
        self.text(Small, &info, left + nw, y + 28., SUB);
    }

    fn transport_button(&mut self, g: &Game, a: Scrub, r: Rect, q: u8) {
        let [x, y, w, h] = r;
        let (bg, ink) = if !a.enabled(g) {
            (INK, theme::INK_3)
        } else if a == Scrub::Speed(q) || q == 0 && a == Scrub::Pause {
            (MINT, DARK)
        } else if a == Scrub::Exit {
            ([52, 26, 34, 255], RED)
        } else if a == Scrub::Practice {
            ([49, 38, 21, 255], theme::AMBER)
        } else {
            (KEY, PAPER)
        };
        self.rect(r, 6., bg);
        self.center(
            Small,
            self.fit(Small, a.label(q == 0), w - 4.),
            x + w / 2.,
            y + h / 2.,
            ink,
        );
    }

    fn transport(&mut self, g: &Game, ui: &Interface, t: ReplayTimeline, bar: &Bar) {
        self.modal(bar.frame);
        let [x, y, w, h] = bar.track;
        let mid = y + h / 2.;
        let total = g.watch_meta().map(|m| m.total_ns);
        let tick = ui.seek.map_or(t.tick, |d| d.tick);
        let now = if tick == t.tick {
            g.view.hud.elapsed_ns
        } else if tick == t.last
            && let Some(end) = total
        {
            end
        } else {
            u64::from(tick) * g.physics.rate.interval().as_nanos() as u64
        };
        let end = total.map_or_else(|| label!("—"), |v| telemetry::clock(v, None));
        self.right(Small, &telemetry::clock(now, None), x - 14., mid, PAPER);
        self.text(Small, &end, x + w + 14., mid, SUB);
        let at = |n: u32| w * (n as f32 / t.last.max(1) as f32);
        let filled = at(tick);
        self.rect([x, mid - 2., w, 4.], 2., [35, 57, 79, 255]);
        self.rect([x, mid - 2., filled, 4.], 2., MINT);
        for &n in stages(g) {
            self.rect([x + at(n) - 1., mid - 5., 2., 10.], 1., SUB);
        }
        self.rect([x + filled - 7., mid - 7., 14., 14.], 7., KEY);
        self.rect([x + filled - 5., mid - 5., 10., 10.], 5., PAPER);
        for &(a, r) in &bar.actions {
            self.transport_button(g, a, r, t.quarters);
        }
    }
}

#[cfg(test)]
mod tests;
