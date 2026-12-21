//! Core owner of transitions into and out of competitive attempts.
use super::*;
use carve_sim::MoveMode;
use practice::{Change, Facts, Repeat, SAVE_LIMIT, SaveInfo};

impl Runner {
    pub fn practice_elapsed(&self) -> Option<u64> {
        (self.phase() == Phase::Practice && self.core.timer.practice_clocked)
            .then_some(self.core.timer.practice_elapsed_ns)
    }

    fn clock_for_save(&self) -> Option<u64> {
        match self.phase() {
            Phase::Running | Phase::Ready => Some(self.core.timer.main.elapsed),
            Phase::Practice => self.practice_elapsed(),
            _ => None,
        }
    }

    pub fn saves(&self) -> impl ExactSizeIterator<Item = SaveInfo> + '_ {
        self.practice.saves()
    }

    fn practice_facts<'a>(&'a self, s: &'a Services<'_>) -> Result<Facts<'a>> {
        Ok(Facts {
            cfg: s.physics(),
            map: s.map,
            course: s.course(self.track())?,
            spawn_io: &s.shared.initial_io,
            player: self.player,
            io: &self.io,
            stance: self.stance(),
            replay: self.watched_replay(),
            stage: self.hud_facts().stage,
        })
    }

    pub(super) fn practice_command(&mut self, s: &Services<'_>, cmd: Command<'_>) -> Result<()> {
        let facts = self.practice_facts(s)?;
        let change = self.practice.command(&facts, cmd)?;
        self.apply_practice(s, change)
    }

    pub(super) fn practice_stage(
        &mut self,
        s: &Services<'_>,
        stage: u16,
        branch: u16,
    ) -> Result<()> {
        ensure!(
            s.setup().features.practice,
            "No timed stage or practice disabled"
        );
        ensure!(!self.live(), "Leave spectate with !spec or !r");
        ensure!(!self.watching(), "Leave replay with !spec or !p");
        let change = practice::stage(&self.practice_facts(s)?, stage, branch)?;
        self.apply_practice(s, change)
    }

    /// Validate the active route before leaving watch or invalidating proof.
    /// No fallible route lookup may follow a body change.
    fn relocate(&mut self, s: &Services<'_>, player: &Player) -> Result<()> {
        self.core.timer.relocate(
            s.course(self.track())?,
            s.physics(),
            player,
            self.core.board.stage,
        )
    }

    fn apply_practice(&mut self, s: &Services<'_>, change: Change) -> Result<()> {
        match change {
            Change::Delay(delay) => {
                self.practice
                    .repeat
                    .as_mut()
                    .context("missing practice drill")?
                    .delay = delay;
                self.notice(format_args!("Practice retry in {delay:.2} s"));
                return Ok(());
            }
            Change::Triggers(next) => {
                self.practice.noclip_triggers = next;
                if self.player.mode == MoveMode::Noclip {
                    self.io.set_noclip_triggers(true, next);
                }
                self.notice(format_args!(
                    "Noclip triggers {}",
                    if next { "on" } else { "off" }
                ));
                return Ok(());
            }
            Change::Save(player) => {
                let mut io = self.io.clone();
                io.noclip_ignore_triggers = false;
                self.practice
                    .push(player, &io, self.stage(), self.clock_for_save())?;
                let n = self.practice.counts().1;
                self.notice(format_args!("Saved location {n}"));
            }
            Change::Delete(slot) => {
                self.practice.delete(slot)?;
                let remaining = self.practice.counts().1;
                self.notice(format_args!(
                    "Deleted location {slot} ({remaining}/{SAVE_LIMIT})"
                ));
            }
            Change::Clear => {
                self.practice.clear();
                self.notice(format_args!("Saved locations cleared"));
            }
            Change::Restore(index) => {
                let (player, io, saved) = self.practice.select(index)?;
                self.relocate(s, &player)?;
                self.back();
                self.player = player;
                self.io = io;
                self.core.inputs.restart();
                self.view_epoch = self.view_epoch.wrapping_add(1);
                self.practice();
                self.core.timer.stage = saved.stage;
                self.core
                    .timer
                    .restore_practice(saved.clocked.then_some(saved.elapsed_ns));
                let (i, len) = self.practice.counts();
                self.notice(format_args!("Practice • location {i}/{len}"));
            }
            Change::FromReplay {
                player,
                io,
                stage,
                elapsed,
            } => {
                self.relocate(s, &player)?;
                self.back();
                self.player = player;
                self.io = *io;
                self.practice();
                self.core.timer.stage = stage;
                self.core.timer.restore_practice(Some(elapsed));
                let elapsed = Time(elapsed);
                if usize::from(self.practice.counts().1) < SAVE_LIMIT {
                    self.practice
                        .push(player, &self.io, stage, Some(elapsed.0))?;
                    let n = self.practice.counts().0;
                    self.notice(format_args!(
                        "Practice from replay • {elapsed} (saved CP #{n}/{SAVE_LIMIT})"
                    ));
                } else {
                    self.notice(format_args!("Practice from replay • {elapsed} (checkpoints full {SAVE_LIMIT}/{SAVE_LIMIT} — delete one to save)"));
                }
            }
            Change::Noclip(player) => {
                self.relocate(s, &player)?;
                let active = player.mode == MoveMode::Noclip;
                self.player = player;
                self.io
                    .set_noclip_triggers(active, self.practice.noclip_triggers);
                self.core.inputs.restart();
                self.practice();
                if active && !self.practice.noclip_triggers {
                    self.notice(format_args!("Noclip on (triggers off) • practice"));
                } else {
                    self.notice(format_args!(
                        "Noclip {} • practice",
                        if active { "on" } else { "off" }
                    ));
                }
            }
            Change::Teleport { player, stage } => {
                self.relocate(s, &player)?;
                self.player = player;
                self.io = s.initial_io();
                self.core.inputs.restart();
                self.view_epoch = self.view_epoch.wrapping_add(1);
                self.practice();
                if let Some(stage) = stage {
                    self.core.timer.stage = stage;
                }
                let label = if stage.is_some() { "stage" } else { "finish" };
                self.notice(format_args!("Practice • {label} teleport"));
            }
            Change::Enter => {
                let elapsed = self.clock_for_save();
                let stats = self.core.timer.main.stats;
                let player = self.player;
                self.relocate(s, &player)?;
                self.practice();
                if self.core.timer.in_start && self.player.mode != MoveMode::Noclip {
                    self.core.timer.restore_practice(Some(0));
                } else {
                    self.core.timer.restore_practice(elapsed);
                    self.core.timer.main.stats = stats;
                }
                self.notice(format_args!("Practice on"));
            }
            Change::Reset => {
                self.restart(s, self.track())?;
                self.notice(format_args!("Practice off • run reset"));
            }
        }
        self.replays.tools_changed();
        Ok(())
    }

    pub(super) fn retry(&mut self, s: &Services<'_>) -> bool {
        let Some(repeat) = self
            .practice
            .retry_due(self.phase(), self.watching(), s.physics())
        else {
            return false;
        };
        let stage = self.board().stage;
        if let Err(e) = self.restart(s, self.track()) {
            self.practice.repeat = None;
            self.notice(format_args!("Repeat disabled  •  {e}"));
            return false;
        }
        self.practice.repeat = Some(repeat);
        self.notice(format_args!("Practice  •  Stage {stage}  •  !m to exit"));
        true
    }
}

pub(super) fn repeat(s: &mut Services<'_>, r: &mut Runner, args: &str, drill: bool) -> Result<()> {
    let (stage, branch) = courses::gate_id(args)?;
    ensure!(stage > 0, "Stage numbers start at 1");
    let previous = r.core.board;
    r.start(s, r.core.track, stage, branch)?;
    r.practice.repeat = Some(Repeat::fresh(drill));
    if previous != r.core.board {
        r.ranks(s)?;
    }
    r.notice(format_args!(
        "Stage {stage}  •  {}  •  !m to exit",
        if drill {
            "practice repeat"
        } else {
            "timed, then practice repeats"
        }
    ));
    Ok(())
}
