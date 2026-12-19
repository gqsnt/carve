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
    pub(super) fn mode_command(&mut self, id: usize, command: &str) -> Result<()> {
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
        self.dispatch_mode(
            mode,
            Signal::Command {
                user: carve_ext_abi::SessionId(user.0),
                args,
            },
        )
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
                        user: carve_ext_abi::SessionId(user.0),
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
            let user = SessionId(user.0);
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
                Effect::Restart { .. } if !s.watch_only && !s.protected_run() => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use carve_net::Input;
    use carve_sim::UserCmd;

    struct Reset(carve_ext_abi::SessionId);
    impl WorldMode for Reset {
        fn dispatch(&mut self, signal: Signal, emit: &mut dyn FnMut(Effect)) {
            if let Signal::Command { user, .. } = signal {
                assert_ne!(self.0, user);
                emit(Effect::Restart { user: self.0 });
            }
        }
    }

    #[test]
    fn cross_session_restart_cannot_interrupt_a_protected_run() -> Result<()> {
        let mut db = Sqlite::memory()?;
        common::add_course(&mut db)?;
        let world = Server::new(common::arena()?, Physics::BHOP, Box::new(db))?;
        exercise_restart(world)
    }

    #[test]
    fn signed_ranked_attempt_resists_foreign_mode_restart() -> Result<()> {
        let mut db = Sqlite::memory()?;
        common::add_course(&mut db)?;
        let mut world = Server::new(common::arena()?, Physics::BHOP, Box::new(db))?;
        world
            .host
            .network(carve_plugins::NetworkCompetition::Ranked)?;
        assert!(world.host.competition().ranked());
        exercise_restart(world)
    }

    fn exercise_restart(mut world: Server) -> Result<()> {
        let target = if world
            .host
            .competition()
            .rules()
            .is_some_and(|r| r.identity() == carve_plugins::IdentityScope::Signed)
        {
            world.join_as(carve_db::AccountId(101), "test", "runner", false)?
        } else {
            world.join("runner", false)?
        };
        let caller = world.join("caller", false)?;
        let id = world.session(target).context("target")?.session;
        assert!(world.modes.is_empty());
        world.modes.push(Mode {
            name: "reset",
            generation: None,
            instance: Box::new(Reset(carve_ext_abi::SessionId(id.0))),
        });
        // Positive control verifies actual dispatch and session lookup.
        let attempt = world.session(target).unwrap().runner.attempt();
        world.command(caller, "!mode reset")?;
        assert_ne!(world.session(target).unwrap().runner.attempt(), attempt);
        let mut batch = vec![None; world.capacity()];
        for tick in 1..=50 {
            batch[target] = Some(TickInput {
                tick,
                input: Input {
                    cmd: UserCmd {
                        forward: 400.,
                        ..Default::default()
                    },
                    view_epoch: world.session(target).unwrap().runner.view_epoch,
                },
                line: None,
                missing: false,
            });
            assert_eq!(world.tick(&batch).errors, 0);
        }
        let current = world.session(target).unwrap();
        assert!(current.protected_run());
        let before = (
            current.runner.attempt(),
            current.runner.player.position,
            current.runner.view_epoch,
        );
        world.command(caller, "!mode reset")?;
        let current = world.session(target).unwrap();
        assert!(current.protected_run());
        assert_eq!(
            (
                current.runner.attempt(),
                current.runner.player.position,
                current.runner.view_epoch
            ),
            before
        );
        Ok(())
    }
}
