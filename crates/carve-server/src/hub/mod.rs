//! One UDP endpoint and one scheduling thread. Map loading and durable
//! administration run on workers. A world always advances all its runners
//! on one thread with an independent fixed deadline.
use super::*;
use access::{Action, Grant, Viewer};
use carve_db::{
    AccountId,
    hub::{self as ledger, Control as HubControl, Update},
};
use carve_net::{
    SessionId,
    world::{
        self, Destination, DirectoryRow, DirectoryState, HubSummary, Navigate, Personal, Phase,
        WorldTransition, flags,
    },
};
pub use carve_plugins::Control;
pub(crate) use spec::Target;
pub use spec::{
    Access, Gate, Gravity, Ledger, Listing, Pool, Presence, PrivateWr, Ruleset, SpawnPolicy, Spec,
};
pub(super) use state::Travel;
pub use state::{Config, GRACE, Lifecycle, WorldId};
use state::{RallyQueue, Slot, WorldReservation, seconds};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    thread::{self, JoinHandle},
};
mod access;
mod directory;
mod lifetime;
mod loader;
mod party;
mod rooms;
mod schedule;
mod spec;
mod state;
#[cfg(test)]
mod tests;
mod transfer;
mod wire;

pub(crate) struct Request {
    from: SessionId,
    action: RequestAction,
}
enum RequestAction {
    Room(Text),
    Runner(Text, Action),
    Chat(chat::Intent),
    Moderate(Text),
    Travel(Navigate),
    Rally(Text),
    Party(party::Action),
}
impl MapWorld {
    pub(crate) fn route_chat(&mut self, slot: usize, intent: chat::Intent) -> Result<()> {
        let from = self.session(slot).context("session")?.session;
        let requests = self.hub_requests.as_mut().context("missing Hub")?;
        ensure!(requests.len() < self.capacity * 2, "Hub queue busy");
        requests.push_back(Request {
            from,
            action: RequestAction::Chat(intent),
        });
        Ok(())
    }
    pub(crate) fn hub_command(&mut self, slot: usize, text: &str) -> Result<bool> {
        if self.hub_requests.is_none() {
            return Ok(false);
        }
        let raw = text.trim_start_matches(['!', '/']);
        let raw = raw.strip_prefix("sm_").unwrap_or(raw);
        let (op, arg) = raw
            .split_once(char::is_whitespace)
            .map_or((raw, ""), |(op, a)| (op, a.trim()));
        let target = || {
            arg.trim_start_matches('#')
                .parse::<u32>()
                .ok()
                .filter(|v| *v != 0)
                .map(SessionId)
        };
        let action = match op {
            "ban" | "mute" | "kick" | "report"
                if arg.starts_with(['#', '@'])
                    || arg.starts_with("session:")
                    || arg.starts_with("account:") =>
            {
                RequestAction::Moderate(
                    Text::from(raw.strip_prefix("sm_").unwrap_or(raw))
                        .map_err(|_| anyhow::anyhow!("action too long"))?,
                )
            }
            "room" => RequestAction::Room(Text::from(arg).ok().context("room command too long")?),
            "channel" => {
                RequestAction::Travel(Navigate::Channel(arg.parse().context("!channel <id>")?))
            }
            op if (op.eq_ignore_ascii_case("spec") || op.eq_ignore_ascii_case("spectate"))
                && !matches!(arg, "" | "stop" | "none" | "off" | "wr" | "pr")
                && !arg.starts_with("record ")
                && !arg.starts_with("report ") =>
            {
                if let Some(id) = target() {
                    RequestAction::Travel(Navigate::Watch(id))
                } else {
                    RequestAction::Runner(
                        Text::from(arg).ok().context("runner unavailable")?,
                        Action::Spectate,
                    )
                }
            }
            "follow" => {
                if let Some(id) = target() {
                    RequestAction::Travel(Navigate::Join(id))
                } else {
                    ensure!(!arg.is_empty(), "!follow #session");
                    RequestAction::Runner(
                        Text::from(arg).ok().context("runner unavailable")?,
                        Action::Play,
                    )
                }
            }
            "world" => {
                RequestAction::Travel(Navigate::World(arg.parse().context("!world <generation>")?))
            }
            "rally" => {
                ensure!(carve_net::valid_stem(arg), "!rally <map>");
                RequestAction::Rally(Text::from(arg).ok().context("invalid map")?)
            }
            "party" => RequestAction::Party(party::Action::read(arg)?),
            _ => return Ok(false),
        };
        let from = self.session(slot).context("not connected")?.session;
        if let Some(q) = &mut self.hub_requests {
            ensure!(q.len() < self.capacity * 2, "Hub queue busy");
            q.push_back(Request { from, action });
        }
        Ok(true)
    }
}

struct Realm {
    id: WorldId,
    target: Target,
    reservation: WorldReservation,
    invited: HashSet<SessionId>,
    successor: Option<u32>,
    streak: u32,
    evacuating: bool,
    detached_at: Option<Instant>,
    rotation_at: Instant,
    state: Lifecycle,
    game: Dedicated,
    next: Instant,
    tick_micros: u64,
    tick_peak: u64,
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
        if self.quarantined {
            return;
        }
        if catch_unwind(AssertUnwindSafe(|| action(self))).is_err() {
            self.quarantined = true;
            eprintln!(
                "Hub quarantined {} generation {}",
                self.name(),
                self.epoch()
            );
        }
    }
    fn advance(&mut self, now: Instant, started: Instant) {
        self.game
            .server
            .host
            .set_overtime(matches!(self.state, Lifecycle::Overtime { .. }));
        let dt = self.game.info.physics.rate.interval();
        if self.population() == 0 {
            self.idle = true;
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
        let now = now + started.elapsed();
        if now >= self.next {
            let behind = now.saturating_duration_since(self.next);
            if behind >= dt {
                self.game.shed(2);
            }
            let start = Instant::now();
            let duration = self.game.released_tick(now, self.next);
            // Do not quarantine a cheap sibling for another world's lateness.
            let own = start.elapsed();
            self.timings.record(duration);
            self.streak = if own > dt {
                self.streak.saturating_add(1)
            } else {
                0
            };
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
    Room {
        caller: SessionId,
        previous: Option<u32>,
    },
}
struct Load {
    target: Target,
    purpose: Purpose,
    name: String,
    reservation: WorldReservation,
    warm: Option<Arc<Arena>>,
    pledges: Vec<SessionId>,
    requested: Option<(u32, u64)>,
}
impl Load {
    fn priority(&self) -> u8 {
        match self.purpose {
            Purpose::Rotate(_) => 0,
            Purpose::Wake(_) => 1,
            Purpose::Room { .. } => match self.target.presence.spawn() {
                Some(SpawnPolicy::Event) => 2,
                Some(SpawnPolicy::Rally | SpawnPolicy::Quorum(_)) => 3,
                Some(SpawnPolicy::Vip) => 4,
                _ => 5,
            },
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
    map: String,
    due: Instant,
    ack: Option<i64>,
    ready: Option<u32>,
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

pub struct Hub {
    rotation: Arc<Rotation>,
    socket: Arc<UdpSocket>,
    gate: auth::Gate,
    buffers: Buffers,
    poll_start: usize,
    key: auth::ServerKey,
    control: HubControl,
    channels: Vec<Channel>,
    templates: Vec<Target>,
    landing: usize,
    worlds: Vec<Realm>,
    next_generation: u32,
    serial: u32,
    queue: VecDeque<Load>,
    job: Option<Job>,
    blocked_request: Option<(usize, String)>,
    routes: HashMap<(SocketAddr, u64), usize>,
    grants: HashMap<SessionId, Grant>,
    rooms: rooms::Rooms,
    rallies: RallyQueue,
    parties: party::Parties,
    global: ledger::Population,
    housekeeping: Instant,
    summary_at: Instant,
    last_summary: Option<Box<HubSummary>>,
    directory: directory::Cache,
    dirty: bool,
    retiring: Vec<Retiring>,
    commands: VecDeque<Request>,
    traffic: Traffic,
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
        self.exchanges += world.exchanges;
        self.admissions += world.admissions;
        self.declined += world.declined;
        self.levels += world.levels;
    }
}
impl Hub {
    pub fn bind(mut rotation: Rotation) -> Result<Self> {
        rotation.config.hub.validate()?;
        rotation.share_storage()?;
        let c = &rotation.config;
        let key = auth::ServerKey::open_or_create(&c.hub.key_file)?;
        // A fresh process must not systematically reuse the IDs held by
        // players returning with a lease from the previous process.
        watch::reserve(auth::session_base()?);
        let socket = Arc::new(UdpSocket::bind(c.bind)?);
        let buffers = Buffers::configure(&socket, c.hub.capacity)?;
        socket.set_nonblocking(true)?;
        let source = match &c.postgres_env {
            None => ledger::Source::Sqlite(c.database.clone()),
            #[cfg(feature = "postgres")]
            Some(name) => ledger::Source::Postgres(std::env::var(name)?),
            #[cfg(not(feature = "postgres"))]
            Some(_) => anyhow::bail!("enable carve-server/postgres"),
        };
        let identity = ledger::Identity {
            hub: carve_db::blob::hex(key.public()),
            label: c.name.clone(),
            endpoint: c
                .hub
                .public_addr
                .unwrap_or(socket.local_addr()?)
                .to_string(),
            capacity: c.hub.capacity as u16,
        };
        let control = HubControl::spawn(source, identity)?;
        let now = Instant::now();
        let capacity = c.hub.capacity;
        let mut channels = Vec::new();
        let mut templates = Vec::new();
        let mut landing = 0;
        for spec in c.hub.specs()? {
            let target = Target::resolve(spec, &rotation)?;
            if target.presence.spawn().is_some() {
                templates.push(target);
                continue;
            }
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
        for cmd in control.recovering() {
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
        let mut h = Self {
            rotation: Arc::new(rotation),
            socket,
            gate: auth::Gate::new()?,
            buffers,
            poll_start: 0,
            key,
            control,
            channels,
            templates,
            landing,
            worlds: Vec::new(),
            next_generation: auth::session_base()?.0.max(1),
            serial: 0,
            job: None,
            queue: VecDeque::new(),
            blocked_request: None,
            routes: HashMap::with_capacity(capacity * 2),
            grants: HashMap::with_capacity(capacity),
            rooms: Default::default(),
            rallies: Default::default(),
            parties: Default::default(),
            global: Default::default(),
            housekeeping: now,
            summary_at: now,
            last_summary: None,
            directory: Default::default(),
            dirty: true,
            retiring: vec![],
            commands: VecDeque::with_capacity(capacity * 2),
            traffic: Default::default(),
        };
        for i in 0..h.channels.len() {
            if h.channels[i].target.presence == Presence::AlwaysHot {
                let (name, cursor) = h
                    .next_map(i, false)
                    .context("no free public map for hot channel")?;
                let target = h.channels[i].target.clone();
                let load = h.reserve(target, name, Purpose::Wake(i), None)?;
                let server = h.rotation.load_world(&load.name, &load.target, None)?;
                let epoch = h.attach(
                    server,
                    load,
                    Lifecycle::Active {
                        lease: now + seconds(h.config().rotation_seconds),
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
        self.socket.local_addr()
    }
    pub fn public_key(&self) -> carve_sim::Hash {
        self.key.public()
    }
    fn config(&self) -> &Config {
        &self.rotation.config.hub
    }
    fn attach(
        &mut self,
        mut server: MapWorld,
        mut load: Load,
        state: Lifecycle,
        now: Instant,
    ) -> Result<u32> {
        let setup = (|| {
            ensure!(self.worlds.len() < self.config().max_worlds, "world limit");
            ensure!(server.arena.name == load.name, "wrong map");
            let epoch = self.next_generation;
            self.next_generation = epoch.checked_add(1).context("out of generations")?;
            server.world_epoch = epoch;
            let capacity = usize::from(load.target.capacity);
            ensure!(server.capacity() == capacity, "wrong capacity");
            server.hub_requests = Some(VecDeque::with_capacity(capacity * 2));
            server.room_maps = self
                .template(SpawnPolicy::Vip)
                .map(|target| target.maps().clone());
            server.zone_locked =
                load.target.presence.spawn().is_some() || self.config().ruleset.is_some();
            server.host.set_control(if state.active() {
                load.target.control
            } else {
                Control::Locked
            });
            let id = WorldId::of(&server, self.key.public())?;
            if load.target.public() {
                ensure!(
                    !self.worlds.iter().any(|w| w.target.public()
                        && (w.id.map == id.map
                            || w.name() == load.name
                            || w.game.info.identity == server.arena.identity)),
                    "public map already active"
                );
            }
            load.reservation.estimated_bytes = Self::charge(&load.target, server.arena.bytes());
            if load.reservation.slot == Slot::Dynamic {
                ensure!(
                    self.fits(&load.reservation),
                    "dynamic memory budget reached"
                );
            }
            let (info, _) = Dedicated::validate(&server, &self.socket, &self.rotation.config.name)?;
            Ok((info, id, epoch))
        })();
        let (info, id, epoch) = match setup {
            Ok(valid) => valid,
            Err(e) => {
                self.discard(server, load.reservation)?;
                return Err(e);
            }
        };
        let mut game = Dedicated::endpoint(
            server,
            self.socket.clone(),
            self.buffers,
            (info, self.gate.clone()),
        );
        game.identify(self.key.clone(), self.config().min_version);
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
            invited: HashSet::new(),
            streak: 0,
            evacuating: false,
            detached_at: None,
            rotation_at: now + seconds(self.config().rotation_seconds),
            state,
            game,
            next: now,
            tick_micros: 0,
            tick_peak: 0,
            timings: Default::default(),
            idle: true,
            quarantined: false,
        });
        self.dirty = true;
        Ok(epoch)
    }
    pub fn worlds(&self) -> impl Iterator<Item = (WorldId, Lifecycle, &str, usize)> {
        self.worlds
            .iter()
            .map(|w| (w.id, w.state, w.name(), w.population()))
    }
    #[cfg(test)]
    fn index(&self, map: &str) -> Option<usize> {
        self.worlds
            .iter()
            .position(|w| w.name().eq_ignore_ascii_case(map))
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
                    && w.target.ledger.ranked()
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
            .find_map(|(i, w)| w.game.server.lookup(id).map(|p| (i, p)))
    }
    fn note(&mut self, id: SessionId, message: std::fmt::Arguments<'_>) {
        if let Some((i, p)) = self.locate(id)
            && let Some(s) = self.worlds[i].game.server.session_mut(p)
        {
            s.runner.notice(message)
        }
    }
    pub fn population(&self) -> usize {
        self.worlds.iter().map(Realm::population).sum()
    }
    pub fn traffic(&self) -> Traffic {
        let mut totals = self.traffic;
        for w in &self.worlds {
            totals.include_world(w.game.traffic)
        }
        totals
    }
    pub fn request(&mut self, map: &str) -> Result<()> {
        self.changelevel("", map)
    }
    pub fn changelevel(&mut self, channel: &str, map: &str) -> Result<()> {
        let ch = self.channel(channel).context("unknown channel")?;
        let t = &self.channels[ch].target;
        let name = &t.maps()[t.index(map).context("map outside channel pool")?];
        ensure!(
            self.blocked_request.is_none(),
            "control backlog full, try again"
        );
        if self.control.changelevel(&t.slug, name.to_owned()).is_err() {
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
        let sender = source.session_mut(p).context("sender")?;
        sender.party = Default::default();
        for (dst, id) in sender
            .party
            .iter_mut()
            .zip(self.parties.members(from).iter().filter(|v| **v != from))
        {
            *dst = *id;
        }
        if let Some(msg) = source.authorize(p, intent, target, now)? {
            for w in &mut self.worlds {
                if w.population() > 0 {
                    w.game.server.deliver(&msg)
                }
            }
        }
        Ok(())
    }
    fn moderate(&mut self, from: SessionId, text: &str) -> Result<()> {
        let (origin, slot) = self.locate(from).context("session expired")?;
        let (cmd, args) = crate::admin::split(text);
        let (who, args) = crate::admin::split(args);
        let actor = self.worlds[origin].game.server.moderator(slot)?;
        let viewer = self.viewer(from)?;
        let mut found = None;
        for (i, w) in self.worlds.iter().enumerate() {
            if self.visible(viewer, w)
                && let Some((id, account)) = w.game.server.target(who)?
            {
                ensure!(found.is_none(), "ambiguous target, specify #session");
                found = Some((i, id, account));
            }
        }
        let (world, id, account) = found.context("player not found")?;
        let context = if cmd == "report" {
            self.worlds[origin]
                .game
                .server
                .session(slot)
                .context("reporter left")?
                .report_context(account)
        } else {
            String::new()
        };
        self.worlds[world].game.server.apply_online(
            actor,
            id,
            cmd,
            args,
            context,
            Some(&self.control),
        )?;
        self.worlds[world].game.disconnect_removed();
        self.note(from, format_args!("{cmd} submitted for {who}"));
        Ok(())
    }
    fn drain_commands(&mut self, now: Instant) {
        for w in &mut self.worlds {
            if let Some(queue) = w.game.server.hub_requests.as_mut() {
                self.commands.append(queue);
            }
        }
        while let Some(Request { from, action }) = self.commands.pop_front() {
            if self.locate(from).is_none() {
                continue;
            }
            let result = match action {
                RequestAction::Travel(nav) => self.navigate(from, nav, now),
                RequestAction::Room(arg) => self.room(from, &arg, now),
                RequestAction::Runner(name, action) => self.by_name(from, &name, action, now),
                RequestAction::Moderate(text) => self.moderate(from, &text),
                RequestAction::Chat(intent) => self.send_chat(from, intent, now),
                RequestAction::Rally(map) => self.enqueue(from, &map, now),
                RequestAction::Party(command) => self.party(from, command, now),
            };
            if let Err(e) = result {
                self.note(from, format_args!("{e}"))
            }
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
            "carve_udp_drain_yields {}\ncarve_udp_deadline_yields {}",
            self.traffic.drain_yields, self.traffic.deadline_yields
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
        let started = Instant::now();
        for round in 0..4 {
            let available = now + started.elapsed();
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
            for w in &mut self.worlds {
                w.guard(|world| world.advance(now, started));
            }
        }
        self.drain_commands(now);
        self.schedule(now)?;
        self.transfers(now);
        if self.dirty || now >= self.summary_at {
            self.publish(now);
            self.summary_at = now + seconds(1);
            self.dirty = false;
        }
        Ok(())
    }
    pub fn serve(
        &mut self,
        limit: Option<Duration>,
        console: Option<Receiver<String>>,
    ) -> Result<()> {
        let start = Instant::now();
        while limit.is_none_or(|d| start.elapsed() < d) {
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
                        if let Err(e) = self.changelevel(channel, map.trim()) {
                            eprintln!("{e}")
                        }
                    }
                    "say" => {
                        for w in &mut self.worlds {
                            w.game
                                .server
                                .broadcast(format_args!("Server  •  {}", args.trim()))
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
        for w in &mut self.worlds {
            w.game.server.flush_records()?
        }
        Ok(())
    }
}
impl Drop for Hub {
    fn drop(&mut self) {
        if let Some(job) = self.job.take()
            && let Ok(Ok(unused)) = job.worker.join()
            && let Err(e) = self.discard(unused, job.load.reservation)
        {
            eprintln!("shutdown  {e:#}");
        }
        for task in self.retiring.drain(..) {
            let _ = task.task.join();
        }
    }
}
