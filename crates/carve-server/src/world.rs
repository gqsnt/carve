//! One simulation clock, one immutable policy and a bounded stream of
//! requests. Local and networked executors run exactly the same world.
use super::*;
use carve_net::menu::Kind;
use carve_net::world::Navigate;
use carve_plugins::{
    Command, CommandTable,
    command::{Action, Moderation},
};
use std::collections::VecDeque;

#[derive(Clone, Copy, Default, Debug)]
pub struct WorldPolicy {
    pub routed: bool,
    pub lock_layout: bool,
}

pub(crate) enum TravelTarget {
    Route(Navigate),
    WatchName(Text),
    Follow,
}

pub(crate) enum Upcall {
    Travel(SessionId, TravelTarget),
    Chat(SessionId, chat::Intent),
    Moderate(SessionId, Moderation, Text),
}

#[derive(Default, Debug, Clone, Copy)]
pub struct TickStats {
    pub players: u32,
    pub gaps: u32,
    pub teleports: u32,
    pub overflows: u32,
    pub errors: u32,
    #[cfg(feature = "test-support")]
    pub storage_ns: u64,
    #[cfg(feature = "test-support")]
    pub publication_errors: u32,
}

pub const DEFAULT_CAPACITY: usize = 32;

pub struct Session {
    pub(crate) claim: Option<carve_net::auth::ClaimScope>,
    pub principal: Option<carve_db::Principal>,
    pub(crate) chat: chat::Seat,
    pub session: carve_net::SessionId,
    pub(crate) focus: Option<SpectateTarget>,
    pub(crate) watching: watch::Count,
    pub(crate) reviewing: bool,
    pub(crate) archive: Option<watch::Pending>,
    pub(crate) feed: std::cell::OnceCell<watch::SubjectFeed>,
    pub runner: Runner,
    pub(crate) ordered: Option<Box<carve_net::ordered::Outbox>>,
    pub last: Step,
    pub(crate) local_editor: bool,
    pub(crate) watch_only: bool,
    pub(crate) address: Option<std::net::IpAddr>,
    pub(crate) open: Option<menus::Open>,
    pub(crate) browse: browse::Authority,
    pub(crate) menu_epoch: u32,
    pub(crate) line_ack: u32,
    pub(crate) last_tick: u32,
    pub(crate) epoch: u8,
}

impl Session {
    pub fn protected_run(&self) -> bool {
        self.runner.phase() == carve_sim::game::Phase::Running
    }

    pub fn notice_after(&self, seen: Option<u32>) -> Option<Line> {
        let n = self.runner.notice_after(seen)?;
        Some(Line {
            id: n.serial,
            text: n.text,
        })
    }
}

/// Simulations own independent map, rule, slot, plugin
/// and clock state. No runner physics or entity state is global.
pub struct World {
    pub channels: carve_net::chat::Channels,
    pub(crate) chat_policy: chat::Policy,
    #[cfg(feature = "experimental-extensions")]
    pub(crate) modes: Vec<extensions::Mode>,
    pub world_epoch: u32,
    pub arena: Arc<Arena>,
    pub host: Host,
    pub(crate) map_index: menus::MapIndex,
    pub downloads: Vec<carve_net::Download>,
    pub auth: carve_net::auth::Policy,
    pub(crate) admin: admin::Admin,
    policy: WorldPolicy,
    pub map_timer: carve_net::MapTimer,
    pub(crate) upcalls: VecDeque<Upcall>,
    pub(crate) slots: Vec<Option<Box<Session>>>,
    pub(crate) generations: Vec<u8>,
    pub(crate) by_session: std::collections::HashMap<carve_net::SessionId, usize>,
    pub(crate) by_account: std::collections::HashMap<carve_db::AccountId, usize>,
    pub(crate) deferred_errors: u32,
    pub(crate) clock: u32,
    pub(crate) eligible_live: u16,
    capacity: usize,
    resync: bool,
}

pub type Server = World;
impl World {
    pub fn new(arena: Arc<Arena>, physics: Physics, db: Box<dyn Store>) -> Result<Self> {
        let setup = Setup::for_map(&arena.name);
        Self::configured(arena, physics, db, setup)
    }

    pub fn configured(
        arena: Arc<Arena>,
        physics: Physics,
        db: Box<dyn Store>,
        setup: Setup,
    ) -> Result<Self> {
        Self::configured_capacity(arena, physics, db, setup, DEFAULT_CAPACITY)
    }

    pub(crate) fn configured_capacity(
        arena: Arc<Arena>,
        physics: Physics,
        db: Box<dyn Store>,
        setup: Setup,
        capacity: usize,
    ) -> Result<Self> {
        ensure!(
            (1..=carve_net::MAX_RUNNERS).contains(&capacity),
            "invalid player limit"
        );
        let id = arena.identity;
        let db = carve_db::serve_gameplay(
            db,
            &arena.name,
            id.directory,
            arena.map.collision.content.map_sha256,
        )?;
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
        // Shared by local play, Hub startup, rotations and lazy rooms.
        eprintln!("{}", arena.compatibility(host.courses()));
        Ok(Self {
            world_epoch: 1,
            #[cfg(feature = "experimental-extensions")]
            modes: extensions::load(&host.setup().extensions),
            channels: Default::default(),
            chat_policy: Default::default(),
            arena,
            map_index: menus::MapIndex::new(&host)?,
            host,
            downloads: vec![],
            auth: Default::default(),
            admin: Default::default(),
            policy: Default::default(),
            map_timer: Default::default(),
            upcalls: VecDeque::new(),
            slots: (0..capacity).map(|_| None).collect(),
            generations: vec![0; capacity],
            by_session: Default::default(),
            by_account: Default::default(),
            deferred_errors: 0,
            clock: 0,
            eligible_live: 0,
            resync: false,
            capacity,
        })
    }

    /// Both configured loaders and supplied worlds pass through this
    /// operation. A second bind validates trust without resetting the rules.
    pub(crate) fn prepare_network(&mut self, config: Option<&ServerConfig>) -> Result<()> {
        ensure!(self.online() == 0, "server already has local sessions");
        let (auth, requested) = config.map_or((&self.auth, self.host.network_mode()), |c| {
            (&c.auth.policy, c.competition)
        });
        let mode = crate::config::resolve_competition(auth, requested)?;
        let policy = if let Some(c) = config
            && mode == carve_plugins::NetworkCompetition::Ranked
        {
            ensure!(
                c.hub
                    .ruleset
                    .as_ref()
                    .is_none_or(|r| r.mode == self.host.setup().mode
                        && r.tickrate == self.host.physics().rate),
                "ranked Hub ruleset mismatch"
            );
            Some(c.ranked_policy(self.host.setup().features)?)
        } else {
            None
        };
        self.host.configure_network(mode, policy)?;
        if let Some(c) = config {
            self.auth = c.auth.policy.clone();
        }
        Ok(())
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
            db.install_catalog(&names)?;
            if !names.is_empty() {
                setup.rotation = names.into();
            }
        }
        Self::configured(arena, physics, Box::new(db), setup)
    }

    pub fn policy(&self) -> WorldPolicy {
        self.policy
    }

    pub(crate) fn attach(&mut self, policy: WorldPolicy) {
        self.policy = policy;
        self.upcalls.reserve(self.capacity * 2);
    }

    pub(crate) fn emit(&mut self, action: Upcall) -> Result<()> {
        ensure!(
            self.policy.routed && self.upcalls.len() < self.capacity * 2,
            "world command queue busy"
        );
        self.upcalls.push_back(action);
        Ok(())
    }

    pub(crate) fn route_chat(&mut self, id: usize, intent: chat::Intent) -> Result<()> {
        let from = self.session(id).context("not connected")?.session;
        self.emit(Upcall::Chat(from, intent))
    }

    /// Materialize a full replacement only at publication or for a local
    /// viewer. Ordinary remote snapshots compare VoteRevision instead.
    pub fn ballot(&self, viewer: carve_db::AccountId, tick: u32) -> carve_net::Ballot {
        let revision = self.host.ballot_revision(viewer);
        let interval_ns = self.host.physics().rate.interval().as_nanos() as u32;
        let active = self
            .host
            .vote_prompt(viewer)
            .map(|p| carve_net::ballot::ActiveVote {
                extend: p.extend,
                sample_tick: tick,
                remaining_ticks: p
                    .remaining
                    .as_nanos()
                    .div_ceil(u128::from(interval_ns))
                    .max(1) as u16,
                interval_ns,
                my_vote: p.my_vote,
                count: p.count,
                options: std::array::from_fn(|i| carve_net::VoteOption {
                    label: p.labels[i],
                    votes: p.tallies[i],
                }),
            });
        carve_net::Ballot {
            world_epoch: self.world_epoch,
            election_id: revision.election_id,
            active,
        }
    }
    pub fn vote_prompt(&self, viewer: carve_db::AccountId) -> Option<carve_net::MapVote> {
        self.ballot(viewer, 0)
            .project(0, 0, std::time::Duration::ZERO)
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
            s.notice(message);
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
        ensure!(
            self.online() < self.capacity,
            carve_net::RejectReason::ServerFull
        );
        ensure!(
            !self.slots.iter().flatten().any(|s| s.chat.key == key),
            "name already in use"
        );
        let id = self
            .slots
            .iter()
            .position(Option::is_none)
            .context(carve_net::RejectReason::ServerFull)?;
        let runner = self
            .host
            .join_as(&self.arena.map, account, provider, name, editor)?;
        self.generations[id] = self.generations[id].wrapping_add(1);
        let session = watch::next_session();
        self.by_session.insert(session, id);
        self.by_account.insert(account, id);
        self.slots[id] = Some(Box::new(Session {
            runner,
            ordered: None,
            principal: None,
            claim: None,
            reviewing: false,
            archive: None,
            chat: chat::Seat::new(key, u8::from(account.0 > 0), self.chat_policy),
            session,
            focus: None,
            watching: Default::default(),
            feed: Default::default(),
            epoch: self.generations[id],
            last: Step::default(),
            local_editor: editor,
            watch_only: false,
            address: None,
            open: None,
            browse: Default::default(),
            menu_epoch: 0,
            line_ack: 0,
            last_tick: 0,
        }));
        if let Some(session) = self.session_mut(id) {
            session.drain_notices();
        }
        Ok(id)
    }

    pub fn leave(&mut self, id: usize) {
        #[cfg(feature = "experimental-extensions")]
        self.mode_depart(id);
        if let Some(slot) = self.slots.get_mut(id)
            && let Some(s) = slot.take()
        {
            self.by_session.remove(&s.session);
            self.by_account.remove(&s.runner.id);
            self.generations[id] = s.epoch;
            self.host.leave(&self.arena.map, &s.runner);
        }
    }

    pub fn command(&mut self, id: usize, text: &str) -> Result<()> {
        self.execute(id, CommandTable::player(text)?)
    }

    pub(crate) fn execute(&mut self, id: usize, cmd: Command<'_>) -> Result<()> {
        let result = self.dispatch(id, cmd);
        if let Some(s) = self.session_mut(id) {
            s.drain_notices();
        }
        result
    }

    fn dispatch(&mut self, id: usize, cmd: Command<'_>) -> Result<()> {
        let from = self.session(id).context("not connected")?.session;
        let f = self.host.setup().features;
        let arg = cmd.args;
        match cmd.action {
            Action::Chat(channel) => return self.chat_command(id, channel, arg),
            #[cfg(feature = "experimental-extensions")]
            Action::Mode => return self.mode_command(id, arg),
            #[cfg(not(feature = "experimental-extensions"))]
            Action::Mode => anyhow::bail!("world mode disabled"),
            Action::Admin(op)
                if self.policy.routed
                    && !matches!(op, Moderation::Unban | Moderation::SetTier)
                    && (arg.starts_with(['#', '@'])
                        || arg.starts_with("session:")
                        || arg.starts_with("account:")) =>
            {
                return self.emit(Upcall::Moderate(
                    from,
                    op,
                    Text::from(arg).ok().context("action too long")?,
                ));
            }
            Action::Admin(op) => return self.admin_command(id, op, arg),
            Action::Channel | Action::World => {
                let nav = if cmd.action == Action::Channel {
                    Navigate::Channel(arg.parse().context("!channel <id>")?)
                } else {
                    Navigate::World(arg.parse().context("!world <generation>")?)
                };
                return self.emit(Upcall::Travel(from, TravelTarget::Route(nav)));
            }
            Action::Follow => {
                ensure!(arg.is_empty(), "Use !follow");
                return self.emit(Upcall::Travel(from, TravelTarget::Follow));
            }
            Action::Maps => {
                return self.open_sheet(
                    id,
                    Kind::Maps,
                    1,
                    None,
                    Text::from(arg).ok().context("search too long")?,
                );
            }
            Action::Style if arg.is_empty() => {
                return self.open_sheet(id, Kind::Styles, 1, None, Text::new());
            }
            Action::Top if f.replays && arg.starts_with("link ") => {
                return self.share_record(id, &arg[5..]);
            }
            Action::WorldRecord | Action::Top if f.zones && arg.is_empty() => {
                return self.open_sheet(id, Kind::Records, 1, None, Text::new());
            }
            Action::Saves if f.practice && arg.is_empty() => {
                return self.open_sheet(id, Kind::Saves, 1, None, Text::new());
            }
            Action::Spectate
            | Action::Restart
            | Action::Replay
            | Action::Ghost
            | Action::Main
            | Action::Bonus => {
                if self.watch_command(id, cmd.action, arg)? {
                    return Ok(());
                }
            }
            Action::Zone | Action::Zones | Action::Invalidate | Action::DeleteRecord => {
                self.refresh_authority(id)?;
            }
            _ => {}
        }
        let s = self.slots[id].as_deref_mut().context("not connected")?;
        let layout = self.host.layout_epoch();
        let board = s.runner.board();
        self.host.execute(&self.arena.map, &mut s.runner, cmd)?;
        s.drain_notices();
        if s.runner.board() != board {
            s.dismiss();
        }
        if layout != self.host.layout_epoch() {
            for peer in self.slots.iter_mut().flatten() {
                let prior = peer.runner.view_epoch;
                if let Err(e) = self.host.sync_course(&self.arena.map, &mut peer.runner) {
                    peer.runner.notify(
                        carve_plugins::Tone::Error,
                        format_args!("Course update failed • {e}"),
                    );
                }
                if prior != peer.runner.view_epoch {
                    peer.epoch = peer.epoch.wrapping_add(1);
                    peer.dismiss();
                }
                peer.drain_notices();
            }
        }
        self.announce();
        Ok(())
    }

    pub(crate) fn poll_storage(&mut self) -> Result<()> {
        // The worker may publish a committed policy change and a failure
        // from another request together. Apply the committed view in either case.
        let result = self.host.backend().poll_revisions();
        let full = carve_db::Revisions::all();
        let changed = if self.resync {
            &full
        } else {
            result.as_ref().unwrap_or(&full)
        };
        if changed.policy() {
            self.enforce();
        }
        // The cursor has already moved. Retry the full read on the next
        // turn if a downstream adapter cannot consume this publication.
        self.resync = true;
        if changed.course() {
            self.host
                .refresh_courses(&self.arena.map, self.arena.identity.directory)?;
        }
        if changed.ranks() {
            for s in self.slots.iter_mut().flatten() {
                self.host
                    .refresh_changed(&self.arena.map, &mut s.runner, changed)?;
            }
        }
        self.resync = false;
        result.map(|_| ())
    }

    fn receipts(&mut self, wait: bool) -> u32 {
        // A synchronized finish can return thousands of receipts. Confirm
        // owners by ticket and broadcast once for each bounded turn.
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
                    errors += u32::from(!receipt.rejected());
                }
                s.drain_notices();
                receipt.publish(&mut s.runner);
            } else if let Some(e) = receipt.failure() {
                eprintln!("Record save failed for disconnected runner  {e}");
                errors += u32::from(!receipt.rejected());
            }
            if let Some(message) = self
                .host
                .take_announcement()
                .or_else(|| receipt.detached_announcement())
            {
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
                message.tone = carve_plugins::Tone::Finish;
                message.text.clear();
                let _ = write!(message.text, "{count} finishes  •  !top for standings");
            }
            self.publish_note(&message);
        }
        errors
    }

    /// Synchronous barrier for lifecycle boundaries and offline verification.
    pub fn drain_idle(&mut self) -> Result<()> {
        let submitted = self.host.dispatch_records();
        let failures = self.receipts(false);
        self.poll_storage()?;
        submitted?;
        ensure!(failures == 0, "idle record confirmation failed");
        Ok(())
    }
    pub fn flush_records(&mut self) -> Result<()> {
        self.host.dispatch_records()?;
        ensure!(self.receipts(true) == 0, "record save failed");
        Ok(())
    }

    pub fn tick(&mut self, batch: &[Option<TickInput>]) -> TickStats {
        self.clock = self.clock.wrapping_add(1);
        #[cfg(feature = "test-support")]
        let start = std::time::Instant::now();
        let mut errors = std::mem::take(&mut self.deferred_errors);
        let publication = self.poll_storage();
        #[cfg(feature = "test-support")]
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
        #[cfg(feature = "test-support")]
        {
            stats.publication_errors = publication_errors;
            stats.storage_ns = start.elapsed().as_nanos() as u64;
        }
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
                            .notify(carve_plugins::Tone::Error, format_args!("{e}"));
                        s.drain_notices();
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
            if s.watch_only && !r.watching() {
                s.last = Step::default();
                continue;
            }
            s.last = match self.host.step(&self.arena.map, r, cmd) {
                Ok(result) => result,
                Err(e) => {
                    r.notify(
                        carve_plugins::Tone::Critical,
                        format_args!("Game service error • {e}"),
                    );
                    stats.errors += 1;
                    Step::default()
                }
            };
            if epoch != r.view_epoch || s.last.teleported {
                s.epoch = s.epoch.wrapping_add(1);
            }
            stats.teleports += u32::from(s.last.teleported);
            stats.overflows += u32::from(s.last.overflow);
            s.drain_notices();
            for ri in 0..self.host.world_records().len() {
                let record = &self.host.world_records()[ri];
                for other in self.slots.iter_mut().flatten() {
                    if other.runner.id != record.run.player {
                        record.apply(&mut other.runner);
                    }
                }
            }
            self.announce();
        }
        self.finish_watches();
        #[cfg(feature = "test-support")]
        let start = std::time::Instant::now();
        if let Err(e) = self.host.dispatch_records() {
            eprintln!("Record dispatch error  {e:#}");
            stats.errors += 1;
        }
        #[cfg(feature = "test-support")]
        {
            stats.storage_ns += start.elapsed().as_nanos() as u64;
        }
        stats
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
