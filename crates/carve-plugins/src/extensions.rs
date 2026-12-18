//! Trusted adapter. Extensions receive copied scalars and can only ask for
//! explicitly granted presentation effects.
use super::*;
use carve_ext_abi::*;
use carve_extensions::{Ssj, StrafeTrainer};

#[derive(Default)]
pub(super) struct Runtime {
    dispatches: u64,
    ssj: Option<Ssj>,
    trainer: Option<StrafeTrainer>,
    defs: Definitions,
    values: Values,
    generation: u32,
}
impl Runtime {
    pub fn reset(&mut self) {
        self.handle(ExtEvent::Reset);
    }
    fn handle(&mut self, event: ExtEvent) -> Option<Message> {
        let mut note = None;
        let mut dispatch = |ext: &mut dyn Extension| {
            self.dispatches += 1;
            let granted = ext.capabilities() & (NOTICE | WIDGET);
            ext.dispatch(event, &mut |e| {
                if granted & e.capability() == 0 {
                    return;
                }
                match e {
                    ExtEffect::Notice(_, msg) => note = Some(msg),
                    ExtEffect::UpsertWidgetDef(d) => {
                        self.defs.0[d.kind as usize] = Some(d);
                        self.generation = self.generation.wrapping_add(1).max(1);
                    }
                    ExtEffect::RemoveWidget(w) => {
                        self.defs.0[w as usize] = None;
                        self.values.0[w as usize] = [0; 3];
                        if w == Widget::Ssj {
                            self.values.1 = JumpStats::default();
                        }
                        self.generation = self.generation.wrapping_add(1).max(1);
                    }
                    ExtEffect::UpdateWidgetVal(w, v) => self.values.0[w as usize] = v,
                    ExtEffect::UpdateJumpStats(v) => self.values.1 = v,
                    ExtEffect::FlagTelemetry { .. } => {}
                }
            });
        };
        // An off widget has no resident extension. A later command
        // instantiates just its handler, without waking any other widget.
        match event {
            ExtEvent::Init { .. } | ExtEvent::Command(Widget::Ssj, _) => {
                dispatch(self.ssj.get_or_insert_default());
                if self.defs.0[Widget::Ssj as usize].is_none() {
                    self.ssj = None;
                }
            }
            ExtEvent::Command(Widget::Trainer, _) => {
                dispatch(self.trainer.get_or_insert_default());
                if self.defs.0[Widget::Trainer as usize].is_none() {
                    self.trainer = None;
                }
            }
            ExtEvent::Reset | ExtEvent::Telemetry(_) => {
                if let Some(ext) = &mut self.ssj {
                    dispatch(ext);
                }
                if let Some(ext) = &mut self.trainer {
                    dispatch(ext);
                }
            }
        }
        note
    }
}
impl Runner {
    pub fn extension_dispatch_count(&self) -> u64 {
        self.ext.dispatches
    }
    pub fn widgets(&self) -> &Definitions {
        &self.ext.defs
    }
    pub fn widget_epoch(&self) -> u32 {
        self.ext.generation
    }
    pub fn widget_values(&self) -> Values {
        self.ext.values
    }
    fn present(&mut self, event: ExtEvent) {
        if let Some(text) = self.ext.handle(event) {
            self.notice(format_args!("{text}"));
        }
    }
}

pub(super) struct Presentation {
    mode: Mode,
    ssj: bool,
    trainer: bool,
}
impl Presentation {
    pub fn new(mode: Mode, f: Features) -> Self {
        Self {
            mode,
            ssj: f.ssj,
            trainer: f.strafetrainer,
        }
    }
}
impl Plugin for Presentation {
    fn commands(&self) -> &'static [&'static str] {
        match (self.ssj, self.trainer) {
            (true, true) => &["ssj", "strafetrainer"],
            (false, true) => &["strafetrainer"],
            (true, false) => &["ssj"],
            (false, false) => &[],
        }
    }
    fn on_join(&mut self, _: &mut Services<'_>, r: &mut Runner) {
        if self.ssj {
            r.present(ExtEvent::Init {
                bhop: self.mode == Mode::Bhop,
            });
        }
    }
    fn on_command(&mut self, _: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        let w = if cmd.name == "ssj" {
            Widget::Ssj
        } else {
            Widget::Trainer
        };
        let arg = match cmd.args {
            "" => 255,
            "off" | "0" => 0,
            "on" | "6" if w == Widget::Ssj => 6,
            "all" if w == Widget::Ssj => 1,
            "1" | "on" => 1,
            _ if w == Widget::Ssj => bail!("!ssj [6 / all / off]"),
            _ => bail!("!strafetrainer [on / off]"),
        };
        r.present(ExtEvent::Command(w, arg));
        Ok(())
    }
}
impl From<detect::TelemetrySample> for ExtTelemetry {
    fn from(t: detect::TelemetrySample) -> Self {
        Self {
            tick: t.tick,
            dt_ns: t.dt_ns,
            flags: t.flags,
            yaw_delta: t.yaw_delta,
            side: t.side,
            forward: t.forward,
            speed: t.speed,
            after: t.after,
            air_cap: t.air_cap,
            air_step: t.air_step,
        }
    }
}

impl Runner {
    pub(super) fn present_sample(&mut self, t: detect::TelemetrySample) {
        if self.ext.ssj.is_some() || self.ext.trainer.is_some() {
            self.present(ExtEvent::Telemetry(t.into()));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use carve_sim::Style;

    #[test]
    fn style_filtered_stf_tracks_true_per_flight_edges() {
        for (style, expected) in [
            (Style::Normal, 2),
            (Style::Sideways, 2),
            (Style::HalfSideways, 2),
            (Style::WOnly, 1),
        ] {
            let p = Player {
                style,
                ground: None,
                ..Player::default()
            };
            let mut last = [0.; 2];
            let mut ext = Runtime::default();
            ext.handle(ExtEvent::Init { bhop: true });
            for (i, (forward, side)) in [
                (0., 0.),
                (0., 300.),
                (0., 300.),
                (0., -300.),
                (300., 300.),
                (300., -300.),
                (-300., 300.),
                (0., 0.),
            ]
            .into_iter()
            .enumerate()
            {
                let mut m = Movement {
                    before: p,
                    input: UserCmd {
                        forward,
                        side,
                        ..Default::default()
                    },
                    result: Step::default(),
                };
                m.result.movement.jumped = i == 0 || i == 7;
                m.result.movement.air_cap = 30.;
                m.result.movement.air_step = 30.;
                let t = detect::sample(i as u32, Physics::BHOP, &p, &m, &mut last);
                let applied = p.style_input(m.input);
                assert_eq!((t.forward, t.side), (applied.forward, applied.side));
                let event = ExtEvent::Telemetry(t.into());
                assert_eq!(ExtEvent::decode(&event.encode()), Some(event));
                ext.handle(event);
            }
            assert_eq!(ext.values.0[0][0], 2);
            assert_eq!(ext.values.1.strafes, expected, "{style:?}");
            assert_eq!(ext.values.1.air_ticks, 7);
            assert_eq!(ext.values.1.flags, JumpStats::FLIGHT);
        }
    }
}
