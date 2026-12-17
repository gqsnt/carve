use super::*;
use crate::reliable::{Channel, Key};
use anyhow::{Context, Result, bail, ensure};
use auth::{Initiator, Session, Ticket};
use carve_sim::game::{Map, Step};
use std::{
    hash::{BuildHasher, RandomState},
    io::ErrorKind,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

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
    pub change: Option<ServerInfo>,
    pub client: Client,
    receiver: Receiver,
    stats: NetworkStats,
    events: ordered::Inbox,
    peers: PeerView,
    scores: scores::Scores,
    score_request: Option<Instant>,
    security: Session,
    sync: Sync,
    show: Option<u16>,
    waiting: Option<Authoritative>,
    last_board: Option<Instant>,
    last_roster: Option<Instant>,
    last_snapshot: Instant,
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
    channels: chat::Channels,
    group: Option<Box<group::Table>>,
    hub: Option<Box<world::HubSummary>>,
    personal: Option<Box<world::Personal>>,
    summary_errors: u64,
    resume: Option<auth::Resume>,
    transition: Option<WorldTransition>,
    lane: Channel,
    widgets: Definitions,
    menu: Option<Box<menu::Menu>>,
    sheet: Option<Box<menu::Sheet>>,
    manifest: Option<Manifest>,
    course: Option<ActiveCourse>,
    generation: u32,
    installed: u32,
}
impl Sync {
    fn directory(&mut self, key: Key, value: Option<&[u8]>) {
        // These are independently replaceable hints. A tombstone or a
        // malformed value must never strand a live player in a transfer.
        let empty = match key {
            Key::Hub => {
                self.hub = value.and_then(world::HubSummary::decode).map(Box::new);
                self.hub.is_none()
            }
            Key::Personal => {
                self.personal = value.and_then(world::Personal::decode).map(Box::new);
                self.personal.is_none()
            }
            _ => return,
        };
        if empty && value.is_some() {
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
        tick: u32,
    ) -> Result<()> {
        let response = self.lane.receive_at(p, false, tick)?;
        if let Some(ack) = response.ack {
            send(socket, security, &ack)?;
        }
        if let Some(u) = response.update {
            match u.key {
                Key::Session => self
                    .resume
                    .as_mut()
                    .context("unsigned Hub")?
                    .update(u.value.as_deref().context("missing resume grant")?)?,
                Key::Hub | Key::Personal => self.directory(u.key, u.value.as_deref()),
                Key::Group => {
                    self.group = u
                        .value
                        .map(|b| {
                            group::Table::decode(&b)
                                .map(Box::new)
                                .context("invalid group standings")
                        })
                        .transpose()?;
                }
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
                Key::Menu => {
                    self.menu = u
                        .value
                        .map(|b| menu::Menu::decode(&b).map(Box::new).context("invalid menu"))
                        .transpose()?;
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

impl Remote {
    pub fn connect(address: SocketAddr, name: &str, identity: Identity, map: &Map) -> Result<Self> {
        Self::connect_while(address, name, identity, map, || true)
    }
    pub fn connect_while(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: &Map,
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        Self::connect_as(address, name, identity, map, None, running)
    }
    pub fn connect_as(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: &Map,
        ticket: Option<&Ticket>,
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        Self::connect_resume(address, name, identity, map, ticket, None, running)
    }
    pub fn connect_resume(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: &Map,
        ticket: Option<&Ticket>,
        resume: Option<&auth::Resume>,
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        let Welcome {
            socket,
            info,
            security,
            receiver,
            mut sync,
            anchor,
        } = Self::handshake(address, name, identity, Some(map), ticket, resume, running)?;
        let auth = anchor.context("no initial snapshot")?;
        let mut client = Client::new(info.physics, &auth);
        client.activate(map, sync.course.clone().context("missing initial course")?);
        sync.installed = sync.generation;
        Ok(Self {
            socket,
            token: security.token(),
            physics: info.physics,
            info,
            change: None,
            client,
            receiver,
            stats: NetworkStats::default(),
            events: Default::default(),
            peers: PeerView::default(),
            scores: scores::Scores::default(),
            score_request: None,
            security,
            sync,
            show: None,
            waiting: None,
            last_board: None,
            last_roster: None,
            last_snapshot: Instant::now(),
            handoff: None,
        })
    }
    /// Missing-map preflight uses exactly the same post-cookie admission.
    /// An authenticated catalog request never takes a runner slot.
    pub fn manifest(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        ticket: Option<&Ticket>,
        running: impl Fn() -> bool,
    ) -> Result<(ServerInfo, Manifest)> {
        Self::manifest_for(address, name, identity, ticket, None, running)
    }
    /// Use the same signed route as a reconnect or an outstanding Prepare.
    pub fn manifest_for(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        ticket: Option<&Ticket>,
        route: Option<&auth::Resume>,
        running: impl Fn() -> bool,
    ) -> Result<(ServerInfo, Manifest)> {
        let mut w = Self::handshake(address, name, identity, None, ticket, route, running)?;
        if let Some(p) = encode::bye(w.security.token()) {
            let _ = send(&w.socket, &mut w.security, &p);
        }
        Ok((w.info, w.sync.manifest.context("no asset manifest")?))
    }
    fn handshake(
        address: SocketAddr,
        name: &str,
        identity: Identity,
        map: Option<&Map>,
        ticket: Option<&Ticket>,
        resume: Option<&auth::Resume>,
        running: impl Fn() -> bool,
    ) -> Result<Welcome> {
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
        let hello = Hello {
            nonce,
            identity,
            name: Name::from(name).ok().context("name exceeds 48 bytes")?,
        };
        ensure!(
            !name.is_empty() && name.trim() == name && !name.chars().any(char::is_control),
            "invalid player name"
        );
        let mut init = Some(Initiator::new(hello)?);
        let mut request = encode::hello(0, hello).context("hello")?;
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
                bail!("Connection cancelled");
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
                    PacketKind::Reject => bail!(
                        "server declined connection • {}",
                        p.rejection().context("bad rejection")?
                    ),
                    PacketKind::Reliable | PacketKind::Ack | PacketKind::Recover => {
                        if let Err(e) = sync.receive(&socket, session, &p, map, info.physics, 0) {
                            if let Some(bye) = encode::bye(session.token()) {
                                let _ = send(&socket, session, &bye);
                            }
                            return Err(e);
                        }
                    }
                    PacketKind::State | PacketKind::Fragment => {
                        if let Some(a) = map.and_then(|m| receiver.accept(m, &p)) {
                            anchor = Some(a);
                        }
                    }
                    PacketKind::Level | PacketKind::Bye => bail!("map changed during handshake"),
                    _ => {}
                }
                if (map.is_none() && sync.manifest.is_some())
                    || anchor
                        .as_ref()
                        .is_some_and(|s| sync.ready(s.view.course_generation))
                {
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
                        bail!("server declined connection • {reason}");
                    }
                }
                PacketKind::Cookie => {
                    if let Some(answer) =
                        init.as_ref().and_then(|c| c.answer_with_resume(&p, resume))
                    {
                        request = answer;
                        retry = now;
                    }
                }
                PacketKind::Offer
                    if p.offer()
                        .is_some_and(|o| o.nonce == nonce && o.info.identity == identity) =>
                {
                    let (info, session, join, next) = init
                        .take()
                        .context("unexpected offer")?
                        .accept_hub(bytes, ticket, resume)?;
                    sync.resume = next;
                    if let Some(r) = &mut sync.resume {
                        r.scene = Some(info);
                    }
                    auth = Some((info, session, Receiver::new(p.token)));
                    request = if map.is_none() {
                        let proof = decode(&join).context("proof size")?;
                        codec::packet(PacketKind::Catalog, p.token, |b| b.bytes(proof.payload))
                            .context("catalog request")?
                    } else {
                        join
                    };
                    retry = now;
                }
                _ => {}
            }
        }
        bail!("timed out connecting to {address}")
    }
    pub fn peer_ids(&self) -> [SessionId; VISIBLE_PEERS] {
        self.peers.occupants()
    }
    pub fn standings(&self) -> Option<&group::Table> {
        let v = &self.client.authority;
        let g = v.group?;
        self.sync
            .group
            .as_deref()
            .filter(|t| t.epoch == v.world_epoch && t.id == g.id)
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
    pub fn personal(&self) -> Option<&world::Personal> {
        self.sync.personal.as_deref()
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
    pub fn poll_commit(&mut self, map: &Map, offer: WorldTransition) -> Result<bool> {
        ensure!(
            offer.phase == world::Phase::Commit
                && self.transition() == Some(offer)
                && self.token != 0,
            "stale world commit"
        );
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
        ensure!(h.destination == dest, "transfer in progress");
        ensure!(
            now.duration_since(h.started) < Duration::from_secs(8),
            "destination timed out"
        );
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
                        0,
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
                PacketKind::Bye if p.payload.is_empty() => bail!("server closed the connection"),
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
        done.sync.summary_errors = done
            .sync
            .summary_errors
            .saturating_add(self.sync.summary_errors);
        self.sync = done.sync;
        if let Some(r) = &mut self.sync.resume {
            r.scene = Some(self.info);
        }
        self.receiver = done.receiver;
        self.peers = Default::default();
        self.scores = Default::default();
        self.score_request = None;
        self.waiting = None;
        self.last_board = None;
        self.last_roster = None;
        self.show = None;
        self.last_snapshot = Instant::now();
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
    pub fn menu(&self) -> Option<&menu::Menu> {
        self.sheet().map(|s| &s.table).or(self.sync.menu.as_deref())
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
    pub fn select(&mut self, choice: menu::Selection) -> Result<()> {
        if self.sheet().is_some() {
            return self.ask(choice.try_into().map_err(anyhow::Error::msg)?);
        }
        let m = self.menu().context("menu closed")?;
        ensure!(
            choice.generation == m.generation && m.allows(choice.digit),
            "invalid selection"
        );
        self.sync.lane.publish(Key::Select, Some(choice.encode()))?;
        Ok(())
    }
    pub fn context(&self) -> Option<&CourseContext> {
        self.sync.context.as_ref()
    }
    pub fn widgets(&self) -> &Definitions {
        &self.sync.widgets
    }
    pub fn stats(&self) -> NetworkStats {
        self.stats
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
        self.show = self.info.zones.then_some(track);
        Ok(())
    }
    pub fn zones(&self, track: u16) -> &[carve_sim::game::Zone] {
        self.client
            .course()
            .filter(|c| self.show == Some(track) && c.rules.track == track)
            .map_or(&[], |c| &c.rules.zones)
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
    pub fn poll(&mut self, map: &Map) -> Result<Adjust> {
        self.poll_observed(map, |_| {})
    }

    /// Timestamp each accepted snapshot, including multiple arrivals in one poll.
    pub fn poll_observed(
        &mut self,
        map: &Map,
        mut on_snapshot: impl FnMut(Instant),
    ) -> Result<Adjust> {
        if self.handoff.is_some() {
            return Ok(Adjust {
                matched: true,
                ..Default::default()
            });
        }
        ensure!(self.token != 0, "disconnected");
        let mut buf = [0; MAX_PACKET + 1];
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
                        Some(map),
                        self.physics,
                        self.client.current.tick,
                    )?;
                }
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
                        && self.peers.receive(peers)
                    {
                        self.last_roster = Some(Instant::now());
                    }
                }
                PacketKind::State | PacketKind::Fragment => {
                    if let Some(state) = self.receiver.accept(map, &p) {
                        self.waiting = Some(state);
                    }
                }
                PacketKind::Level => {
                    if let Some(info) = p.info() {
                        self.change = Some(info);
                        break;
                    }
                }
                PacketKind::Bye if p.payload.is_empty() => bail!("server closed the connection"),
                _ => {}
            }
            if self.sync.installed != self.sync.generation && self.sync.ready(self.sync.generation)
            {
                self.client
                    .activate(map, self.sync.course.clone().context("course missing")?);
                self.sync.installed = self.sync.generation;
            }
            if let Some(state) = self
                .waiting
                .take_if(|s| self.sync.installed == s.view.course_generation)
                && let Some(adjust) = self.client.reconcile(map, &state)
            {
                self.last_snapshot = Instant::now();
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
        ensure!(
            self.change.is_some() || self.age() < Duration::from_secs(10),
            "server timed out"
        );
        Ok(total)
    }
    pub fn step(&mut self, map: &Map, cmd: UserCmd, command: Option<Text>) -> Result<Step> {
        ensure!(self.token != 0, "disconnected");
        if self.handoff.is_some() {
            return Ok(Step::default());
        }
        if let Some(line) = command {
            ensure!(
                self.client.queue(&line),
                "too many commands awaiting acknowledgment"
            );
        }
        if !self.sync.lane.settled() {
            let mut failed = None;
            self.sync
                .lane
                .emit(self.token, self.client.current.tick, false, |p| {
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
        let latest = self.events.latest();
        View {
            notice: latest.map(|e| e.line),
            span: latest.map_or_else(Default::default, |e| e.span),
            group: self.client.authority.group.map(|mut g| {
                let ahead = self
                    .client
                    .current
                    .tick
                    .wrapping_sub(self.client.authority.tick)
                    .min(128);
                g.freeze_ticks = g.freeze_ticks.saturating_sub(ahead as u16);
                if g.elapsed > 0 {
                    g.elapsed = g.elapsed.saturating_add(ahead);
                }
                g
            }),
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
    let personal = world::Personal::default().encode().context("personal")?;
    s.directory(Key::Personal, Some(&personal));
    s.directory(Key::Hub, Some(&hub));
    assert!(s.hub.is_some() && s.personal.is_some());
    s.directory(Key::Hub, Some(&hub[..4]));
    assert!(s.hub.is_none() && s.personal.is_some());
    s.directory(Key::Hub, Some(&hub));
    s.directory(Key::Personal, Some(&[255]));
    assert!(s.personal.is_none() && s.hub.is_some());
    s.directory(Key::Personal, Some(&personal));
    assert!(s.personal.is_some());
    s.directory(Key::Personal, None);
    assert!(s.personal.is_none());
    assert_eq!(s.summary_errors, 2);
    Ok(())
}
