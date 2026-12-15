use super::*;
use arrayvec::ArrayVec;
use carve_net::{
    Hello, Inbox, MAX_PACKET, Offer, PacketKind, Sender, ServerInfo, ServerName, Text, decode,
    encode,
};
use std::{
    hash::{BuildHasher, RandomState},
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

const EXPIRY: Duration = Duration::from_secs(10);
const CHALLENGE: Duration = Duration::from_secs(5);

#[derive(Default, Debug, Clone, Copy)]
pub struct Traffic {
    pub received: u64,
    pub invalid: u64,
    pub sent: u64,
    pub bytes_sent: u64,
    pub send_errors: u64,
    pub snapshots: u64,
    pub deltas: u64,
    pub gaps: u64,
    pub ticks: u64,
    pub late_resets: u64,
    pub plugin_errors: u64,
    pub io_overflows: u64,
    pub joined: u64,
    pub queries: u64,
    pub scoreboards: u64,
    pub zone_pages: u64,
    pub levels: u64,
}

struct Invite {
    addr: SocketAddr,
    hello: Hello,
    token: u64,
    issued: Instant,
}

struct Peer {
    invite: Invite,
    last: Instant,
    inbox: Inbox,
    snapshots: Sender,
    seen_notice: Option<u32>,
    last_board: Option<Instant>,
    last_zones: Option<Instant>,
    probe: Option<(u32, Instant)>,
    ping_ms: Option<u16>,
    // A small burst makes scroll binds responsive. Repeated lines can
    // wait for a credit, while movement still advances at the normal rate.
    refill: u32,
    credits: u8,
}

struct Retired {
    addr: SocketAddr,
    token: u64,
    until: Instant,
    retry: Instant,
}

pub struct Dedicated {
    pub server: Server,
    socket: UdpSocket,
    peers: [Option<Box<Peer>>; PLAYERS],
    pending: ArrayVec<Invite, 64>,
    info: ServerInfo,
    retired: ArrayVec<Retired, { PLAYERS * 2 }>,
    rng: RandomState,
    serial: u64,
    traffic: Traffic,
    next_roster: u32,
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

impl Dedicated {
    fn describe(server: &Server, name: ServerName) -> Result<ServerInfo> {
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
            capacity: server.capacity() as u8,
            practice: setup.features.practice,
            zones: setup.features.zones,
            replays: setup.features.replays,
            mapvote: setup.features.mapvote,
        };
        ensure!(info.valid(), "invalid server or map name");
        Ok(info)
    }

    pub fn bind(server: Server, addr: SocketAddr) -> Result<Self> {
        Self::named(server, addr, "Carve")
    }

    pub fn named(server: Server, addr: SocketAddr, name: &str) -> Result<Self> {
        let name = ServerName::from(name)
            .ok()
            .context("server name exceeds 80 bytes")?;
        let info = Self::describe(&server, name)?;
        let socket = UdpSocket::bind(addr)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            server,
            socket,
            peers: Default::default(),
            pending: ArrayVec::new(),
            retired: ArrayVec::new(),
            info,
            rng: RandomState::new(),
            serial: 0,
            traffic: Traffic::default(),
            next_roster: 0,
        })
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    pub fn traffic(&self) -> Traffic {
        self.traffic
    }

    pub fn info(&self) -> ServerInfo {
        ServerInfo {
            players: self.server.online() as u8,
            capacity: self.server.capacity() as u8,
            ..self.info
        }
    }

    /// Build and validate the replacement before retiring *any* connection.
    /// The socket stays open. Inputs bearing a previous token can provoke a
    /// retransmit of Level, but can never reach the new simulation.
    pub fn changelevel(&mut self, next: Server) -> Result<()> {
        let info = Self::describe(&next, self.info.name)?;
        self.server.flush_records()?;
        let now = Instant::now();
        self.retired.retain(|v| now < v.until);
        for slot in &mut self.peers {
            let Some(peer) = slot.take() else { continue };
            let Invite { addr, token, .. } = peer.invite;
            if let Some(packet) = encode::level(token, info) {
                transmit(&self.socket, &mut self.traffic, addr, &packet);
            }
            if self.retired.is_full() {
                self.retired.remove(0);
            }
            self.retired.push(Retired {
                addr,
                token,
                until: now + EXPIRY,
                retry: now + Duration::from_millis(100),
            });
        }
        self.pending.clear();
        self.next_roster = 0;
        self.server = next;
        self.info = info;
        self.traffic.levels += 1;
        Ok(())
    }

    fn redirect(&mut self, addr: SocketAddr, token: u64, now: Instant) -> Option<()> {
        let old = self
            .retired
            .iter_mut()
            .find(|r| r.addr == addr && r.token == token && now < r.until)?;
        if now >= old.retry {
            old.retry = now + Duration::from_millis(100);
            let packet = encode::level(token, self.info())?;
            transmit(&self.socket, &mut self.traffic, addr, &packet);
        }
        Some(())
    }

    fn reject(&mut self, addr: SocketAddr, nonce: u64, reason: &str) {
        if let Some(packet) = encode::reject(nonce, reason) {
            transmit(&self.socket, &mut self.traffic, addr, &packet);
        }
    }

    fn invite(&mut self, addr: SocketAddr, hello: Hello, now: Instant) {
        let identity = self.server.arena.identity;
        if hello.identity.directory != identity.directory
            || hello.identity.gameplay != identity.gameplay
        {
            self.reject(addr, hello.nonce, "Map revision mismatch");
            return;
        }
        if hello.identity.supplement != identity.supplement {
            self.reject(
                addr,
                hello.nonce,
                "Collision mismatch. Use matching --props on client and server.",
            );
            return;
        }
        self.pending
            .retain(|p| now.saturating_duration_since(p.issued) < CHALLENGE);
        let token = if let Some(active) = self
            .peers
            .iter()
            .flatten()
            .find(|p| p.invite.addr == addr && p.invite.hello == hello)
        {
            active.invite.token
        } else if let Some(existing) = self
            .pending
            .iter()
            .find(|p| p.addr == addr && p.hello == hello)
        {
            existing.token
        } else {
            self.pending.retain(|p| p.addr != addr);
            if self.pending.is_full() || self.server.online() >= self.server.capacity() {
                self.reject(addr, hello.nonce, "Server full");
                return;
            }
            self.serial = self.serial.wrapping_add(1);
            let token = self.rng.hash_one((self.serial, addr, hello.nonce)).max(1);
            self.pending.push(Invite {
                addr,
                hello,
                token,
                issued: now,
            });
            token
        };
        let offer = Offer {
            nonce: hello.nonce,
            info: self.info(),
        };
        if let Some(packet) = encode::offer(token, offer) {
            transmit(&self.socket, &mut self.traffic, addr, &packet);
        }
    }
    fn join(&mut self, addr: SocketAddr, hello: Hello, token: u64, now: Instant) {
        if let Some(id) = self.peer(addr, token) {
            if self.peers[id]
                .as_ref()
                .is_some_and(|p| p.invite.hello == hello)
            {
                self.snapshot(id, true);
            }
            return;
        }
        let Some(i) = self.pending.iter().position(|v| {
            v.addr == addr
                && v.hello == hello
                && v.token == token
                && now.saturating_duration_since(v.issued) < CHALLENGE
        }) else {
            return;
        };
        let invite = self.pending.swap_remove(i);
        if self.peers.iter().flatten().any(|p| p.invite.addr == addr) {
            self.reject(addr, hello.nonce, "Address already playing");
            return;
        }
        match self.server.join(&hello.name, false) {
            Ok(id) => {
                self.peers[id] = Some(Box::new(Peer {
                    invite,
                    last: now,
                    inbox: Inbox::default(),
                    snapshots: Sender::default(),
                    seen_notice: None,
                    last_board: None,
                    last_zones: None,
                    probe: None,
                    ping_ms: None,
                    refill: self.server.clock(),
                    credits: 4,
                }));
                self.traffic.joined += 1;
                self.snapshot(id, true);
            }
            Err(e) => {
                eprintln!("join declined for {addr}  {e:#}");
                self.reject(
                    addr,
                    hello.nonce,
                    "Join declined. Choose a unique name or check server log.",
                );
            }
        }
    }
    fn peer(&self, addr: SocketAddr, token: u64) -> Option<usize> {
        self.peers.iter().position(|p| {
            p.as_ref()
                .is_some_and(|p| p.invite.token == token && p.invite.addr == addr)
        })
    }

    fn leave(&mut self, id: usize) {
        self.peers[id] = None;
        self.server.leave(id);
    }
    fn scores(&mut self, id: usize, now: Instant) -> Option<()> {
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
        let table = carve_net::Scoreboard {
            tick: self.server.clock(),
            viewer: id as u8,
            slots: std::array::from_fn(|i| {
                let p = self.peers[i].as_ref()?;
                let r = &self.server.session(i)?.runner;
                Some(carve_net::Standing::from_hud(
                    p.invite.hello.name,
                    r.player.style,
                    r.readout(),
                    p.ping_ms,
                ))
            }),
        };
        table.send(token, |packet| {
            transmit(&self.socket, &mut self.traffic, addr, packet)
        })?;
        self.traffic.scoreboards += 1;
        Some(())
    }
    fn zones(&mut self, id: usize, request: carve_net::ZoneRequest, now: Instant) -> Option<()> {
        let peer = self.peers[id].as_mut()?;
        if !self.info.zones
            || peer
                .last_zones
                .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(150))
            || self.server.session(id)?.runner.readout().track != request.track
        {
            return Some(());
        }
        peer.last_zones = Some(now);
        let course = self.server.host.courses().track(request.track)?;
        let sent = request.send(
            peer.invite.token,
            course.fingerprint,
            &course.zones,
            |packet| transmit(&self.socket, &mut self.traffic, peer.invite.addr, packet),
        )?;
        self.traffic.zone_pages += sent as u64;
        Some(())
    }
    fn handle(&mut self, addr: SocketAddr, bytes: &[u8], now: Instant) -> Option<()> {
        let p = decode(bytes)?;
        match p.kind {
            PacketKind::Query if p.is_query() => {
                let packet = encode::info(p.token, self.info())?;
                self.traffic.queries += 1;
                transmit(&self.socket, &mut self.traffic, addr, &packet);
            }
            PacketKind::Hello if p.token == 0 => self.invite(addr, p.hello()?, now),
            PacketKind::Join if p.token != 0 => self.join(addr, p.hello()?, p.token, now),
            PacketKind::ScoreRequest if p.payload.is_empty() => {
                self.scores(self.peer(addr, p.token)?, now)?;
            }
            PacketKind::ZoneRequest => {
                self.zones(
                    self.peer(addr, p.token)?,
                    carve_net::ZoneRequest::parse(&p)?,
                    now,
                )?;
            }
            PacketKind::Input => {
                let Some(id) = self.peer(addr, p.token) else {
                    return self.redirect(addr, p.token, now);
                };
                let peer = self.peers[id].as_mut()?;
                let mut packet = p.inputs()?;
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
                    peer.ping_ms =
                        Some(peer.ping_ms.map_or(ms, |p| (u32::from(p) * 3 + ms + 2) / 4) as u16);
                    peer.probe = None;
                }
            }
            PacketKind::Bye if p.payload.is_empty() => {
                if let Some(id) = self.peer(addr, p.token) {
                    self.leave(id);
                } else {
                    self.retired
                        .retain(|r| r.addr != addr || r.token != p.token);
                }
            }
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

    /// Bound work per tick even if multiple connections are busy.
    pub fn poll(&mut self) -> io::Result<()> {
        for _ in 0..PLAYERS * 8 {
            if !self.receive()? {
                break;
            }
        }
        Ok(())
    }

    fn snapshot(&mut self, id: usize, force: bool) {
        let Some(peer) = &mut self.peers[id] else {
            return;
        };
        let Some(mut v) = self.server.view(id, peer.inbox.queued()) else {
            return;
        };
        let Some(s) = self.server.session(id) else {
            return;
        };
        let ack = if force {
            None
        } else {
            peer.inbox.acknowledged()
        };
        // Only advance the message cursor on a received snapshot ACK.
        // Do not lose an earlier line when two notices arrive together,
        // a packet drops, or the movement baseline ages out.
        if let Some(id) = ack.and_then(|tick| peer.snapshots.notice_at(tick)) {
            peer.seen_notice = Some(id);
        }
        if v.notice.as_ref().map(|n| n.id) != peer.seen_notice {
            v.notice = s.notice_after(peer.seen_notice);
        }
        let result = peer
            .snapshots
            .send(peer.invite.token, &v, s.runner.view_io(), ack, |p| {
                transmit(&self.socket, &mut self.traffic, peer.invite.addr, p);
            });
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

    pub fn tick(&mut self, now: Instant) -> TickStats {
        let mut batch = [None; PLAYERS];
        for (i, dst) in batch.iter_mut().enumerate() {
            let Some(p) = &mut self.peers[i] else {
                continue;
            };
            if now.saturating_duration_since(p.last) >= EXPIRY {
                self.leave(i);
                continue;
            }
            *dst = p.inbox.advance();
            if dst.as_ref().is_some_and(|v| v.line.is_some()) {
                p.credits = p.credits.saturating_sub(1);
            }
        }
        let stats = self.server.tick(&batch);
        self.traffic.ticks += 1;
        self.traffic.gaps += u64::from(stats.gaps);
        self.traffic.plugin_errors += u64::from(stats.errors);
        self.traffic.io_overflows += u64::from(stats.overflows);
        for (i, input) in batch.iter().enumerate() {
            if input.is_some() {
                self.snapshot(i, false);
            }
        }
        let now = self.server.clock();
        if stats.players > 1 && !carve_net::after(self.next_roster, now) {
            self.next_roster = now.wrapping_add(self.server.host.physics().rate.ticks(0.05));
            let Some(list) = encode::Roster::new(&self.server.peers()) else {
                self.traffic.send_errors += 1;
                return stats;
            };
            for (i, p) in self.peers.iter().enumerate() {
                let Some(p) = p else {
                    continue;
                };
                if self.server.session(i).is_some_and(|s| s.runner.hidden) {
                    continue;
                }
                if let Some(packet) = list.packet(p.invite.token, Some(i)) {
                    transmit(&self.socket, &mut self.traffic, p.invite.addr, &packet);
                } else {
                    self.traffic.send_errors += 1;
                }
            }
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
                // A disconnect can leave a final record in flight. Resolve
                // that before sleeping indefinitely on the UDP socket.
                if let Err(e) = self.server.flush_records() {
                    eprintln!("Record save failed  {e:#}");
                }
                let deadline = end
                    .into_iter()
                    .chain(pending.as_ref().map(|(at, _)| *at))
                    .chain(console.as_ref().map(|_| now + Duration::from_millis(100)))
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
                std::thread::sleep(end.map_or(next, |e| next.min(e)) - now);
                continue;
            }
            self.poll()?;
            self.tick(now);
            next += step;
            if now.saturating_duration_since(next) > step * 4 {
                self.traffic.late_resets += 1;
                next = now + step;
            }
        }
    }
}

impl Drop for Dedicated {
    fn drop(&mut self) {
        for p in self.peers.iter().flatten() {
            if let Some(packet) = encode::bye(p.invite.token) {
                let _ = self.socket.send_to(&packet, p.invite.addr);
            }
        }
    }
}
