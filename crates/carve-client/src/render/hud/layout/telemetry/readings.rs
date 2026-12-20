//! Project the tick sample once. Studio substitutes a fixed scene, so a
//! moving camera, expired split or lost Watch target cannot move the draft.
use super::*;
use crate::interface::studio::StudioPreview;
use carve_net::Readout;

pub(in crate::render::hud) struct Readings {
    pub mode: Mode,
    pub watch: bool,
    pub replay: bool,
    pub preview: Option<StudioPreview>,
    pub hud: Readout,
    pub speed: i32,
    pub vertical: Option<i32>,
    pub wide: bool,
    pub buttons: u32,
    pub turn: Option<f32>,
    pub sync: Option<u16>,
}

impl Readings {
    pub fn new(g: &Game, ui: &Interface) -> Self {
        if let Some(mode) = ui.studio.mode() {
            return Self::preview(mode, ui.studio.preview);
        }
        let watch = g.view.hud.watching;
        let m = &g.motion;
        let input = &m.indicators;
        let held = watch.map_or_else(
            || g.controls.buttons() | g.last_input.buttons,
            |w| w.buttons,
        );
        let hud = m.cadence.hud;
        Self {
            mode: g.mode(),
            watch: watch.is_some(),
            replay: g.view.playback.is_some(),
            preview: None,
            hud,
            speed: m.vh,
            vertical: (watch.is_none() || m.show_vz).then_some(m.vz),
            wide: g.physics.max_velocity >= 10000.,
            buttons: held
                | if input.jumping() { JUMP } else { 0 }
                | if input.overlap() { LEFT | RIGHT } else { 0 },
            turn: input.turn,
            sync: g.view.playback.is_none_or(|p| p.cin).then_some(hud.sync),
        }
    }

    fn preview(mode: Mode, preview: StudioPreview) -> Self {
        use StudioPreview::*;
        let surf = mode == Mode::Surf;
        let practice = preview == Practice;
        Self {
            mode,
            watch: matches!(preview, Live | Replay),
            replay: preview == Replay,
            preview: Some(preview),
            hud: Readout {
                phase: if practice {
                    Phase::Practice
                } else {
                    Phase::Running
                },
                elapsed_ns: 31_250_000_000,
                stage: if surf { 3 } else { 1 },
                stages: if surf { 5 } else { 1 },
                checkpoint: 4,
                checkpoints: if surf { 0 } else { 8 },
                selection: if practice { 3 } else { 0 },
                saved: if practice { 5 } else { 0 },
                jumps: 16,
                ..Default::default()
            },
            speed: if surf { 1745 } else { 842 },
            vertical: Some(if surf { -245 } else { 168 }),
            wide: false,
            buttons: LEFT | JUMP,
            turn: Some(92.),
            sync: Some(if preview == Replay { 9420 } else { 9180 }),
        }
    }
}
