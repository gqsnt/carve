//! One UDP endpoint and one scheduling thread. Map loading and durable
//! administration run on workers. A world always advances all its runners
//! on one thread with an independent fixed deadline.
use super::*;
use carve_db::hub::{self as ledger, Control, Update};
use carve_net::{
    SessionId,
    world::{self, Destination, HubSummary, Navigate, Phase, Role, WorldRow, WorldTransition},
};
pub(super) use state::Travel;
pub use state::{Config, GRACE, Lifecycle, WorldId};
use state::{RallyQueue, seconds};
use std::{
    collections::{HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    thread::{self, JoinHandle},
};
mod party;
mod schedule;
mod state;
#[cfg(test)]
mod tests;
mod transfer;
mod wire;

pub(crate) struct Request {
    from: SessionId,
    action: Action,
}
enum Action {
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
            action: Action::Chat(intent),
        });
        Ok(())
    }
    pub(crate) fn hub_command(&mut self, slot: usize, text: &str) -> Result<bool> {
        if self.hub_requests.is_none() {
            return Ok(false);
        }
        let raw = text.trim_start_matches(['!', '/']);
        let (op, arg) = raw
            .strip_prefix("sm_")
            .unwrap_or(raw)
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
                Action::Moderate(
                    Text::from(raw.strip_prefix("sm_").unwrap_or(raw))
                        .map_err(|_| anyhow::anyhow!("action too long"))?,
                )
            }
            "spec" | "spectate" if target().is_some_and(|id| self.lookup(id).is_none()) => {
                Action::Travel(Navigate::Watch(target().context("session")?))
            }
            "follow" => Action::Travel(Navigate::Join(target().context("!follow #session")?)),
            "world" => Action::Travel(Navigate::World(arg.parse().context("!world <generation>")?)),
            "rally" => {
                ensure!(carve_net::valid_stem(arg), "!rally <map>");
                Action::Rally(Text::from(arg).ok().context("invalid map")?)
            }
            "party" => Action::Party(party::Action::read(arg)?),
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
            .set_overtime(matches!(self.state, Lifecycle::Overtime));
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
            let duration = self.game.released_tick(now, self.next);
            self.timings.record(duration);
            let elapsed = duration.as_micros() as u64;
            self.next += dt;
            self.tick_micros = self.tick_micros.saturating_add(elapsed);
            self.tick_peak = self.tick_peak.max(elapsed);
        }
        self.id.course = self.game.server.host.courses().layout_digest();
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    Rotate { ack: Option<i64>, due: Instant },
    Rally(SessionId),
}
struct Job {
    purpose: Purpose,
    name: String,
    worker: JoinHandle<Result<Server>>,
}
struct RotationPlan {
    map: String,
    due: Instant,
    ack: Option<i64>,
    ready: Option<u32>,
}

pub struct Hub {
    rotation: Arc<Rotation>,
    socket: UdpSocket,
    buffers: Buffers,
    poll_start: usize,
    key: auth::ServerKey,
    control: Control,
    worlds: Vec<Realm>,
    next_generation: u32,
    serial: u32,
    job: Option<Job>,
    planned: Option<RotationPlan>,
    pending: Option<ledger::Command>,
    // At most one durable rotation is in flight. These are transient
    // transitions of that command, never an independent durable queue.
    blocked_request: Option<String>,
    activation: Option<(i64, bool)>,
    acknowledge: Option<(i64, bool)>,
    finished_seq: i64,
    rallies: RallyQueue,
    parties: party::Parties,
    global: ledger::Population,
    housekeeping: Instant,
    summary_at: Instant,
    last_summary: Option<Box<HubSummary>>,
    dirty: bool,
    retiring: Vec<JoinHandle<()>>,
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
        let socket = UdpSocket::bind(c.bind)?;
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
        let control = Control::spawn(source, identity)?;
        // Recover the durable desired state before accepting slots. A crash
        // after activation (including after in-memory promotion) requires
        // just one initial world and no second promotion.
        let first = match control.recovering() {
            Some(map) => rotation
                .resolve(map)
                .and_then(|name| rotation.load(name))
                .or_else(|e| {
                    eprintln!("Hub recovery for {map} failed  {e:#}");
                    rotation.load(&rotation.first)
                })?,
            None => rotation.load(&rotation.first)?,
        };
        let now = Instant::now();
        let capacity = c.hub.capacity;
        let mut h = Self {
            rotation: Arc::new(rotation),
            socket,
            buffers,
            poll_start: 0,
            key,
            control,
            worlds: vec![],
            next_generation: 1,
            serial: 0,
            job: None,
            planned: None,
            pending: None,
            blocked_request: None,
            activation: None,
            acknowledge: None,
            finished_seq: 0,
            rallies: Default::default(),
            parties: Default::default(),
            global: Default::default(),
            housekeeping: now,
            summary_at: now,
            last_summary: None,
            dirty: true,
            retiring: vec![],
            commands: VecDeque::with_capacity(capacity * 2),
            traffic: Default::default(),
        };
        let mut state = Lifecycle::Preparing;
        state.promote(now, h.config())?;
        h.attach(first, state, now)?;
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
    fn attach(&mut self, mut server: MapWorld, state: Lifecycle, now: Instant) -> Result<u32> {
        let setup = (|| {
            ensure!(self.worlds.len() < self.config().max_worlds, "world limit");
            ensure!(
                self.index(&server.arena.name).is_none(),
                "map already loaded"
            );
            let epoch = self.next_generation;
            self.next_generation = epoch.checked_add(1).context("out of generations")?;
            server.world_epoch = epoch;
            server.set_capacity(self.config().capacity)?;
            server.hub_requests = Some(VecDeque::with_capacity(self.config().capacity * 2));
            server.host.set_featured(state.featured());
            let id = WorldId::of(&server, self.key.public())?;
            ensure!(
                !self
                    .worlds
                    .iter()
                    .any(|w| w.id.map == id.map || w.game.info.identity == server.arena.identity),
                "map content already active"
            );
            let socket = self.socket.try_clone()?;
            let parts = Dedicated::validate(&server, &socket, &self.rotation.config.name)?;
            Ok((socket, parts, id, epoch))
        })();
        let (socket, parts, id, epoch) = match setup {
            Ok(valid) => valid,
            Err(e) => {
                self.discard(server)?;
                return Err(e);
            }
        };
        let mut game = Dedicated::endpoint(server, socket, self.buffers, parts);
        game.identify(self.key.clone(), self.config().min_version);
        // Config::validate already bounds this value before the first load.
        game.bps = self.config().bytes_per_second;
        println!(
            "Hub generation {epoch}  {}  {:?}",
            game.info.map,
            state.role()
        );
        self.worlds.push(Realm {
            id,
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
    fn featured(&self) -> Option<usize> {
        self.worlds
            .iter()
            .position(|w| w.state.featured() && !w.quarantined)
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
        let name = self.rotation.resolve(map)?;
        ensure!(
            self.blocked_request.is_none(),
            "control backlog full, try again"
        );
        if self.control.request(name.into()).is_err() {
            self.blocked_request = Some(name.into());
        }
        println!("Requested  changelevel {name}");
        Ok(())
    }
    fn send_chat(&mut self, from: SessionId, intent: chat::Intent, now: Instant) -> Result<()> {
        let (i, p) = self.locate(from).context("sender left")?;
        let target = intent
            .target()
            .map(|name| {
                self.worlds
                    .iter()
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
        let mut found = None;
        for (i, w) in self.worlds.iter().enumerate() {
            if let Some((id, account)) = w.game.server.target(who)? {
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
                Action::Travel(nav) => self.navigate(from, nav, now),
                Action::Moderate(text) => self.moderate(from, &text),
                Action::Chat(intent) => self.send_chat(from, intent, now),
                Action::Rally(map) => self.enqueue(from, &map, now),
                Action::Party(command) => self.party(from, command, now),
            };
            if let Err(e) = result {
                self.note(from, format_args!("{e}"))
            }
        }
    }
    pub fn timings(&self) -> impl Iterator<Item = (u32, &carve_net::latency::Histogram)> {
        self.worlds.iter().map(|w| (w.epoch(), &w.timings))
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
            let role = w.state.role().map_or("Preparing", Role::label);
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
                    "carve_world_{field}{{generation=\"{}\",role=\"{role}\",map=\"{}\"}} {v}",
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
                        if let Err(e) = self.request(args.trim()) {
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
                        "Hub console  status  metrics  changelevel <map>  say <message>  quit"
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
            && let Err(e) = self.discard(unused)
        {
            eprintln!("shutdown  {e:#}");
        }
        for task in self.retiring.drain(..) {
            let _ = task.join();
        }
    }
}
