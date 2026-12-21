use super::*;
use crate::reliable::{Channel, Key};
use anyhow::{Context, Result, ensure};
use auth::{Initiator, Session, Ticket};
use carve_sim::game::{Map, Step};
use std::{
    hash::{BuildHasher, RandomState},
    io::ErrorKind,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

// Retry only a catalog exchange. A Join may already own a slot.
#[allow(
    clippy::result_large_err,
    reason = "The bounded display text stays inline in NetError"
)]
fn retry_catalog<T>(
    running: &impl Fn() -> bool,
    mut request: impl FnMut() -> Result<T, NetError>,
) -> Result<T, NetError> {
    let jitter = RandomState::new();
    let start = Instant::now();
    for attempt in 0..=7 {
        if !running() {
            return Err(anyhow::anyhow!("Connection cancelled").into());
        }
        match request() {
            Err(NetError::Rejected {
                reason: RejectReason::RateLimited,
                ..
            }) if attempt < 7 && start.elapsed() < Duration::from_secs(5) => {
                let base = 64u64 << attempt.min(3);
                let delay = Duration::from_millis(base + jitter.hash_one(attempt) % base);
                let until = Instant::now() + delay;
                while let Some(left) = until.checked_duration_since(Instant::now()) {
                    if !running() {
                        return Err(anyhow::anyhow!("Connection cancelled").into());
                    }
                    std::thread::sleep(left.min(Duration::from_millis(20)));
                }
            }
            result => return result,
        }
    }
    Err(NetError::TimedOut)
}

#[derive(Default, Debug, Clone, Copy)]
pub struct NetworkStats {
    pub inputs: u64,
    pub received: u64,
    pub corrections: u64,
    pub replayed: u64,
    pub snapshots: u64,
    pub invalid: u64,
    pub blocked: u64,
}

pub struct Remote {
    socket: UdpSocket,
    token: u64,
    pub physics: Physics,
    pub info: ServerInfo,
    pub client: Client,
    receiver: Receiver,
    stats: NetworkStats,
    events: ordered::Inbox,
    peers: PeerView,
    comparisons: Box<tools::ComparisonView>,
    scores: scores::Scores,
    score_request: Option<Instant>,
    security: Session,
    sync: Sync,
    observed_generation: u32,
    show: Option<u16>,
    waiting: Option<Authoritative>,
    last_board: Option<Instant>,
    last_roster: Option<Instant>,
    last_snapshot: Instant,
    lobby_clock: Instant,
    heartbeat: Instant,
    confirming_join: bool,
    handoff: Option<Box<Handoff>>,
}

struct Handoff {
    destination: world::Destination,
    previous: u32,
    started: Instant,
    retry: Instant,
    sync: Sync,
    receiver: Receiver,
    anchor: Option<Authoritative>,
}

#[derive(Default)]
struct Sync {
    context: Option<CourseContext>,
    ballot: Option<(Ballot, u32, Instant)>,
    run_status: Option<results::RunStatus>,
    ssj_enabled: bool,
    watch_meta: Option<Box<watch::WatchMeta>>,
    watch_samples: Option<watch::WatchSamples>,
    channels: chat::Channels,
    hub: Option<Box<world::HubSummary>>,
    summary_errors: u64,
    resume: Option<auth::Resume>,
    transition: Option<WorldTransition>,
    lane: Channel,
    widgets: Definitions,
    sheet: Option<Box<menu::Sheet>>,
    browse: std::collections::VecDeque<browse::Response>,
    requests: browse::Queue,
    status: Option<browse::Status>,
    tools: Option<Box<tools::Tools>>,
    manifest: Option<Manifest>,
    course: Option<ActiveCourse>,
    generation: u32,
    installed: u32,
}
impl Sync {
    fn leave(&mut self) {
        // Keep the reliable generations (including a retry of the final
        // Leave), but no world selections or subscriptions.
        self.ssj_enabled = false;
        self.lane.retire_extension(reliable::Extension::WatchAsk);
        self.watch_meta = None;
        self.watch_samples = None;
        self.run_status = None;
        self.ballot = None;
        self.context = None;
        self.tools = None;
        self.requests = Default::default();
        self.browse.clear();
    }

    fn watch(&mut self, ask: watch::WatchAsk) -> Result<()> {
        self.lane
            .publish_extension(reliable::Extension::WatchAsk, ask.encode())?;
        self.ssj_enabled = ask.ssj_enabled;
        self.watch_samples = None;
        Ok(())
    }

    fn directory(&mut self, value: Option<&[u8]>) {
        self.hub = value.and_then(world::HubSummary::decode).map(Box::new);
        if self.hub.is_none() && value.is_some() {
            self.summary_errors = self.summary_errors.saturating_add(1);
        }
    }
    fn receive(
        &mut self,
        socket: &UdpSocket,
        security: &mut Session,
        p: &PacketRef<'_>,
        map: Option<&Map>,
        cfg: Physics,
        ticks: (u32, Option<u32>),
    ) -> Result<()> {
        let (tick, authority) = ticks;
        let response = self.lane.receive_at(p, false, tick)?;
        if let Some(ack) = response.ack {
            send(socket, security, &ack)?;
        }
        match response.extension {
            Some((reliable::Extension::Browse, bytes)) => {
                // One pump can receive an action notice and a page together.
                // Bound unread responses to the same depth as the ask queue.
                if let Some(reply) = browse::Response::decode(&bytes) {
                    if self.browse.len() == 8 {
                        self.browse.pop_front();
                    }
                    self.browse.push_back(reply);
                }
            }
            Some((reliable::Extension::WatchMeta, bytes)) => {
                if let Some(meta) = watch::WatchMeta::decode(&bytes) {
                    self.watch_meta = Some(Box::new(meta));
                }
            }
            Some((reliable::Extension::WatchSamples, bytes)) if self.ssj_enabled => {
                if let Some(samples) = watch::WatchSamples::decode(&bytes) {
                    self.watch_samples = Some(samples);
                }
            }
            Some((reliable::Extension::Ballot, bytes)) => {
                self.ballot = Ballot::decode(&bytes).and_then(|b| {
                    let v = b.active.as_ref()?;
                    (v.interval_ns == cfg.rate.interval().as_nanos() as u32)
                        .then(|| (b, authority.unwrap_or(v.sample_tick), Instant::now()))
                });
            }
            Some((reliable::Extension::RunStatus, bytes)) => {
                if let Some(value) = results::RunStatus::decode(&bytes) {
                    self.run_status = Some(value);
                }
            }
            Some((reliable::Extension::Tools, bytes)) => {
                self.tools = tools::Tools::decode(&bytes).map(Box::new)
            }
            _ => {}
        }
        if let Some(u) = response.update {
            match u.key {
                Key::Session => {
                    let (lease, status) = u
                        .value
                        .as_deref()
                        .and_then(browse::Status::split)
                        .context("invalid session metadata")?;
                    self.resume
                        .as_mut()
                        .context("unsigned Hub")?
                        .update(lease)?;
                    self.status = status;
                }
                Key::Hub => self.directory(u.value.as_deref()),
                Key::ChatMap => {
                    self.channels = chat::Channels::decode(
                        u.value.as_deref().context("missing chat channel names")?,
                    )
                    .context("invalid chat channel names")?
                }
                Key::Manifest => {
                    let m = u
                        .value
                        .as_deref()
                        .and_then(Manifest::decode)
                        .context("invalid content manifest")?;
                    ensure!(
                        map.is_none_or(|v| v.collision.content == m.content),
                        "map or supplement SHA-256 mismatch"
                    );
                    self.manifest = Some(m);
                }
                Key::Context => {
                    self.context = u
                        .value
                        .map(|b| CourseContext::decode(&b).context("invalid course context"))
                        .transpose()?;
                }
                Key::Sheet => {
                    self.sheet = u
                        .value
                        .as_deref()
                        .and_then(menu::Sheet::decode)
                        .map(Box::new);
                }
                Key::Widgets => {
                    self.widgets = match u.value {
                        Some(bytes) => {
                            Definitions::decode(&bytes).context("invalid widget definitions")?
                        }
                        None => Definitions::default(),
                    };
                }
                Key::Transition => {
                    self.transition = u
                        .value
                        .map(|b| WorldTransition::decode(&b).context("invalid world transfer"))
                        .transpose()?
                }
                Key::Course => {
                    if let Some(map) = map {
                        self.course = Some(
                            u.value
                                .as_deref()
                                .and_then(|v| ActiveCourse::decode(map, cfg, v))
                                .context("invalid course rules")?,
                        );
                        self.generation = u.generation;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn ready(&self, generation: u32) -> bool {
        generation == self.generation
            && self.resume.as_ref().is_none_or(auth::Resume::available)
            && self
                .course
                .as_ref()
                .zip(self.manifest.as_ref())
                .is_some_and(|(c, m)| c.matches(m))
    }
}
fn send(socket: &UdpSocket, security: &mut Session, plain: &Packet) -> std::io::Result<usize> {
    socket.send(&security.seal(plain).ok_or(ErrorKind::InvalidInput)?)
}
struct Welcome {
    socket: UdpSocket,
    info: ServerInfo,
    security: Session,
    receiver: Receiver,
    sync: Sync,
    anchor: Option<Authoritative>,
}

#[allow(
    clippy::result_large_err,
    reason = "The bounded display text stays inline in NetError"
)]
impl Remote {
    pub fn connect(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: &Map,
        trust: &HubTrust,
    ) -> Result<Self, NetError> {
        Self::connect_as(address, name, identity, map, None, trust, || true)
    }
    pub fn connect_as(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: &Map,
        ticket: Option<&Ticket>,
        trust: &HubTrust,
        running: impl Fn() -> bool,
    ) -> Result<Self, NetError> {
        Self::connect_resume(
            address,
            name,
            identity,
            map,
            auth::Credentials {
                ticket,
                trust,
                resume: None,
            },
            running,
        )
    }
    pub fn connect_resume(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: &Map,
        credentials: auth::Credentials<'_>,
        running: impl Fn() -> bool,
    ) -> Result<Self, NetError> {
        let welcome = Self::handshake(
            address,
            name,
            identity,
            Some(map),
            false,
            credentials,
            running,
        )?;
        Self::admitted(welcome, Some(map))
    }
    /// Admit a signed Hub peer without a map, world or movement input.
    pub fn connect_lobby(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        credentials: auth::Credentials<'_>,
        running: impl Fn() -> bool,
    ) -> Result<Self, NetError> {
        if credentials.resume.is_some() {
            return Err(anyhow::anyhow!("Lobby entry requires a fresh join").into());
        }
        let welcome = Self::handshake(address, name, identity, None, true, credentials, running)?;
        Self::admitted(welcome, None)
    }
    fn admitted(welcome: Welcome, map: Option<&Map>) -> Result<Self, NetError> {
        let Welcome {
            socket,
            info,
            security,
            receiver,
            mut sync,
            anchor,
        } = welcome;
        let client = if let Some(map) = map {
            let mut client = Client::new(info.physics, &anchor.context("no initial snapshot")?);
            client.activate(map, sync.course.clone().context("missing initial course")?);
            client
        } else {
            Client::new(info.physics, &Authoritative::default())
        };
        sync.installed = sync.generation;
        sync.watch(watch::WatchAsk::default())?;
        let observed_generation = sync.installed;
        Ok(Self {
            socket,
            token: security.token(),
            physics: info.physics,
            info,
            client,
            receiver,
            stats: NetworkStats::default(),
            events: Default::default(),
            peers: PeerView::default(),
            comparisons: Box::default(),
            scores: scores::Scores::default(),
            score_request: None,
            security,
            sync,
            observed_generation,
            show: None,
            waiting: None,
            last_board: None,
            last_roster: None,
            last_snapshot: Instant::now(),
            lobby_clock: Instant::now(),
            heartbeat: Instant::now(),
            confirming_join: false,
            handoff: None,
        })
    }
    /// Authenticated catalog-only preflight. The caller retains the verified
    /// identity before fetching any file or starting a separate Join.
    pub fn manifest_for(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        credentials: auth::Credentials<'_>,
        running: impl Fn() -> bool,
    ) -> Result<(ServerInfo, Manifest, carve_sim::Hash), NetError> {
        let mut w = retry_catalog(&running, || {
            Self::handshake(address, name, identity, None, false, credentials, &running)
        })?;
        if let Some(p) = encode::bye(w.security.token()) {
            let _ = send(&w.socket, &mut w.security, &p);
        }
        let server = w.sync.resume.ok_or(NetError::UnsignedOffer)?.server();
        Ok((
            w.info,
            w.sync.manifest.context("no asset manifest")?,
            server,
        ))
    }
    fn handshake(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: Option<&Map>,
        lobby: bool,
        credentials: auth::Credentials<'_>,
        running: impl Fn() -> bool,
    ) -> Result<Welcome, NetError> {
        let socket = UdpSocket::bind(if address.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        socket.connect(address)?;
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let nonce = RandomState::new()
            .hash_one((address, socket.local_addr()?, Instant::now()))
            .max(1);
        let hello = Hello::new(
            nonce,
            identity,
            Name::from(name).ok().context("name exceeds 48 bytes")?,
        );
        if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
            return Err(anyhow::anyhow!("invalid player name").into());
        }
        let initiator = Initiator::new(hello)?;
        let mut request = encode::hello(0, initiator.hello).context("hello")?;
        let mut init = Some(initiator);
        let mut auth: Option<(ServerInfo, Session, Receiver)> = None;
        let mut sync = Sync::default();
        let mut anchor: Option<Authoritative> = None;
        let start = Instant::now();
        let mut retry = start;
        let mut buf = [0; MAX_PACKET + 1];
        while start.elapsed() < Duration::from_secs(8) {
            if !running() {
                if let Some((_, session, _)) = auth.as_mut()
                    && let Some(p) = encode::bye(session.token())
                {
                    let _ = send(&socket, session, &p);
                }
                return Err(anyhow::anyhow!("Connection cancelled").into());
            }
            let now = Instant::now();
            if now >= retry {
                if let Some((_, session, _)) = auth.as_mut() {
                    send(&socket, session, &request)?;
                } else {
                    socket.send(&request)?;
                }
                retry = now + Duration::from_millis(120);
            }
            let n = match socket.recv(&mut buf) {
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                #[cfg(windows)]
                Err(e) if e.raw_os_error() == Some(10040) => continue,
                Err(e) => return Err(e.into()),
            };
            let bytes = &buf[..n];
            if let Some((info, session, receiver)) = &mut auth {
                let Some(p) = session.open(&mut buf[..n]) else {
                    continue;
                };
                match p.kind {
                    PacketKind::Reject => {
                        return Err(p.rejection().context("bad rejection")?.into());
                    }
                    PacketKind::Reliable | PacketKind::Ack | PacketKind::Recover => {
                        if let Err(e) = sync.receive(
                            &socket,
                            session,
                            &p,
                            map,
                            info.physics,
                            (0, receiver.last()),
                        ) {
                            if let Some(bye) = encode::bye(session.token()) {
                                let _ = send(&socket, session, &bye);
                            }
                            return Err(e.into());
                        }
                    }
                    PacketKind::State | PacketKind::Fragment => {
                        if let Some(a) = map.and_then(|m| receiver.accept(m, &p)) {
                            anchor = Some(a);
                        }
                    }
                    PacketKind::Bye => {
                        return Err(anyhow::anyhow!("map changed during handshake").into());
                    }
                    _ => {}
                }
                if lobby
                    && sync.status.is_some_and(|s| s.place == browse::Place::Lobby)
                    && sync.hub.is_some()
                    || (!lobby && map.is_none() && sync.manifest.is_some())
                    || anchor
                        .as_ref()
                        .is_some_and(|s| sync.ready(s.view.course_generation))
                {
                    if !lobby
                        && sync
                            .manifest
                            .as_ref()
                            .is_none_or(|m| m.content != info.identity.content())
                    {
                        return Err(anyhow::anyhow!("manifest differs from signed offer").into());
                    }
                    socket.set_read_timeout(None)?;
                    socket.set_nonblocking(true)?;
                    let (info, security, receiver) = auth.context("missing admission")?;
                    return Ok(Welcome {
                        socket,
                        info,
                        security,
                        receiver,
                        sync,
                        anchor,
                    });
                }
                continue;
            }
            let Some(p) = decode(bytes) else {
                continue;
            };
            match p.kind {
                PacketKind::Reject if p.token == nonce => {
                    if let Some(reason) = p.rejection() {
                        return Err(reason.into());
                    }
                }
                PacketKind::Cookie => {
                    if let Some(answer) = init
                        .as_ref()
                        .and_then(|c| c.answer_with_resume(&p, credentials.resume))
                    {
                        request = answer;
                        retry = now;
                    }
                }
                PacketKind::Offer
                    if p.offer().is_some_and(|o| {
                        o.nonce == nonce && o.info.identity.same_gameplay(identity)
                    }) =>
                {
                    let (info, session, join, next) = init
                        .take()
                        .context("unexpected offer")?
                        .accept_hub(bytes, address, credentials)?;
                    sync.resume = next;
                    if let Some(r) = &mut sync.resume {
                        r.scene = Some(info);
                    }
                    auth = Some((info, session, Receiver::new(p.token)));
                    request = if lobby {
                        let proof = decode(&join).context("missing Join")?;
                        codec::packet(PacketKind::Join, proof.token, |b| {
                            b.bytes(proof.payload)?;
                            b.bytes(browse::LOBBY_JOIN)
                        })
                        .context("Lobby request too long")?
                    } else if map.is_none() {
                        let proof = decode(&join).context("proof size")?;
                        encode::catalog(&proof).context("catalog request")?
                    } else {
                        join
                    };
                    retry = now;
                }
                _ => {}
            }
        }
        Err(NetError::TimedOut)
    }
    pub fn peer_ids(&self) -> [SessionId; VISIBLE_PEERS] {
        self.peers.occupants()
    }
    pub fn channels(&self) -> &chat::Channels {
        &self.sync.channels
    }
    pub fn subscribe(&mut self, mask: u64) -> Result<()> {
        self.sync
            .lane
            .publish(Key::Subscribe, Some(chat::subscription(mask)))?;
        Ok(())
    }
    pub fn hub(&self) -> Option<&world::HubSummary> {
        self.sync.hub.as_deref()
    }
    /// Private membership information travels only on the signed session's
    /// reliable lane. Legacy peers continue to receive a plain lease.
    pub fn status(&self) -> Option<browse::Status> {
        self.sync.status
    }
    pub fn in_lobby(&self) -> bool {
        self.status()
            .is_some_and(|s| s.place == browse::Place::Lobby)
    }
    /// Service the reliable controls without a world or movement input.
    pub fn poll_lobby(&mut self) -> Result<(), NetError> {
        if !self.in_lobby() {
            return Err(anyhow::anyhow!("Already in a world").into());
        }
        self.pump(None, |_| {})?;
        Ok(())
    }
    fn emit(&mut self, tick: u32) -> Result<()> {
        let key = reliable::Extension::BrowseAsk;
        if !self.sync.requests.is_empty()
            && !self.sync.lane.sending(key)
            && let Some(r) = self.sync.requests.take(false)
        {
            self.sync
                .lane
                .publish_extension(key, r.encode().context("Invalid browse request")?)?;
        }
        if !self.sync.lane.settled() {
            let mut failed = None;
            self.sync
                .lane
                .emit(self.token, tick, false, |p| {
                    if let Err(e) = send(&self.socket, &mut self.security, p) {
                        failed = Some(e);
                    }
                })
                .context("selection")?;
            if let Some(e) = failed
                && e.kind() != ErrorKind::WouldBlock
            {
                return Err(e.into());
            }
        }
        Ok(())
    }
    pub fn summary_errors(&self) -> u64 {
        self.sync.summary_errors
    }
    pub fn resume(&self) -> Option<&auth::Resume> {
        self.sync.resume.as_ref()
    }
    /// Local audio event namespace. Never display or serialize this handle.
    pub fn audio_session(&self) -> u64 {
        self.token
    }
    pub fn committing(&self) -> bool {
        self.handoff.is_some()
    }
    pub fn transition(&self) -> Option<WorldTransition> {
        self.sync.transition
    }
    /// Advance a committed, preloaded world without opening a new socket.
    /// The old view stays visible while waiting for an authenticated baseline.
    /// If Enter or its reply is lost, re-send Enter with a fresh AEAD counter.
    pub fn poll_commit(&mut self, map: &Map, offer: WorldTransition) -> Result<bool, NetError> {
        if offer.phase != world::Phase::Commit
            || self.transition() != Some(offer)
            || self.token == 0
            || offer.info.identity.content() != map.collision.content
        {
            return Err(anyhow::anyhow!("stale world commit").into());
        }
        let dest = offer.destination;
        let now = Instant::now();
        if self.handoff.is_none() {
            let resume = self.sync.resume.clone().context("unsigned Hub")?;
            self.handoff = Some(Box::new(Handoff {
                destination: dest,
                previous: self.security.world(),
                started: now,
                retry: now,
                sync: Sync {
                    resume: Some(resume),
                    ..Default::default()
                },
                receiver: Receiver::new(self.token),
                anchor: None,
            }));
            self.security.enter_world(dest.serial);
        }
        let h = self.handoff.as_mut().context("missing transfer")?;
        if h.destination != dest {
            return Err(anyhow::anyhow!("transfer in progress").into());
        }
        if now.duration_since(h.started) >= Duration::from_secs(8) {
            return Err(NetError::TimedOut);
        }
        if now >= h.retry {
            let enter = dest.enter(self.token).context("invalid destination")?;
            match send(&self.socket, &mut self.security, &enter) {
                Ok(_) => h.retry = now + Duration::from_millis(40),
                Err(e) if e.kind() == ErrorKind::WouldBlock => self.stats.blocked += 1,
                Err(e) => return Err(e.into()),
            }
        }
        let mut buf = [0; MAX_PACKET + 1];
        for _ in 0..128 {
            let n = match self.socket.recv(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                #[cfg(windows)]
                Err(e) if e.raw_os_error() == Some(10040) => continue,
                Err(e) => return Err(e.into()),
            };
            self.stats.received += 1;
            let Some(p) = self.security.open(&mut buf[..n]) else {
                continue;
            };
            match p.kind {
                PacketKind::Stay if world::Destination::read_packet(&p) == Some(dest) => {
                    self.security.enter_world(h.previous);
                    self.handoff = None;
                    self.sync.transition = None;
                    return Ok(false);
                }
                PacketKind::Reliable | PacketKind::Recover | PacketKind::Ack => {
                    h.sync.receive(
                        &self.socket,
                        &mut self.security,
                        &p,
                        Some(map),
                        offer.info.physics,
                        (0, h.receiver.last()),
                    )?;
                }
                PacketKind::State | PacketKind::Fragment => {
                    if let Some(state) = h.receiver.accept(map, &p)
                        && state.view.world_epoch == dest.world_epoch
                    {
                        h.anchor = Some(state);
                    }
                }
                PacketKind::Events => {
                    if let Some(ack) = self.events.receive(&p) {
                        send(&self.socket, &mut self.security, &ack)?;
                    }
                }
                PacketKind::Reject => return Err(p.rejection().context("bad rejection")?.into()),
                PacketKind::Bye if p.payload.is_empty() => {
                    return Err(anyhow::anyhow!("server closed the connection").into());
                }
                _ => {}
            }
            if h.anchor
                .as_ref()
                .is_some_and(|s| h.sync.ready(s.view.course_generation))
            {
                break;
            }
        }
        if !h
            .anchor
            .as_ref()
            .is_some_and(|s| h.sync.ready(s.view.course_generation))
        {
            return Ok(false);
        }
        let mut done = self.handoff.take().context("missing destination")?;
        let anchor = done.anchor.context("missing destination baseline")?;
        self.info = offer.info;
        self.physics = self.info.physics;
        self.client = Client::new(self.physics, &anchor);
        self.client.activate(
            map,
            done.sync
                .course
                .clone()
                .context("missing destination rules")?,
        );
        done.sync.installed = done.sync.generation;
        self.observed_generation = done.sync.installed;
        done.sync.summary_errors = done
            .sync
            .summary_errors
            .saturating_add(self.sync.summary_errors);
        done.sync.watch(watch::WatchAsk {
            ssj_enabled: self.sync.ssj_enabled,
        })?;
        self.sync = done.sync;
        if let Some(r) = &mut self.sync.resume {
            r.scene = Some(self.info);
        }
        self.receiver = done.receiver;
        self.peers = Default::default();
        *self.comparisons = Default::default();
        self.scores = Default::default();
        self.score_request = None;
        self.waiting = None;
        self.last_board = None;
        self.last_roster = None;
        self.show = None;
        self.last_snapshot = Instant::now();
        self.confirming_join = false;
        self.stats.snapshots += 1;
        Ok(true)
    }
    pub fn prepared(&mut self, ready: world::Prepared) -> Result<()> {
        ensure!(
            self.transition().is_some_and(
                |t| t.destination == ready.destination && t.phase == world::Phase::Prepare
            ),
            "stale world offer"
        );
        self.sync
            .lane
            .publish(Key::Prepared, Some(ready.encode()))?;
        Ok(())
    }
    pub fn navigate(&mut self, action: world::Navigate) -> Result<()> {
        self.sync
            .lane
            .publish(Key::Navigate, Some(action.encode()))?;
        Ok(())
    }
    pub fn browse(&mut self, request: browse::Request) -> Result<()> {
        self.sync.requests.push(request)
    }
    pub fn take_browse(&mut self) -> Option<browse::Response> {
        self.sync.browse.pop_front()
    }
    pub fn sheet(&self) -> Option<&menu::Sheet> {
        self.sync.sheet.as_deref()
    }
    pub fn ask(&mut self, ask: menu::Ask) -> Result<()> {
        ensure!(
            self.sheet().is_some_and(|s| s.accepts(ask)),
            "stale or invalid request"
        );
        self.sync
            .lane
            .publish(Key::Ask, Some(ask.encode().context("invalid request")?))?;
        Ok(())
    }
    pub fn watch_ask(&mut self, ask: watch::WatchAsk) -> Result<()> {
        if ask.ssj_enabled != self.sync.ssj_enabled {
            self.sync.watch(ask)?;
        }
        Ok(())
    }
    pub fn watch_meta(&self) -> Option<&watch::WatchMeta> {
        self.sync
            .watch_meta
            .as_deref()
            .filter(|m| m.matches(&self.client.authority))
    }
    pub fn watch_samples(&self) -> Option<&watch::WatchSamples> {
        let meta = self.watch_meta()?;
        self.sync.watch_samples.as_ref().filter(|s| s.matches(meta))
    }
    pub fn run_status(&self) -> Option<results::RunStatus> {
        self.sync.run_status
    }
    pub fn context(&self) -> Option<&CourseContext> {
        self.sync
            .context
            .as_ref()
            .filter(|c| !self.in_lobby() && c.matches(&self.client.authority))
    }
    pub fn vote_prompt(&self) -> Option<MapVote> {
        let (ballot, received, when) = self.sync.ballot.as_ref()?;
        let view = &self.client.authority;
        if self.in_lobby() || ballot.world_epoch != view.world_epoch {
            return None;
        }
        ballot.project(*received, view.tick, when.elapsed())
    }
    pub fn widgets(&self) -> &Definitions {
        &self.sync.widgets
    }
    pub fn stats(&self) -> NetworkStats {
        self.stats
    }
    pub fn tools(&self) -> Option<&tools::Tools> {
        self.sync.tools.as_deref()
    }
    pub fn comparisons(&self, fraction: f32) -> [Option<Avatar>; tools::GHOSTS] {
        self.comparisons
            .sample(self.client.authority.tick, fraction)
    }
    pub fn peers(&self) -> [Option<Avatar>; VISIBLE_PEERS] {
        let Some(last) = self.last_roster else {
            return [None; VISIBLE_PEERS];
        };
        if last.elapsed() > Duration::from_millis(500) {
            return [None; VISIBLE_PEERS];
        }
        self.peers
            .at_elapsed(last.elapsed().as_secs_f32(), self.physics)
    }
    /// Only call while the user is looking at the scoreboard. Movement
    /// snapshots and player interpolation have no dependency on this path.
    pub fn score_page(&mut self, page: u8) -> Result<()> {
        ensure!(page < SCORE_PAGES, "page out of range");
        self.scores.select(page, self.client.authority.world_epoch);
        self.score_request = None;
        self.request_scores()
    }
    pub fn turn_scores(&mut self, forward: bool) {
        if let Some(board) = self.scores() {
            let page = if forward {
                (board.page() + 1) % board.pages()
            } else {
                (board.page() + board.pages() - 1) % board.pages()
            };
            self.scores.select(page, self.client.authority.world_epoch);
            self.score_request = None;
        }
    }
    pub fn request_scores(&mut self) -> Result<()> {
        self.scores
            .select(self.scores.request, self.client.authority.world_epoch);
        ensure!(self.token != 0, "disconnected");
        let delay = if self.scores().is_some() { 500 } else { 250 };
        if self
            .score_request
            .is_some_and(|t| t.elapsed() < Duration::from_millis(delay))
        {
            return Ok(());
        }
        let packet = encode::score_request(self.token, self.scores.request)
            .context("could not encode score request")?;
        match send(&self.socket, &mut self.security, &packet) {
            Ok(_) => self.score_request = Some(Instant::now()),
            Err(e) if e.kind() == ErrorKind::WouldBlock => self.stats.blocked += 1,
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
    pub fn scores(&self) -> Option<&Scoreboard> {
        (self.last_board?.elapsed() < Duration::from_secs(2)).then_some(())?;
        self.scores.current.as_ref()
    }
    /// The overlay references the exact generation used by prediction.
    pub fn request_zones(&mut self, track: u16) -> Result<()> {
        ensure!(self.token != 0, "disconnected");
        self.show = self.info.has(ServerInfo::ZONES).then_some(track);
        Ok(())
    }
    pub fn zones(&self, track: u16) -> &[carve_sim::game::Zone] {
        self.client
            .course()
            .filter(|c| self.show == Some(track) && c.rules.track == track)
            .map_or(&[], |c| &c.rules.zones)
    }
    pub fn zones_ready(&self, track: u16) -> bool {
        self.show == Some(track)
            && self.sync.installed == self.sync.generation
            && self.sync.installed == self.observed_generation
            && self
                .waiting
                .as_ref()
                .is_none_or(|s| s.view.course_generation == self.sync.installed)
            && self.client.course().is_some_and(|c| c.rules.track == track)
    }
    pub fn zones_generation(&self) -> u32 {
        self.sync.installed
    }
    /// Re-request the initial full snapshot on an admitted session. The
    /// Hub shares its retry cooldown with Enter. This sends no game input.
    pub fn retry_snapshot(&mut self) -> Result<(), NetError> {
        let join = codec::packet(PacketKind::Join, self.token, |_| Some(())).context("Join")?;
        send(&self.socket, &mut self.security, &join)?;
        self.confirming_join = self.stats.inputs == 0;
        Ok(())
    }

    pub fn request_full_state(&mut self) -> Result<()> {
        send(
            &self.socket,
            &mut self.security,
            &Channel::recover(self.token).context("recovery packet")?,
        )?;
        Ok(())
    }
    pub fn age(&self) -> Duration {
        self.last_snapshot.elapsed()
    }
    pub fn poll(&mut self, map: &Map) -> Result<Adjust, NetError> {
        self.poll_observed(map, |_| {})
    }

    /// Timestamp each accepted snapshot, including multiple arrivals in one poll.
    pub fn poll_observed(
        &mut self,
        map: &Map,
        on_snapshot: impl FnMut(Instant),
    ) -> Result<Adjust, NetError> {
        self.pump(Some(map), on_snapshot)
    }

    fn pump(
        &mut self,
        map: Option<&Map>,
        mut on_snapshot: impl FnMut(Instant),
    ) -> Result<Adjust, NetError> {
        if self.handoff.is_some() {
            return Ok(Adjust {
                matched: true,
                ..Default::default()
            });
        }
        if self.token == 0 {
            return Err(anyhow::anyhow!("disconnected").into());
        }
        let mut buf = [0; MAX_PACKET + 1];
        let lobby = self.in_lobby();
        let tick = if lobby {
            (self.lobby_clock.elapsed().as_millis() / 10) as u32
        } else {
            self.client.current.tick
        };
        if lobby {
            let now = Instant::now();
            if now >= self.heartbeat && self.sync.lane.settled() {
                self.browse(browse::Request {
                    serial: u32::MAX,
                    ask: browse::Ask::Status,
                })?;
                self.heartbeat = now + Duration::from_secs(1);
            }
            self.emit(tick)?;
        }
        let mut total = Adjust {
            matched: true,
            ..Default::default()
        };
        for _ in 0..128 {
            let n = match self.socket.recv(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                #[cfg(windows)]
                Err(e) if e.raw_os_error() == Some(10040) => continue,
                Err(e) => return Err(e.into()),
            };
            self.stats.received += 1;
            let Some(p) = self.security.open(&mut buf[..n]) else {
                self.stats.invalid += 1;
                continue;
            };
            match p.kind {
                PacketKind::Reliable | PacketKind::Ack | PacketKind::Recover => {
                    self.sync.receive(
                        &self.socket,
                        &mut self.security,
                        &p,
                        map,
                        self.physics,
                        (tick, Some(self.client.authority.tick)),
                    )?;
                    if self.in_lobby() {
                        // Delayed world lanes can still be ACKed after Leave.
                        self.sync.ballot = None;
                        self.sync.context = None;
                        self.last_snapshot = Instant::now();
                        if !lobby {
                            self.events = Default::default();
                            self.lobby_clock = Instant::now();
                            self.heartbeat = self.lobby_clock;
                            self.sync.leave();
                            self.sync.lane.rebase(0);
                            self.waiting = None;
                            break;
                        }
                    }
                }
                PacketKind::Reject => return Err(p.rejection().context("bad rejection")?.into()),
                PacketKind::Bye if p.payload.is_empty() => {
                    return Err(anyhow::anyhow!("server closed the connection").into());
                }
                _ if lobby => continue,
                PacketKind::Events => {
                    let Some(ack) = self.events.receive(&p) else {
                        self.stats.invalid += 1;
                        continue;
                    };
                    match send(&self.socket, &mut self.security, &ack) {
                        Ok(_) => {}
                        Err(e) if e.kind() == ErrorKind::WouldBlock => self.stats.blocked += 1,
                        Err(e) => return Err(e.into()),
                    }
                }
                PacketKind::Scores => match self.scores.receive(&p) {
                    Some(true) => self.last_board = Some(Instant::now()),
                    Some(false) => {}
                    None => self.stats.invalid += 1,
                },
                PacketKind::Peers => {
                    if let Some(peers) = p.peers()
                        && peers.world_epoch == self.client.authority.world_epoch
                    {
                        if tools::is_comparison_window(&peers) {
                            self.comparisons.receive(peers, self.client.authority.tick);
                        } else if self.peers.receive(peers) {
                            self.last_roster = Some(Instant::now());
                        }
                    }
                }
                PacketKind::State | PacketKind::Fragment => {
                    if let Some(state) = map
                        .and_then(|m| self.receiver.accept_or_confirm(m, &p, self.confirming_join))
                    {
                        self.confirming_join = false;
                        if state.view.world_epoch == self.client.authority.world_epoch {
                            self.observed_generation =
                                self.observed_generation.max(state.view.course_generation);
                        }
                        if state.view.tick == self.client.authority.tick {
                            // Before the first input, a fresh authenticated Join
                            // reply confirms the anchor without advancing play.
                            if state.view.world_epoch == self.client.authority.world_epoch
                                && state.view.course_generation == self.sync.installed
                            {
                                self.last_snapshot = Instant::now();
                            }
                        } else {
                            self.waiting = Some(state);
                        }
                    }
                }
                _ => {}
            }
            let Some(map) = map.filter(|_| !lobby) else {
                continue;
            };
            if self.sync.installed != self.sync.generation && self.sync.ready(self.sync.generation)
            {
                self.client
                    .activate(map, self.sync.course.clone().context("course missing")?);
                self.sync.installed = self.sync.generation;
                self.observed_generation = self.observed_generation.max(self.sync.installed);
            }
            if let Some(state) = self
                .waiting
                .take_if(|s| self.sync.installed == s.view.course_generation)
                && let Some(adjust) = self.client.reconcile(map, &state)
            {
                self.last_snapshot = Instant::now();
                self.comparisons.advance(self.client.authority.tick);
                on_snapshot(self.last_snapshot);
                self.stats.snapshots += 1;
                self.stats.corrections += u64::from(!adjust.matched);
                self.stats.replayed += adjust.replayed as u64;
                total.offset += adjust.offset;
                total.cut |= adjust.cut;
                total.matched &= adjust.matched;
                total.replayed += adjust.replayed;
            }
        }
        if self.age() >= Duration::from_secs(10) {
            return Err(NetError::TimedOut);
        }
        Ok(total)
    }
    pub fn step(&mut self, map: &Map, cmd: UserCmd, command: Option<Text>) -> Result<Step> {
        ensure!(self.token != 0, "disconnected");
        if self.handoff.is_some() || self.in_lobby() {
            return Ok(Step::default());
        }
        if let Some(line) = command {
            ensure!(
                self.client.queue(&line),
                "too many commands awaiting acknowledgment"
            );
        }
        self.emit(self.client.current.tick)?;
        self.confirming_join = false;
        let batch = self.client.predict(map, cmd);
        let packet = encode::inputs(self.token, &batch).context("invalid movement batch")?;
        match send(&self.socket, &mut self.security, &packet) {
            Ok(_) => self.stats.inputs += 1,
            Err(e) if e.kind() == ErrorKind::WouldBlock => self.stats.blocked += 1,
            Err(e) => return Err(e.into()),
        }
        Ok(self.client.last_step)
    }
    pub fn events(&self) -> &ordered::Inbox {
        &self.events
    }
    pub fn view(&self) -> View {
        View {
            player: self.client.current.player,
            view_epoch: self.client.current.view_epoch,
            ..self.client.authority
        }
    }
    /// A signed handoff atomically retires the old UDP route at admission.
    /// Dropping that transport must not send a stale Leave to the old world.
    pub fn superseded_by(&mut self, next: &Self) -> bool {
        let Some((old, new)) = self.resume().zip(next.resume()) else {
            return false;
        };
        if old.server() != new.server()
            || old.session_id().is_none()
            || old.session_id() != new.session_id()
        {
            return false;
        }
        self.token = 0;
        true
    }
    /// End the session as soon as the last input is sent. The final snapshot
    /// remains readable during potentially slow frame capture and readback.
    pub fn disconnect(&mut self) {
        let token = std::mem::take(&mut self.token);
        if token != 0
            && let Some(p) = encode::bye(token)
        {
            let _ = send(&self.socket, &mut self.security, &p);
        }
    }
}
impl Drop for Remote {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[test]
fn crv18_envelope_malformed_summaries_clear_and_recover_independently() -> Result<()> {
    let mut s = Sync::default();
    let hub = world::HubSummary::default().encode().context("shared")?;
    s.directory(Some(&hub));
    assert!(s.hub.is_some());
    for bytes in [&hub[..4], &[255][..]] {
        s.directory(Some(bytes));
        assert!(s.hub.is_none());
        s.directory(Some(&hub));
        assert!(s.hub.is_some());
    }
    s.directory(None);
    assert!(s.hub.is_none());
    assert_eq!(s.summary_errors, 2);
    Ok(())
}

#[test]
#[allow(
    clippy::result_large_err,
    reason = "The bounded display text stays inline in NetError"
)]
fn catalog_only_retries_rate_limits_and_stops_on_cancel() -> Result<()> {
    let mut calls = 0;
    let reject = |reason| NetError::Rejected {
        reason,
        text: Default::default(),
    };
    retry_catalog(&|| true, || {
        calls += 1;
        if calls == 1 {
            Err(reject(RejectReason::RateLimited))
        } else {
            Ok(())
        }
    })?;
    assert_eq!(calls, 2);
    let error = retry_catalog::<()>(&|| true, || {
        calls += 1;
        Err(reject(RejectReason::AuthRevoked))
    })
    .unwrap_err();
    assert!(matches!(
        error,
        NetError::Rejected {
            reason: RejectReason::AuthRevoked,
            ..
        }
    ));
    assert_eq!(calls, 3);
    let run = std::cell::Cell::new(true);
    assert!(
        retry_catalog::<()>(&|| run.get(), || {
            run.set(false);
            calls += 1;
            Err(reject(RejectReason::RateLimited))
        })
        .is_err()
    );
    assert_eq!(calls, 4);
    Ok(())
}

#[test]
fn leaving_retires_queued_browse_and_watch_subscriptions() -> Result<()> {
    let mut sync = Sync::default();
    sync.watch(watch::WatchAsk { ssj_enabled: true })?;
    sync.browse.push_back(browse::Response {
        serial: 2,
        page: browse::Page::Notice(Text::from("old")?),
    });
    sync.requests.push(browse::Request {
        serial: 3,
        ask: browse::Ask::Status,
    })?;
    sync.leave();
    assert!(sync.browse.is_empty() && sync.requests.is_empty());
    assert!(!sync.ssj_enabled && !sync.lane.sending(reliable::Extension::WatchAsk));
    Ok(())
}
