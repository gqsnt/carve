//! Authoritative simulation shared by the dedicated binary and local client.
mod admin;
mod arena;
mod catalog;
pub mod chat;
mod config;
pub use config::{Rotation, ServerConfig};
mod dedicated;
pub mod events;
pub mod interest;
mod local;
mod menus;
mod watch;
pub use arena::{Arena, MapRules, Rules, map_name};
pub use catalog::{Catalog, MapFile, catalog};
pub use dedicated::{Buffers, Dedicated, Traffic, hub};
pub use local::{Local, LocalFrame};
pub use watch::SpectateTarget;

use anyhow::{Context, Result, ensure};
use carve_db::{Sqlite, Storage};
use carve_net::{Avatar, Line, Peers, TickInput, VISIBLE_PEERS, View};
use carve_plugins::{Host, Runner, Setup};
use carve_sim::{Physics, game::Step};
use std::{path::Path, sync::Arc};

#[derive(Default, Debug, Clone, Copy)]
pub struct TickStats {
    pub players: u32,
    pub gaps: u32,
    pub teleports: u32,
    pub overflows: u32,
    pub errors: u32,
    #[cfg(test)]
    storage_ns: u64,
    #[cfg(test)]
    publication_errors: u32,
}

pub const DEFAULT_CAPACITY: usize = 32;

pub struct Session {
    pub principal: Option<carve_db::Principal>,
    chat: chat::Seat,
    event: events::Seat,
    pub session: carve_net::SessionId,
    pub party: [carve_net::SessionId; 4],
    focus: Option<SpectateTarget>,
    watching: watch::Count,
    reviewing: bool,
    archive: Option<watch::Pending>,
    feed: std::cell::OnceCell<Option<carve_net::LiveFeed>>,
    pub runner: Runner,
    pub last: Step,
    local_editor: bool,
    watch_only: bool,
    address: Option<std::net::IpAddr>,
    open: Option<Box<menus::Open>>,
    menu_epoch: u32,
    line_ack: u32,
    last_tick: u32,
    epoch: u8,
}

impl Session {
    pub fn notice_after(&self, seen: Option<u32>) -> Option<Line> {
        let n = self.runner.notice_after(seen)?;
        Some(Line {
            id: n.serial,
            text: n.text,
        })
    }
}

/// Standalone and Hub worlds own independent map, rule, slot, plugin
/// and clock state. No runner physics or entity state is global.
pub struct MapWorld {
    pub channels: carve_net::chat::Channels,
    chat_policy: chat::Policy,
    events: events::Host,
    pub world_epoch: u32,
    room_maps: Option<Arc<[String]>>,
    hub_requests: Option<std::collections::VecDeque<hub::Request>>,
    pub arena: Arc<Arena>,
    pub host: Host,
    pub downloads: Vec<carve_net::Download>,
    pub auth: carve_net::auth::Policy,
    admin: admin::Admin,
    anticheat: bool,
    zone_locked: bool,
    slots: Vec<Option<Box<Session>>>,
    generations: Vec<u8>,
    by_session: std::collections::HashMap<carve_net::SessionId, usize>,
    by_account: std::collections::HashMap<carve_db::AccountId, usize>,
    deferred_errors: u32,
    clock: u32,
    capacity: usize,
}

pub type Server = MapWorld;
impl MapWorld {
    pub fn new(arena: Arc<Arena>, physics: Physics, db: Box<dyn Storage>) -> Result<Self> {
        let setup = Setup::for_map(&arena.name);
        Self::configured(arena, physics, db, setup)
    }

    pub fn configured(
        arena: Arc<Arena>,
        physics: Physics,
        db: Box<dyn Storage>,
        setup: Setup,
    ) -> Result<Self> {
        Self::configured_capacity(arena, physics, db, setup, DEFAULT_CAPACITY)
    }

    fn configured_capacity(
        arena: Arc<Arena>,
        physics: Physics,
        db: Box<dyn Storage>,
        setup: Setup,
        capacity: usize,
    ) -> Result<Self> {
        ensure!(
            (1..=carve_net::MAX_RUNNERS).contains(&capacity),
            "invalid player limit"
        );
        let id = arena.identity;
        let db = carve_db::serve(db, &arena.name, id.directory)?;
        let anticheat = setup.features.anticheat;
        let mut host = Host::configured(
            &arena.map,
            physics,
            db,
            &arena.name,
            id.directory,
            id.supplement,
            setup,
        )?;
        host.set_playback_map(arena.clone());
        host.start_writer()?;
        Ok(Self {
            world_epoch: 1,
            channels: Default::default(),
            chat_policy: Default::default(),
            events: Default::default(),
            room_maps: None,
            hub_requests: None,
            arena,
            host,
            downloads: vec![],
            auth: Default::default(),
            admin: Default::default(),
            anticheat,
            zone_locked: false,
            slots: (0..capacity).map(|_| None).collect(),
            generations: vec![0; capacity],
            by_session: Default::default(),
            by_account: Default::default(),
            deferred_errors: 0,
            clock: 0,
            capacity,
        })
    }

    pub fn open(
        arena: Arc<Arena>,
        physics: Physics,
        path: &Path,
        library: Option<&Path>,
    ) -> Result<Self> {
        let mode = carve_sim::Mode::for_map(&arena.name);
        Self::practice(arena, physics, mode, Some(path), library)
    }

    pub fn practice(
        arena: Arc<Arena>,
        physics: Physics,
        mode: carve_sim::Mode,
        path: Option<&Path>,
        library: Option<&Path>,
    ) -> Result<Self> {
        let mut db = match path {
            Some(path) => Sqlite::open(path)?,
            None => Sqlite::memory()?,
        };
        let mut setup = Setup::for_map(&arena.name);
        setup.mode = mode;
        if let Some(dir) = library {
            let names = catalog(dir)?;
            db.catalog(&names)?;
            if !names.is_empty() {
                setup.rotation = names.into();
            }
        }
        Self::configured(arena, physics, Box::new(db), setup)
    }

    pub fn set_anticheat(&mut self, enabled: bool) {
        self.anticheat = enabled;
        for s in self.slots.iter_mut().flatten() {
            s.runner.enable_telemetry(enabled);
        }
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn set_capacity(&mut self, n: usize) -> Result<()> {
        ensure!(
            (1..=carve_net::MAX_RUNNERS).contains(&n)
                && self.slots.iter().skip(n).all(Option::is_none),
            "invalid player limit"
        );
        self.slots.resize_with(n, || None);
        self.generations.resize(n, 0);
        self.capacity = n;
        Ok(())
    }

    pub fn broadcast(&mut self, message: std::fmt::Arguments<'_>) {
        for s in self.slots.iter_mut().flatten() {
            s.runner.notice(message);
        }
    }

    fn announce(&mut self) {
        if let Some(note) = self.host.take_announcement() {
            self.publish_note(&note);
        }
    }
    fn publish_note(&mut self, note: &carve_plugins::Announcement) {
        for s in self.slots.iter_mut().flatten() {
            if Some(s.runner.id) != note.except {
                let channel = match note.topic {
                    carve_plugins::Topic::Records => carve_net::chat::RECORDS,
                    carve_plugins::Topic::Events => carve_net::chat::EVENTS,
                };
                s.channel_notice(channel, note.tone, &note.text);
            }
        }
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
        self.by_session.len()
    }

    pub fn join(&mut self, name: &str, editor: bool) -> Result<usize> {
        self.join_as(carve_db::AccountId::fixture(name), "fixture", name, editor)
    }
    pub fn join_as(
        &mut self,
        account: carve_db::AccountId,
        provider: &str,
        name: &str,
        editor: bool,
    ) -> Result<usize> {
        self.check_admission(account, None)?;
        let key = carve_net::chat::name_key(name)?;
        ensure!(
            !self.by_account.contains_key(&account),
            "account already connected"
        );
        ensure!(self.online() < self.capacity, "server full");
        ensure!(
            !self.slots.iter().flatten().any(|s| s.chat.key == key),
            "name already in use"
        );
        let id = self
            .slots
            .iter()
            .position(Option::is_none)
            .context("server full")?;
        let mut runner = self
            .host
            .join_as(&self.arena.map, account, provider, name, editor)?;
        runner.enable_telemetry(self.anticheat);
        self.generations[id] = self.generations[id].wrapping_add(1);
        let session = watch::next_session();
        self.by_session.insert(session, id);
        self.by_account.insert(account, id);
        self.slots[id] = Some(Box::new(Session {
            runner,
            principal: None,
            reviewing: false,
            archive: None,
            event: Default::default(),
            chat: chat::Seat::new(key, u8::from(account.0 > 0), self.chat_policy),
            session,
            party: Default::default(),
            focus: None,
            watching: Default::default(),
            feed: Default::default(),
            epoch: self.generations[id],
            last: Step::default(),
            local_editor: editor,
            watch_only: false,
            address: None,
            open: None,
            menu_epoch: 0,
            line_ack: 0,
            last_tick: 0,
        }));
        Ok(id)
    }

    pub fn leave(&mut self, id: usize) {
        self.event_depart(id);
        if let Some(slot) = self.slots.get_mut(id)
            && let Some(s) = slot.take()
        {
            if let Some(signals) = s.runner.signals()
                && signals.dropped > 0
            {
                eprintln!(
                    "Telemetry evidence unavailable for {} events",
                    signals.dropped
                );
            }
            self.by_session.remove(&s.session);
            self.by_account.remove(&s.runner.id);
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
        if self.chat_command(id, text)? {
            return Ok(());
        }
        {
            if self.event_command(id, line.unwrap_or(text))?
                || self.hub_command(id, line.unwrap_or(text))?
                || self.watch_command(id, line.unwrap_or(text))?
                || self.admin_command(id, line.unwrap_or(text))?
                || self.menu_command(id, line.unwrap_or(text))?
            {
                return Ok(());
            }
            let s = self
                .slots
                .get_mut(id)
                .and_then(Option::as_mut)
                .context("not connected")?;
            let board = s.runner.board();
            self.host
                .command(&self.arena.map, &mut s.runner, line.unwrap_or(text))?;
            if s.runner.board() != board {
                s.dismiss();
            }
            self.announce();
        }
        Ok(())
    }

    fn poll_storage(&mut self) -> Result<()> {
        // The worker may publish a committed policy change and a failure
        // from another request together. Apply the committed view in either case.
        let result = self.host.storage().poll();
        if !matches!(result, Ok(false)) {
            self.enforce();
            self.host
                .refresh_courses(&self.arena.map, self.arena.identity.directory)?;
            for s in self.slots.iter_mut().flatten() {
                self.host.refresh_ranks(&self.arena.map, &mut s.runner)?;
            }
        }
        result.map(|_| ())
    }

    fn receipts(&mut self, wait: bool) -> u32 {
        // A synchronized finish can return thousands of receipts. Confirm
        // owners in FIFO order and broadcast once for each bounded turn.
        // The indexed projection already carries every committed WR and
        // split line; no finish-by-slot product is needed.
        let mut errors = 0;
        let mut note = None;
        let mut count = 0;
        let mut delivered = 0;
        while wait || delivered < 128 {
            let Some(receipt) = self.host.next_receipt(wait) else {
                break;
            };
            delivered += 1;
            if let Some(s) = self
                .by_account
                .get(&receipt.player())
                .and_then(|i| self.slots[*i].as_deref_mut())
            {
                if let Err(e) = self.host.confirm(&self.arena.map, &mut s.runner, &receipt) {
                    eprintln!("Record confirmation error  {e:#}");
                    errors += 1;
                }
                receipt.publish(&mut s.runner);
            } else if let Some(e) = receipt.failure() {
                eprintln!("Record save failed for disconnected runner  {e}");
                errors += 1;
            }
            if let Some((id, run)) = receipt.durable_wr() {
                self.record_event(id, run);
            }
            if let Some(message) = self.host.take_announcement() {
                count += 1;
                note = Some(message);
            }
        }
        if delivered > 0
            && let Err(e) = self.poll_storage()
        {
            errors += 1;
            eprintln!("Storage update failed  {e:#}");
        }
        if let Some(mut message) = note {
            if count > 1 {
                use std::fmt::Write;
                message.except = None;
                message.tone = carve_net::NoticeTone::Finish;
                message.text.clear();
                let _ = write!(message.text, "{count} finishes  •  !top for standings");
            }
            self.publish_note(&message);
        }
        errors
    }

    /// Synchronous barrier for lifecycle boundaries and offline verification.
    pub fn flush_records(&mut self) -> Result<()> {
        self.host.dispatch_records()?;
        ensure!(self.receipts(true) == 0, "record save failed");
        Ok(())
    }

    pub fn tick(&mut self, batch: &[Option<TickInput>]) -> TickStats {
        self.clock = self.clock.wrapping_add(1);
        #[cfg(test)]
        let start = std::time::Instant::now();
        let mut errors = std::mem::take(&mut self.deferred_errors);
        let publication = self.poll_storage();
        #[cfg(test)]
        let publication_errors = u32::from(publication.is_err());
        if let Err(e) = publication {
            errors += 1;
            eprintln!("Storage update failed  {e:#}");
            self.broadcast(format_args!("Storage update failed. Check the server log."));
        }
        self.host.tick(&self.arena.map, self.clock);
        let mut stats = TickStats {
            errors: errors + self.receipts(false),
            ..TickStats::default()
        };
        #[cfg(test)]
        {
            stats.publication_errors = publication_errors;
            stats.storage_ns = start.elapsed().as_nanos() as u64;
        }
        self.event_tick();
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
                        s.runner
                            .notify(carve_net::NoticeTone::Error, format_args!("{e}"));
                    }
                }
            }
            let Some(s) = self.slots[i].as_deref_mut() else {
                continue;
            };
            let r = &mut s.runner;
            let cmd = input.input.applied(r.view_epoch, &r.player);
            s.last_tick = input.tick;
            stats.players += 1;
            stats.gaps += u32::from(input.missing);
            if s.event.frozen(self.clock) || s.watch_only && !r.watching() {
                s.last = Step::default();
                continue;
            }
            if s.event.unranked() {
                r.event_ranking(false);
            }
            let before = r.signals().map_or(0, |t| t.dropped);
            s.last = match self.host.step(&self.arena.map, r, cmd) {
                Ok(result) => result,
                Err(e) => {
                    r.notify(
                        carve_net::NoticeTone::Critical,
                        format_args!("Game service error • {e}"),
                    );
                    stats.errors += 1;
                    Step::default()
                }
            };
            stats.errors += r.signals().map_or(0, |t| t.dropped.saturating_sub(before));
            if epoch != r.view_epoch || s.last.teleported {
                s.epoch = s.epoch.wrapping_add(1);
            }
            stats.teleports += u32::from(s.last.teleported);
            stats.overflows += u32::from(s.last.overflow);
            for ri in 0..self.host.world_records().len() {
                let record = &self.host.world_records()[ri];
                for other in self.slots.iter_mut().flatten() {
                    if other.runner.id != record.run.player {
                        record.apply(&mut other.runner);
                    }
                }
                if let Some(id) = record.committed {
                    self.record_event(id, record.run);
                }
            }
            self.announce();
            self.event_observe(i);
        }
        self.finish_watches();
        #[cfg(test)]
        let start = std::time::Instant::now();
        if let Err(e) = self.host.dispatch_records() {
            eprintln!("Record dispatch error  {e:#}");
            stats.errors += 1;
        }
        #[cfg(test)]
        {
            stats.storage_ns += start.elapsed().as_nanos() as u64;
        }
        stats
    }

    pub fn view(&self, id: usize, queued: u8) -> Option<View> {
        let s = self.session(id)?;
        let r = &s.runner;
        let ghosts = std::array::from_fn(|i| {
            let bot = r.ghosts[i].as_ref()?;
            let f = bot.pose;
            Some(Avatar {
                position: f.position,
                pitch: f.pitch,
                yaw: f.yaw,
                ducked: f.ducked,
                // Archived ghosts lack support flags. Never infer steps from z alone.
                grounded: false,
                cut: bot.cut,
            })
        });
        let notice = (!r.notice.text.is_empty()).then_some(Line {
            id: r.notice.serial,
            text: r.notice.text,
        });
        let mut view = View {
            tick: s.last_tick,
            group: s.event.membership(self.clock, s.session),
            focus: None,
            playback: r.playback(),
            world_epoch: self.world_epoch,
            timer_tone: r.timer_tone.and_then(|(clock, tone)| {
                let age = r.clock().wrapping_sub(clock);
                (age < 256).then_some((s.last_tick.wrapping_sub(age as u32), tone))
            }),
            course_generation: 0,
            view_epoch: r.view_epoch,
            line_ack: s.line_ack,
            queued,
            player: r.player,
            hud: r.readout(),
            widgets: r.widget_values().into(),
            ghosts,
            span: notice.map_or_else(Default::default, |n| s.span(n.id)),
            notice,
        };
        if s.target().is_some() {
            self.live_view(id, &mut view);
        }
        Some(view)
    }
    pub fn peers(&self) -> Peers {
        Peers {
            held: 0,
            tick: self.clock,
            world_epoch: self.world_epoch,
            occupants: std::array::from_fn(|i| {
                self.session(i)
                    .filter(|s| !s.runner.watching())
                    .map_or_else(Default::default, |s| s.session)
            }),
            poses: std::array::from_fn(|i| {
                let s = self.session(i)?;
                (!s.runner.watching()).then(|| Avatar::player(&s.runner.player, s.epoch))
            }),
        }
    }
}
