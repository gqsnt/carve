//! Optional world modes are command driven. A mode has no reference to a
//! session, storage or transport, and can never submit a record itself.
use super::*;
use arrayvec::ArrayVec;
use carve_ext_abi::{
    Message, WorldMode,
    world::{Effect, Signal},
};
use carve_extensions::WORLD;

pub(super) struct Mode {
    name: &'static str,
    generation: Option<u32>,
    instance: Box<dyn WorldMode>,
}

pub(super) fn load(config: &carve_plugins::Extensions) -> Vec<Mode> {
    WORLD
        .iter()
        .filter(|d| config.world.iter().any(|name| name == d.name))
        .map(|d| Mode {
            name: d.name,
            generation: None,
            instance: (d.build)(),
        })
        .collect()
}

impl Server {
    pub(super) fn mode_command(&mut self, id: usize, text: &str) -> Result<bool> {
        let Some(command) = text.strip_prefix("!mode ") else {
            return Ok(false);
        };
        let (name, args) = command.split_once(' ').unwrap_or((command, ""));
        let user = self.session(id).context("not connected")?.session;
        let mode = self
            .modes
            .iter()
            .position(|m| m.name == name)
            .context("world mode disabled")?;
        let args = Message::from(args)
            .ok()
            .context("world mode arguments too long")?;
        self.dispatch_mode(mode, Signal::Command { user, args })?;
        Ok(true)
    }

    pub(super) fn mode_depart(&mut self, id: usize) {
        if self.modes.is_empty() {
            return;
        }
        let Some(user) = self.session(id).map(|s| s.session) else {
            return;
        };
        for i in 0..self.modes.len() {
            if self
                .dispatch_mode(
                    i,
                    Signal::Depart {
                        user,
                        tick: self.clock,
                    },
                )
                .is_err()
            {
                self.deferred_errors = self.deferred_errors.saturating_add(1);
            }
        }
    }

    fn dispatch_mode(&mut self, index: usize, signal: Signal) -> Result<()> {
        let mode = &mut self.modes[index];
        if mode.generation != Some(self.world_epoch) {
            mode.instance.dispatch(
                Signal::World {
                    epoch: self.world_epoch,
                    tick_ns: self.host.physics().rate.interval().as_nanos() as u32,
                },
                &mut |_| {},
            );
            mode.generation = Some(self.world_epoch);
        }
        let mut output = ArrayVec::<Effect, 32>::new();
        let mut overflow = false;
        mode.instance.dispatch(signal, &mut |effect| {
            overflow |= output.try_push(effect).is_err()
        });
        ensure!(!overflow, "world mode output limit exceeded");
        for effect in output {
            let (Effect::Notice { user, .. } | Effect::Restart { user }) = effect;
            let Some(&slot) = self.by_session.get(&user) else {
                continue;
            };
            let Some(s) = self.slots[slot]
                .as_deref_mut()
                .filter(|s| s.session == user)
            else {
                continue;
            };
            match effect {
                Effect::Notice { text, .. }
                    if !text.trim().is_empty() && !text.chars().any(char::is_control) =>
                {
                    s.notice(format_args!("{text}"))
                }
                Effect::Restart { .. } if !s.watch_only => {
                    self.host.restart(&self.arena.map, &mut s.runner)?;
                    s.drain_notices();
                    s.dismiss();
                }
                _ => {}
            }
        }
        Ok(())
    }
}
