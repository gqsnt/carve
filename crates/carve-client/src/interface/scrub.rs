//! Replay interaction. Hold only the most recent cursor position while
//! waiting for the authoritative seek acknowledgement.
use super::{ClientModal, Game, Intent, Interface, SeekDrag};
use crate::input::InputOwner;
use carve_net::Text;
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

pub(crate) fn stages(g: &Game) -> &[u32] {
    if g.view.hud.stages <= 1 {
        return &[];
    }
    g.watch_meta().map_or(&[], |m| m.stage_ticks.as_slice())
}

pub(crate) fn stage_tick(g: &Game, dir: i8) -> Option<u32> {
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

impl Scrub {
    pub fn visible(g: &Game, ui: &Interface) -> bool {
        g.controls.modal() == ClientModal::Play
            && g.view
                .playback
                .is_some_and(|p| g.controls.scores() || (!ui.cinema() && p.quarters == 0))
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

    pub(crate) fn enabled(self, g: &Game) -> bool {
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
        macro_rules! line {
            ($($arg:tt)*) => {{
                use std::fmt::Write as _;
                let mut cmd = Text::new();
                if write!(cmd, $($arg)*).is_err() { return Intent::InvalidCommand; }
                cmd
            }};
        }
        let cmd = match self {
            Self::Cycle(true) => line!("!spec live next"),
            Self::Cycle(false) => line!("!spec live prev"),
            Self::Exit => line!("!spec off"),
            Self::Practice => line!("!p"),
            Self::Pause => line!("!seek pause"),
            Self::Back => line!("!seek back"),
            Self::Step => line!("!seek step"),
            Self::Speed(q) => line!("!seek speed {}", f32::from(q) / 4.),
            Self::Stage(d) => {
                let Some(tick) = stage_tick(g, d) else {
                    return Intent::None;
                };
                line!("!seek tick {tick}")
            }
            Self::Tick(t) => line!(
                "!seek tick {}",
                t.min(g.view.playback.map_or(0, |p| p.last))
            ),
        };
        Intent::command(cmd)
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

    #[cfg(test)]
    pub(crate) fn drag(g: &Game, ui: &mut Interface, size: [f32; 2], x: f32) {
        let dock = crate::render::hud::Transport::new(g, ui, size);
        Self::drag_tick(g, ui, dock.tick(x));
    }

    pub(super) fn drag_tick(g: &Game, ui: &mut Interface, tick: Option<u32>) {
        Self::reconcile(g, ui);
        if let Some(d) = &mut ui.seek
            && d.held
            && let Some(tick) = tick
        {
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
            || g.controls.owner() != InputOwner::Watch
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
        let mut line = Text::new();
        use std::fmt::Write as _;
        if write!(line, "!seek tick {}", d.tick).is_ok() && g.enqueue(&line) {
            d.pending = false;
            if !d.held {
                ui.seek = None;
            }
        }
    }
}
