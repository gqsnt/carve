//! Only enabled descriptors get instances. Observers see copied scalars and
//! can affect only their own presentation slot and the runner's notices.
use super::*;
use carve_ext_abi::*;
use carve_extensions::{Descriptor, RUNNER, WORLD};
use std::panic::{AssertUnwindSafe, catch_unwind};

impl Extensions {
    pub fn validate(&self) -> Result<()> {
        let mut slots = [false; MAX_SLOTS];
        for name in &self.runner {
            let d = RUNNER
                .iter()
                .find(|d| d.name == name)
                .with_context(|| format!("unknown observer '{name}'"))?;
            ensure!(
                !std::mem::replace(&mut slots[d.slot.index()], true),
                "duplicate observer slot for '{name}'"
            );
        }
        for (i, name) in self.world.iter().enumerate() {
            ensure!(
                WORLD.iter().any(|d| d.name == name),
                "unknown world mode '{name}'"
            );
            ensure!(
                !self.world[..i].contains(name),
                "duplicate world mode '{name}'"
            );
        }
        Ok(())
    }
}

struct Instance {
    name: &'static str,
    slot: SlotId,
    observer: Box<dyn Observer>,
    disabled: bool,
}
pub(super) struct Runtime {
    dispatches: u64,
    instances: Vec<Instance>,
    defs: Definitions,
    values: Values,
    generation: u32,
}
impl Runtime {
    fn new<'a>(descriptors: impl Iterator<Item = &'a Descriptor>) -> Self {
        Self {
            dispatches: 0,
            instances: descriptors
                .filter_map(|d| {
                    Some(Instance {
                        name: d.name,
                        slot: d.slot,
                        observer: catch_unwind(AssertUnwindSafe(|| (d.build)(d.slot))).ok()?,
                        disabled: false,
                    })
                })
                .collect(),
            defs: Definitions::default(),
            values: Values::default(),
            generation: 0,
        }
    }

    fn handle(&mut self, event: ExtEvent, target: Option<&str>) -> Option<Message> {
        let mut note = None;
        for instance in &mut self.instances {
            if instance.disabled || target.is_some_and(|name| name != instance.name) {
                continue;
            }
            let slot = instance.slot;
            let index = slot.index();
            self.dispatches = self.dispatches.saturating_add(1);
            // An instance can only stage effects. Discard its entire batch
            // on overflow or panic before touching any shared widget slots.
            let mut effects = ArrayVec::<ExtEffect, 8>::new();
            let mut overflow = false;
            let observer = &mut instance.observer;
            let dispatch = catch_unwind(AssertUnwindSafe(|| {
                let granted = observer.capabilities() & (NOTICE | WIDGET);
                observer.dispatch(event, &mut |e| {
                    if granted & e.capability() != 0 && effects.try_push(e).is_err() {
                        overflow = true;
                    }
                });
            }));
            if dispatch.is_err() || overflow {
                instance.disabled = true;
                continue;
            }
            for e in effects {
                match e {
                    ExtEffect::Notice(text)
                        if !text.trim().is_empty() && !text.chars().any(char::is_control) =>
                    {
                        note = Some(text)
                    }
                    ExtEffect::UpsertWidgetDef(d)
                        if d.slot == slot
                            && self.defs.0[index] != Some(d)
                            && ExtEffect::decode(&e.encode()) == Some(e) =>
                    {
                        self.defs.0[index] = Some(d);
                        self.generation = self.generation.wrapping_add(1).max(1);
                    }
                    ExtEffect::RemoveWidget(s)
                        if s == slot && self.defs.0[index].take().is_some() =>
                    {
                        self.values.set(slot, [0; 3]);
                        self.generation = self.generation.wrapping_add(1).max(1);
                    }
                    ExtEffect::UpdateWidgetVal(s, v)
                        if s == slot && self.defs.0[index].is_some() =>
                    {
                        self.values.set(slot, v)
                    }
                    _ => {}
                }
            }
        }
        note
    }
}
impl Feedback {
    pub fn extension_dispatch_count(&self) -> u64 {
        self.ext.as_ref().map_or(0, |runtime| runtime.dispatches)
    }
    pub fn widgets(&self) -> &Definitions {
        static EMPTY: Definitions = Definitions([None; MAX_SLOTS]);
        self.ext.as_ref().map_or(&EMPTY, |runtime| &runtime.defs)
    }
    pub fn widget_epoch(&self) -> u32 {
        self.ext.as_ref().map_or(0, |runtime| runtime.generation)
    }
    pub fn widget_values(&self) -> Values {
        self.ext
            .as_ref()
            .map_or_else(Values::default, |runtime| runtime.values)
    }
    fn present(&mut self, event: ExtEvent, target: Option<&str>) {
        if let Some(ext) = &mut self.ext
            && let Some(text) = ext.handle(event, target)
            && self.undelivered < NOTICE_HISTORY
        {
            self.notice(format_args!("{text}"));
        }
    }
    pub(super) fn reset_observers(&mut self) {
        if self.ext.is_some() {
            self.present(ExtEvent::Reset, None);
        }
    }
    pub(super) fn present_sample(&mut self, t: detect::TelemetrySample) {
        if self.ext.is_some() {
            self.present(ExtEvent::Telemetry(t.into()), None);
        }
    }
}

pub(super) struct Presentation;
impl Presentation {
    pub(super) fn on_join(&mut self, s: &Setup, r: &mut Feedback) {
        let enabled = &s.extensions.runner;
        r.ext = Some(Box::new(Runtime::new(
            RUNNER
                .iter()
                .filter(|d| enabled.iter().any(|n| n == d.name)),
        )));
        let mode = match s.mode {
            Mode::Bhop => ModeHint::Bhop,
            Mode::Surf => ModeHint::Surf,
        };
        r.present(ExtEvent::Init { mode }, None);
    }
    pub(super) fn on_command(
        &mut self,
        s: &Setup,
        r: &mut Feedback,
        cmd: Command<'_>,
    ) -> Result<()> {
        let (name, arg) = cmd
            .args
            .split_once(' ')
            .context("!widget <name> <0..255>")?;
        ensure!(
            s.extensions.runner.iter().any(|n| n == name),
            "unknown widget"
        );
        r.present(
            ExtEvent::Command {
                arg: arg.trim().parse()?,
            },
            Some(name),
        );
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
            let mut stats = [0; 3];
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
                let ExtEvent::Telemetry(t) = event else {
                    unreachable!()
                };
                stats[0] += u32::from(t.has(JUMP));
                stats[1] += u32::from(t.has(STRAFE));
                stats[2] += u32::from(stats[0] == 1 && t.air_cap > 0.);
            }
            assert_eq!(stats, [2, expected, 7], "{style:?}");
        }
    }

    #[test]
    fn panicking_or_overflowing_widgets_commit_nothing_and_disarm() {
        struct Fault(bool);
        impl Observer for Fault {
            fn capabilities(&self) -> u8 {
                NOTICE
            }
            fn dispatch(&mut self, _: ExtEvent, emit: &mut dyn FnMut(ExtEffect)) {
                let effect = ExtEffect::Notice(Message::from("partial reply").unwrap());
                emit(effect);
                assert!(!self.0, "observer fixture");
                for _ in 0..8 {
                    emit(effect);
                }
            }
        }
        for build in [
            (|_| Box::new(Fault(true)) as Box<dyn Observer>) as fn(SlotId) -> Box<dyn Observer>,
            |_| Box::new(Fault(false)) as Box<dyn Observer>,
        ] {
            let d = Descriptor {
                name: "fault",
                slot: SlotId::new(1).unwrap(),
                build,
            };
            let mut ext = Runtime::new(std::iter::once(&d));
            assert_eq!(ext.handle(ExtEvent::Reset, None), None);
            assert_eq!(ext.handle(ExtEvent::Reset, None), None);
            assert_eq!(ext.dispatches, 1);
            assert!(ext.instances[0].disabled);
        }
    }

    #[test]
    fn observer_can_change_only_its_registered_slot() {
        struct Widget(SlotId);
        impl Observer for Widget {
            fn capabilities(&self) -> u8 {
                WIDGET
            }
            fn dispatch(&mut self, event: ExtEvent, emit: &mut dyn FnMut(ExtEffect)) {
                if let ExtEvent::Reset = event {
                    emit(ExtEffect::RemoveWidget(self.0));
                    return;
                }
                for slot in [self.0, SlotId::new(0).unwrap()] {
                    emit(ExtEffect::UpsertWidgetDef(WidgetDef {
                        slot,
                        order: 1,
                        accent: 1,
                        caption: Caption::from("ticks").unwrap(),
                        hints: Default::default(),
                    }));
                    emit(ExtEffect::UpdateWidgetVal(slot, [4, 5, 6]));
                }
                emit(ExtEffect::Notice(Message::from("denied").unwrap()));
            }
        }
        let d = Descriptor {
            name: "ticks",
            slot: SlotId::new(7).unwrap(),
            build: |slot| Box::new(Widget(slot)),
        };
        let mut ext = Runtime::new(std::iter::once(&d));
        assert_eq!(
            ext.handle(
                ExtEvent::Init {
                    mode: ModeHint::Surf
                },
                None
            ),
            None
        );
        assert!(ext.defs.0[0].is_none());
        assert_eq!(ext.defs.0[7].unwrap().slot, d.slot);
        assert_eq!(ext.values.get(d.slot), [4, 5, 6]);
        assert_eq!(ext.values.0[0], [0; 3]);
        ext.handle(ExtEvent::Command { arg: 1 }, Some("other"));
        assert_eq!(ext.dispatches, 1);
        ext.handle(ExtEvent::Reset, None);
        assert_eq!(ext.generation, 2);
        assert_eq!(ext.defs, Definitions::default());
        assert_eq!(ext.values, Values::default());
    }
}
