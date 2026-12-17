//! Trusted adapter. Extensions receive copied scalars and can only ask for
//! explicitly granted presentation effects.
use super::*;
use carve_ext_abi::*;
use carve_extensions::{Ssj, StrafeTrainer};

#[derive(Default)]
pub(super) struct Runtime {
    dispatches: u64,
    previous: [f32; 2],
    ssj: Option<Ssj>,
    monitor: Option<Monitor>,
    trainer: Option<StrafeTrainer>,
    defs: Definitions,
    values: Values,
    generation: u32,
}
impl Runtime {
    pub fn reset(&mut self) {
        self.previous = [0.; 2];
        self.handle(ExtEvent::Reset);
        if let Some(m) = &mut self.monitor {
            self.dispatches += 1;
            m.detector.dispatch(ExtEvent::Reset, &mut |_| {});
        }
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
impl Runner {
    pub(super) fn telemetry(&mut self, s: &mut Services<'_>, m: &Movement) {
        let r = self;
        if !r.watching()
            && (r.ext.ssj.is_some() || r.ext.trainer.is_some() || r.ext.monitor.is_some())
        {
            let sample = sample(
                r.clock as u32,
                s.physics(),
                &r.player,
                m,
                &mut r.ext.previous,
            );
            r.present(ExtEvent::Telemetry(sample));
            if let Some(m) = &mut r.ext.monitor {
                r.ext.dispatches += 1;
                for kind in m.signal(sample) {
                    if s.db().backend() != "volatile"
                        && !r
                            .inputs
                            .incident(r.board.content)
                            .is_ok_and(|data| s.db().flag(r.id, kind, sample.tick, data))
                    {
                        m.counts.dropped = m.counts.dropped.saturating_add(1);
                    }
                }
            }
        }
    }
}
pub fn observe(tick: u32, cfg: Physics, player: &Player, m: &Movement) -> ExtTelemetry {
    sample(tick, cfg, player, m, &mut [0.; 2])
}

fn sample(
    tick: u32,
    cfg: Physics,
    player: &Player,
    m: &Movement,
    previous: &mut [f32; 2],
) -> ExtTelemetry {
    let cmd = m.before.style_input(m.input);
    let air = !player.grounded() && player.water_level == 0;
    let walk = player.mode == carve_sim::MoveMode::Walk;
    let cut = m.result.teleported || m.result.reset_view || m.result.block_reset;
    let strafe = !cut && air && walk && timer::strafe_edge(player.style, *previous, cmd);
    *previous = if cut {
        [0.; 2]
    } else {
        [cmd.forward, cmd.side]
    };
    let mut flags = 0;
    for (test, flag) in [
        (player.grounded(), GROUND),
        (m.result.movement.jumped, JUMP),
        (cut, TELEPORT),
        (walk, WALK),
        (strafe, STRAFE),
        (cmd.held(carve_sim::buttons::JUMP), PRESSED),
        (
            cmd.held(carve_sim::buttons::TURN_LEFT) ^ cmd.held(carve_sim::buttons::TURN_RIGHT),
            TURN_KEY,
        ),
        (air, AIR),
    ] {
        if test {
            flags |= flag;
        }
    }
    ExtTelemetry {
        tick,
        dt_ns: cfg.rate.interval().as_nanos() as u32,
        flags,
        yaw_delta: (cmd.yaw - m.before.yaw + 180.).rem_euclid(360.) - 180.,
        side: cmd.side,
        forward: cmd.forward,
        speed: m.before.speed(),
        after: player.speed(),
        air_cap: m.result.movement.air_cap,
        air_step: m.result.movement.air_step,
    }
}

/// Only the trusted host maps the numeric ABI codes to durable labels.
/// Neither the policy engine nor the command router receives a flag.
#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub struct SignalCounts {
    pub samples: u64,
    pub flags: [u32; 3],
    pub dropped: u32,
}
impl std::fmt::Display for SignalCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "samples={} cadence={} reversals={} yaw_snap={} dropped={}",
            self.samples, self.flags[0], self.flags[1], self.flags[2], self.dropped
        )
    }
}
#[derive(Default)]
pub struct Monitor {
    detector: carve_extensions::anticheat::Anticheat,
    pub counts: SignalCounts,
}
impl Monitor {
    fn signal(&mut self, t: ExtTelemetry) -> ArrayVec<&'static str, 3> {
        use carve_extensions::anticheat::*;
        let mut flags = ArrayVec::new();
        self.counts.samples += 1;
        if self.detector.capabilities() != TELEMETRY_FLAG {
            return flags;
        }
        self.detector
            .dispatch(ExtEvent::Telemetry(t), &mut |effect| {
                let ExtEffect::FlagTelemetry { code, tick, .. } = effect else {
                    return;
                };
                if tick != t.tick {
                    return;
                }
                let (i, label) = match code {
                    CADENCE => (0, "jump_cadence"),
                    REVERSALS => (1, "zero_tick_reversal"),
                    YAW_SNAP => (2, "yaw_snap"),
                    _ => return,
                };
                self.counts.flags[i] = self.counts.flags[i].saturating_add(1);
                let _ = flags.try_push(label);
            });
        flags
    }
    /// Offline measurements use the same event adapter and detector. Mark
    /// externally observed transit events independently of simulation.
    pub fn record(&mut self, tick: u32, cfg: Physics, player: &Player, m: &Movement, cut: bool) {
        let mut t = observe(tick, cfg, player, m);
        if cut {
            t.flags |= TELEPORT;
        }
        self.signal(t);
    }
}
impl Runner {
    pub fn enable_telemetry(&mut self, enable: bool) {
        self.ext.monitor = enable.then(Monitor::default);
    }
    pub fn signals(&self) -> Option<SignalCounts> {
        self.ext.monitor.as_ref().map(|m| m.counts)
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
                let t = sample(i as u32, Physics::BHOP, &p, &m, &mut last);
                let applied = p.style_input(m.input);
                assert_eq!((t.forward, t.side), (applied.forward, applied.side));
                ext.handle(ExtEvent::Telemetry(t));
            }
            assert_eq!(ext.values.0[0][0], 2);
            assert_eq!(ext.values.1.strafes, expected, "{style:?}");
            assert_eq!(ext.values.1.air_ticks, 7);
            assert_eq!(ext.values.1.flags, JumpStats::FLIGHT);
        }
    }
}
