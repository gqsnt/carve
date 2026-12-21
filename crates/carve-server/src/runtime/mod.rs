//! One UDP endpoint and one scheduling thread. Map loading and durable
//! administration run on workers. A world always advances all its runners
//! on one thread with an independent fixed deadline.
use super::*;
use crate::endpoint::{
    Admission, AdmissionFilter, EXPIRY, Endpoint, Network, Peer, protected, transmit,
};
use access::{Action, Grant, Viewer};
use arrayvec::ArrayVec;
use carve_db::{
    AccountId,
    hub::{self as ledger, Control as HubControl, Update},
};
use carve_net::world::{
    self, Destination, DirectoryRow, DirectoryState, HubSummary, Navigate, Phase, WorldTransition,
    flags,
};
use carve_net::{MAX_PACKET, PacketKind, ServerInfo, auth, decode, encode, reliable::Key};
pub use carve_plugins::Control;
pub(crate) use spec::Target;
pub use spec::{Access, AccessGate, Gravity, Listing, Pool, Presence, Ruleset, Spec};
pub(super) use state::Travel;
pub use state::{Config, GRACE, Lifecycle, WorldId};
use state::{Slot, WorldReservation, seconds};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    thread::{self, JoinHandle},
};
use std::{
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
mod access;
mod browsing;
mod directory;
#[cfg(feature = "test-support")]
mod harness;
mod lifetime;
mod lobby;
use lobby::Lobby;
pub(crate) use lobby::Visitor;
mod telemetry;
use telemetry::{Exporter, Utilization};
mod loader;
mod schedule;
mod solo;
mod spec;
mod state;
mod transfer;
mod wire;

struct Realm {
    id: WorldId,
    target: Target,
    reservation: WorldReservation,
    successor: Option<u32>,
    evacuating: bool,
    state: Lifecycle,
    game: Endpoint,
    next: Instant,
    tick_micros: u64,
    tick_peak: u64,
    overrun_streak: u32,
    idle_cursor: Option<usize>,
    initial_movers: Option<HashMap<carve_db::AccountId, u64>>,
    utilization: Utilization,
    timings: carve_net::latency::Histogram,
    idle: bool,
    quarantined: bool,
}
impl Realm {
    fn epoch(&self) -> u32 {
        self.id.generation
    }
    fn name(&self) -> &str {
        &self.game.server.arena.name
    }
    fn population(&self) -> usize {
        self.game.server.online()
    }
    fn guard(&mut self, action: impl FnOnce(&mut Self)) {
        self.guarded(action);
    }
    fn guarded<T>(&mut self, action: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.quarantined {
            return None;
        }
        match catch_unwind(AssertUnwindSafe(|| action(self))) {
            Ok(value) => Some(value),
            Err(_) => {
                self.quarantined = true;
                eprintln!(
                    "Hub quarantined {} generation {}",
                    self.name(),
                    self.epoch()
                );
                None
            }
        }
    }
    fn sync_map_timer(
        &mut self,
        now: Instant,
        overtime_seconds: u32,
        planned_due: Option<Instant>,
    ) {
        use carve_net::{MapTimer, MapTimerKind};
        self.game.server.map_timer = if matches!(self.reservation.slot, Slot::Solo(_)) {
            MapTimer::default()
        } else if let Lifecycle::Active { lease } = self.state {
            if self.target.control != Control::Vote || self.target.maps().len() <= 1 {
                MapTimer::default()
            } else if let Some(due) = planned_due {
                let secs = due
                    .saturating_duration_since(now)
                    .as_secs()
                    .min(u16::MAX as u64) as u16;
                MapTimer {
                    kind: MapTimerKind::Vote,
                    seconds: secs,
                }
            } else {
                let secs = lease
                    .saturating_duration_since(now)
                    .as_secs()
                    .min(u16::MAX as u64) as u16;
                let kind = if self.game.server.host.ballot().auto_vote_active() {
                    MapTimerKind::Vote
                } else {
                    MapTimerKind::Active
                };
                MapTimer {
                    kind,
                    seconds: secs,
                }
            }
        } else if let Some(since) = self.state.detached_since() {
            let deadline = since + seconds(overtime_seconds);
            let secs = deadline
                .saturating_duration_since(now)
                .as_secs()
                .min(u16::MAX as u64) as u16;
            MapTimer {
                kind: MapTimerKind::Overtime,
                seconds: secs,
            }
        } else {
            MapTimer::default()
        };
    }
    fn advance(&mut self, net: &Network, now: Instant, started: Option<Instant>) {
        self.game.server.host.set_overtime(self.state.is_overtime());
        let dt = self.game.info.physics.rate.interval();
        if self.population() == 0 {
            self.idle = true;
            self.overrun_streak = 0;
            self.utilization = Default::default();
            self.next = now;
            self.game.deadlines = Default::default();
            return;
        }
        if self.idle {
            self.next = now;
            self.idle = false;
        }
        // One release per world per round. The Hub drains new inputs and
        // ACKs between catch-up rounds, retaining the original deadline.
        let now = now + started.map_or(Duration::ZERO, |t| t.elapsed());
        if now >= self.next {
            let behind = now.saturating_duration_since(self.next);
            if behind >= dt {
                self.game.shed(2);
            }
            let body_start = Instant::now();
            let duration = self.game.released_tick(net, now, self.next);
            let body = body_start.elapsed();
            self.utilization.record(body, dt);
            // The deadline sensor includes earlier siblings. Charge only
            // this world's own tick body to its evacuation threshold.
            self.overrun_streak = if body > dt {
                self.overrun_streak.saturating_add(1)
            } else {
                0
            };
            self.timings.record(duration);
            let elapsed = duration.as_micros() as u64;
            self.next += dt;
            if self.evacuating && self.next < now {
                self.next = now + dt;
            }
            self.tick_micros = self.tick_micros.saturating_add(elapsed);
            self.tick_peak = self.tick_peak.max(elapsed);
        }
        self.id.course = self.game.server.host.courses().layout_digest();
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    Rotate(usize),
    Wake(usize),
    Solo(solo::Request),
}
struct Load {
    target: Target,
    purpose: Purpose,
    name: String,
    reservation: WorldReservation,
    warm: Option<Arc<Arena>>,
}
impl Load {
    fn priority(&self) -> u8 {
        match self.purpose {
            Purpose::Rotate(_) => 0,
            Purpose::Wake(_) => 1,
            Purpose::Solo(_) => 2,
        }
    }
}
struct Job {
    load: Load,
    worker: JoinHandle<Result<Server>>,
}
struct Retiring {
    reservation: WorldReservation,
    task: JoinHandle<()>,
}
struct RotationPlan {
    cursor: usize,
    map: String,
    due: Instant,
    ack: Option<i64>,
    ready: Option<u32>,
    rtv_voters: Option<HashSet<carve_db::AccountId>>,
}
struct Channel {
    target: Target,
    head: Option<u32>,
    cursor: usize,
    waiters: Option<Vec<(SessionId, (u32, u64))>>,
    retry: Instant,
    planned: Option<RotationPlan>,
    pending: VecDeque<ledger::Command>,
    activation: Option<(i64, bool)>,
    acknowledge: Option<(i64, bool)>,
    finished_seq: i64,
}

#[derive(Default)]
struct WorldLoader {
    #[cfg(feature = "test-support")]
    delay: Duration,
    queue: VecDeque<Load>,
    job: Option<Job>,
}

pub struct ServerRuntime {
    rotation: Arc<Rotation>,
    net: Network,
    gate: auth::Gate,
    exchanges: wire::Exchanges,
    buffers: Buffers,
    poll_start: usize,
    control: Option<HubControl>,
    channels: Vec<Channel>,
    landing: usize,
    worlds: Vec<Realm>,
    next_generation: u32,
    serial: u32,
    loader: WorldLoader,
    browser: browsing::Worker,
    lobby: Lobby,
    blocked_request: Option<(usize, String)>,
    routes: HashMap<(SocketAddr, u64), usize>,
    grants: HashMap<SessionId, Grant>,
    housekeeping: Instant,
    summary_at: Instant,
    directory: directory::Cache,
    dirty: bool,
    retiring: Vec<Retiring>,
    commands: VecDeque<Upcall>,
    traffic: Traffic,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    stopped: bool,
    exporter: Option<Exporter>,
    utilization: u64,
    quarantined_total: u64,
}
impl Traffic {
    fn include_world(&mut self, world: Self) {
        // Endpoint-level received and invalid include unrouteable datagrams.
        self.input_packets += world.input_packets;
        self.event_drops += world.event_drops;
        self.event_overflow += world.event_overflow;
        self.event_packets += world.event_packets;
        self.eligible_finishes += world.eligible_finishes;
        self.avatar_shed += world.avatar_shed;
        self.avatar_held += world.avatar_held;
        self.feed_encodes += world.feed_encodes;
        self.feed_recipients += world.feed_recipients;
        self.sent += world.sent;
        self.bytes_sent += world.bytes_sent;
        self.send_errors += world.send_errors;
        self.snapshots += world.snapshots;
        self.deltas += world.deltas;
        self.gaps += world.gaps;
        self.ticks += world.ticks;
        self.late_resets += world.late_resets;
        self.over_budget += world.over_budget;
        self.max_streak = self.max_streak.max(world.max_streak);
        self.drain_yields += world.drain_yields;
        self.deadline_yields += world.deadline_yields;
        self.plugin_errors += world.plugin_errors;
        self.io_overflows += world.io_overflows;
        self.joined += world.joined;
        self.transfers += world.transfers;
        self.queries += world.queries;
        self.scoreboards += world.scoreboards;
        self.course_updates += world.course_updates;
        self.context_updates += world.context_updates;
        self.watch_asks += world.watch_asks;
        self.watch_meta += world.watch_meta;
        self.watch_batches += world.watch_batches;
        self.watch_records += world.watch_records;
        self.exchanges += world.exchanges;
        self.admissions += world.admissions;
        self.declined += world.declined;
    }
}
impl ServerRuntime {
    /// Standalone and multichannel configurations use the same scheduler.
    pub fn bind(mut rotation: Rotation) -> Result<Self> {
        let c = &mut rotation.config;
        if !c.hub.enabled && c.hub.channels.is_empty() {
            c.hub.capacity = c.max_players;
            c.hub.max_worlds = 2;
            c.hub.tail_reserve = 1;
        }
        c.hub.validate()?;
        rotation.share_storage()?;
        let c = &rotation.config;
        let key = auth::ServerKey::open_or_create(&c.hub.key_file)?;
        let source = match &c.postgres_env {
            None => ledger::Source::Sqlite(c.database.clone()),
            #[cfg(feature = "postgres")]
            Some(name) => ledger::Source::Postgres(std::env::var(name)?),
            #[cfg(not(feature = "postgres"))]
            Some(_) => anyhow::bail!("enable carve-server/postgres"),
        };
        let control = HubControl::spawn(source, carve_db::blob::hex(key.public()))?;
        let socket = UdpSocket::bind(c.bind)?;
        Self::start(rotation, Network { socket, key }, Some(control), None)
    }

    /// Host a supplied world with no auxiliary database or key file.
    pub fn single(server: World, bind: SocketAddr) -> Result<Self> {
        Self::named(server, bind, "Carve")
    }
    pub fn named(server: World, bind: SocketAddr, name: &str) -> Result<Self> {
        Self::on_socket(server, UdpSocket::bind(bind)?, name)
    }
    pub fn on_socket(mut server: World, socket: UdpSocket, name: &str) -> Result<Self> {
        server.prepare_network()?;
        let rotation = Rotation::resident(&server, name);
        let net = Network {
            socket,
            key: auth::ServerKey::generate()?,
        };
        Self::start(rotation, net, None, Some(server))
    }

    fn start(
        rotation: Rotation,
        net: Network,
        control: Option<HubControl>,
        mut resident: Option<World>,
    ) -> Result<Self> {
        carve_sim::check_environment()?;
        let c = &rotation.config;
        c.hub.validate()?;
        watch::reserve(auth::session_base()?);
        net.socket.set_nonblocking(true)?;
        let buffers = Buffers::configure(&net.socket, c.hub.capacity)?;
        let now = Instant::now();
        let capacity = c.hub.capacity;
        let mut channels = Vec::new();
        let mut landing = 0;
        for spec in c.hub.specs()? {
            let target = if resident.is_some() {
                Target(Arc::new(spec), rotation.cycle.clone())
            } else {
                Target::resolve(spec, &rotation)?
            };
            if c.hub.landing.as_ref() == Some(&target.slug) {
                landing = channels.len();
            }
            let cursor = target.index(&rotation.first).unwrap_or_default();
            channels.push(Channel {
                target,
                head: None,
                cursor,
                waiters: None,
                retry: now,
                planned: None,
                pending: VecDeque::new(),
                activation: None,
                acknowledge: None,
                finished_seq: 0,
            });
        }
        // The newest durable command wins for each channel, including
        // legacy commands addressed to the unnamed landing channel.
        let mut recovered = HashSet::new();
        for cmd in control.iter().flat_map(HubControl::recovering) {
            if let Some((i, ch)) = channels.iter_mut().enumerate().find(|(i, ch)| {
                if cmd.channel.is_empty() {
                    *i == landing
                } else {
                    cmd.channel == ch.target.slug
                }
            }) && recovered.insert(i)
                && let Some(n) = ch.target.index(&cmd.map)
            {
                ch.cursor = n;
            }
        }
        let exporter = Exporter::start(&c.hub, now)?;
        let rotation = Arc::new(rotation);
        let mut h = Self {
            browser: browsing::Worker::new(rotation.clone())?,
            lobby: Lobby::new(now),
            exporter,
            shutdown: Arc::default(),
            stopped: false,
            utilization: 0,
            quarantined_total: 0,
            rotation,
            net,
            gate: auth::Gate::new()?,
            exchanges: wire::Exchanges::new(now),
            buffers,
            poll_start: 0,
            control,
            channels,
            landing,
            worlds: Vec::new(),
            next_generation: auth::session_base()?.0.max(1),
            serial: 0,
            loader: WorldLoader::default(),
            blocked_request: None,
            routes: HashMap::with_capacity(capacity * 2),
            grants: HashMap::with_capacity(capacity),
            housekeeping: now,
            summary_at: now,
            directory: Default::default(),
            dirty: true,
            retiring: vec![],
            commands: VecDeque::with_capacity(capacity * 2),
            traffic: Default::default(),
        };
        for i in 0..h.channels.len() {
            if h.channels[i].target.presence == Presence::AlwaysHot {
                let target = h.channels[i].target.clone();
                // A standalone --map override is valid for this boot only.
                // Keep it out of the certified rotation and the ballot.
                let outside = !h.config().enabled
                    && h.config().channels.is_empty()
                    && !recovered.contains(&i)
                    && target.index(&h.rotation.first).is_none();
                let (name, cursor) = if outside {
                    (h.rotation.first.clone(), target.maps().len() - 1)
                } else {
                    h.next_map(i, false)
                        .context("no free public map for hot channel")?
                };
                let load = h.reserve(target, name, Purpose::Wake(i))?;
                let server = if let Some(server) = resident.take() {
                    server
                } else if outside {
                    h.rotation.load(&load.name)?
                } else {
                    h.rotation.load_world(&load.name, &load.target, None)?
                };
                let epoch = h.attach(
                    server,
                    load,
                    Lifecycle::Active {
                        lease: now
                            + seconds(
                                h.config().rotation_seconds + h.channels[i].target.lease_offset,
                            ),
                    },
                    now,
                )?;
                h.channels[i].cursor = cursor;
                h.channels[i].head = Some(epoch);
            }
        }
        Ok(h)
    }
    pub fn buffers(&self) -> Buffers {
        self.buffers
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.net.socket.local_addr()
    }
    pub fn public_key(&self) -> carve_sim::Hash {
        self.net.key.public()
    }
    fn config(&self) -> &Config {
        &self.rotation.config.hub
    }
    fn attach(
        &mut self,
        mut server: World,
        load: Load,
        state: Lifecycle,
        now: Instant,
    ) -> Result<u32> {
        let setup = (|| {
            let public = self
                .worlds
                .iter()
                .filter(|w| !matches!(w.reservation.slot, Slot::Solo(_)))
                .count();
            ensure!(
                self.worlds.len() < world::WORLDS
                    && match load.reservation.slot {
                        Slot::Solo(_) =>
                            self.worlds.len() - public < 2 * self.config().solo_reserve,
                        _ => public < self.config().max_worlds,
                    },
                "world limit"
            );
            ensure!(server.arena.name == load.name, "wrong map");
            let epoch = self.next_generation;
            self.next_generation = epoch.checked_add(1).context("out of generations")?;
            server.world_epoch = epoch;
            let capacity = usize::from(load.target.capacity);
            ensure!(server.capacity() == capacity, "wrong capacity");
            server.attach(WorldPolicy {
                routed: true,
                lock_layout: self.config().ruleset.is_some(),
            });
            server.host.set_control(if state.active() {
                load.target.control
            } else {
                Control::Locked
            });
            let id = WorldId::of(&server, self.net.key.public())?;
            if load.target.public() {
                ensure!(
                    !self.worlds.iter().any(|w| w.target.public()
                        && (w.id.map == id.map
                            || w.name() == load.name
                            || w.game.info.identity == server.arena.identity)),
                    "public map already active"
                );
            }
            let info = Endpoint::describe(&server, &self.rotation.config.name)?;
            Ok((info, id, epoch))
        })();
        let (info, id, epoch) = match setup {
            Ok(valid) => valid,
            Err(e) => {
                self.discard(server, load.reservation)?;
                return Err(e);
            }
        };
        let mut game = Endpoint::new(server, info);
        game.bps = self.config().bytes_per_second;
        println!(
            "Hub generation {epoch}  {}  {:?}",
            game.info.map,
            state.directory()
        );
        self.worlds.push(Realm {
            id,
            target: load.target,
            reservation: load.reservation,
            successor: None,
            evacuating: false,
            state,
            game,
            next: now,
            tick_micros: 0,
            tick_peak: 0,
            overrun_streak: 0,
            idle_cursor: None,
            initial_movers: None,
            utilization: Default::default(),
            timings: Default::default(),
            idle: true,
            quarantined: false,
        });
        self.dirty = true;
        Ok(epoch)
    }
    pub fn landing(&self) -> Option<&World> {
        Some(&self.worlds[self.head(self.landing)?].game.server)
    }
    pub fn landing_mut(&mut self) -> Option<&mut World> {
        let i = self.head(self.landing)?;
        Some(&mut self.worlds[i].game.server)
    }
    pub fn info(&self) -> Option<ServerInfo> {
        let mut info = self.worlds[self.gravity()?].game.info();
        info.capacity = self.config().capacity as u16;
        info.players = self.public_population().min(self.config().capacity) as u16;
        Some(info)
    }

    pub fn worlds(&self) -> impl Iterator<Item = (WorldId, Lifecycle, &str, usize)> {
        self.worlds
            .iter()
            .map(|w| (w.id, w.state, w.name(), w.population()))
    }
    fn find(&self, generation: u32) -> Option<usize> {
        self.worlds
            .iter()
            .position(|w| w.epoch() == generation && !w.quarantined)
    }
    fn head(&self, ch: usize) -> Option<usize> {
        self.find(self.channels.get(ch)?.head?)
    }
    fn public_population(&self) -> usize {
        self.worlds
            .iter()
            .filter(|w| w.target.listing == Listing::Listed && !w.quarantined)
            .map(Realm::population)
            .sum()
    }
    fn gravity(&self) -> Option<usize> {
        let landing = self.head(self.landing);
        if self.config().gravity == Gravity::Landing {
            return landing;
        }
        self.channels
            .iter()
            .filter_map(|ch| self.find(ch.head?))
            .filter(|&i| {
                let w = &self.worlds[i];
                w.state.active()
                    && w.target.public()
                    && w.population() < usize::from(w.target.capacity)
                    && landing.is_none_or(|j| {
                        self.worlds[j].game.info.physics.rate == w.game.info.physics.rate
                            && self.worlds[j].game.server.host.setup().mode
                                == w.game.server.host.setup().mode
                    })
            })
            .max_by_key(|&i| (self.worlds[i].population(), Some(i) == landing))
            .or(landing)
    }
    fn locate(&self, id: SessionId) -> Option<(usize, usize)> {
        self.worlds
            .iter()
            .enumerate()
            .filter(|(_, w)| !w.quarantined)
            .find_map(|(i, w)| w.game.server.lookup(id).map(|p| (i, p)))
    }
    fn note(&mut self, id: SessionId, message: std::fmt::Arguments<'_>) {
        if let Some(v) = self.lobby.sessions.get_mut(&id) {
            v.link.notice(0, message);
            return;
        }
        if let Some((i, p)) = self.locate(id)
            && let Some(s) = self.worlds[i].game.server.session_mut(p)
        {
            s.notice(message)
        }
    }
    pub fn population(&self) -> usize {
        self.lobby.sessions.len() + self.worlds.iter().map(Realm::population).sum::<usize>()
    }
    pub fn traffic(&self) -> Traffic {
        let mut totals = self.traffic;
        for w in &self.worlds {
            totals.include_world(w.game.traffic)
        }
        totals
    }
    pub fn request(&mut self, map: &str) -> Result<()> {
        self.request_rotation("", map)
    }
    pub fn request_rotation(&mut self, channel: &str, map: &str) -> Result<()> {
        let ch = self.channel(channel).context("unknown channel")?;
        let t = &self.channels[ch].target;
        let name = &t.maps()[t.index(map).context("map outside channel pool")?];
        ensure!(
            self.blocked_request.is_none(),
            "control backlog full, try again"
        );
        let Some(control) = self.control.as_ref() else {
            // A resident server has just its supplied map and no durable commands.
            return Ok(());
        };
        if control.rotate(&t.slug, name.to_owned()).is_err() {
            self.blocked_request = Some((ch, name.to_owned()));
        }
        println!("Requested  changelevel {} {name}", t.slug);
        Ok(())
    }
    fn channel(&self, slug: &str) -> Option<usize> {
        if slug.is_empty() {
            Some(self.landing)
        } else {
            self.channels.iter().position(|ch| ch.target.slug == slug)
        }
    }
    fn send_chat(&mut self, from: SessionId, intent: chat::Intent, now: Instant) -> Result<()> {
        let (i, p) = self.locate(from).context("sender left")?;
        let viewer = self.viewer(from)?;
        let target = intent
            .target()
            .map(|name| {
                self.worlds
                    .iter()
                    .filter(|w| self.visible(viewer, w))
                    .find_map(|w| w.game.server.find_chat(name))
                    .context("player unavailable")
            })
            .transpose()?;
        let source = &mut self.worlds[i].game.server;
        if let Some(msg) = source.authorize(p, intent, target, now)? {
            for w in &mut self.worlds {
                if w.population() > 0 {
                    w.game.server.deliver(&msg)
                }
            }
        }
        Ok(())
    }
    fn moderate(
        &mut self,
        from: SessionId,
        cmd: carve_plugins::command::Moderation,
        args: &str,
    ) -> Result<()> {
        let (origin, slot) = self.locate(from).context("session expired")?;

        let (who, args) = crate::admin::split(args);
        let actor = self.worlds[origin].game.server.moderator(slot)?;
        let viewer = self.viewer(from)?;
        let mut found = None;
        for (i, w) in self.worlds.iter().enumerate() {
            if self.visible(viewer, w)
                && let Some((id, account)) = w.game.server.moderation_target(&actor, cmd, who)?
            {
                ensure!(found.is_none(), "ambiguous target, specify #session");
                found = Some((i, id, account));
            }
        }
        let (world, id, account) = found.context("player not found")?;
        let context = if cmd == carve_plugins::command::Moderation::Report {
            self.worlds[origin]
                .game
                .server
                .session(slot)
                .context("reporter left")?
                .report_context(account)
        } else {
            String::new()
        };
        let mut result = Ok(());
        self.guard_world(world, |hub| {
            result = hub.worlds[world].game.server.apply_online(
                actor,
                id,
                cmd,
                args,
                context,
                hub.control.as_ref(),
            );
            hub.worlds[world].game.disconnect_removed(&hub.net);
        });
        ensure!(
            !self.worlds[world].quarantined,
            "moderation world quarantined"
        );
        result?;
        self.note(from, format_args!("{cmd} submitted for {who}"));
        Ok(())
    }
    fn guard_world(&mut self, i: usize, action: impl FnOnce(&mut Self)) {
        if !self.worlds[i].quarantined && catch_unwind(AssertUnwindSafe(|| action(self))).is_err() {
            let w = &mut self.worlds[i];
            w.quarantined = true;
            eprintln!("Hub quarantined {} generation {}", w.name(), w.epoch());
        }
    }
    fn drain_commands(&mut self, now: Instant) {
        for w in &mut self.worlds {
            w.guard(|w| self.commands.append(&mut w.game.server.upcalls));
        }
        while let Some(action) = self.commands.pop_front() {
            let source = match &action {
                Upcall::Travel(id, _) | Upcall::Chat(id, _) | Upcall::Moderate(id, ..) => *id,
                _ => continue,
            };
            let Some((i, _)) = self.locate(source) else {
                continue;
            };
            self.guard_world(i, |hub| {
                let (from, result) = match action {
                    Upcall::Travel(from, TravelTarget::Route(nav)) => {
                        (from, hub.navigate(from, nav, now))
                    }
                    Upcall::Travel(from, TravelTarget::WatchName(name)) => {
                        (from, hub.watch_name(from, &name, now))
                    }
                    Upcall::Travel(from, TravelTarget::Follow) => {
                        if matches!(hub.worlds[i].reservation.slot, Slot::Solo(_)) {
                            hub.note(from, format_args!("No channel to follow in a solo room"));
                            (from, Ok(()))
                        } else {
                            let channel = hub.worlds[i].target.id;
                            let on_head = hub
                                .channels
                                .iter()
                                .find(|c| c.target.id == channel)
                                .and_then(|c| c.head)
                                == Some(hub.worlds[i].epoch());
                            let res = if on_head {
                                hub.note(from, format_args!("Already on the current channel map"));
                                Ok(())
                            } else {
                                hub.request_channel(from, channel, now)
                            };
                            (from, res)
                        }
                    }
                    Upcall::Moderate(from, op, text) => (from, hub.moderate(from, op, &text)),
                    Upcall::Chat(from, intent) => (from, hub.send_chat(from, intent, now)),
                    // Rotation requests are consumed synchronously by the scheduler.
                    Upcall::Rotate { .. }
                    | Upcall::Extend(_)
                    | Upcall::ResetLease
                    | Upcall::ScheduleNext => return,
                };
                if let Err(e) = result {
                    hub.note(from, format_args!("{e}"))
                }
            });
        }
    }
    pub fn timings(&self) -> impl Iterator<Item = (u32, &carve_net::latency::Histogram)> {
        self.worlds
            .iter()
            .filter(|w| w.target.listing == Listing::Listed)
            .map(|w| (w.epoch(), &w.timings))
    }

    pub fn metrics(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        self.operational_metrics(&mut out);
        let b = self.buffers;
        for (sensor, value) in [
            ("requested_bytes", b.requested),
            ("rcvbuf_bytes", b.receive),
            ("sndbuf_bytes", b.send),
            ("qualified", usize::from(b.qualified())),
        ] {
            let _ = writeln!(out, "carve_udp_{sensor} {value}");
        }
        let _ = writeln!(
            out,
            "carve_udp_drain_yields {}\ncarve_udp_deadline_yields {}\ncarve_udp_retired_inputs_total {}",
            self.traffic.drain_yields, self.traffic.deadline_yields, self.traffic.retired_inputs
        );
        for w in &self.worlds {
            let t = w.game.traffic;
            if w.target.listing != Listing::Listed {
                continue;
            }
            let role = w.state.directory();
            for (field, v) in [
                ("runners", w.population() as u64),
                ("event_drops", t.event_drops),
                ("event_overflow", t.event_overflow),
                ("event_packets", t.event_packets),
                ("ticks_total", t.ticks),
                ("tick_microseconds_total", w.tick_micros),
                ("tick_microseconds_max", w.tick_peak),
                ("tick_nanoseconds_p999", w.timings.permille(999)),
                ("eligible_finishes_total", t.eligible_finishes),
                ("input_packets_total", t.input_packets),
                ("late_ticks_total", t.over_budget),
                ("late_resets_total", t.late_resets),
                ("late_streak_max", t.max_streak),
                ("egress_bytes_total", t.bytes_sent),
                ("ingress_packets_total", t.received),
                ("egress_packets_total", t.sent),
                ("avatar_shed_total", t.avatar_shed),
                ("avatar_held_total", t.avatar_held),
            ] {
                let _ = writeln!(
                    out,
                    "carve_world_{field}{{generation=\"{}\",role=\"{role:?}\",map=\"{}\"}} {v}",
                    w.epoch(),
                    w.name().replace('\\', "\\\\").replace('"', "\\\"")
                );
            }
        }
        out
    }
    pub fn step(&mut self, now: Instant) -> Result<()> {
        self.run_due(now, Some(Instant::now()))
    }
    fn run_due(&mut self, now: Instant, started: Option<Instant>) -> Result<()> {
        self.check_storage()?;
        for round in 0..4 {
            let available = now + started.map_or(Duration::ZERO, |t| t.elapsed());
            let next = self
                .worlds
                .iter()
                .filter(|w| !w.quarantined && w.population() > 0)
                .map(|w| w.next)
                .min();
            if round != 0 && next.is_none_or(|t| t > available) {
                break;
            }
            let cap = Duration::from_millis(2);
            // Give accumulated datagrams a bounded share even after a
            // missed deadline. Repeated 125 µs cuts alone cannot drain
            // a roster-sized ACK burst between consecutive overdue ticks.
            let slice = match next {
                Some(t) if available.saturating_duration_since(t) < cap => t
                    .saturating_duration_since(available)
                    .clamp(Duration::from_micros(125), cap),
                _ => cap,
            };
            self.drain_until(available, Instant::now() + slice)?;
            // Include polling and all earlier siblings, even when the caller
            // advances an explicit test clock.
            let overtime = self.config().overtime_seconds;
            for w in &mut self.worlds {
                let epoch = w.epoch();
                let planned_due = self
                    .channels
                    .iter()
                    .find(|ch| ch.head == Some(epoch))
                    .and_then(|ch| ch.planned.as_ref().map(|p| p.due));
                w.guard(|world| {
                    world.sync_map_timer(now, overtime, planned_due);
                    world.advance(&self.net, now, started);
                });
            }
        }
        self.finish_step(now)
    }

    /// Drive a resident world from an external clock, e.g. for a lossy
    /// loopback replay. The caller pumps datagrams separately with `poll`.
    pub fn release(&mut self, now: Instant) -> Result<TickStats> {
        ensure!(
            self.control.is_none(),
            "configured worlds use the runtime scheduler"
        );
        let index = self.head(self.landing).context("no live world")?;
        let w = &mut self.worlds[index];
        let stats = w.game.tick(&self.net, now);
        w.next = now + w.game.info.physics.rate.interval();
        w.idle = false;
        w.id.course = w.game.server.host.courses().layout_digest();
        self.finish_step(now)?;
        Ok(stats)
    }

    fn finish_step(&mut self, now: Instant) -> Result<()> {
        self.check_storage()?;
        self.drain_commands(now);
        self.schedule(now)?;
        self.finish_reads();
        self.transfers(now);
        self.lobby_requests(now);
        self.reap_rooms(now)?;
        self.sample(now);
        if self.dirty || now >= self.summary_at {
            self.publish(now);
            self.summary_at = now + seconds(1);
            self.dirty = false;
        }
        self.flush_lobby(now);
        Ok(())
    }
    pub fn shutdown_flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.shutdown.clone()
    }
    fn close_sessions(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        for w in &mut self.worlds {
            w.guard(|w| {
                w.game.close(&self.net);
                for slot in 0..w.game.peers.len() {
                    if w.game.server.session(slot).is_some() {
                        w.game.leave(slot);
                    }
                }
            });
        }
        self.lobby.close(&self.net, &mut self.traffic);
        self.routes.clear();
        self.grants.clear();
    }
    fn check_storage(&mut self) -> Result<()> {
        ensure!(!self.stopped, "Hub stopped");
        if self
            .rotation
            .storage
            .as_ref()
            .is_some_and(|s| !s.is_alive())
            || self
                .worlds
                .iter_mut()
                .any(|w| !w.quarantined && !w.game.server.host.backend().is_alive())
        {
            self.close_sessions();
            anyhow::bail!("carve-storage worker stopped unexpectedly; Hub closed")
        }
        Ok(())
    }
    pub fn serve(
        &mut self,
        limit: Option<Duration>,
        console: Option<Receiver<String>>,
    ) -> Result<()> {
        let start = Instant::now();
        while !self.shutdown.load(std::sync::atomic::Ordering::Acquire)
            && limit.is_none_or(|d| start.elapsed() < d)
        {
            if let Some(line) = console.as_ref().and_then(|c| c.try_recv().ok()) {
                let line = line.trim();
                let (op, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                match op {
                    "quit" | "exit" => break,
                    "metrics" | "status" => print!("{}", self.metrics()),
                    "changelevel" | "map" => {
                        let (channel, map) = args
                            .trim()
                            .split_once(char::is_whitespace)
                            .unwrap_or(("", args.trim()));
                        if let Err(e) = self.request_rotation(channel, map.trim()) {
                            eprintln!("{e}")
                        }
                    }
                    "say" => {
                        for w in &mut self.worlds {
                            w.guard(|w| {
                                w.game
                                    .server
                                    .broadcast(format_args!("Server  •  {}", args.trim()))
                            })
                        }
                    }
                    "" => {}
                    _ => println!(
                        "Hub console  status  metrics  changelevel [channel] <map>  say <message>  quit"
                    ),
                }
            }
            self.step(Instant::now())?;
            let idle = self.population() == 0;
            let max = if idle {
                Duration::from_millis(5)
            } else {
                Duration::from_millis(1)
            };
            let sleep = self
                .worlds
                .iter()
                .filter(|w| w.population() > 0)
                .map(|w| w.next.saturating_duration_since(Instant::now()))
                .min()
                .unwrap_or(max)
                .min(max);
            if !sleep.is_zero() {
                thread::sleep(sleep)
            }
        }
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Release);
        self.close_sessions();
        let deadline = Instant::now() + seconds(25);
        let mut failures = 0;
        for w in self.worlds.iter().filter(|w| w.quarantined) {
            let pending = w.game.server.host.records_pending();
            eprintln!(
                "Hub shutdown quarantined world={} epoch={} unconfirmed={pending}",
                w.name(),
                w.epoch()
            );
            failures += usize::from(pending);
        }
        loop {
            let mut pending = false;
            for w in &mut self.worlds {
                if !w.quarantined && w.game.server.host.records_pending() {
                    if !matches!(w.guarded(|w| w.game.server.drain_idle()), Some(Ok(()))) {
                        failures += 1;
                    }
                    pending |= !w.quarantined && w.game.server.host.records_pending();
                }
            }
            if !pending && self.retiring.iter().all(|r| r.task.is_finished()) {
                break;
            }
            ensure!(Instant::now() < deadline, "Hub record drain timed out");
            thread::sleep(Duration::from_millis(2));
        }
        for w in &mut self.worlds {
            if !w.quarantined
                && !matches!(w.guarded(|w| w.game.server.flush_records()), Some(Ok(())))
            {
                failures += 1;
            }
        }
        eprintln!(
            "Hub shutdown  worlds={} retired={} record_errors={failures}",
            self.worlds.len(),
            self.retiring.len()
        );
        ensure!(failures == 0, "record shutdown errors");
        Ok(())
    }
}
impl Drop for ServerRuntime {
    fn drop(&mut self) {
        self.close_sessions();
        let until = Instant::now() + seconds(25);
        while Instant::now() < until
            && (self
                .loader
                .job
                .as_ref()
                .is_some_and(|j| !j.worker.is_finished())
                || self.retiring.iter().any(|r| !r.task.is_finished()))
        {
            thread::sleep(Duration::from_millis(2));
        }
        if let Some(job) = self.loader.job.take()
            && job.worker.is_finished()
        {
            let _ = catch_unwind(AssertUnwindSafe(|| drop(job.worker.join())));
        }
        for task in self.retiring.drain(..) {
            if task.task.is_finished() {
                let _ = task.task.join();
            }
        }
    }
}
