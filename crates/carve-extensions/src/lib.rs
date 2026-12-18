#![no_std]
//! Optional native observers and world modes. A deployment selects from
//! these descriptors at world creation. Registering a widget changes
//! neither the simulation nor the wire format.
extern crate alloc;
use alloc::boxed::Box;
use carve_ext_abi::{Observer, SlotId, WorldMode};

pub struct Descriptor {
    pub name: &'static str,
    pub slot: SlotId,
    pub build: fn(SlotId) -> Box<dyn Observer>,
}
pub struct WorldDescriptor {
    pub name: &'static str,
    pub build: fn() -> Box<dyn WorldMode>,
}

pub const RUNNER: &[Descriptor] = &[];
pub const WORLD: &[WorldDescriptor] = &[];

#[cfg(test)]
mod tests {
    use super::*;
    use carve_ext_abi::*;

    struct Speed(SlotId);
    impl Observer for Speed {
        fn capabilities(&self) -> u8 {
            NOTICE | WIDGET
        }
        fn dispatch(&mut self, event: ExtEvent, emit: &mut dyn FnMut(ExtEffect)) {
            let slot = self.0;
            match event {
                ExtEvent::Init { mode } => emit(ExtEffect::UpsertWidgetDef(WidgetDef {
                    slot,
                    order: 4,
                    accent: 2,
                    caption: Caption::from("Δ speed").unwrap(),
                    hints: Hints {
                        mode,
                        anchor: Some(Anchor::Card),
                        ..Default::default()
                    },
                })),
                ExtEvent::Reset => emit(ExtEffect::RemoveWidget(slot)),
                ExtEvent::Command { arg } => emit(ExtEffect::Notice(
                    Message::from(if arg == 0 { "off" } else { "on" }).unwrap(),
                )),
                ExtEvent::Telemetry(t) => emit(ExtEffect::UpdateWidgetVal(
                    slot,
                    [t.speed as i32, t.after as i32, t.tick as i32],
                )),
            }
        }
    }

    #[test]
    fn loopback_is_identical_and_allocation_free() {
        assert!(RUNNER.is_empty() && WORLD.is_empty());
        let descriptor = Descriptor {
            name: "speed",
            slot: SlotId::new(7).unwrap(),
            build: |slot| Box::new(Speed(slot)),
        };
        let mut a = (descriptor.build)(descriptor.slot);
        let mut b = (descriptor.build)(descriptor.slot);
        let mut total = 0;
        let mut defs = Definitions::default();
        let mut values = Values::default();
        let alloc = allocation_counter::measure(|| {
            for i in 0..=8192 {
                let event = match i {
                    0 | 3301 => ExtEvent::Init {
                        mode: ModeHint::Bhop,
                    },
                    1 | 2100 | 3000 => ExtEvent::Command { arg: i as u8 },
                    3300 => ExtEvent::Reset,
                    _ => ExtEvent::Telemetry(ExtTelemetry {
                        tick: i,
                        dt_ns: 10_000_000,
                        flags: WALK | if i % 60 == 0 { GROUND | JUMP } else { AIR },
                        yaw_delta: -1. - (i % 8) as f32 * 0.1,
                        side: 400.,
                        forward: 0.,
                        speed: i as f32 + 220.,
                        after: 221. + i as f32,
                        air_cap: 30.,
                        air_step: 30.,
                    }),
                };
                let decoded = ExtEvent::decode(&event.encode()).unwrap();
                assert_eq!(decoded, event);
                let mut native = None;
                a.dispatch(event, &mut |e| assert!(native.replace(e).is_none()));
                b.dispatch(decoded, &mut |effect| {
                    let wire = ExtEffect::decode(&effect.encode());
                    assert_eq!(wire, native);
                    assert_eq!(wire, Some(effect));
                    match wire.unwrap() {
                        ExtEffect::UpsertWidgetDef(def) => {
                            defs.0[def.slot.index()] = Some(def);
                            assert_eq!(Definitions::decode(&defs.encode()), Some(defs));
                        }
                        ExtEffect::RemoveWidget(slot) => defs.0[slot.index()] = None,
                        ExtEffect::UpdateWidgetVal(slot, v) => {
                            assert_eq!(defs.0[slot.index()].unwrap().caption.as_str(), "Δ speed");
                            values.set(slot, v);
                        }
                        ExtEffect::Notice(_) => {}
                    }
                    total += 1;
                });
            }
        });
        assert_eq!(alloc.count_total, 0);
        assert_eq!(total, 8193);
        assert_eq!(values.get(descriptor.slot), [8412, 8413, 8192]);
        assert_eq!(values.0[..7], [[0; 3]; 7]);
        assert!(ExtEffect::decode(&[0; EFFECT_BYTES]).is_none());
        assert!(ExtEvent::decode(&[0; EVENT_BYTES]).is_none());
    }
}
