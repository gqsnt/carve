use super::*;
mod ingress;
use carve_net::{
    ActiveCourse, Inbox, Manifest, Packet, PacketKind, RejectReason, Sender, ServerInfo,
    ServerName, Text, auth, encode,
    reliable::{Channel, Extension, Key},
};
pub use ingress::Buffers;
use ingress::{Deadlines, Pending};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

#[cfg(feature = "test-support")]
pub(crate) type AcceptedInputs = fn(&World, &mut [Option<TickInput>]);

pub(crate) const EXPIRY: Duration = Duration::from_secs(10);
const CHALLENGE: Duration = Duration::from_secs(5);
const SNAPSHOT_RETRY: Duration = Duration::from_millis(100);

#[derive(Default, Debug, Clone, Copy)]
pub struct Traffic {
    pub avatar_shed: u64,
    pub avatar_held: u64,
    pub feed_encodes: u64,
    pub feed_recipients: u64,
    pub received: u64,
    pub input_packets: u64,
    /// Well-formed input still in flight when a world seat was released.
    pub retired_inputs: u64,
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
    pub ballot_updates: u64,
    pub watch_asks: u64,
    pub watch_meta: u64,
    pub watch_batches: u64,
    pub watch_records: u64,
    pub exchanges: u64,
    pub admissions: u64,
    /// Rejected offers and logins, including unsuccessful world entries.
    pub declined: u64,
}

struct Login {
    lobby: bool,
    kind: PacketKind,
    holder: Option<carve_sim::Hash>,
    restored: Option<(carve_net::SessionId, i64)>,
    principal: Option<carve_db::Principal>,
    claim: Option<auth::ClaimScope>,
    lookup: Option<carve_db::Lookup>,
}
pub(crate) struct Invite {
    login: Option<Box<Login>>,
    pub(crate) addr: SocketAddr,
    claim: Option<auth::ClaimScope>,
    pub(crate) token: u64,
    issued: Instant,
    pub(crate) verified: auth::Verified,
    catalog: Option<(Box<Channel>, Instant)>,
    pub(crate) response: Packet,
    pub(crate) security: auth::Session,
}

/// The authenticated link survives leaving a map. Input queues, snapshot
/// history, scheduling and avatar interest only exist inside a world.
pub(crate) struct Link {
    pub(crate) enter: Option<carve_net::world::Destination>,
    pub(crate) travel: Option<runtime::Travel>,
    pub(crate) holder: Option<carve_sim::Hash>,
    pub(crate) refresh: Instant,
    pub(crate) offer: Option<carve_net::WorldTransition>,
    pub(crate) ready: Option<carve_net::world::Prepared>,
    pub(crate) browse: carve_net::browse::Queue,
    pub(crate) replies: std::collections::VecDeque<carve_net::browse::Response>,
    pub(crate) browse_at: Instant,
    pub(crate) navigation: Option<carve_net::world::Navigate>,
    pub(crate) invite: Invite,
    pub(crate) last: Instant,
    pub(crate) state: Channel,
    pub(crate) status: Option<carve_net::browse::Status>,
    extended: bool,
    watch: carve_net::watch::WatchAsk,
    #[cfg(feature = "test-support")]
    pub(crate) lose_leave_ack: bool,
}
impl Link {
    pub(crate) fn new(invite: Invite, holder: Option<carve_sim::Hash>, now: Instant) -> Self {
        Self {
            enter: None,
            travel: None,
            holder,
            refresh: now,
            offer: None,
            ready: None,
            navigation: None,
            browse: Default::default(),
            replies: Default::default(),
            browse_at: now,
            invite,
            last: now,
            state: Channel::server(),
            status: None,
            extended: false,
            watch: Default::default(),
            #[cfg(feature = "test-support")]
            lose_leave_ack: false,
        }
    }
}

impl Link {
    pub(crate) fn transition(&mut self, offer: Option<carve_net::WorldTransition>) -> Result<()> {
        if let Some(t) = offer
            && t.phase == carve_net::world::Phase::Commit
        {
            ensure!(
                self.ready
                    .is_some_and(|r| r.destination == t.destination && r.ready)
                    && self
                        .offer
                        .is_some_and(|o| o.info == t.info && o.destination == t.destination),
                "destination not prepared"
            );
        }
        let bytes = offer
            .map(|v| v.encode().context("invalid destination"))
            .transpose()?;
        self.state.publish(Key::Transition, bytes)?;
        self.offer = offer;
        self.ready = None;
        Ok(())
    }

    pub(crate) fn control(
        &mut self,
        net: &Network,
        traffic: &mut Traffic,
        p: &carve_net::PacketRef<'_>,
        tick: u32,
    ) -> Option<Option<carve_net::reliable::Update>> {
        let reply = self.state.receive_at(p, true, tick).ok()?;
        #[cfg(feature = "test-support")]
        let reply = {
            let mut reply = reply;
            if self.lose_leave_ack
                && let Some((carve_net::reliable::Extension::BrowseAsk, bytes)) = &reply.extension
                && carve_net::browse::Request::decode(bytes)?.ask == carve_net::browse::Ask::Leave
            {
                self.lose_leave_ack = false;
                reply.ack = None;
            }
            reply
        };
        if let Some(ack) = reply.ack {
            protected(
                &net.socket,
                traffic,
                self.invite.addr,
                &mut self.invite.security,
                &ack,
            );
        }
        if let Some((Extension::WatchAsk, bytes)) = &reply.extension {
            if let Some(ask) = carve_net::watch::WatchAsk::decode(bytes) {
                traffic.watch_asks += 1;
                self.watch = ask;
                if !ask.ssj_enabled {
                    self.state.retire_extension(Extension::WatchSamples);
                }
            }
            return Some(None);
        }
        if let Some((Extension::BrowseAsk, data)) = reply.extension {
            let request = carve_net::browse::Request::decode(&data)?;
            self.extended = true;
            // ACK a Lobby keepalive without replacing a pending read or
            // consuming a query credit. The first request opts a world in.
            if (request.ask != carve_net::browse::Ask::Status || self.status.is_none())
                && let Err(e) = self.browse.push(request)
            {
                self.notice(request.serial, format_args!("{e}"));
            }
            return Some(None);
        }
        if let Some(update) = reply.update {
            if update.key == Key::Prepared {
                let ready = carve_net::world::Prepared::decode(update.value.as_deref()?)?;
                if self.offer.is_some_and(|t| {
                    t.destination == ready.destination
                        && t.phase == carve_net::world::Phase::Prepare
                }) {
                    self.ready = Some(ready)
                }
                return Some(None);
            }
            if update.key == Key::Navigate {
                use carve_net::world::Navigate;
                let action = Navigate::decode(update.value.as_deref()?)?;
                self.navigation = Some(action);
                return Some(None);
            }
            return Some(Some(update));
        }
        Some(None)
    }
    pub(crate) fn session(&mut self, lease: std::sync::Arc<[u8]>) -> Result<()> {
        let lease = match self.status {
            Some(state) => state.append(&lease).context("invalid session status")?,
            None => lease,
        };
        self.state.publish(Key::Session, Some(lease))?;
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct ToolsRevision {
    personal: u32,
    finish: Option<(u8, u64)>,
    nominations: u32,
}

pub(crate) struct Peer {
    pub(crate) link: Link,
    plugin_channels: usize,
    retry_snapshot: Instant,
    pub(crate) last_active: Instant,
    activity: (f32, f32),
    slots: interest::Slots,
    budget: interest::Budget,
    inbox: Inbox,
    snapshots: Sender,
    pub(crate) event_counts: (u64, u64),
    last_board: Option<Instant>,
    active: Option<carve_sim::Hash>,
    widgets: (carve_net::SessionId, u32),
    context: Option<carve_net::CourseContext>,
    run_status: Option<carve_net::results::RunStatus>,
    presentation: watch::Presentation,
    menu: u32,
    ballot: Option<carve_plugins::mapvote::VoteRevision>,
    tools: Option<ToolsRevision>,
    tools_error_rev: Option<ToolsRevision>,
    #[cfg(feature = "test-support")]
    pub(crate) malformed_tools: bool,
    extra_poses: bool,
    probe: Option<(u32, Instant)>,
    pub(crate) ping_ms: Option<u16>,
    // A small burst makes scroll binds responsive. Repeated lines can
    // wait for a credit, while movement still advances at the normal rate.
    refill: u32,
    pub(crate) credits: u8,
}

fn publish_result(
    state: &mut Channel,
    last: &mut Option<carve_net::results::RunStatus>,
    result: carve_net::results::RunStatus,
) -> Result<()> {
    if *last != Some(result) {
        state.publish_extension(
            Extension::RunStatus,
            result.encode().context("invalid result")?,
        )?;
        *last = Some(result);
    }
    Ok(())
}

fn publish_meta(state: &mut Channel, meta: &carve_net::watch::WatchMeta) -> bool {
    if meta
        .encode()
        .is_some_and(|b| state.publish_extension(Extension::WatchMeta, b).is_ok())
    {
        return true;
    }
    state.retire_extension(Extension::WatchMeta);
    state.retire_extension(Extension::WatchSamples);
    false
}

impl Peer {
    fn publish_watch(
        &mut self,
        server: &Server,
        id: usize,
        ping: Option<u16>,
        traffic: &mut Traffic,
    ) {
        let change = self
            .presentation
            .update(server, id, self.link.watch.ssj_enabled, ping, 4);
        let state = &mut self.link.state;
        if change.meta {
            if let Some(m) = self.presentation.meta() {
                if publish_meta(state, m) {
                    traffic.watch_meta += 1;
                } else {
                    traffic.send_errors += 1;
                    self.presentation.retire();
                    return;
                }
            } else {
                state.retire_extension(Extension::WatchMeta);
            }
        }
        if change.samples {
            if let Some(window) = self.presentation.samples() {
                if window
                    .encode()
                    .is_some_and(|b| state.publish_extension(Extension::WatchSamples, b).is_ok())
                {
                    traffic.watch_batches += 1;
                    traffic.watch_records += window.samples.len() as u64;
                } else {
                    traffic.send_errors += 1;
                }
            } else {
                state.retire_extension(Extension::WatchSamples);
            }
        }
    }

    pub(crate) fn new(
        invite: Invite,
        holder: Option<carve_sim::Hash>,
        now: Instant,
        clock: u32,
    ) -> Self {
        Self {
            link: Link::new(invite, holder, now),
            plugin_channels: 0,
            retry_snapshot: now + SNAPSHOT_RETRY,
            last_active: now,
            activity: (0., 0.),
            slots: Default::default(),
            budget: Default::default(),
            inbox: Inbox::default(),
            snapshots: Sender::default(),
            event_counts: (0, 0),
            last_board: None,
            active: None,
            widgets: Default::default(),
            context: None,
            run_status: None,
            presentation: Default::default(),
            menu: 0,
            ballot: None,
            tools: None,
            tools_error_rev: None,
            #[cfg(feature = "test-support")]
            malformed_tools: false,
            extra_poses: false,
            probe: None,
            ping_ms: None,
            refill: clock,
            credits: 4,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Admission {
    Catalog(u32),
    Join { existing: bool },
}

pub(crate) type AdmissionFilter<'a> = dyn FnMut(&World, carve_db::AccountId, Option<carve_net::SessionId>, Admission, &str) -> Result<()>
    + 'a;
/// Owned once by the runtime. An endpoint can send only during a call
/// from its scheduler, and cannot retain the socket or the signing key.
pub(crate) struct Network {
    pub socket: UdpSocket,
    pub key: auth::ServerKey,
}

/// One roster per viewer per 50 ms (rounded to ticks). Small worlds
/// encode a single shared roster. With per-viewer interest selection,
/// distribute that work evenly instead of bursting all 500 at once.
#[derive(Clone, Copy)]
struct RosterSchedule {
    period: usize,
    phase: usize,
    frame: u32,
}

impl RosterSchedule {
    fn new(rate: carve_sim::TickRate) -> Self {
        Self {
            period: rate.ticks(0.05) as usize,
            phase: 0,
            frame: 1,
        }
    }

    fn viewers(self, capacity: usize) -> impl ExactSizeIterator<Item = usize> {
        let split = capacity > VISIBLE_PEERS;
        let end = if split || self.phase == 0 {
            capacity
        } else {
            0
        };
        (self.phase..end).step_by(if split { self.period } else { 1 })
    }

    fn advance(&mut self) {
        self.phase += 1;
        if self.phase == self.period {
            self.phase = 0;
            self.frame = self.frame.wrapping_add(1);
        }
    }
}

pub(crate) struct Endpoint {
    pub server: Server,
    pub(crate) peers: Vec<Option<Box<Peer>>>,
    pub(crate) routes: std::collections::HashMap<(SocketAddr, u64), usize>,
    batch: Vec<Option<TickInput>>,
    pub(crate) pending: Pending,
    pub(crate) lobby_login: Option<Box<runtime::Visitor>>,
    pub(crate) deadlines: Deadlines,
    pub(crate) info: ServerInfo,
    pub(crate) traffic: Traffic,
    #[cfg(feature = "test-support")]
    pub(crate) planted_delay: Duration,
    #[cfg(feature = "test-support")]
    pub(crate) accepted: Option<AcceptedInputs>,
    roster: RosterSchedule,
    grid: interest::Interest,
    pub(crate) bps: u32,
    pub(crate) load: u8,
}

pub(crate) fn transmit(sock: &UdpSocket, stats: &mut Traffic, addr: SocketAddr, packet: &[u8]) {
    match sock.send_to(packet, addr) {
        Ok(bytes) => {
            stats.sent += 1;
            stats.bytes_sent += bytes as u64;
        }
        Err(_) => stats.send_errors += 1,
    }
}

pub(crate) fn protected(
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
impl Endpoint {
    #[cfg(feature = "test-support")]
    pub(crate) fn probes(&self) -> usize {
        self.grid.probes
    }
    pub(crate) fn describe(server: &Server, name: &str) -> Result<ServerInfo> {
        let name = ServerName::from(name)
            .ok()
            .context("server name exceeds 80 bytes")?;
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
            features: [
                (setup.features.practice, ServerInfo::PRACTICE),
                (setup.features.zones, ServerInfo::ZONES),
                (setup.features.replays, ServerInfo::REPLAYS),
                (setup.features.mapvote, ServerInfo::MAPVOTE),
                (!server.downloads.is_empty(), ServerInfo::FASTDL),
                (server.host.competition().ranked(), ServerInfo::RANKED),
                (!setup.extensions.runner.is_empty(), ServerInfo::WIDGETS),
            ]
            .into_iter()
            .fold(
                0,
                |bits, (enabled, bit)| if enabled { bits | bit } else { bits },
            ),
        };
        ensure!(info.valid(), "invalid server or map name");
        Ok(info)
    }

    pub(crate) fn new(server: Server, info: ServerInfo) -> Self {
        let capacity = server.capacity();
        Self {
            server,
            peers: (0..capacity).map(|_| None).collect(),
            routes: Default::default(),
            batch: vec![None; capacity],
            pending: Pending::default(),
            lobby_login: None,
            deadlines: Default::default(),
            roster: RosterSchedule::new(info.physics.rate),
            info,
            traffic: Traffic::default(),
            #[cfg(feature = "test-support")]
            planted_delay: Duration::ZERO,
            #[cfg(feature = "test-support")]
            accepted: None,
            grid: interest::Interest::new(capacity),
            bps: 64 * 1024,
            load: 0,
        }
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
        p.link.transition(offer)
    }
    pub fn info(&self) -> ServerInfo {
        ServerInfo {
            players: self.server.online() as u16,
            capacity: self.server.capacity() as u16,
            ..self.info
        }
    }

    pub(crate) fn reject(
        &mut self,
        net: &Network,
        addr: SocketAddr,
        nonce: u64,
        reason: RejectReason,
    ) {
        self.traffic.declined += 1;
        if let Some(packet) = encode::reject(nonce, reason, reason.message()) {
            transmit(&net.socket, &mut self.traffic, addr, &packet);
        }
    }
    pub(crate) fn invite(
        &mut self,
        net: &Network,
        addr: SocketAddr,
        verified: auth::Verified,
        now: Instant,
    ) -> Option<()> {
        let hello = verified.hello;
        if !hello.identity.same_gameplay(self.server.arena.identity) {
            self.reject(net, addr, hello.nonce, RejectReason::MapMismatch);
            return Some(());
        }
        // The Hub has reserved capacity and charged both token buckets.
        // Count attempts, including a failed key agreement.
        self.traffic.exchanges += 1;
        let (security, response) = verified.offer_as(self.info(), Some(&net.key)).ok()?;
        transmit(&net.socket, &mut self.traffic, addr, &response);
        self.pending.push(Invite {
            login: None,
            addr,
            claim: None,
            verified,
            catalog: None,
            token: security.token(),
            response,
            issued: now,
            security,
        });
        Some(())
    }
    pub(crate) fn join(
        &mut self,
        net: &Network,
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
        if let Some((state, retry)) = pending.catalog.as_mut() {
            if let Err(reason) = self.server.check_claim(pending.claim, auth::now()) {
                let mut invite = self.pending.swap_remove(i);
                Self::refuse(net, &mut self.traffic, &mut invite, reason);
                return Some(());
            }
            match packet.kind {
                PacketKind::Ack => {
                    state.receive(&packet, true).ok()?;
                }
                PacketKind::Catalog => {
                    if now < *retry {
                        return Some(());
                    }
                    *retry = now + SNAPSHOT_RETRY;
                    state.emit(token, 0, true, |p| {
                        protected(
                            &net.socket,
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
        let hello = pending.verified.hello;
        self.traffic.admissions += 1;
        let result = (|| -> Result<Login> {
            let time = auth::now();
            let reentry = net
                .key
                .unpack(packet.payload, pending.security.challenge(), time)
                .map_err(|e| {
                    e.downcast::<RejectReason>()
                        .unwrap_or(RejectReason::InvalidSession)
                })?;
            let claim = self
                .server
                .auth
                .admit(
                    reentry.proof,
                    &hello.name,
                    pending.security.challenge(),
                    time,
                )
                .map_err(|e| {
                    e.downcast::<RejectReason>()
                        .unwrap_or(RejectReason::AuthRequired)
                })?;
            let scope = claim.map(auth::ClaimScope::from);
            if reentry.restored.is_some() {
                self.server.check_claim(reentry.claim, time)?;
                ensure!(scope == reentry.claim, RejectReason::InvalidSession);
            }
            self.server.check_claim(scope, time)?;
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
                    None => self.server.host.boards().lookup(p),
                })
                .transpose()?;
            ensure!(
                !reentry.lobby || packet.kind == PacketKind::Join,
                RejectReason::InvalidSession
            );
            Ok(Login {
                lobby: reentry.lobby,
                kind: packet.kind,
                holder: Some(reentry.client),
                restored: reentry.restored,
                principal,
                claim: scope,
                lookup,
            })
        })();
        match result {
            Ok(v) => pending.login = Some(Box::new(v)),
            Err(e) => {
                let mut invite = self.pending.swap_remove(i);
                return self.decline(net, &mut invite, e);
            }
        }
        self.complete_login(net, i, now, check)
    }

    fn decline(&mut self, net: &Network, invite: &mut Invite, err: anyhow::Error) -> Option<()> {
        self.traffic.declined += 1;
        let code = err
            .downcast_ref::<RejectReason>()
            .copied()
            .unwrap_or(RejectReason::Other);
        let reason = err.to_string();
        let reject = encode::reject(
            invite.token,
            code,
            if reason.len() < 160 {
                &reason
            } else {
                "join declined"
            },
        )?;
        protected(
            &net.socket,
            &mut self.traffic,
            invite.addr,
            &mut invite.security,
            &reject,
        );
        Some(())
    }

    pub(crate) fn complete_login(
        &mut self,
        net: &Network,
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
        let hello = invite.verified.hello;
        let Login {
            lobby,
            holder,
            restored,
            kind,
            principal,
            claim,
            ..
        } = *invite.login.take()?;
        invite.claim = claim;
        let level = u8::from(principal.is_some());
        let mut lobby_seat = None;
        let result = (|| -> Result<Option<usize>> {
            ensure!(
                !self
                    .peers
                    .iter()
                    .flatten()
                    .any(|p| p.link.invite.addr == addr),
                "address already playing"
            );
            self.server.check_claim(claim, auth::now())?;
            ensure!(
                restored.is_none_or(|(_, id)| id != carve_db::AccountId::LOCAL.0),
                RejectReason::InvalidSession
            );
            let (id, provider) = match (&principal, answer) {
                (Some(p), Some(v)) => {
                    let a = v.map_err(|e| {
                        if e.is::<carve_db::authority::Banned>() {
                            return anyhow::anyhow!(RejectReason::Banned);
                        }
                        self.server.deferred_errors = self.server.deferred_errors.saturating_add(1);
                        eprintln!("Account lookup failed  {e:#}");
                        anyhow::anyhow!("identity store unavailable")
                    })?;
                    ensure!(
                        !claim.is_some_and(|c| a.access.key_revoked(&c.iss, &c.kid)),
                        RejectReason::AuthRevoked
                    );
                    ensure!(
                        !a.access.banned(a.id, Some(addr.ip()), auth::now() as i64),
                        RejectReason::Banned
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
            self.disconnect_removed(net);
            if let Err(e) = storage {
                self.server.deferred_errors = self.server.deferred_errors.saturating_add(1);
                eprintln!("Storage update failed during admission  {e:#}");
                anyhow::bail!("storage update failed, retry");
            }
            self.server.check_claim(claim, auth::now())?;
            self.server.check_admission(id, Some(addr.ip()))?;
            ensure!(
                restored.is_none_or(|(_, account)| account == id.0),
                RejectReason::InvalidSession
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
            if lobby {
                let key = carve_net::chat::name_key(&hello.name)?;
                ensure!(
                    !self
                        .server
                        .slots
                        .iter()
                        .flatten()
                        .any(|s| s.chat.key == key || s.runner.id == id),
                    "Already connected"
                );
                lobby_seat = Some((id, key));
                return Ok(None);
            }
            if kind == PacketKind::Catalog {
                let course = self
                    .server
                    .host
                    .courses()
                    .track(0)
                    .context("no main track")?;
                let wire = carve_sim::RulesManifest {
                    course: course.digest(),
                    ..course.manifest
                };
                let data = Manifest {
                    content: self.server.arena.map.collision.content,
                    course: wire.course,
                    rules: wire.digest(),
                    files: self.server.downloads.clone(),
                }
                .encode()?;
                let mut state = Box::<Channel>::default();
                state.publish(Key::Manifest, Some(data))?;
                state
                    .emit(token, 0, true, |p| {
                        protected(
                            &net.socket,
                            &mut self.traffic,
                            addr,
                            &mut invite.security,
                            p,
                        )
                    })
                    .context("artifact manifest too large")?;
                invite.catalog = Some((state, now + SNAPSHOT_RETRY));
                return Ok(None);
            }
            if let Some(session) = prior {
                ensure!(
                    session.0 < carve_net::tools::FIRST_VIRTUAL,
                    RejectReason::InvalidSession
                );
                watch::reserve(session);
                if let Some(slot) = self.server.lookup(session) {
                    let s = self.server.session_mut(slot).context("runner")?;
                    ensure!(
                        s.runner.id == id && s.runner.name == hello.name.as_str(),
                        RejectReason::InvalidSession
                    );
                    if let Some(old) = self.peers[slot].take() {
                        self.routes
                            .remove(&(old.link.invite.addr, old.link.invite.token));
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
            }
            Ok(Some(slot))
        })();
        match result {
            Ok(None) => {
                if let Some((account, key)) = lobby_seat {
                    self.lobby_login = Some(Box::new(runtime::Visitor {
                        account,
                        key,
                        principal,
                        claim,
                        link: Link::new(invite, holder, now),
                        draining_inputs: false,
                        browse: Default::default(),
                    }));
                } else {
                    self.pending.push(invite)
                }
            }
            Ok(Some(id)) => {
                let session = self.server.session_mut(id)?;
                session.claim = claim;
                session.principal = principal;
                session.address = Some(invite.addr.ip());
                session.chat.level = level;
                session.begin_delivery();
                self.routes.insert((addr, token), id);
                self.peers[id] = Some(Box::new(Peer::new(
                    invite,
                    holder,
                    now,
                    self.server.clock(),
                )));
                self.traffic.joined += 1;
                self.snapshot(net, id, true, now);
            }
            Err(err) => return self.decline(net, &mut invite, err),
        }
        Some(())
    }
    pub(crate) fn peer(&self, addr: SocketAddr, token: u64) -> Option<usize> {
        self.routes.get(&(addr, token)).copied()
    }

    pub(crate) fn disconnect_removed(&mut self, net: &Network) {
        for (i, p) in self.peers.iter_mut().enumerate() {
            if self.server.session(i).is_none()
                && let Some(mut peer) = p.take()
            {
                self.routes
                    .remove(&(peer.link.invite.addr, peer.link.invite.token));
                if let Err(reason) = self.server.check_claim(peer.link.invite.claim, auth::now()) {
                    Self::refuse(net, &mut self.traffic, &mut peer.link.invite, reason);
                    continue;
                }
                let Some(packet) = encode::bye(peer.link.invite.token) else {
                    continue;
                };
                protected(
                    &net.socket,
                    &mut self.traffic,
                    peer.link.invite.addr,
                    &mut peer.link.invite.security,
                    &packet,
                );
            }
        }
    }
    pub(crate) fn leave(&mut self, id: usize) {
        if let Some(peer) = self.peers[id].take() {
            self.routes
                .remove(&(peer.link.invite.addr, peer.link.invite.token));
        }
        self.server.leave(id);
    }
    fn scores(&mut self, net: &Network, id: usize, now: Instant, page: u8) -> Option<()> {
        let peer = self.peers[id].as_mut()?;
        if peer
            .last_board
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(200))
        {
            return Some(());
        }
        peer.last_board = Some(now);
        let token = peer.link.invite.token;
        let addr = peer.link.invite.addr;
        let table = self
            .server
            .score_page(id, page, |i| self.peers.get(i)?.as_ref()?.ping_ms)?;
        table.send(token, |packet| {
            if let Some(p) = self.peers[id].as_mut() {
                protected(
                    &net.socket,
                    &mut self.traffic,
                    addr,
                    &mut p.link.invite.security,
                    packet,
                );
            }
        })?;
        self.traffic.scoreboards += 1;
        Some(())
    }
    pub(crate) fn handle(
        &mut self,
        net: &Network,
        id: usize,
        bytes: &[u8],
        now: Instant,
    ) -> Option<()> {
        let peer = self.peers[id].as_mut()?;
        let mut plain = Packet::new();
        let p = peer.link.invite.security.open_into(bytes, &mut plain)?;
        match p.kind {
            PacketKind::Join => self.retry_snapshot(net, id, now),
            PacketKind::Enter => {
                let dest = carve_net::world::Destination::read_packet(&p)?;
                if peer.link.invite.security.world() == dest.serial
                    && self.server.world_epoch == dest.world_epoch
                {
                    self.retry_snapshot(net, id, now)
                } else {
                    peer.link.enter = Some(dest);
                }
            }
            PacketKind::EventsAck => self.server.session_mut(id)?.ordered.as_mut()?.ack(&p)?,
            PacketKind::ScoreRequest
                if p.payload.len() == 1 && p.payload[0] < carve_net::SCORE_PAGES =>
            {
                self.scores(net, id, now, p.payload[0])?
            }
            PacketKind::Reliable | PacketKind::Ack | PacketKind::Recover => {
                if let Some(update) =
                    peer.link
                        .control(net, &mut self.traffic, &p, self.server.clock())?
                {
                    if update.key == Key::Subscribe {
                        self.server
                            .session_mut(id)?
                            .subscribe(carve_net::chat::read_subscription(
                                update.value.as_deref()?,
                            )?);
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
                peer.link.last = now;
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
                    peer.link
                        .state
                        .observe_rtt(us.div_ceil(period).min(257) as u32);
                    peer.ping_ms =
                        Some(peer.ping_ms.map_or(ms, |p| (u32::from(p) * 3 + ms + 2) / 4) as u16);
                    peer.probe = None;
                }
            }
            PacketKind::Bye if p.payload.is_empty() => self.leave(id),
            _ => return None,
        }
        Some(())
    }
    fn retry_snapshot(&mut self, net: &Network, id: usize, now: Instant) {
        if let Some(peer) = &mut self.peers[id]
            && now >= peer.retry_snapshot
        {
            peer.retry_snapshot = now + SNAPSHOT_RETRY;
            self.snapshot(net, id, true, now);
        }
    }

    pub(crate) fn close_session(&mut self, net: &Network, id: usize, reason: RejectReason) {
        if let Some(peer) = &mut self.peers[id] {
            Self::refuse(net, &mut self.traffic, &mut peer.link.invite, reason);
        }
        self.leave(id);
    }
    pub(crate) fn refuse(
        net: &Network,
        traffic: &mut Traffic,
        invite: &mut Invite,
        reason: RejectReason,
    ) {
        traffic.declined += 1;
        if let Some(p) = encode::reject(invite.token, reason, reason.message()) {
            protected(&net.socket, traffic, invite.addr, &mut invite.security, &p);
        }
    }

    // Admission, transfer and lease renewal share the scheduler's monotonic
    // clock. The signed claim itself still uses UTC.
    pub(crate) fn snapshot(&mut self, net: &Network, id: usize, force: bool, now: Instant) {
        let ping = self
            .server
            .session(id)
            .and_then(Session::target)
            .and_then(|t| self.peers.get(t.index)?.as_ref()?.ping_ms);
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
        if let Some(key) = peer.link.holder
            && now >= peer.link.refresh
        {
            let time = auth::now();
            if let Err(reason) = self.server.check_claim(s.claim, time) {
                self.close_session(net, id, reason);
                return;
            }
            let Ok(lease) = net.key.issue(s.session, s.runner.id.0, key, s.claim, time) else {
                self.close_session(net, id, RejectReason::InvalidSession);
                return;
            };
            if peer.link.session(lease).is_err() {
                self.traffic.send_errors += 1;
                return;
            }
            peer.link.refresh = now + Duration::from_secs(30 + u64::from(s.session.0 % 15));
        }
        let digest = course.digest();
        let course_changed = peer.active != Some(digest);
        if course_changed {
            let next = ActiveCourse::new(v.tick, self.info.physics, course.rules.clone());
            let manifest = Manifest {
                content: self.server.arena.map.collision.content,
                course: next.manifest.course,
                rules: next.manifest.digest(),
                files: self.server.downloads.clone(),
            };
            if manifest
                .encode()
                .and_then(|v| peer.link.state.publish(Key::Manifest, Some(v)))
                .is_err()
                || peer
                    .link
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
        // Change-only, independent of both roster cadence and View. A
        // rapidly rearmed timer cannot overwrite a retained crossing.
        let result = s.run_status(v.world_epoch);
        if publish_result(&mut peer.link.state, &mut peer.run_status, result).is_err() {
            self.traffic.send_errors += 1;
        }
        let extended = peer.link.extended || peer.link.status.is_some();
        let vote = self.server.host.ballot_revision(s.runner.id);
        let cadence = id % self.roster.period == self.roster.phase;
        // Election, stage (including Closed) and personal choices are edges.
        // Tally-only changes share roster pacing. No clock in the key.
        if peer.ballot.is_none_or(|old| {
            old.election_id != vote.election_id
                || old.stage != vote.stage
                || old.my_vote != vote.my_vote
                || (cadence && old.tallies != vote.tallies)
        }) {
            let ballot = self.server.ballot(s.runner.id, v.tick);
            if ballot.encode().is_some_and(|bytes| {
                peer.link
                    .state
                    .publish_extension(Extension::Ballot, bytes)
                    .is_ok()
            }) {
                peer.ballot = Some(vote);
                self.traffic.ballot_updates += 1;
            } else {
                self.traffic.send_errors += 1;
            }
        }
        let (personal, finish) = s.runner.tools_revision();
        let revision = ToolsRevision {
            personal,
            finish,
            nominations: self.server.host.nomination_epoch(),
        };
        if extended && peer.tools != Some(revision) {
            let mut tools = s.tools();
            if self.server.host.setup().features.mapvote {
                tools.nominated = self
                    .server
                    .host
                    .nomination(s.runner.id)
                    .filter(|name| carve_net::valid_stem(name))
                    .and_then(|name| carve_net::Text::from(name).ok());
            }
            #[cfg(feature = "test-support")]
            if peer.malformed_tools {
                tools.selected = u8::MAX;
            }
            // Cosmetic state must never stop the authoritative snapshots.
            if tools.encode().is_some_and(|data| {
                peer.link
                    .state
                    .publish_extension(Extension::Tools, data)
                    .is_ok()
            }) {
                peer.tools = Some(ToolsRevision {
                    finish: tools.finish,
                    ..revision
                });
                peer.tools_error_rev = None;
            } else if peer.tools_error_rev != Some(revision) {
                peer.tools_error_rev = Some(revision);
                self.traffic.send_errors += 1;
            }
        }
        if peer.menu != s.menu_epoch {
            if peer.link.state.publish_sheet(s.sheet()).is_err() {
                self.traffic.send_errors += 1;
                return;
            }
            peer.menu = s.menu_epoch;
        }
        peer.publish_watch(&self.server, id, ping, &mut self.traffic);
        let target = self.server.focus(id);
        let source = target.unwrap_or(s);
        let Some(context) = self.server.course_context(id) else {
            return;
        };
        // A new record can change every board card at once. In large
        // worlds coalesce those updates on the viewer's roster cadence.
        // Changes of focus, rules and timer edges still publish immediately.
        let refresh = force
            || course_changed
            || self.server.capacity() <= VISIBLE_PEERS
            || id % self.roster.period == self.roster.phase
            || peer.widgets.0 != source.session
            || peer.context.as_ref().is_none_or(|old| {
                old.track != context.track
                    || old.style != context.style
                    || old.stage != context.stage
                    || old.attempt != context.attempt
                    || old.invalid_prespeed != context.invalid_prespeed
                    || old.finish != context.finish
                    || !old.matches(&v)
            });
        if refresh && peer.context.as_ref() != Some(&context) {
            if context
                .encode()
                .and_then(|bytes| peer.link.state.publish(Key::Context, Some(bytes)).ok())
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
            let defs = source.widget_definitions();
            let data = defs
                .0
                .iter()
                .any(Option::is_some)
                .then(|| defs.encode())
                .flatten();
            if peer.link.state.publish(Key::Widgets, data).is_err() {
                self.traffic.send_errors += 1;
                return;
            }
            peer.widgets = epoch;
        }
        let n = self.server.channels.plugin_count();
        if peer.plugin_channels != n {
            if peer
                .link
                .state
                .publish(Key::ChatMap, self.server.channels.encode())
                .is_err()
            {
                self.traffic.send_errors += 1;
                return;
            }
            peer.plugin_channels = n;
        }
        v.course_generation = peer.link.state.generation(Key::Course);
        if !peer.link.state.settled() {
            let invite = &mut peer.link.invite;
            peer.link
                .state
                .emit(invite.token, self.server.clock(), force, |p| {
                    protected(
                        &net.socket,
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
        let live = target.and_then(|t| {
            if t.feed.get().is_none() {
                self.traffic.feed_encodes += 1;
            }
            self.traffic.feed_recipients += 1;
            t.cached_feed(&v, self.server.clock())
        });
        let result = peer.snapshots.send_cached(
            peer.link.invite.token,
            &v,
            source.runner.view_io(),
            ack,
            live,
            |p| {
                protected_in_place(
                    &net.socket,
                    &mut self.traffic,
                    peer.link.invite.addr,
                    &mut peer.link.invite.security,
                    p,
                );
            },
        );
        if extended && (peer.extra_poses || s.runner.comparison_count() > 0) {
            let poses = s.comparison_poses();
            let active = poses.iter().any(Option::is_some);
            if active || peer.extra_poses {
                let window = carve_net::tools::comparisons(v.world_epoch, v.tick, poses);
                if let Some(mut packet) = encode::peers(peer.link.invite.token, &window) {
                    protected_in_place(
                        &net.socket,
                        &mut self.traffic,
                        peer.link.invite.addr,
                        &mut peer.link.invite.security,
                        &mut packet,
                    );
                } else {
                    self.traffic.send_errors += 1;
                }
            }
            peer.extra_poses = active;
        }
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
                    .emit(
                        peer.link.invite.token,
                        tick,
                        peer.link.state.rto(),
                        |packet| {
                            self.traffic.event_packets += 1;
                            protected_in_place(
                                &net.socket,
                                &mut self.traffic,
                                peer.link.invite.addr,
                                &mut peer.link.invite.security,
                                packet,
                            );
                        },
                    )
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

    pub fn shed(&mut self, level: u8) {
        self.load = level.min(2)
    }
    /// The caller supplies its scheduler time at entry. In tests it can
    /// be a virtual clock. Body execution is always measured on the host.
    pub(crate) fn released_tick(
        &mut self,
        net: &Network,
        now: Instant,
        release: Instant,
    ) -> Duration {
        let start = Instant::now();
        self.tick(net, now);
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

    pub fn tick(&mut self, net: &Network, now: Instant) -> TickStats {
        let start = Instant::now();
        #[cfg(feature = "test-support")]
        if !self.planted_delay.is_zero() {
            std::thread::sleep(self.planted_delay);
        }
        let dt = self.server.host.physics().rate.dt();
        let time = auth::now();
        let mut batch = std::mem::take(&mut self.batch);
        for (i, dst) in batch.iter_mut().enumerate() {
            *dst = None;
            let Some(p) = &mut self.peers[i] else {
                continue;
            };
            if let Some(s) = self.server.session(i)
                && let Err(reason) = self.server.check_claim(s.claim, time)
            {
                self.close_session(net, i, reason);
                continue;
            }
            if now.saturating_duration_since(p.link.last)
                >= if p.link.holder.is_some() {
                    runtime::GRACE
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
        #[cfg(feature = "test-support")]
        if let Some(inject) = self.accepted {
            inject(&self.server, &mut batch);
        }
        let eligible = self.server.host.eligible_finishes();
        self.server.host.advance_ballot(&self.server.arena.map, now);
        let stats = self.server.tick(&batch);
        self.traffic.eligible_finishes += self.server.host.eligible_finishes() - eligible;
        self.disconnect_removed(net);
        self.traffic.ticks += 1;
        self.traffic.gaps += u64::from(stats.gaps);
        self.traffic.plugin_errors += u64::from(stats.errors);
        self.traffic.io_overflows += u64::from(stats.overflows);
        for (i, input) in batch.iter().enumerate() {
            if input.is_some()
                && self.peers[i]
                    .as_ref()
                    .is_some_and(|p| now.saturating_duration_since(p.link.last) < EXPIRY)
            {
                self.snapshot(net, i, false, now);
            }
        }
        self.batch = batch;
        let now = self.server.clock();
        let viewers = self.roster.viewers(self.peers.len());
        if stats.players > 1 && viewers.len() != 0 {
            let common = if self.server.capacity() <= VISIBLE_PEERS && self.load == 0 {
                encode::Roster::new(&self.server.peers())
            } else {
                None
            };
            if common.is_none() {
                self.grid.rebuild(&self.server)
            }
            for i in viewers {
                let Some(p) = &mut self.peers[i] else {
                    continue;
                };
                if self.server.session(i).is_some_and(|s| s.runner.hidden()) {
                    continue;
                }
                let candidate = if let Some(roster) = &common {
                    roster.packet(p.link.invite.token, Some(i))
                } else {
                    let shed = if !p.budget.admits(800) { 2 } else { self.load };
                    let list =
                        self.grid
                            .select(&self.server, i, &mut p.slots, shed, self.roster.frame);
                    self.traffic.avatar_held += u64::from(list.held.count_ones());
                    encode::peers(p.link.invite.token, &list)
                };
                if let Some(mut packet) = candidate {
                    let bytes = packet.len() + auth::OVERHEAD;
                    if !p.budget.admits(bytes) {
                        self.traffic.avatar_shed += 1;
                        continue;
                    }
                    p.budget.debit(bytes as u64);
                    protected_in_place(
                        &net.socket,
                        &mut self.traffic,
                        p.link.invite.addr,
                        &mut p.link.invite.security,
                        &mut packet,
                    );
                } else {
                    self.traffic.send_errors += 1;
                }
            }
        }
        self.roster.advance();
        if start.elapsed().as_secs_f32() > dt * 0.8 {
            self.shed(self.load + 1)
        } else if now.is_multiple_of(32) {
            self.load = self.load.saturating_sub(1)
        }
        stats
    }

    pub(crate) fn close(&mut self, net: &Network) {
        for p in self.peers.iter_mut().flatten() {
            if let Some(packet) =
                encode::bye(p.link.invite.token).and_then(|v| p.link.invite.security.seal(&v))
            {
                let _ = net.socket.send_to(&packet, p.link.invite.addr);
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
            let mut row = Standing::from_hud(
                s.session,
                Name::from(&r.name).ok()?,
                r.player.style,
                view::readout(r),
                ping(id),
            );
            // A live observer has no replay bot in their private readout.
            row.spectating = r.watching();
            board.slots[index] = Some(row);
        }
        Some(board)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_cadence_keeps_one_update_per_slot_across_frame_wrap() {
        for rate in carve_sim::TickRate::ALL {
            for capacity in [VISIBLE_PEERS, VISIBLE_PEERS + 1, 500] {
                let mut schedule = RosterSchedule::new(rate);
                schedule.frame = u32::MAX;
                let period = rate.ticks(0.05) as usize;
                let mut last = vec![None; capacity];
                for frame in [u32::MAX, 0, 1] {
                    let mut seen = vec![false; capacity];
                    for phase in 0..period {
                        assert_eq!(schedule.frame, frame);
                        let group = schedule.viewers(capacity);
                        if capacity > VISIBLE_PEERS {
                            assert!(group.len() <= capacity.div_ceil(period));
                        } else {
                            assert_eq!(group.len(), if phase == 0 { capacity } else { 0 });
                        }
                        for slot in group {
                            assert!(!seen[slot]);
                            seen[slot] = true;
                            if let Some(previous) = last[slot].replace(phase) {
                                assert_eq!(previous, phase);
                            }
                        }
                        schedule.advance();
                    }
                    assert!(seen.into_iter().all(|v| v));
                }
            }
        }
    }
}

#[test]
fn rejected_publications_never_latch_results_or_leave_stale_watch_data() -> Result<()> {
    use carve_net::results::RunStatus;
    let mut lane = Channel::server();
    let mut last = None;
    let valid = RunStatus::default();
    publish_result(&mut lane, &mut last, valid)?;
    let bad = RunStatus {
        completion: Some(Default::default()),
        ..valid
    };
    for _ in 0..2 {
        assert!(publish_result(&mut lane, &mut last, bad).is_err());
        assert_eq!(last, Some(valid));
    }
    for key in [Extension::WatchMeta, Extension::WatchSamples] {
        lane.publish_extension(key, vec![1].into())?;
    }
    assert!(!publish_meta(&mut lane, &Default::default()));
    assert!(!lane.sending(Extension::WatchMeta) && !lane.sending(Extension::WatchSamples));
    Ok(())
}
