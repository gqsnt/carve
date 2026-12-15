//! Authoritative simulation shared by the dedicated binary and local client.
mod arena;
mod dedicated;
mod local;
pub use arena::{Arena, Rules, catalog, map_name};
pub use dedicated::{Dedicated, Traffic};
pub use local::{Local, LocalFrame};

use anyhow::{Context, Result, ensure};
use carve_db::{Sqlite, Storage};
use carve_net::{Avatar, Line, PLAYERS, Peers, TickInput, View};
use carve_plugins::{Host, Phase, Runner};
use carve_sim::{Physics, game::Step};
use std::{path::Path, sync::Arc};

#[derive(Default, Debug, Clone, Copy)]
pub struct TickStats {
    pub players: u32,
    pub gaps: u32,
    pub teleports: u32,
    pub overflows: u32,
    pub errors: u32,
}

pub type TickBatch = [Option<TickInput>; PLAYERS];

pub struct Session {
    pub runner: Runner,
    pub last: Step,
    line_ack: u32,
    last_tick: u32,
    epoch: u8,
}

pub struct Server {
    pub arena: Arc<Arena>,
    pub host: Host,
    slots: [Option<Box<Session>>; PLAYERS],
    generations: [u8; PLAYERS],
    clock: u32,
}

impl Server {
    pub fn new(arena: Arc<Arena>, physics: Physics, db: Box<dyn Storage>) -> Result<Self> {
        let id = arena.identity;
        let host = Host::new(
            &arena.map,
            physics,
            db,
            &arena.name,
            id.directory,
            id.supplement,
        )?;
        Ok(Self {
            arena,
            host,
            slots: Default::default(),
            generations: [0; PLAYERS],
            clock: 0,
        })
    }

    pub fn open(
        arena: Arc<Arena>,
        physics: Physics,
        path: &Path,
        library: Option<&Path>,
    ) -> Result<Self> {
        let mut db = Sqlite::open(path)?;
        if let Some(dir) = library {
            db.catalog(&catalog(dir)?)?;
        }
        Self::new(arena, physics, Box::new(db))
    }

    pub fn clock(&self) -> u32 {
        self.clock
    }
    pub fn session(&self, id: usize) -> Option<&Session> {
        self.slots.get(id)?.as_deref()
    }
    pub fn session_mut(&mut self, id: usize) -> Option<&mut Session> {
        self.slots.get_mut(id)?.as_deref_mut()
    }
    pub fn online(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    pub fn join(&mut self, name: &str, editor: bool) -> Result<usize> {
        ensure!(
            !self
                .slots
                .iter()
                .flatten()
                .any(|s| s.runner.name.eq_ignore_ascii_case(name)),
            "name already in use"
        );
        let id = self
            .slots
            .iter()
            .position(Option::is_none)
            .context("server full")?;
        let runner = self.host.join(&self.arena.map, name, editor)?;
        self.generations[id] = self.generations[id].wrapping_add(1);
        self.slots[id] = Some(Box::new(Session {
            runner,
            epoch: self.generations[id],
            last: Step::default(),
            line_ack: 0,
            last_tick: 0,
        }));
        Ok(id)
    }

    pub fn leave(&mut self, id: usize) {
        if let Some(slot) = self.slots.get_mut(id)
            && let Some(s) = slot.take()
        {
            self.generations[id] = s.epoch;
            self.host.leave(&self.arena.map, &s.runner);
        }
    }

    pub fn command(&mut self, id: usize, text: &str) -> Result<()> {
        let text = text.trim();
        ensure!(
            !text.is_empty()
                && text.len() <= carve_net::TEXT
                && !text.chars().any(char::is_control),
            "invalid command"
        );
        let line = text.strip_prefix("say ");
        if let Some(words) = line
            && !words.starts_with(['!', '/'])
        {
            let name = self
                .session(id)
                .context("not connected")?
                .runner
                .name
                .clone();
            for s in self.slots.iter_mut().flatten() {
                s.runner.notice(format_args!("{name}  ›  {words}"));
            }
        } else {
            let s = self
                .slots
                .get_mut(id)
                .and_then(Option::as_mut)
                .context("not connected")?;
            self.host
                .command(&self.arena.map, &mut s.runner, line.unwrap_or(text))?;
        }
        Ok(())
    }

    pub fn tick(&mut self, batch: &TickBatch) -> TickStats {
        self.clock = self.clock.wrapping_add(1);
        self.host.tick(&self.arena.map, self.clock);
        let mut stats = TickStats::default();
        for (i, &packet) in batch.iter().enumerate() {
            let Some(input) = packet else {
                continue;
            };
            let Some(s) = self.session(i) else {
                continue;
            };
            let epoch = s.runner.view_epoch;
            if let Some(line) = input.line
                && line.id == s.line_ack.wrapping_add(1)
            {
                let result = self.command(i, &line.text);
                if let Some(s) = self.session_mut(i) {
                    s.line_ack = line.id;
                    if let Err(e) = result {
                        s.runner.notice(format_args!("{e}"));
                    }
                }
            }
            let Some(s) = self.slots[i].as_deref_mut() else {
                continue;
            };
            let r = &mut s.runner;
            let phase = r.readout().phase;
            let cmd = input.input.applied(r.view_epoch, &r.player);
            s.last_tick = input.tick;
            stats.players += 1;
            stats.gaps += u32::from(input.missing);
            s.last = match self.host.step(&self.arena.map, r, cmd) {
                Ok(result) => result,
                Err(e) => {
                    r.notice(format_args!("Game service error • {e}"));
                    stats.errors += 1;
                    Step::default()
                }
            };
            if epoch != r.view_epoch || s.last.teleported {
                s.epoch = s.epoch.wrapping_add(1);
            }
            stats.teleports += u32::from(s.last.teleported);
            stats.overflows += u32::from(s.last.overflow);
            if phase != Phase::Finished
                && r.readout().phase == Phase::Finished
                && let Some(wr) = r.wr_ns
            {
                let board = r.board();
                for other in self
                    .slots
                    .iter_mut()
                    .flatten()
                    .filter(|v| v.runner.board() == board)
                {
                    other.runner.wr_ns = Some(wr);
                }
            }
        }
        stats
    }

    pub fn view(&self, id: usize, queued: u8) -> Option<View> {
        let s = self.session(id)?;
        let r = &s.runner;
        let ghosts = std::array::from_fn(|i| {
            let f = r.ghosts[i].as_ref()?.pose;
            Some(Avatar {
                position: f.position,
                pitch: f.pitch,
                yaw: f.yaw,
                ducked: f.ducked,
                cut: u8::from(f.teleport),
            })
        });
        let notice = (!r.notice.text.is_empty()).then_some(Line {
            id: r.notice.serial,
            text: r.notice.text,
        });
        Some(View {
            tick: s.last_tick,
            view_epoch: r.view_epoch,
            line_ack: s.line_ack,
            queued,
            player: r.player,
            hud: r.readout(),
            ghosts,
            notice,
        })
    }
    pub fn peers(&self) -> Peers {
        Peers {
            tick: self.clock,
            poses: std::array::from_fn(|i| {
                let s = self.session(i)?;
                Some(Avatar::player(&s.runner.player, s.epoch))
            }),
        }
    }
}
