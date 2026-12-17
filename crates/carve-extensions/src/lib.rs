//! Native first-party effects, expressed exclusively in the versioned data
//! contract. This crate has no access to the game, sockets or database.
#![no_std]
pub mod anticheat;
pub mod world;
use ExtEffect::*;
use carve_ext_abi::*;
use core::fmt::{Arguments, Write};

fn notice(emit: &mut dyn FnMut(ExtEffect), w: Widget, s: Arguments<'_>) {
    let mut text = Message::new();
    if text.write_fmt(s).is_ok() {
        emit(Notice(w, text));
    }
}
fn def(kind: Widget, enabled: bool, emit: &mut dyn FnMut(ExtEffect)) {
    use Widget::*;
    if !enabled {
        emit(RemoveWidget(kind));
        return;
    }
    let (label, order, accent) = match kind {
        Ssj => ("SSJ", 0, 1),
        Trainer => ("STRAFE", 1, 2),
    };
    if let Ok(caption) = Caption::from(label) {
        emit(UpsertWidgetDef(WidgetDef {
            kind,
            hints: match kind {
                Ssj => Hints::SSJ,
                Trainer => Hints {
                    slot: Some(Slot::Rail),
                    ..Hints::default()
                },
            },
            order,
            accent,
            caption,
        }));
    }
}
mod ssj;
pub use ssj::Ssj;

#[derive(Default)]
pub struct StrafeTrainer {
    enabled: bool,
    last: [i32; 3],
}
impl StrafeTrainer {
    pub fn readout(t: ExtTelemetry) -> [i32; 3] {
        if t.has(AIR) && !t.has(TELEPORT) && t.has(WALK) && t.side.abs() > 1. && t.speed >= 1. {
            // Pure side strafe at high air acceleration. Compare actual
            // yaw per tick to the 30 u/s perpendicular impulse angle.
            let target = libm::atan2f(30., t.speed).to_degrees();
            let actual = if t.side > 0. {
                -t.yaw_delta
            } else {
                t.yaw_delta
            };
            return [
                libm::roundf(actual / target * 100.).clamp(-999., 999.) as i32,
                libm::roundf(target * 100.) as i32,
                libm::roundf(actual * 100.) as i32,
            ];
        }
        [0; 3]
    }
}
impl Extension for StrafeTrainer {
    fn capabilities(&self) -> u8 {
        NOTICE | WIDGET
    }
    fn dispatch(&mut self, event: ExtEvent, emit: &mut dyn FnMut(ExtEffect)) {
        use Widget::Trainer;
        let mut next = [0; 3];
        match event {
            ExtEvent::Command(Trainer, n) => {
                self.enabled = match n {
                    0 => false,
                    1 => true,
                    255 => !self.enabled,
                    _ => return,
                };
                def(Trainer, self.enabled, emit);
                notice(
                    emit,
                    Trainer,
                    format_args!(
                        "StrafeTrainer  •  {}",
                        if self.enabled { "on" } else { "off" }
                    ),
                );
            }
            ExtEvent::Reset => {}
            ExtEvent::Telemetry(t) if self.enabled => {
                next = Self::readout(t);
            }
            _ => return,
        }
        if self.last != next {
            self.last = next;
            emit(UpdateWidgetVal(Trainer, next));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_is_identical_and_allocation_free() {
        let mut a = (Ssj::default(), StrafeTrainer::default());
        let mut b = (Ssj::default(), StrafeTrainer::default());
        let mut total = 0;
        let run = || {
            for i in 0..=8192 {
                let event = match i {
                    0 => ExtEvent::Init { bhop: true },
                    1 => ExtEvent::Command(Widget::Ssj, 1),
                    2 | 2100 | 3000 => ExtEvent::Command(Widget::Trainer, 255),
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
                let bytes = event.encode();
                let decoded = ExtEvent::decode(&bytes).unwrap();
                assert_eq!(decoded, event);
                let mut native = [None; 6];
                let mut n = 0;
                let mut send = |e| {
                    native[n] = Some(e);
                    n += 1;
                };
                a.0.dispatch(event, &mut send);
                a.1.dispatch(event, &mut send);
                let mut k = 0;
                let mut recv = |e: ExtEffect| {
                    let wire = e.encode();
                    let effect = ExtEffect::decode(&wire);
                    assert_eq!(effect, native[k]);
                    assert_eq!(effect, Some(e));
                    k += 1;
                };
                b.0.dispatch(decoded, &mut recv);
                b.1.dispatch(decoded, &mut recv);
                assert_eq!(k, n);
                total += n;
            }
        };
        let alloc = allocation_counter::measure(run);
        assert_eq!(alloc.count_total, 0);
        assert!(total > 6000);
        assert!(ExtEffect::decode(&[0; EFFECT_BYTES]).is_none());
        assert!(ExtEvent::decode(&[0; EVENT_BYTES]).is_none());
    }
}
