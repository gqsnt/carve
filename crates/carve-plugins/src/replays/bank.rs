//! Comparisons and saved tapes belong to one runner on one map. No
//! session, transfer, board row or account can adopt another runner's slots.
use super::*;

pub const COMPARISONS: usize = 6;
const LIFETIME_NS: u64 = 30_000_000_000;

struct Finish {
    tape: ReplayLoad,
    tick: u64,
    #[cfg(not(target_arch = "wasm32"))]
    since: std::time::Instant,
}
impl Finish {
    fn remaining(&self, tick: u64) -> Option<(u8, u64)> {
        let run = self.tape.personal_run()?;
        let elapsed = tick
            .wrapping_sub(self.tick)
            .saturating_mul(run.rate.interval().as_nanos() as u64);
        // Paused local menus still age. The step clock also gives deterministic
        // expiry to headless hosts and targets without a monotonic wall clock.
        #[cfg(not(target_arch = "wasm32"))]
        let elapsed = elapsed.max(self.since.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
        let ns = LIFETIME_NS.saturating_sub(elapsed);
        (ns != 0).then_some((ns.div_ceil(1_000_000_000) as u8, run.elapsed_ns))
    }
}

#[derive(Default)]
pub(crate) struct Personal {
    finish_buffer: Option<Finish>,
    slots: [Option<ReplayLoad>; 3],
}

impl GhostBot {
    pub fn target(&self) -> ReplayTarget {
        self.target
    }

    pub fn tick(&self) -> u32 {
        self.cursor
    }
}

impl ReplayBank {
    pub(crate) fn active(&self) -> bool {
        self.pending_replay.is_some()
            || self.watching.is_some()
            || self.personal.finish_buffer.is_some()
            || self.ghosts.iter().any(Option::is_some)
    }

    pub(crate) fn tools_changed(&mut self) {
        self.tools_epoch = self.tools_epoch.wrapping_add(1).max(1);
    }

    pub(crate) fn finished_replay(&mut self, tape: ReplayLoad, clock: u64) {
        self.personal.finish_buffer = Some(Finish {
            tape,
            tick: clock,
            #[cfg(not(target_arch = "wasm32"))]
            since: std::time::Instant::now(),
        });
        self.tools_changed();
    }
    pub fn finish_buffer(&self, clock: u64) -> Option<(u8, u64)> {
        self.personal.finish_buffer.as_ref()?.remaining(clock)
    }

    pub(crate) fn expire_buffer(&mut self, clock: u64) {
        if self.personal.finish_buffer.is_some() && self.finish_buffer(clock).is_none() {
            self.personal.finish_buffer = None;
        }
    }

    pub fn saved_ghosts(&self) -> [Option<u64>; 3] {
        self.personal
            .slots
            .each_ref()
            .map(|tape| Some(tape.as_ref()?.personal_run()?.elapsed_ns))
    }

    pub(super) fn saved(&self, n: u8) -> Result<ReplayLoad> {
        self.personal
            .slots
            .get(usize::from(n).wrapping_sub(1))
            .and_then(Clone::clone)
            .context("Empty personal slot")
    }

    /// The logical comparison keeps its index even when its wire pose is
    /// borrowed by a first-person camera. Only that pose spills to Peers.
    pub fn comparison(&self, slot: usize) -> Option<&GhostBot> {
        if self.watching == Some(slot) {
            self.displaced.as_ref()
        } else {
            self.ghosts.get(slot)?.as_ref()
        }
    }

    pub fn comparison_count(&self) -> usize {
        (0..COMPARISONS)
            .filter(|&i| self.comparison(i).is_some())
            .count()
    }
    fn comparison_mut(&mut self, slot: usize) -> &mut Option<GhostBot> {
        if self.watching == Some(slot) {
            &mut self.displaced
        } else {
            &mut self.ghosts[slot]
        }
    }

    pub(crate) fn clear_comparisons(&mut self) {
        for i in 0..COMPARISONS {
            *self.comparison_mut(i) = None;
        }
        self.tools_changed();
    }

    pub(super) fn remove_slot(&mut self, i: usize) -> bool {
        if self.comparison(i).is_none() {
            return false;
        }
        *self.comparison_mut(i) = None;
        self.tools_changed();
        true
    }
    pub(super) fn remove_target(&mut self, target: ReplayTarget) -> bool {
        (0..COMPARISONS)
            .any(|i| self.comparison(i).is_some_and(|b| b.target == target) && self.remove_slot(i))
    }
    pub fn remove_comparison(&mut self, id: carve_db::RecordId) -> bool {
        let mut removed = false;
        for i in 0..COMPARISONS {
            if self.comparison(i).is_some_and(|b| b.record.id == id) {
                removed |= self.remove_slot(i);
            }
        }
        removed
    }

    pub(super) fn take_viewer(&mut self) -> Option<GhostBot> {
        let slot = self.watching.take()?;
        let bot = std::mem::replace(&mut self.ghosts[slot], self.displaced.take());
        self.tools_changed();
        bot
    }

    pub(super) fn install_viewer(&mut self, bot: GhostBot) {
        let i = usize::from(!bot.world);
        self.displaced = self.ghosts[i].replace(bot);
        self.watching = Some(i);
        self.tools_changed();
    }

    pub(super) fn follow_replay(&mut self, discontinuity: bool) -> Result<()> {
        if let Some(p) = self.playback() {
            for i in 0..COMPARISONS {
                if let Some(bot) = self.comparison_mut(i) {
                    bot.follow(p.tick, discontinuity)?;
                }
            }
        }
        Ok(())
    }
}

impl Session<'_> {
    pub(super) fn personal_command(&mut self, save: bool, slot: &str) -> Result<()> {
        let Some(target @ ReplayTarget::Saved(n)) = ReplayTarget::parse(slot) else {
            bail!("Choose s1, s2 or s3")
        };
        self.bank.expire_buffer(self.clock);
        let dst = &mut self.bank.personal.slots[usize::from(n - 1)];
        if save {
            ensure!(dst.is_none(), "Clear {target} before saving");
            let finish = self
                .bank
                .personal
                .finish_buffer
                .take()
                .context("No finish within 30s")?;
            *dst = Some(finish.tape);
            self.feedback
                .notice(format_args!("Saved ghost in {target}"));
        } else {
            ensure!(dst.take().is_some(), "Empty personal slot");
            if self
                .bank
                .pending_replay
                .as_ref()
                .is_some_and(|p| p.jobs.iter().flatten().any(|j| j.target == target))
            {
                self.bank.pending_replay = None;
            }
            if self
                .bank
                .watching
                .and_then(|i| self.bank.ghosts[i].as_ref())
                .is_some_and(|b| b.target == target)
            {
                self.back();
            }
            self.bank.remove_target(target);
            self.feedback.notice(format_args!("Cleared {target}"));
        }
        self.bank.tools_changed();
        Ok(())
    }

    pub fn race_archive(&mut self, mut bot: GhostBot) -> Result<()> {
        let preferred = usize::from(bot.target != ReplayTarget::Wr);
        let slot = std::iter::once(preferred)
            .chain(0..COMPARISONS)
            .find(|&i| self.bank.comparison(i).is_none())
            .context("6 / 6 active — remove a ghost first")?;
        bot.preview = None;
        bot.playback = None;
        let dt = bot.record.run.rate.interval().as_nanos() as u64;
        bot.started = if self.phase == Phase::Running {
            self.clock.saturating_sub(self.elapsed / dt)
        } else {
            self.clock
        };
        if let Some(p) = self.bank.playback() {
            bot.follow(p.tick, true)?;
        } else {
            bot.advance(self.clock, self.phase)?;
        }
        *self.bank.comparison_mut(slot) = Some(bot);
        self.bank.tools_changed();
        Ok(())
    }

    pub fn watch_archive_at(&mut self, mut bot: GhostBot, paused: bool) {
        if let Some(p) = bot.playback.as_mut() {
            p.paused = paused;
        }
        self.watch();
        self.feedback.notice(format_args!(
            "Watching replay  •  {}  •  !spec to leave",
            bot.record.name
        ));
        self.bank.install_viewer(bot);
        self.align_comparisons();
    }

    pub(super) fn align_comparisons(&mut self) {
        if let Err(e) = self.bank.follow_replay(true) {
            self.feedback
                .notice(format_args!("Comparison unavailable • {e}"));
        }
    }

    pub(super) fn inspect(&mut self, index: usize) -> Result<()> {
        let source = self
            .bank
            .comparison(index)
            .context("Empty comparison slot")?;
        let mut bot = source
            .source
            .as_ref()
            .context("Replay unavailable")?
            .viewer()?;
        bot.target = source.target;
        bot.world = source.world;
        self.watch_archive_at(bot, true);
        Ok(())
    }
}
