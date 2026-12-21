//! Project the tick sample once. Studio substitutes a fixed scene, so a
//! moving camera, expired split or lost Watch target cannot move the draft.
use super::*;
use crate::interface::studio::StudioPreview;
use arrayvec::ArrayVec;
use carve_net::Readout;
use carve_sim::game::{Comparison, Delta};

#[derive(Debug, Clone, Copy)]
pub(super) struct Split {
    pub role: &'static str,
    pub ms: i32,
    // Preserve distinctions down to the actual precision of PR and WR.
    // Widen before normalizing the full signed whole-unit Target lane.
    hundredths: Option<i64>,
}

impl Split {
    pub(super) fn speed(self) -> Option<i64> {
        self.hundredths.map(|v| (v + v.signum() * 50) / 100)
    }
}

pub(super) fn split_targets(s: &Readout) -> ArrayVec<Split, 3> {
    let mut targets = ArrayVec::new();
    if s.comparison.is_some_and(|c| c.gate == Gate::Finish) {
        return targets;
    }
    if let Some(ms) = s.target_delta_ms {
        targets.push(Split {
            role: "Target",
            ms,
            hundredths: s.target_speed_delta.map(|v| i64::from(v) * 100),
        });
    }
    if let Some(c) = s.comparison {
        for (role, value) in [("WR", c.world), ("PR", c.personal)] {
            if let Some(Delta { millis: ms, speed }) = value {
                let hundredths = speed.map(i64::from);
                if !targets
                    .iter()
                    .any(|d| d.ms == ms && d.hundredths == hundredths)
                {
                    targets.push(Split {
                        role,
                        ms,
                        hundredths,
                    });
                }
            }
        }
        if targets.len() == 2 && s.target_delta_ms.is_none() {
            targets.swap(0, 1);
        }
    }
    targets
}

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
                comparison: Some(Comparison {
                    gate: if surf {
                        Gate::Stage(3)
                    } else {
                        Gate::Checkpoint(4)
                    },
                    speed: if surf { 174500 } else { 84200 },
                    personal: Some(Delta {
                        millis: -84,
                        speed: Some(-12600),
                    }),
                    world: Some(Delta {
                        millis: 146,
                        speed: Some(4200),
                    }),
                }),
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

#[test]
fn split_deltas_preserve_both_units_identity_and_missing_samples() {
    let mut s = Readout {
        comparison: Some(Comparison {
            gate: Gate::Checkpoint(7),
            speed: 50000,
            personal: Some(Delta {
                millis: -84,
                speed: Some(-12600),
            }),
            world: Some(Delta {
                millis: -84,
                speed: Some(4250),
            }),
        }),
        ..Default::default()
    };
    let project = |r: &Readout| {
        split_targets(r)
            .iter()
            .map(|d| (d.role, d.ms, d.speed()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        project(&s),
        [("PR", -84, Some(-126)), ("WR", -84, Some(43))]
    );
    s.target_delta_ms = Some(-84);
    s.target_speed_delta = Some(-126);
    assert_eq!(
        project(&s),
        [("Target", -84, Some(-126)), ("WR", -84, Some(43))]
    );
    s.target_speed_delta = None;
    assert_eq!(
        project(&s),
        [
            ("Target", -84, None),
            ("WR", -84, Some(43)),
            ("PR", -84, Some(-126))
        ]
    );
    let c = s.comparison.as_mut().unwrap();
    c.personal.as_mut().unwrap().speed = Some(4249);
    c.world.as_mut().unwrap().speed = Some(4248);
    assert_eq!(split_targets(&s).len(), 3); // Distinct before rounding.
    s.target_speed_delta = Some(i32::MIN);
    assert_eq!(project(&s)[0].2, Some(i64::from(i32::MIN)));
    let c = s.comparison.as_mut().unwrap();
    c.personal.as_mut().unwrap().speed = None;
    c.world = c.personal;
    assert_eq!(project(&s)[1], ("WR", -84, None));
    assert_eq!(split_targets(&s).len(), 2);
    s.comparison.as_mut().unwrap().gate = Gate::Finish;
    assert!(split_targets(&s).is_empty());
}
