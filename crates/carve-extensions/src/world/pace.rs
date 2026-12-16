use super::*;

/// A session must opt in explicitly. The host supplies the saved split
/// comparison and admits webhook output only for a durable world record.
pub struct WrPaceAlert;
impl WorldExtension for WrPaceAlert {
    fn capabilities(&self) -> u16 {
        PRESENTATION | STORAGE | WEBHOOK | OBSERVE
    }
    fn dispatch(&mut self, signal: Signal, emit: Emit<'_>) {
        let key = caption("pace");
        let toggle = |send: Emit<'_>, user, value| {
            send(Effect::Set { user, key, value });
            send(Effect::Listen {
                user,
                enabled: value == 1,
            });
            note(
                send,
                user,
                format_args!(
                    "WR pace alerts  •  {}",
                    if value == 1 { "on" } else { "off" }
                ),
            );
        };
        match signal {
            Signal::Command { user, args, .. } => match args.as_str() {
                "on" => toggle(emit, user, 1),
                "off" => toggle(emit, user, 0),
                "" => emit(Effect::Get { user, key }),
                _ => note(emit, user, format_args!("!wrpace [on | off]")),
            },
            Signal::Value {
                user,
                key: k,
                value,
            } if k == key => toggle(emit, user, i64::from(value == 0)),
            Signal::Run {
                user,
                edge: Edge::Split,
                gate,
                delta_ms,
                ..
            } if delta_ms <= 0 && delta_ms != i32::MIN => {
                let d = delta_ms.unsigned_abs();
                note(
                    emit,
                    user,
                    format_args!(
                        "WR pace  •  split {gate}    −{}.{:03} s",
                        d / 1000,
                        d % 1000
                    ),
                );
            }
            Signal::WorldRecord { run, .. } => emit(Effect::Webhook { run }),
            _ => {}
        }
    }
}
