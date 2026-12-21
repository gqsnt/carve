//! Core adapters for playback. The replay module can mutate only its bank,
//! request a view change and read retained records or media.
use super::*;
use carve_db::archive::MediaId;
use replays::{Ports, Resources, Session, SharedMap, Sources, ViewChange};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;

impl Shared {
    fn replay_sources(&self) -> Sources<'_> {
        Sources {
            boards: self.db.as_ref(),
            media: self.db.as_ref(),
            live: self.db.live(),
            prepared: &self.prepared,
            playback_map: &self.playback_map,
            rate: self.cfg.rate,
            initial_io: &self.initial_io,
        }
    }
}
impl Services<'_> {
    pub(super) fn replay_ports<'a>(&'a self, resources: &'a mut Resources) -> Ports<'a> {
        Ports {
            map: self.map,
            sources: self.shared.replay_sources(),
            resources,
        }
    }
}
impl ReplayLoad {
    pub fn poll(&self, host: &Host) -> Result<Option<GhostBot>> {
        self.prepared(&host.shared.replay_sources())
    }
}
impl Host {
    pub fn set_playback_map(&mut self, map: SharedMap) {
        self.shared.playback_map = Some(map);
    }
    pub fn archive(&mut self, board: Board, media: MediaId) -> Result<ReplayLoad> {
        let job = ReplayLoad::acquire(&mut self.playback.pool, media, board)?;
        job.start(&self.shared.replay_sources())?;
        Ok(job)
    }
    pub fn replay_counts(&self) -> (u64, u64) {
        (
            self.shared.prepared.load(Ordering::Relaxed),
            self.playback.seeks,
        )
    }
    /// Paused local tools can finish loads without advancing either clock.
    pub fn poll_replay(&mut self, map: &Map, runner: &mut Runner) -> Result<bool> {
        runner.replays.expire_buffer(runner.clock());
        if runner.replays.pending_replay.is_none() {
            return Ok(false);
        }
        let mut ports = Ports {
            map,
            sources: self.shared.replay_sources(),
            resources: &mut self.playback,
        };
        runner.with_replay(|r| replays::Replays.poll(&mut ports, r))?;
        Ok(true)
    }
}

impl Runner {
    pub(super) fn with_replay(
        &mut self,
        f: impl FnOnce(&mut Session<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut session = Session {
            id: self.id,
            name: &self.name,
            clock: self.clock(),
            phase: self.phase(),
            spectating: self.watching(),
            stages: self.core.timer.stages,
            board: self.board(),
            elapsed: self.core.timer.main.elapsed,
            bank: &mut self.replays,
            feedback: &mut self.feedback,
            change: ViewChange::Keep,
        };
        // A panic retires just the optional viewer and its bank. The core
        // does not participate in this unwind or in a module's effect list.
        let outcome = catch_unwind(AssertUnwindSafe(|| f(&mut session)));
        match outcome {
            Err(_) => {
                self.drop_playback();
                bail!("replay module failed")
            }
            Ok(result) => result?,
        }
        match session.change {
            ViewChange::Keep => {}
            ViewChange::Watch => self.park(),
            ViewChange::Back => self.back(),
            ViewChange::Seek => self.view_epoch = self.view_epoch.wrapping_add(1),
        }
        Ok(())
    }

    pub(super) fn drop_playback(&mut self) {
        if self.replays.watching.is_some() {
            self.back();
        }
        self.replays = ReplayBank {
            tools_epoch: self.replays.tools_epoch.wrapping_add(1).max(1),
            ..Default::default()
        };
    }
    pub(super) fn refresh_replays(&mut self, db: &dyn BoardReader) {
        if self.replays.active()
            && let Err(e) = self.with_replay(|r| r.refresh_replays(db))
        {
            self.drop_playback();
            self.notice(format_args!("Replay unavailable  •  {e}"));
        }
    }
    pub fn tools_revision(&self) -> (u32, Option<(u8, u64)>) {
        (self.replays.tools_epoch, self.finish_buffer())
    }
    pub fn finish_buffer(&self) -> Option<(u8, u64)> {
        self.replays.finish_buffer(self.clock())
    }
    pub fn saved_ghosts(&self) -> [Option<u64>; 3] {
        self.replays.saved_ghosts()
    }
    pub fn replay_in_flight(&self) -> bool {
        self.replays.replay_in_flight()
    }
    pub fn watched_replay(&self) -> Option<&GhostBot> {
        self.replays.watched_replay()
    }
    pub fn playback(&self) -> Option<PlaybackStatus> {
        self.replays.playback()
    }
    pub fn comparison(&self, slot: usize) -> Option<&GhostBot> {
        self.replays.comparison(slot)
    }
    pub fn comparison_count(&self) -> usize {
        self.replays.comparison_count()
    }
    pub fn remove_comparison(&mut self, id: carve_db::RecordId) -> bool {
        self.replays.remove_comparison(id)
    }
    pub fn race_archive(&mut self, bot: GhostBot) -> Result<()> {
        self.with_replay(|r| r.race_archive(bot))
    }
    pub fn watch_archive(&mut self, bot: GhostBot) {
        self.watch_archive_at(bot, false);
    }
    pub fn watch_archive_at(&mut self, bot: GhostBot, paused: bool) {
        if let Err(e) = self.with_replay(|r| {
            r.watch_archive_at(bot, paused);
            Ok(())
        }) {
            self.notice(format_args!("Replay unavailable  •  {e}"));
        }
    }
}
