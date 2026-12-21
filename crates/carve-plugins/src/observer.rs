//! Optional in-process observers never receive a movement, timer or storage
//! capability. A hook's effects commit together, after authoritative dispatch.
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[derive(Clone, Copy)]
pub struct ObserverFacts<'a> {
    pub id: PlayerId,
    pub player: &'a Player,
    pub phase: Phase,
    pub courses: usize,
    pub clock: u64,
    pub attempt: u64,
    feedback: &'a Feedback,
}
impl ObserverFacts<'_> {
    pub fn notices(&self) -> impl DoubleEndedIterator<Item = &PluginNotice> {
        self.feedback.notices()
    }
    pub fn latest_notice(&self) -> &PluginNotice {
        &self.feedback.notice
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Hook<'a> {
    Join,
    Command(Command<'a>),
    Move(&'a Movement),
    Audio(AudioCue),
    Event(Event),
}

enum Effect {
    Notice(ArrayString<NOTICE_BYTES>),
}

/// A module can emit at most eight replies per hook. Ignoring an overflow
/// error cannot commit a partial effect list or evict an undelivered result.
#[derive(Default)]
pub struct Effects {
    pending: ArrayVec<Effect, 8>,
    overflow: bool,
}
impl Effects {
    pub fn notice(&mut self, message: fmt::Arguments<'_>) -> Result<()> {
        let mut line = ArrayString::new();
        if line.write_fmt(message).is_err() || self.pending.try_push(Effect::Notice(line)).is_err()
        {
            self.overflow = true;
            bail!("observer reply limit exceeded")
        }
        Ok(())
    }
}

/// Compiled observers have no authority over the movement or the event log.
///
/// ```compile_fail,E0594
/// fn change_body(facts: carve_plugins::ObserverFacts<'_>) {
///     facts.player.yaw = 90.;
/// }
/// ```
///
/// ```compile_fail,E0599
/// fn forge_start(effects: &mut carve_plugins::Effects) {
///     effects.emit(carve_plugins::Event::Start);
/// }
/// ```
///
/// ```compile_fail,E0599
/// fn borrow_storage(facts: carve_plugins::ObserverFacts<'_>) {
///     let _ = facts.storage();
/// }
/// ```
pub trait Plugin: Send {
    fn commands(&self) -> &'static [&'static str] {
        &[]
    }
    fn observe(
        &mut self,
        facts: ObserverFacts<'_>,
        hook: Hook<'_>,
        effects: &mut Effects,
    ) -> Result<()>;
    fn on_leave(&mut self, _id: PlayerId) {}
    fn on_tick(&mut self, _clock: u32) {}
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObserverFailures {
    pub errors: u64,
    pub overflows: u64,
    pub panics: u64,
}

struct Entry {
    plugin: Box<dyn Plugin>,
    commands: &'static [&'static str],
    disabled: bool,
}

impl Entry {
    fn run(
        &mut self,
        counters: &mut ObserverFailures,
        f: impl FnOnce(&mut dyn Plugin) -> Result<()>,
    ) -> Result<()> {
        if self.disabled {
            return Ok(());
        }
        // Only this instance is mutable across an unwind. Never run it again
        // after a panic, even if its own internal state looks reusable.
        match catch_unwind(AssertUnwindSafe(|| f(&mut *self.plugin))) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => {
                counters.errors = counters.errors.saturating_add(1);
                Err(err)
            }
            Err(_) => {
                counters.panics = counters.panics.saturating_add(1);
                self.disabled = true;
                bail!("observer disabled after panic")
            }
        }
    }

    fn observe(
        &mut self,
        counters: &mut ObserverFailures,
        r: &mut Runner,
        hook: Hook<'_>,
    ) -> Result<()> {
        let facts = ObserverFacts {
            id: r.id,
            player: &r.player,
            phase: r.phase(),
            clock: r.clock(),
            attempt: r.attempt(),
            courses: r.core.active.tracks.len(),
            feedback: &r.feedback,
        };
        let mut effects = Effects::default();
        let result = self.run(counters, |p| p.observe(facts, hook, &mut effects));
        if effects.overflow || effects.pending.len() > NOTICE_HISTORY - r.feedback.undelivered {
            counters.overflows = counters.overflows.saturating_add(1);
            bail!("observer reply limit exceeded")
        }
        result?;
        for effect in effects.pending {
            match effect {
                Effect::Notice(text) => r.feedback.notice(format_args!("{text}")),
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Observers {
    entries: Vec<Entry>,
    failures: ObserverFailures,
}
impl Host {
    pub fn observer_failures(&self) -> ObserverFailures {
        self.observers.failures
    }

    pub fn register(&mut self, plugin: impl Plugin + 'static) -> Result<()> {
        let commands = plugin.commands();
        for (i, &name) in commands.iter().enumerate() {
            ensure!(
                !name.is_empty()
                    && name.len() <= 20
                    && name
                        .bytes()
                        .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || v == b'_'),
                "invalid command name"
            );
            ensure!(
                !CommandTable::reserved(name)
                    && !commands[..i].contains(&name)
                    && self
                        .observers
                        .entries
                        .iter()
                        .all(|entry| !entry.commands.contains(&name)),
                "duplicate command {name}"
            );
        }
        self.observers.entries.push(Entry {
            plugin: Box::new(plugin),
            commands,
            disabled: false,
        });
        Ok(())
    }
}
impl Observers {
    pub(super) fn command(&mut self, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        let entry = self
            .entries
            .iter_mut()
            .find(|p| !p.disabled && p.commands.contains(&cmd.name.as_str()))
            .context("unknown command, try !help")?;
        entry.observe(&mut self.failures, r, Hook::Command(cmd))
    }
    pub(super) fn deliver(&mut self, r: &mut Runner, hook: Hook<'_>) {
        for entry in self.entries.iter_mut().filter(|e| !e.disabled) {
            let _ = entry.observe(&mut self.failures, r, hook);
        }
    }
    pub(super) fn leave(&mut self, id: PlayerId) {
        for entry in &mut self.entries {
            let _ = entry.run(&mut self.failures, |p| {
                p.on_leave(id);
                Ok(())
            });
        }
    }
    pub(super) fn tick(&mut self, clock: u32) {
        for entry in &mut self.entries {
            let _ = entry.run(&mut self.failures, |p| {
                p.on_tick(clock);
                Ok(())
            });
        }
    }
    pub(super) fn publish(
        &mut self,
        r: &mut Runner,
        m: &Movement,
        events: &[Event],
        tone: Option<AudioCue>,
    ) {
        if self.entries.is_empty() {
            return;
        }
        let motion = m.result.movement;
        for (emit, cue) in [
            (motion.jumped, AudioCue::Jump),
            (motion.landed, AudioCue::Land),
            (motion.ramp_touch, AudioCue::RampTouch),
        ] {
            if emit {
                self.deliver(r, Hook::Audio(cue))
            }
        }
        self.deliver(r, Hook::Move(m));
        for &event in events {
            self.deliver(r, Hook::Event(event));
            if let Event::Zone {
                kind,
                number,
                entered,
            } = event
            {
                self.deliver(r, Hook::Audio(AudioCue::Zone(kind, number, entered)));
            }
        }
        if let Some(cue) = tone {
            self.deliver(r, Hook::Audio(cue));
        }
    }
}
