use super::*;
#[path = "hub/mod.rs"]
pub mod hub;
mod ingress;
use arrayvec::ArrayVec;
use carve_net::{
    ActiveCourse, Hello, Inbox, MAX_PACKET, Manifest, Packet, PacketKind, Sender, ServerInfo,
    ServerName, Text,
    auth::{self, Gate},
    decode, encode,
    reliable::{Channel, Key},
};
pub use ingress::Buffers;
use ingress::{Deadlines, Pending};
use std::{
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

#[cfg(test)]
type AcceptedInputs = fn(&MapWorld, &mut [Option<TickInput>]);

const EXPIRY: Duration = Duration::from_secs(10);
const CHALLENGE: Duration = Duration::from_secs(5);

#[derive(Default, Debug, Clone, Copy)]
pub struct Traffic {
    pub avatar_shed: u64,
    pub avatar_held: u64,
    pub feed_encodes: u64,
    pub feed_recipients: u64,
    pub received: u64,
    pub input_packets: u64,
    pub eligible_finishes: u64,
    pub invalid: u64,
    pub sent: u64,
    pub bytes_sent: u64,
    pub send_errors: u64,
    pub event_drops: u64,
    pub event_overflow: u64,
    pub event_packets: u64,
    pub snapshots: u64,
    pub deltas: u64,
    pub gaps: u64,
    pub ticks: u64,
    pub late_resets: u64,
    pub over_budget: u64,
    pub max_streak: u64,
    pub deadline_yields: u64,
    pub drain_yields: u64,
    pub plugin_errors: u64,
    pub io_overflows: u64,
    pub joined: u64,
    pub transfers: u64,
    pub queries: u64,
    pub scoreboards: u64,
    pub course_updates: u64,
    pub context_updates: u64,
    pub exchanges: u64,
    pub admissions: u64,
    /// Rejected offers and logins, including unsuccessful world entries.
    pub declined: u64,
    pub levels: u64,
}

struct Login {
    kind: PacketKind,
    holder: Option<carve_sim::Hash>,
    restored: Option<(carve_net::SessionId, i64)>,
    principal: Option<carve_db::Principal>,
    expires: u64,
    lookup: Option<carve_db::Lookup>,
}
struct Invite {
    login: Option<Box<Login>>,
    addr: SocketAddr,
    hello: Hello,
    token: u64,
    issued: Instant,
    verified: auth::Verified,
    catalog: Option<Box<Channel>>,
    response: Packet,
    security: auth::Session,
}

struct Peer {
    enter: Option<carve_net::world::Destination>,
    travel: Option<hub::Travel>,
    plugin_channels: usize,
    table: Option<(u32, u32)>,
    holder: Option<carve_sim::Hash>,
    refresh: Instant,
    last_active: Instant,
    activity: (f32, f32),
    slots: interest::Slots,
    budget: interest::Budget,
    offer: Option<carve_net::WorldTransition>,
    ready: Option<carve_net::world::Prepared>,
    navigation: Option<carve_net::world::Navigate>,
    invite: Invite,
    last: Instant,
    inbox: Inbox,
    snapshots: Sender,
    event_counts: (u64, u64),
    last_board: Option<Instant>,
    state: Channel,
    active: Option<carve_sim::Hash>,
    widgets: (carve_net::SessionId, u32),
    context: Option<carve_net::CourseContext>,
    menu: u32,
    probe: Option<(u32, Instant)>,
    ping_ms: Option<u16>,
    // A small burst makes scroll binds responsive. Repeated lines can
    // wait for a credit, while movement still advances at the normal rate.
    refill: u32,
    credits: u8,
}

impl Peer {
    fn new(invite: Invite, holder: Option<carve_sim::Hash>, now: Instant, clock: u32) -> Self {
        Self {
            enter: None,
            travel: None,
            plugin_channels: 0,
            table: None,
            holder,
            refresh: now,
            last_active: now,
            activity: (0., 0.),
            slots: Default::default(),
            budget: Default::default(),
            offer: None,
            ready: None,
            navigation: None,
            invite,
            last: now,
            inbox: Inbox::default(),
            snapshots: Sender::default(),
            event_counts: (0, 0),
            last_board: None,
            state: Channel::default(),
            active: None,
            widgets: Default::default(),
            context: None,
            menu: 0,
            probe: None,
            ping_ms: None,
            refill: clock,
            credits: 4,
        }
    }
}

struct Retired {
    addr: SocketAddr,
    token: u64,
    security: auth::Session,
    until: Instant,
    retry: Instant,
}

#[derive(Clone, Copy)]
enum Admission {
    Catalog(u32),
    Join { existing: bool },
}

type AdmissionFilter<'a> = dyn FnMut(
        &MapWorld,
        carve_db::AccountId,
        Option<carve_net::SessionId>,
        Admission,
        &str,
    ) -> Result<()>
    + 'a;
pub struct Dedicated {
    pub server: Server,
    signer: Option<auth::ServerKey>,
    min_version: u8,
    socket: Arc<UdpSocket>,
    peers: Vec<Option<Box<Peer>>>,
    routes: std::collections::HashMap<(SocketAddr, u64), usize>,
    batch: Vec<Option<TickInput>>,
    pending: Pending,
    buffers: Buffers,
    deadlines: Deadlines,
    info: ServerInfo,
    retired: ArrayVec<Retired, { VISIBLE_PEERS * 2 }>,
    gate: Gate,
    traffic: Traffic,
    #[cfg(test)]
    planted_delay: Duration,
    #[cfg(test)]
    accepted: Option<AcceptedInputs>,
    next_roster: u32,
    grid: interest::Interest,
    bps: u32,
    frame: u32,
    load: u8,
}

fn transmit(sock: &UdpSocket, stats: &mut Traffic, addr: SocketAddr, packet: &[u8]) {
    match sock.send_to(packet, addr) {
        Ok(bytes) => {
            stats.sent += 1;
            stats.bytes_sent += bytes as u64;
        }
        Err(_) => stats.send_errors += 1,
    }
}

fn protected(
    sock: &UdpSocket,
    stats: &mut Traffic,
    addr: SocketAddr,
    channel: &mut auth::Session,
    plain: &[u8],
) {
    if let Some(packet) = channel.seal(plain) {
        transmit(sock, stats, addr, &packet);
    } else {
        stats.send_errors += 1;
    }
}
fn protected_in_place(
    sock: &UdpSocket,
    stats: &mut Traffic,
    addr: SocketAddr,
    channel: &mut auth::Session,
    packet: &mut Packet,
) {
    if channel.seal_in_place(packet).is_some() {
        transmit(sock, stats, addr, packet);
    } else {
        stats.send_errors += 1;
    }
}
impl Dedicated {
    fn describe(server: &Server, name: ServerName) -> Result<ServerInfo> {
        server.auth.validate()?;
        ensure!(server.online() == 0, "server already has local sessions");
        let setup = server.host.setup();
        let info = ServerInfo {
            name,
            map: Text::from(&server.arena.name)
                .ok()
                .context("map name exceeds 192 bytes")?,
            identity: server.arena.identity,
            mode: setup.mode,
            physics: server.host.physics(),
            players: 0,
            capacity: server.capacity() as u16,
            practice: setup.features.practice,
            zones: setup.features.zones,
            replays: setup.features.replays,
            mapvote: setup.features.mapvote,
            ssj: setup.features.ssj,
            strafetrainer: setup.features.strafetrainer,
            fastdl: !server.downloads.is_empty(),
        };
        ensure!(info.valid(), "invalid server or map name");
        Ok(info)
    }

    pub fn bind(server: Server, addr: SocketAddr) -> Result<Self> {
        Self::named(server, addr, "Carve")
    }

    pub fn named(server: Server, addr: SocketAddr, name: &str) -> Result<Self> {
        Self::on_socket(server, UdpSocket::bind(addr)?, name)
    }
    pub fn on_socket(mut server: Server, socket: UdpSocket, name: &str) -> Result<Self> {
        server.prepare_network()?;
        let buffers = Buffers::configure(&socket, server.capacity())?;
        let parts = Self::validate(&server, &socket, name)?;
        Ok(Self::endpoint(server, Arc::new(socket), buffers, parts))
    }
    fn validate(server: &Server, socket: &UdpSocket, name: &str) -> Result<(ServerInfo, Gate)> {
        let name = ServerName::from(name)
            .ok()
            .context("server name exceeds 80 bytes")?;
        let info = Self::describe(server, name)?;
        socket.set_nonblocking(true)?;
        Ok((info, Gate::new()?))
    }
    fn endpoint(
        server: Server,
        socket: Arc<UdpSocket>,
        buffers: Buffers,
        (info, gate): (ServerInfo, Gate),
    ) -> Self {
        let capacity = server.capacity();
        Self {
            server,
            signer: None,
            min_version: carve_net::VERSION,
            socket,
            peers: (0..capacity).map(|_| None).collect(),
            routes: Default::default(),
            batch: vec![None; capacity],
            pending: Pending::default(),
            buffers,
            deadlines: Default::default(),
            retired: ArrayVec::new(),
            info,
            gate,
            traffic: Traffic::default(),
            #[cfg(test)]
            planted_delay: Duration::ZERO,
            #[cfg(test)]
            accepted: None,
            next_roster: 0,
            grid: interest::Interest::new(capacity),
            bps: 64 * 1024,
            frame: 0,
            load: 0,
        }
    }
    pub fn buffers(&self) -> Buffers {
        self.buffers
    }
    pub fn identify(&mut self, signer: auth::ServerKey, min_version: u8) {
        self.signer = Some(signer);
        self.min_version = min_version;
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    pub fn transition(
        &mut self,
        id: usize,
        offer: Option<carve_net::WorldTransition>,
    ) -> Result<()> {
        let p = self
            .peers
            .get_mut(id)
            .and_then(Option::as_mut)
            .context("runner disconnected")?;
        if let Some(t) = offer
            && t.phase == carve_net::world::Phase::Commit
        {
            ensure!(
                p.ready
                    .is_some_and(|r| r.destination == t.destination && r.ready)
                    && p.offer
                        .is_some_and(|o| o.info == t.info && o.destination == t.destination),
                "destination not prepared"
            );
        }
        let bytes = offer
            .map(|v| v.encode().context("invalid destination"))
            .transpose()?;
        p.state.publish(Key::Transition, bytes)?;
        p.offer = offer;
        p.ready = None;
        Ok(())
    }
    pub fn prepared(&self, id: usize) -> Option<carve_net::world::Prepared> {
        self.peers.get(id)?.as_ref()?.ready
    }
    pub fn take_navigation(&mut self, id: usize) -> Option<carve_net::world::Navigate> {
        self.peers.get_mut(id)?.as_mut()?.navigation.take()
    }
    pub fn traffic(&self) -> Traffic {
        self.traffic
    }

    pub fn info(&self) -> ServerInfo {
        ServerInfo {
            players: self.server.online() as u16,
            capacity: self.server.capacity() as u16,
            ..self.info
        }
    }

    /// Build and validate the replacement before retiring *any* connection.
    /// The socket stays open. Inputs bearing a previous token can provoke a
    /// retransmit of Level, but can never reach the new simulation.
    pub fn changelevel(&mut self, mut next: Server) -> Result<()> {
        let info = Self::describe(&next, self.info.name)?;
        self.server.flush_records()?;
        let now = Instant::now();
        self.retired.retain(|v| now < v.until);
        for slot in &mut self.peers {
            let Some(peer) = slot.take() else { continue };
            let Invite {
                addr,
                token,
                mut security,
                ..
            } = peer.invite;
            if let Some(packet) = encode::level(token, info) {
                protected(
                    &self.socket,
                    &mut self.traffic,
                    addr,
                    &mut security,
                    &packet,
                );
            }
            if self.retired.is_full() {
                self.retired.remove(0);
            }
            self.retired.push(Retired {
                addr,
                token,
                security,
                until: now + EXPIRY,
                retry: now + Duration::from_millis(100),
            });
        }
        self.pending.clear();
        self.buffers = Buffers::configure(&self.socket, next.capacity())?;
        self.deadlines = Default::default();
        self.next_roster = 0;
        next.world_epoch = self.server.world_epoch.wrapping_add(1).max(1);
        self.routes.clear();
        self.peers.resize_with(next.capacity(), || None);
        self.batch.resize(next.capacity(), None);
        self.server = next;
        self.info = info;
        self.traffic.levels += 1;
        Ok(())
    }

    fn redirect(&mut self, addr: SocketAddr, token: u64, bytes: &[u8], now: Instant) -> Option<()> {
        let info = self.info();
        let old = self
            .retired
            .iter_mut()
            .find(|r| r.addr == addr && r.token == token && now < r.until)?;
        let mut plain = Packet::new();
        let p = old.security.open_into(bytes, &mut plain)?;
        if p.kind == PacketKind::Bye {
            old.until = now;
        } else if now >= old.retry {
            old.retry = now + Duration::from_millis(100);
            let packet = encode::level(token, info)?;
            protected(
                &self.socket,
                &mut self.traffic,
                addr,
                &mut old.security,
                &packet,
            );
        }
        Some(())
    }
    fn reject(&mut self, addr: SocketAddr, nonce: u64, reason: &str) {
        self.traffic.declined += 1;
        if let Some(packet) = encode::reject(nonce, reason) {
            transmit(&self.socket, &mut self.traffic, addr, &packet);
        }
    }
    fn invite(&mut self, addr: SocketAddr, verified: auth::Verified, now: Instant) -> Option<()> {
        let hello = verified.hello;
        if hello.identity != self.server.arena.identity {
            self.reject(addr, hello.nonce, "Map revision or collision mismatch");
            return Some(());
        }
        self.pending.expire(now);
        if let Some(v) = self
            .pending
            .offered(addr, now)
            .filter(|v| v.verified == verified)
        {
            transmit(&self.socket, &mut self.traffic, addr, &v.response);
            return Some(());
        }
        self.pending.remove_address(addr);
        if self.pending.len() >= self.server.capacity().max(64)
            || (self.signer.is_none() && self.server.online() >= self.server.capacity())
        {
            self.reject(addr, hello.nonce, "Server full");
            return Some(());
        }
        let (security, response) = verified.offer_as(self.info(), self.signer.as_ref()).ok()?;
        self.traffic.exchanges += 1;
        transmit(&self.socket, &mut self.traffic, addr, &response);
        self.pending.push(Invite {
            login: None,
            addr,
            hello,
            verified,
            catalog: None,
            token: security.token(),
            response,
            issued: now,
            security,
        });
        Some(())
    }
    fn join(
        &mut self,
        i: usize,
        bytes: &[u8],
        now: Instant,
        check: &mut AdmissionFilter,
        fleet: Option<&carve_db::StorageService>,
    ) -> Option<()> {
        let pending = self.pending.get_mut(i)?;
        let mut plain = Packet::new();
        let packet = pending.security.open_into(bytes, &mut plain)?;
        let token = pending.token;
        let addr = pending.addr;
        if let Some(state) = pending.catalog.as_mut() {
            match packet.kind {
                PacketKind::Ack => {
                    state.receive(&packet, true).ok()?;
                }
                PacketKind::Catalog => {
                    state.emit(token, 0, true, |p| {
                        protected(
                            &self.socket,
                            &mut self.traffic,
                            addr,
                            &mut pending.security,
                            p,
                        )
                    })?;
                }
                PacketKind::Bye => {
                    self.pending.swap_remove(i);
                }
                _ => return None,
            }
            return Some(());
        }
        if !matches!(packet.kind, PacketKind::Catalog | PacketKind::Join) {
            return None;
        }
        if pending.login.is_some() {
            // A retry never re-runs signature checks or allocates another identity.
            return Some(());
        }
        let hello = pending.hello;
        self.traffic.admissions += 1;
        let result = (|| -> Result<Login> {
            let reentry = self
                .signer
                .as_ref()
                .map(|k| k.unpack(packet.payload, pending.security.challenge(), auth::now()))
                .transpose()?;
            let claim = self.server.auth.admit(
                reentry.as_ref().map_or(packet.payload, |r| r.proof),
                &hello.name,
                pending.security.challenge(),
                auth::now(),
            )?;
            let principal = claim
                .as_ref()
                .map(|c| {
                    let subject = if c.provider.as_str() == "steam" {
                        c.steam_id64.unwrap_or(c.account_id as u64).to_string()
                    } else {
                        c.account_id.to_string()
                    };
                    carve_db::Principal::new(&c.iss, &c.provider, &subject)
                })
                .transpose()?;
            let lookup = principal
                .clone()
                .map(|p| match fleet {
                    Some(service) => service.lookup(p),
                    None => self.server.host.storage().lookup(p),
                })
                .transpose()?;
            Ok(Login {
                kind: packet.kind,
                holder: reentry.as_ref().map(|r| r.client),
                restored: reentry.as_ref().and_then(|r| r.restored),
                principal,
                expires: claim.map_or(u64::MAX, |c| c.exp),
                lookup,
            })
        })();
        match result {
            Ok(v) => pending.login = Some(Box::new(v)),
            Err(e) => {
                let mut invite = self.pending.swap_remove(i);
                return self.decline(&mut invite, e);
            }
        }
        self.complete_login(i, now, check)
    }

    fn decline(&mut self, invite: &mut Invite, err: anyhow::Error) -> Option<()> {
        self.traffic.declined += 1;
        let reason = err.to_string();
        let reject = encode::reject(
            invite.token,
            if reason.len() < 160 {
                &reason
            } else {
                "join declined"
            },
        )?;
        protected(
            &self.socket,
            &mut self.traffic,
            invite.addr,
            &mut invite.security,
            &reject,
        );
        Some(())
    }

    fn complete_login(
        &mut self,
        i: usize,
        now: Instant,
        check: &mut AdmissionFilter,
    ) -> Option<()> {
        let pending = self.pending.get(i)?;
        let login = pending.login.as_ref()?;
        if now.saturating_duration_since(pending.issued) >= CHALLENGE {
            self.pending.swap_remove(i);
            return None;
        }
        let answer = if let Some(lookup) = &login.lookup {
            match lookup.poll() {
                Ok(None) => return Some(()),
                Ok(Some(v)) => Some(Ok(v)),
                Err(e) => Some(Err(e)),
            }
        } else {
            None
        };
        let mut invite = self.pending.swap_remove(i);
        let token = invite.token;
        let addr = invite.addr;
        let hello = invite.hello;
        let Login {
            holder,
            restored,
            kind,
            principal,
            expires,
            ..
        } = *invite.login.take()?;
        let level = u8::from(principal.is_some());
        let result = (|| -> Result<Option<usize>> {
            ensure!(
                !self.peers.iter().flatten().any(|p| p.invite.addr == addr),
                "address already playing"
            );
            ensure!(auth::now() < expires, "expired certificate");
            ensure!(
                restored.is_none_or(|(_, id)| id != carve_db::AccountId::LOCAL.0),
                "offline identity"
            );
            let (id, provider) = match (&principal, answer) {
                (Some(p), Some(v)) => {
                    let a = v.map_err(|e| {
                        self.server.deferred_errors = self.server.deferred_errors.saturating_add(1);
                        eprintln!("Account lookup failed  {e:#}");
                        anyhow::anyhow!("identity store unavailable")
                    })?;
                    ensure!(
                        !a.access.banned(a.id, Some(addr.ip()), auth::now() as i64),
                        "account or network banned"
                    );
                    ensure!(
                        a.id.0 > 0 && p.provider != "local",
                        "invalid network identity"
                    );
                    (a.id, p.provider.as_str())
                }
                (None, None) => (
                    restored
                        .filter(|v| carve_db::AccountId(v.1).unranked())
                        .map_or_else(
                            || carve_db::AccountId::guest(token),
                            |(_, id)| carve_db::AccountId(id),
                        ),
                    "guest",
                ),
                _ => anyhow::bail!("missing principal"),
            };
            // Refresh even on a previously idle server. No slot or
            // artifact catalog is reserved before account and IP checks.
            let storage = self.server.poll_storage();
            self.disconnect_removed();
            if let Err(e) = storage {
                self.server.deferred_errors = self.server.deferred_errors.saturating_add(1);
                eprintln!("Storage update failed during admission  {e:#}");
                anyhow::bail!("storage update failed, retry");
            }
            self.server.check_admission(id, Some(addr.ip()))?;
            ensure!(
                restored.is_none_or(|(_, account)| account == id.0),
                "session account mismatch"
            );
            let prior = restored.map(|(session, _)| session);
            let preview = invite.verified.route.map_or(0, |r| r.preview);
            let action = if kind == PacketKind::Catalog {
                Admission::Catalog(preview)
            } else {
                ensure!(preview == 0, "manifest only");
                Admission::Join {
                    existing: prior.is_some_and(|s| self.server.lookup(s).is_some()),
                }
            };
            check(&self.server, id, prior, action, &hello.name)?;
            if kind == PacketKind::Catalog {
                let course = self
                    .server
                    .host
                    .courses()
                    .track(0)
                    .context("no main track")?;
                let data = Manifest {
                    content: self.server.arena.map.collision.content,
                    course: course.digest(),
                    rules: course.manifest.digest(),
                    files: self.server.downloads.clone(),
                }
                .encode()?;
                let mut state = Box::<Channel>::default();
                state.publish(Key::Manifest, Some(data))?;
                state
                    .emit(token, 0, true, |p| {
                        protected(
                            &self.socket,
                            &mut self.traffic,
                            addr,
                            &mut invite.security,
                            p,
                        )
                    })
                    .context("artifact manifest too large")?;
                invite.catalog = Some(state);
                return Ok(None);
            }
            if let Some(session) = prior {
                watch::reserve(session);
                if let Some(slot) = self.server.lookup(session) {
                    let s = self.server.session_mut(slot).context("runner")?;
                    ensure!(
                        s.runner.id == id && s.runner.name == hello.name.as_str(),
                        "different session"
                    );
                    if let Some(old) = self.peers[slot].take() {
                        self.routes.remove(&(old.invite.addr, old.invite.token));
                    }
                    s.last_tick = 0;
                    s.line_ack = 0;
                    s.feed.take();
                    return Ok(Some(slot));
                }
            }
            let slot = self.server.join_as(id, provider, &hello.name, false)?;
            if let Some(session) = prior {
                let s = self.server.session_mut(slot).context("missing session")?;
                let temp = std::mem::replace(&mut s.session, session);
                self.server.by_session.remove(&temp);
                self.server.by_session.insert(session, slot);
                self.server.event_resume(slot);
            }
            Ok(Some(slot))
        })();
        match result {
            Ok(None) => self.pending.push(invite),
            Ok(Some(id)) => {
                self.server.session_mut(id)?.principal = principal;
                self.server.session_mut(id)?.address = Some(invite.addr.ip());
                self.server.session_mut(id)?.chat.level = level;
                self.server.session_mut(id)?.begin_delivery();
                self.routes.insert((addr, token), id);
                self.peers[id] = Some(Box::new(Peer::new(
                    invite,
                    holder,
                    now,
                    self.server.clock(),
                )));
                self.traffic.joined += 1;
                self.snapshot(id, true);
            }
            Err(err) => return self.decline(&mut invite, err),
        }
        Some(())
    }
    fn peer(&self, addr: SocketAddr, token: u64) -> Option<usize> {
        self.routes.get(&(addr, token)).copied()
    }

    fn disconnect_removed(&mut self) {
        for (i, p) in self.peers.iter_mut().enumerate() {
            if self.server.session(i).is_none()
                && let Some(mut peer) = p.take()
            {
                self.routes.remove(&(peer.invite.addr, peer.invite.token));
                let Some(packet) = encode::bye(peer.invite.token) else {
                    continue;
                };
                protected(
                    &self.socket,
                    &mut self.traffic,
                    peer.invite.addr,
                    &mut peer.invite.security,
                    &packet,
                );
            }
        }
    }
    fn leave(&mut self, id: usize) {
        if let Some(peer) = self.peers[id].take() {
            self.routes.remove(&(peer.invite.addr, peer.invite.token));
        }
        self.server.leave(id);
    }
    fn scores(&mut self, id: usize, now: Instant, page: u8) -> Option<()> {
        let peer = self.peers[id].as_mut()?;
        if peer
            .last_board
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(200))
        {
            return Some(());
        }
        peer.last_board = Some(now);
        let token = peer.invite.token;
        let addr = peer.invite.addr;
        let table = self
            .server
            .score_page(id, page, |i| self.peers.get(i)?.as_ref()?.ping_ms)?;
        table.send(token, |packet| {
            if let Some(p) = self.peers[id].as_mut() {
                protected(
                    &self.socket,
                    &mut self.traffic,
                    addr,
                    &mut p.invite.security,
                    packet,
                );
            }
        })?;
        self.traffic.scoreboards += 1;
        Some(())
    }
    fn handle(&mut self, addr: SocketAddr, bytes: &[u8], now: Instant) -> Option<()> {
        self.handle_check(addr, bytes, now, &mut |_, _, _, _, _| Ok(()))
    }
    fn handle_check(
        &mut self,
        addr: SocketAddr,
        bytes: &[u8],
        now: Instant,
        check: &mut AdmissionFilter,
    ) -> Option<()> {
        if let Some(reply) = carve_net::upgrade_reply(bytes) {
            transmit(&self.socket, &mut self.traffic, addr, &reply);
            return Some(());
        }
        if let Some(p) = decode(bytes) {
            if p.kind == PacketKind::Query
                && let Some(nonce) = p.upgrade_nonce(self.min_version)
            {
                self.reject(addr, nonce, "Upgrade Carve • incompatible server protocol");
                return Some(());
            }
            match p.kind {
                PacketKind::Query if p.is_query() => {
                    let reply = encode::info(p.token, self.info())?;
                    self.traffic.queries += 1;
                    transmit(&self.socket, &mut self.traffic, addr, &reply);
                    return Some(());
                }
                PacketKind::Hello if p.token == 0 => {
                    if let Some(nonce) = p.upgrade_nonce(self.min_version) {
                        self.reject(
                            addr,
                            nonce,
                            "Upgrade Carve • server requires a newer protocol",
                        );
                        return Some(());
                    }
                    let reply = self.gate.cookie(addr, p.hello()?, auth::now())?;
                    transmit(&self.socket, &mut self.traffic, addr, &reply);
                    return Some(());
                }
                PacketKind::Prove => {
                    let verified = self.gate.validate(addr, &p, auth::now())?;
                    return self.invite(addr, verified, now);
                }
                _ => {}
            }
        }
        let token = auth::Session::routing(bytes)?;
        let Some(id) = self.peer(addr, token) else {
            if let Some(i) = self.pending.lookup(addr, token)
                && self.pending.offered(addr, now).is_some()
            {
                return self.join(i, bytes, now, check, None);
            }
            return self.redirect(addr, token, bytes, now);
        };
        let peer = self.peers[id].as_mut()?;
        let mut plain = Packet::new();
        let p = peer.invite.security.open_into(bytes, &mut plain)?;
        match p.kind {
            PacketKind::Join => self.snapshot(id, true),
            PacketKind::Enter if self.signer.is_some() => {
                let dest = carve_net::world::Destination::read_packet(&p)?;
                if peer.invite.security.world() == dest.serial
                    && self.server.world_epoch == dest.world_epoch
                {
                    self.snapshot(id, true)
                } else {
                    peer.enter = Some(dest);
                }
            }
            PacketKind::EventsAck => self.server.session_mut(id)?.ordered.as_mut()?.ack(&p)?,
            PacketKind::ScoreRequest
                if p.payload.len() == 1 && p.payload[0] < carve_net::SCORE_PAGES =>
            {
                self.scores(id, now, p.payload[0])?
            }
            PacketKind::Reliable | PacketKind::Ack | PacketKind::Recover => {
                let reply = peer.state.receive_at(&p, true, self.server.clock()).ok()?;
                if let Some(ack) = reply.ack {
                    protected(
                        &self.socket,
                        &mut self.traffic,
                        addr,
                        &mut peer.invite.security,
                        &ack,
                    );
                }
                if let Some(update) = reply.update {
                    if update.key == Key::Subscribe {
                        self.server
                            .session_mut(id)?
                            .subscribe(carve_net::chat::read_subscription(
                                update.value.as_deref()?,
                            )?);
                        return Some(());
                    }
                    if update.key == Key::Prepared {
                        let ready = carve_net::world::Prepared::decode(update.value.as_deref()?)?;
                        if peer.offer.is_some_and(|t| {
                            t.destination == ready.destination
                                && t.phase == carve_net::world::Phase::Prepare
                        }) {
                            peer.ready = Some(ready)
                        }
                        return Some(());
                    }
                    if update.key == Key::Navigate {
                        use carve_net::world::Navigate;
                        let action = Navigate::decode(update.value.as_deref()?)?;
                        if self.server.hub_requests.is_some()
                            && !matches!(action, Navigate::Report(_) | Navigate::Record(_))
                        {
                            peer.navigation = Some(action);
                            return Some(());
                        }
                        let action = if let Navigate::Invite(token) = action {
                            let verified = self
                                .signer
                                .as_ref()
                                .and_then(|key| token.verify(key.public(), auth::now()).ok());
                            let Some(target) = verified else {
                                self.server
                                    .session_mut(id)?
                                    .runner
                                    .notice(format_args!("Invalid or expired invitation"));
                                return Some(());
                            };
                            target
                        } else {
                            action
                        };
                        match action {
                            Navigate::Record(n) | Navigate::Report(n) => {
                                use carve_db::archive::MediaId;
                                let media = if matches!(action, Navigate::Record(_)) {
                                    MediaId::Record(carve_db::RecordId(n))
                                } else {
                                    MediaId::Report(n)
                                };
                                if let Err(e) = self.server.archive(id, media) {
                                    self.server
                                        .session_mut(id)?
                                        .runner
                                        .notice(format_args!("{e}"))
                                }
                            }
                            Navigate::Watch(target) if self.server.lookup(target).is_some() => {
                                if let Err(e) = self.server.watch(id, target) {
                                    self.server
                                        .session_mut(id)?
                                        .runner
                                        .notice(format_args!("{e}"))
                                }
                            }
                            Navigate::Join(target) if self.server.lookup(target).is_some() => self
                                .server
                                .session_mut(id)?
                                .runner
                                .notice(format_args!("Joined runner #{target}")),
                            _ => peer.navigation = Some(action),
                        }
                        return Some(());
                    }
                    if update.key == Key::Ask
                        && let Some(ask) = update
                            .value
                            .as_deref()
                            .and_then(carve_net::menu::Ask::decode)
                        && let Err(e) = self.server.ask(id, ask)
                        && let Some(s) = self.server.session_mut(id)
                    {
                        s.runner
                            .notify(carve_plugins::Tone::Error, format_args!("{e}"));
                    }
                }
            }
            PacketKind::Input => {
                let peer = self.peers[id].as_mut()?;
                let mut packet = p.inputs()?;
                self.traffic.input_packets += 1;
                peer.last = now;
                if let Some(line) = packet.line {
                    let interval = self.server.host.physics().rate.ticks(0.1);
                    let elapsed = self.server.clock().wrapping_sub(peer.refill) / interval;
                    if elapsed > 0 {
                        peer.credits = 4.min(peer.credits + (elapsed.min(4) as u8));
                        peer.refill = peer.refill.wrapping_add(elapsed * interval);
                    }
                    if peer.credits == 0 || line.id != peer.inbox.line_ack().wrapping_add(1) {
                        packet.line = None;
                    }
                }
                peer.inbox.push(&packet);
                // Sample a real snapshot to accepted acknowledgment trip.
                // Includes client scheduling and loss. No extra ping packets.
                if let Some((sent, at)) = peer.probe
                    && peer
                        .inbox
                        .acknowledged()
                        .is_some_and(|ack| !carve_net::after(sent, ack))
                {
                    let us = now.saturating_duration_since(at).as_micros();
                    let ms = ((us + 500) / 1000).min(u128::from(u16::MAX - 1)) as u32;
                    let period = self.server.host.physics().rate.interval().as_micros();
                    peer.state.observe_rtt(us.div_ceil(period).min(257) as u32);
                    peer.ping_ms =
                        Some(peer.ping_ms.map_or(ms, |p| (u32::from(p) * 3 + ms + 2) / 4) as u16);
                    self.server.session_mut(id)?.event.rtt_ms = peer.ping_ms.unwrap_or_default();
                    peer.probe = None;
                }
            }
            PacketKind::Bye if p.payload.is_empty() => self.leave(id),
            _ => return None,
        }
        Some(())
    }
    fn receive(&mut self) -> io::Result<bool> {
        let mut bytes = [0u8; MAX_PACKET + 1];
        match self.socket.recv_from(&mut bytes) {
            Ok((n, addr)) => {
                self.traffic.received += 1;
                if self.handle(addr, &bytes[..n], Instant::now()).is_none() {
                    self.traffic.invalid += 1;
                }
                Ok(true)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
                ) =>
            {
                self.traffic.invalid += 1;
                Ok(true)
            }
            // WSAEMSGSIZE for a datagram larger than the receive buffer.
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(10040) => {
                self.traffic.invalid += 1;
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    fn admissions(&mut self, now: Instant, until: Instant) {
        for _ in 0..self.pending.len() {
            if Instant::now() >= until {
                break;
            }
            if let Some((i, _)) = self.pending.next() {
                self.complete_login(i, now, &mut |_, _, _, _, _| Ok(()));
            }
        }
    }

    pub fn poll(&mut self) -> io::Result<()> {
        self.drain_until(Instant::now() + Duration::from_millis(2))
    }
    fn drain_until(&mut self, until: Instant) -> io::Result<()> {
        let now = Instant::now();
        self.admissions(now, now + until.saturating_duration_since(now) / 2);
        for _ in 0..self.peers.len().max(32) * 8 {
            if Instant::now() >= until {
                self.traffic.deadline_yields += 1;
                return Ok(());
            }
            if !self.receive()? {
                return Ok(());
            }
        }
        self.traffic.drain_yields += 1;
        Ok(())
    }

    fn snapshot(&mut self, id: usize, force: bool) {
        let Some(peer) = &mut self.peers[id] else {
            return;
        };
        let sent_before = self.traffic.bytes_sent;
        let Some(mut v) = self.server.view(id, peer.inbox.queued()) else {
            return;
        };
        let Some(s) = self.server.session(id) else {
            return;
        };
        let Some(course) = s.runner.active_course() else {
            return;
        };
        if let (Some(k), Some(key)) = (&self.signer, peer.holder)
            && Instant::now() >= peer.refresh
        {
            let lease = k.issue(s.session, s.runner.id.0, key, auth::now());
            if peer.state.publish(Key::Session, Some(lease)).is_err() {
                self.traffic.send_errors += 1;
                return;
            }
            peer.refresh = Instant::now() + Duration::from_secs(30 + u64::from(s.session.0 % 15));
        }
        let digest = course.digest();
        if peer.active != Some(digest) {
            let next = ActiveCourse::new(v.tick, self.info.physics, course.rules.clone());
            let manifest = Manifest {
                content: self.server.arena.map.collision.content,
                course: digest,
                rules: next.manifest.digest(),
                files: self.server.downloads.clone(),
            };
            if manifest
                .encode()
                .and_then(|v| peer.state.publish(Key::Manifest, Some(v)))
                .is_err()
                || peer
                    .state
                    .publish(Key::Course, Some(next.encode()))
                    .is_err()
            {
                self.traffic.send_errors += 1;
                return;
            }
            self.traffic.course_updates += 1;
            peer.active = Some(digest);
        }
        if peer.menu != s.menu_epoch {
            let data = s.sheet().and_then(|m| m.encode());
            if peer.state.publish(Key::Sheet, data).is_err() {
                self.traffic.send_errors += 1;
                return;
            }
            peer.menu = s.menu_epoch;
        }
        let target = self.server.focus(id);
        let source = target.unwrap_or(s);
        let context = source.context();
        if peer.context.as_ref() != Some(&context) {
            if context
                .encode()
                .and_then(|bytes| peer.state.publish(Key::Context, Some(bytes)).ok())
                .is_none()
            {
                self.traffic.send_errors += 1;
                return;
            }
            self.traffic.context_updates += 1;
            peer.context = Some(context);
        }
        let epoch = (source.session, source.runner.widget_epoch());
        if peer.widgets != epoch {
            let defs = source.runner.widgets();
            let data = defs
                .0
                .iter()
                .any(Option::is_some)
                .then(|| carve_net::Definitions::from(defs).encode())
                .flatten();
            if peer.state.publish(Key::Widgets, data).is_err() {
                self.traffic.send_errors += 1;
                return;
            }
            peer.widgets = epoch;
        }
        let tag = self.server.table_tag(id);
        if peer.table != tag {
            let bytes = self.server.table_bytes(id);
            if peer.state.publish(Key::Group, bytes).is_err() {
                self.traffic.send_errors += 1;
                return;
            }
            peer.table = tag;
        }
        let n = self.server.channels.plugin_count();
        if peer.plugin_channels != n {
            if peer
                .state
                .publish(Key::ChatMap, self.server.channels.encode())
                .is_err()
            {
                self.traffic.send_errors += 1;
                return;
            }
            peer.plugin_channels = n;
        }
        v.course_generation = peer.state.generation(Key::Course);
        if !peer.state.settled() {
            let invite = &mut peer.invite;
            peer.state
                .emit(invite.token, self.server.clock(), force, |p| {
                    protected(
                        &self.socket,
                        &mut self.traffic,
                        invite.addr,
                        &mut invite.security,
                        p,
                    );
                });
        }
        let ack = if force {
            None
        } else {
            peer.inbox.acknowledged()
        };
        // A movement delta or a lost baseline cannot consume a message.
        v.notice = None;
        v.span = Default::default();
        let live = target.and_then(|t| {
            if t.feed.get().is_none() {
                self.traffic.feed_encodes += 1;
            }
            self.traffic.feed_recipients += 1;
            t.cached_feed(&v)
        });
        let result = peer.snapshots.send_cached(
            peer.invite.token,
            &v,
            source.runner.view_io(),
            ack,
            live,
            |p| {
                protected_in_place(
                    &self.socket,
                    &mut self.traffic,
                    peer.invite.addr,
                    &mut peer.invite.security,
                    p,
                );
            },
        );
        let tick = self.server.clock();
        if !force
            && let Some(lane) = self.server.session_mut(id).and_then(|s| {
                s.drain_notices();
                s.ordered.as_mut()
            })
        {
            self.traffic.event_drops += lane.counters.dropped.saturating_sub(peer.event_counts.0);
            self.traffic.event_overflow +=
                lane.counters.overflow.saturating_sub(peer.event_counts.1);
            peer.event_counts = (lane.counters.dropped, lane.counters.overflow);
            if lane.pending() != 0
                && lane
                    .emit(peer.invite.token, tick, peer.state.rto(), |packet| {
                        self.traffic.event_packets += 1;
                        protected_in_place(
                            &self.socket,
                            &mut self.traffic,
                            peer.invite.addr,
                            &mut peer.invite.security,
                            packet,
                        );
                    })
                    .is_none()
            {
                self.traffic.send_errors += 1;
            }
        }
        peer.budget.debit(self.traffic.bytes_sent - sent_before);
        if let Some(sent) = result {
            if !force && v.tick % 64 == 1 {
                peer.probe = Some((v.tick, Instant::now()));
            }
            self.traffic.snapshots += 1;
            self.traffic.deltas += u64::from(sent.delta);
        } else {
            self.traffic.send_errors += 1;
        }
    }

    pub fn bandwidth(&mut self, bytes_per_second: u32) -> Result<()> {
        ensure!(
            (8192..=1024 * 1024).contains(&bytes_per_second),
            "invalid bandwidth"
        );
        self.bps = bytes_per_second;
        Ok(())
    }
    pub fn shed(&mut self, level: u8) {
        self.load = level.min(2)
    }
    /// The caller supplies its scheduler time at entry. In tests it can
    /// be a virtual clock. Body execution is always measured on the host.
    fn released_tick(&mut self, now: Instant, release: Instant) -> Duration {
        let start = Instant::now();
        self.tick(now);
        let duration = now
            .saturating_duration_since(release)
            .saturating_add(start.elapsed());
        self.deadlines.finish(
            &mut self.traffic,
            self.info.physics.rate.interval(),
            duration,
        );
        duration
    }

    pub fn tick(&mut self, now: Instant) -> TickStats {
        let start = Instant::now();
        #[cfg(test)]
        if !self.planted_delay.is_zero() {
            std::thread::sleep(self.planted_delay);
        }
        let dt = self.server.host.physics().rate.dt();
        let mut batch = std::mem::take(&mut self.batch);
        for (i, dst) in batch.iter_mut().enumerate() {
            *dst = None;
            let Some(p) = &mut self.peers[i] else {
                continue;
            };
            if now.saturating_duration_since(p.last)
                >= if p.holder.is_some() {
                    hub::GRACE
                } else {
                    EXPIRY
                }
            {
                self.leave(i);
                continue;
            }
            p.budget.refill(self.bps, dt);
            *dst = p.inbox.advance();
            if let Some(input) = dst
                && !input.missing
            {
                let cmd = input.input.cmd;
                if input.line.is_some()
                    || cmd.buttons != 0
                    || cmd.forward != 0.
                    || cmd.side != 0.
                    || p.activity != (cmd.pitch, cmd.yaw)
                {
                    p.last_active = now;
                    p.activity = (cmd.pitch, cmd.yaw);
                }
            }
            if dst.as_ref().is_some_and(|v| v.line.is_some()) {
                p.credits = p.credits.saturating_sub(1);
            }
        }
        #[cfg(test)]
        if let Some(inject) = self.accepted {
            inject(&self.server, &mut batch);
        }
        let eligible = self.server.host.eligible_finishes();
        let stats = self.server.tick(&batch);
        self.traffic.eligible_finishes += self.server.host.eligible_finishes() - eligible;
        self.disconnect_removed();
        self.traffic.ticks += 1;
        self.traffic.gaps += u64::from(stats.gaps);
        self.traffic.plugin_errors += u64::from(stats.errors);
        self.traffic.io_overflows += u64::from(stats.overflows);
        for (i, input) in batch.iter().enumerate() {
            if input.is_some()
                && self.peers[i]
                    .as_ref()
                    .is_some_and(|p| now.saturating_duration_since(p.last) < EXPIRY)
            {
                self.snapshot(i, false);
            }
        }
        self.batch = batch;
        let now = self.server.clock();
        if stats.players > 1 && !carve_net::after(self.next_roster, now) {
            self.next_roster = now.wrapping_add(self.server.host.physics().rate.ticks(0.05));
            self.frame = self.frame.wrapping_add(1);
            let common = if self.server.capacity() <= VISIBLE_PEERS && self.load == 0 {
                encode::Roster::new(&self.server.peers())
            } else {
                None
            };
            if common.is_none() {
                self.grid.rebuild(&self.server)
            }
            for (i, p) in self.peers.iter_mut().enumerate() {
                let Some(p) = p else { continue };
                if self.server.session(i).is_some_and(|s| s.runner.hidden) {
                    continue;
                }
                let candidate = if let Some(roster) = &common {
                    roster.packet(p.invite.token, Some(i))
                } else {
                    let shed = if !p.budget.admits(800) { 2 } else { self.load };
                    let list = self
                        .grid
                        .select(&self.server, i, &mut p.slots, shed, self.frame);
                    self.traffic.avatar_held += u64::from(list.held.count_ones());
                    encode::peers(p.invite.token, &list)
                };
                if let Some(mut packet) = candidate {
                    let bytes = packet.len() + auth::OVERHEAD;
                    if !p.budget.admits(bytes) {
                        self.traffic.avatar_shed += 1;
                        continue;
                    }
                    p.budget.debit(bytes as u64);
                    protected_in_place(
                        &self.socket,
                        &mut self.traffic,
                        p.invite.addr,
                        &mut p.invite.security,
                        &mut packet,
                    );
                } else {
                    self.traffic.send_errors += 1;
                }
            }
        }
        if start.elapsed().as_secs_f32() > dt * 0.8 {
            self.shed(self.load + 1)
        } else if now.is_multiple_of(32) {
            self.load = self.load.saturating_sub(1)
        }
        stats
    }

    /// Sleep on the socket while empty. Once occupied use absolute deadlines
    /// and fixed dt, capping catch-up work after a long scheduling pause.
    pub fn run(&mut self, limit: Option<Duration>) -> Result<()> {
        self.serve(limit, None, None)
    }

    /// The console is a local input channel. Chat cannot issue admin commands.
    pub fn serve(
        &mut self,
        limit: Option<Duration>,
        rotation: Option<&Rotation>,
        mut console: Option<Receiver<String>>,
    ) -> Result<()> {
        let start = Instant::now();
        let end = if let Some(limit) = limit {
            Some(start.checked_add(limit).context("invalid run duration")?)
        } else {
            None
        };
        let mut next = start;
        let mut pending: Option<(Instant, String)> = None;
        loop {
            let now = Instant::now();
            if end.is_some_and(|e| now >= e) {
                return self.server.flush_records();
            }
            if let Some(rx) = &console {
                match rx.try_recv() {
                    Ok(line) => {
                        let line = line.trim();
                        let (cmd, args) =
                            line.split_once(char::is_whitespace).unwrap_or((line, ""));
                        let args = args.trim();
                        match cmd {
                            "quit" | "exit" => return self.server.flush_records(),
                            "status" => {
                                let v = self.info();
                                println!(
                                    "{}  {}  {} Hz  {}  {}/{}  {:?}",
                                    v.name,
                                    v.mode.label(),
                                    v.physics.rate.label(),
                                    v.map,
                                    v.players,
                                    v.capacity,
                                    self.traffic
                                );
                            }
                            "say" if !args.is_empty() => {
                                self.server.broadcast(format_args!("Server  •  {args}"))
                            }
                            "changelevel" | "map" if pending.is_some() => {
                                eprintln!("Map change already pending")
                            }
                            "changelevel" | "map" => {
                                match rotation
                                    .context("no rotation")
                                    .and_then(|r| r.resolve(args))
                                {
                                    Ok(name) => {
                                        self.server.broadcast(format_args!("Changing to {name}"));
                                        pending = Some((now + Duration::from_secs(1), name.into()));
                                        println!("changelevel {name}");
                                    }
                                    Err(e) => eprintln!("changelevel failed  {e:#}"),
                                }
                            }
                            "" => (),
                            _ => println!(
                                "Commands   status   changelevel <map>   say <text>   quit"
                            ),
                        }
                    }
                    Err(TryRecvError::Disconnected) => console = None,
                    Err(TryRecvError::Empty) => (),
                }
            }
            if let Some(r) = rotation {
                if pending.is_none()
                    && let Some(map) = self.server.host.requested_change()
                {
                    println!("RTV   changelevel {map}");
                    pending = Some((now + Duration::from_secs(1), map.to_owned()));
                }
                if let Some((_, name)) = pending.take_if(|(at, _)| now >= *at) {
                    self.server.host.take_change();
                    match r.load(&name).and_then(|next| self.changelevel(next)) {
                        Ok(()) => println!("UDP {} switched to {name}", self.local_addr()?),
                        Err(err) => {
                            eprintln!("changelevel {name} failed  {err:#}");
                            self.server.broadcast(format_args!(
                                "Could not load {name}. Current map retained."
                            ));
                        }
                    }
                    next = Instant::now() + self.server.host.physics().rate.interval();
                    continue;
                }
            }
            let step = self.server.host.physics().rate.interval();
            if self.server.online() == 0 {
                self.admissions(now, Instant::now() + Duration::from_millis(1));
            }
            if self.server.online() == 0 {
                // A disconnect can leave a final record in flight. Resolve
                // that before sleeping indefinitely on the UDP socket.
                if let Err(e) = self.server.flush_records() {
                    eprintln!("Record save failed  {e:#}");
                }
                let deadline = end
                    .into_iter()
                    .chain(pending.as_ref().map(|(at, _)| *at))
                    .chain(console.as_ref().map(|_| now + Duration::from_millis(100)))
                    .chain(
                        self.pending
                            .waiting()
                            .then_some(now + Duration::from_millis(2)),
                    )
                    .min();
                self.socket.set_read_timeout(deadline.map(|e| {
                    e.saturating_duration_since(now)
                        .max(Duration::from_millis(1))
                }))?;
                self.socket.set_nonblocking(false)?;
                let received = self.receive();
                self.socket.set_nonblocking(true)?;
                received?;
                next = Instant::now() + step;
                continue;
            }
            if now < next {
                let deadline = end.map_or(next, |e| next.min(e));
                self.drain_until(deadline)?;
                let rest = deadline.saturating_duration_since(Instant::now());
                if !rest.is_zero() {
                    std::thread::sleep(rest.min(Duration::from_millis(1)));
                }
                continue;
            }
            // Even while behind, service a short ingress slice. Keep the
            // original release so no simulation step or wall slot disappears.
            let slice = if now.saturating_duration_since(next) >= step / 4 {
                step / 4
            } else {
                step / 64
            };
            self.drain_until(Instant::now() + slice)?;
            self.released_tick(Instant::now(), next);
            next += step;
        }
    }
}

impl Drop for Dedicated {
    fn drop(&mut self) {
        for p in self.peers.iter_mut().flatten() {
            if let Some(packet) =
                encode::bye(p.invite.token).and_then(|v| p.invite.security.seal(&v))
            {
                let _ = self.socket.send_to(&packet, p.invite.addr);
            }
        }
    }
}

impl Server {
    /// Enumerate occupied simulation slots, without reading peer interest,
    /// distance, hide flags or a previously sent roster.
    pub fn score_page(
        &self,
        viewer: usize,
        requested: u8,
        ping: impl Fn(usize) -> Option<u16>,
    ) -> Option<carve_net::Scoreboard> {
        use carve_net::{Name, SCORE_PAGE, SCORE_PAGES, Scoreboard, Standing};
        self.session(viewer)?;
        (requested < SCORE_PAGES).then_some(())?;
        let mut board = Scoreboard {
            tick: self.clock(),
            viewer: u8::MAX,
            requested,
            world_epoch: self.world_epoch,
            total: self.online().try_into().ok()?,
            ..Default::default()
        };
        let start = usize::from(board.page()) * SCORE_PAGE;
        for (index, (id, s)) in self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(id, slot)| Some((id, slot.as_ref()?)))
            .skip(start)
            .take(SCORE_PAGE)
            .enumerate()
        {
            if id == viewer {
                board.viewer = index as u8;
            }
            let r = &s.runner;
            board.slots[index] = Some(Standing::from_hud(
                s.session,
                Name::from(&r.name).ok()?,
                r.player.style,
                view::readout(r),
                ping(id),
            ));
        }
        Some(board)
    }
}
