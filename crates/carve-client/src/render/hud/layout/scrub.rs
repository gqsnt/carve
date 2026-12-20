//! Transport geometry, availability and hit tests all use the same action
//! list. Only the cursor's latest requested tick waits behind an ACK.
use super::*;
use crate::{
    input::InputOwner,
    interface::{Intent, SeekDrag},
};
use arrayvec::ArrayVec;
use carve_net::{ReplayTimeline, Text};
use winit::keyboard::KeyCode;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scrub {
    Back,
    Pause,
    Step,
    Speed(u8),
    Stage(i8),
    Tick(u32),
    Practice,
    Cycle(bool),
    Exit,
}

type Rect = [f32; 4];

fn inside([x, y, w, h]: Rect, [u, v]: [f32; 2]) -> bool {
    (x..x + w).contains(&u) && (y..y + h).contains(&v)
}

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

fn stages(g: &Game) -> &[u32] {
    if g.view.hud.stages <= 1 {
        return &[];
    }
    g.watch_meta().map_or(&[], |m| m.stage_ticks.as_slice())
}

fn stage_tick(g: &Game, dir: i8) -> Option<u32> {
    let ticks = stages(g);
    let at = g.view.playback?.tick;
    let current = ticks.partition_point(|&t| t <= at);
    match dir {
        1 => ticks.get(current).copied(),
        -1 if current == 1 => Some(0),
        -1 => ticks.get(current.checked_sub(2)?).copied(),
        _ => None,
    }
}

struct Switcher {
    frame: Rect,
    buttons: [(Scrub, Rect); 3],
}

impl Switcher {
    fn visible(g: &Game, ui: &Interface) -> bool {
        g.controls.scores
            && ui.modal() == ClientModal::Play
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

impl Scrub {
    pub fn visible(g: &Game, ui: &Interface) -> bool {
        ui.modal() == ClientModal::Play
            && g.view
                .playback
                .is_some_and(|p| g.controls.scores || (!ui.cinema() && p.quarters == 0))
    }

    pub(super) fn top(g: &Game, ui: &Interface, size: [f32; 2]) -> Option<f32> {
        Self::visible(g, ui).then(|| Bar::new(g, size).frame[1])
    }
    pub fn key(k: KeyCode) -> Option<Self> {
        use KeyCode::*;
        Some(match k {
            ArrowLeft | Comma => Self::Back,
            ArrowRight | Period => Self::Step,
            Space => Self::Pause,
            PageUp => Self::Stage(-1),
            PageDown => Self::Stage(1),
            Home => Self::Tick(0),
            End => Self::Tick(u32::MAX),
            _ => return None,
        })
    }

    pub fn shortcut(g: &Game, k: KeyCode) -> Option<Self> {
        if g.view.playback.is_some() {
            Self::key(k)
        } else if g.view.focus.is_some() && matches!(k, KeyCode::ArrowLeft | KeyCode::ArrowRight) {
            Some(Self::Cycle(k == KeyCode::ArrowRight))
        } else {
            None
        }
    }

    fn enabled(self, g: &Game) -> bool {
        match self {
            Self::Practice => g.features().practice,
            Self::Cycle(_) => g.watch_meta().is_some_and(|m| m.eligible_live_count > 1),
            Self::Stage(d) => stage_tick(g, d).is_some(),
            _ => true,
        }
    }

    pub fn intent(self, g: &Game) -> Intent {
        if !self.enabled(g) {
            return Intent::None;
        }
        let cmd = match self {
            Self::Cycle(true) => label!("!spec live next"),
            Self::Cycle(false) => label!("!spec live prev"),
            Self::Exit => label!("!spec off"),
            Self::Practice => label!("!p"),
            Self::Pause => label!("!seek pause"),
            Self::Back => label!("!seek back"),
            Self::Step => label!("!seek step"),
            Self::Speed(q) => label!("!seek speed {}", f32::from(q) / 4.),
            Self::Stage(d) => {
                let Some(tick) = stage_tick(g, d) else {
                    return Intent::None;
                };
                label!("!seek tick {tick}")
            }
            Self::Tick(t) => label!(
                "!seek tick {}",
                t.min(g.view.playback.map_or(0, |p| p.last))
            ),
        };
        Text::from(&cmd).map_or(Intent::None, Intent::Command)
    }

    pub fn hit(g: &Game, ui: &Interface, size: [f32; 2], p: [f32; 2]) -> Option<Self> {
        if Self::visible(g, ui) {
            let bar = Bar::new(g, size);
            if inside(bar.track, p) {
                return Some(Self::Tick(bar.tick(p[0], g.view.playback?.last)));
            }
            bar.actions
                .into_iter()
                .find(|(_, r)| inside(*r, p))
                .map(|(a, _)| a)
        } else if Switcher::visible(g, ui) {
            Switcher::new(size)
                .buttons
                .into_iter()
                .find(|(_, r)| inside(*r, p))
                .map(|(a, _)| a)
        } else {
            None
        }
    }

    pub fn press(self, g: &mut Game, ui: &mut Interface) -> Intent {
        g.controls.cancel_practice_reclaim();
        ui.seek = None;
        if let Self::Tick(tick) = self
            && let Some(p) = g.view.playback
            && Self::visible(g, ui)
        {
            ui.seek = Some(SeekDrag {
                view: g.view.view_epoch,
                world: g.view.world_epoch,
                focus: g.watch_meta().map(|m| m.focus_epoch),
                last: p.last,
                tick,
                pending: true,
                held: true,
            });
            Intent::None
        } else {
            self.intent(g)
        }
    }

    pub fn drag(g: &Game, ui: &mut Interface, size: [f32; 2], x: f32) {
        Self::reconcile(g, ui);
        if let Some(d) = &mut ui.seek
            && d.held
        {
            let tick = Bar::new(g, size).tick(x, d.last);
            d.pending |= d.tick != tick;
            d.tick = tick;
        }
    }

    pub fn release(ui: &mut Interface) {
        if let Some(d) = &mut ui.seek {
            d.held = false;
            if !d.pending {
                ui.seek = None;
            }
        }
    }
    pub fn cancel(ui: &mut Interface) {
        ui.seek = None;
    }

    pub fn reconcile(g: &Game, ui: &mut Interface) {
        let Some(d) = ui.seek else { return };
        if !Self::visible(g, ui)
            || g.controls.owner != InputOwner::Watch
            || d.world != g.view.world_epoch
            || d.focus.is_none() && d.view != g.view.view_epoch
            || g.view.playback.is_none_or(|t| t.last != d.last)
            || g.watch_meta()
                .is_some_and(|m| d.focus.is_some_and(|f| f != m.focus_epoch))
        {
            ui.seek = None;
        } else if let Some(d) = &mut ui.seek
            && d.focus.is_none()
        {
            d.focus = g.watch_meta().map(|m| m.focus_epoch);
        }
    }

    pub(crate) fn flush(g: &mut Game, ui: &mut Interface) {
        Self::reconcile(g, ui);
        let Some(d) = &mut ui.seek else { return };
        if !d.pending || !g.seek_ready() {
            return;
        }
        // Metadata and the cursor travel on different lanes. Wait for a
        // matching focus before addressing another seek to a new view epoch.
        if d.focus.is_none() || g.watch_meta().is_none() {
            return;
        }
        if g.enqueue(&label!("!seek tick {}", d.tick)) {
            d.pending = false;
            if !d.held {
                ui.seek = None;
            }
        }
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
    pub(super) fn dock(&mut self, g: &Game, ui: &Interface) {
        let halo = self.halo;
        self.halo = false;
        if Scrub::visible(g, ui)
            && let Some(t) = g.view.playback
        {
            self.transport(g, ui, t);
        } else if Switcher::visible(g, ui) {
            self.switcher(g);
        }
        self.halo = halo;
    }

    fn switcher(&mut self, g: &Game) {
        let dock = Switcher::new(self.size);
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

    fn transport(&mut self, g: &Game, ui: &Interface, t: ReplayTimeline) {
        let bar = Bar::new(g, self.size);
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
        for (a, r) in bar.actions {
            self.transport_button(g, a, r, t.quarters);
        }
    }
}

#[cfg(test)]
mod tests;
