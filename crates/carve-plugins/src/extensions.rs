//! Trusted adapter. Extensions receive copied scalars and can only ask for
//! explicitly granted presentation effects.
use super::*;
use carve_ext_abi::*;
use carve_extensions::{Ssj, StrafeTrainer};

#[derive(Default)]
pub(super) struct Runtime {
    ssj: Ssj,
    trainer: StrafeTrainer,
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
                        self.generation = self.generation.wrapping_add(1).max(1);
                    }
                    ExtEffect::UpdateWidgetVal(w, v) => self.values.0[w as usize] = v,
                    ExtEffect::FlagTelemetry { .. } => {}
                }
            });
        };
        dispatch(&mut self.ssj);
        dispatch(&mut self.trainer);
        note
    }
}
impl Runner {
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

pub(super) struct Presentation(pub Mode);
impl Plugin for Presentation {
    fn commands(&self) -> &'static [&'static str] {
        match self.0 {
            Mode::Bhop => &["ssj", "strafetrainer"],
            Mode::Surf => &["strafetrainer"],
        }
    }
    fn on_join(&mut self, _: &mut Services<'_>, r: &mut Runner) {
        r.present(ExtEvent::Init {
            bhop: self.0 == Mode::Bhop,
        });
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
    fn on_move(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        m: &Movement,
        _: &mut Events,
    ) -> Result<()> {
        if !r.watching() {
            let sample = observe(r.clock as u32, s.physics(), &r.player, m);
            r.present(ExtEvent::Telemetry(sample));
        }
        Ok(())
    }
}
pub fn observe(tick: u32, cfg: Physics, player: &Player, m: &Movement) -> ExtTelemetry {
    let mut flags = 0;
    for (test, flag) in [
        (player.grounded(), GROUND),
        (m.result.movement.jumped, JUMP),
        (
            m.result.teleported || m.result.reset_view || m.result.block_reset,
            TELEPORT,
        ),
        (player.mode == carve_sim::MoveMode::Walk, WALK),
        (m.input.held(carve_sim::buttons::JUMP), PRESSED),
        (!player.grounded() && player.water_level == 0, AIR),
    ] {
        if test {
            flags |= flag;
        }
    }
    ExtTelemetry {
        tick,
        dt_ns: cfg.rate.interval().as_nanos() as u32,
        flags,
        yaw_delta: (m.input.yaw - m.before.yaw + 180.).rem_euclid(360.) - 180.,
        side: m.input.side,
        forward: m.input.forward,
        speed: m.before.speed(),
        after: player.speed(),
    }
}
