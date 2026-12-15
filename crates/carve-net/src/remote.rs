use super::*;
use anyhow::{Context, Result, bail, ensure};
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
    peers: PeerView,
    scores: scores::Scores,
    score_request: Option<Instant>,
    zones: zones::Zones,
    zone_request: Option<Instant>,
    last_board: Option<Instant>,
    last_roster: Option<Instant>,
    last_snapshot: Instant,
}

impl Remote {
    /// Game startup only. The live connection uses nonblocking I/O.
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
        let socket = UdpSocket::bind(if address.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        socket.connect(address)?;
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let nonce = RandomState::new().hash_one((address, socket.local_addr()?, Instant::now()));
        let hello = Hello {
            nonce,
            identity,
            name: Name::from(name).ok().context("name exceeds 48 bytes")?,
        };
        ensure!(
            !name.is_empty() && name.trim() == name && !name.chars().any(char::is_control),
            "invalid player name"
        );
        let start = Instant::now();
        let mut token = 0;
        let mut welcome = None;
        let mut retry = start;
        let mut buf = [0; MAX_PACKET + 1];
        while start.elapsed() < Duration::from_secs(5) {
            if !running() {
                if token != 0
                    && let Some(p) = encode::bye(token)
                {
                    let _ = socket.send(&p);
                }
                bail!("Connection cancelled");
            }
            let now = Instant::now();
            if now >= retry {
                socket.send(&encode::hello(token, hello).context("invalid connection request")?)?;
                retry = now + Duration::from_millis(150);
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
            let Some(p) = decode(&buf[..n]) else {
                continue;
            };
            match p.kind {
                PacketKind::Reject if p.token == nonce => {
                    if let Some(reason) = p.rejection() {
                        bail!("server declined connection • {reason}");
                    }
                }
                PacketKind::Offer if p.token != 0 && token == 0 => {
                    let Some(offer) = p
                        .offer()
                        .filter(|o| o.nonce == nonce && o.info.identity == identity)
                    else {
                        continue;
                    };
                    token = p.token;
                    welcome = Some((offer.info, Receiver::new(token)));
                    retry = now;
                }
                PacketKind::State | PacketKind::Fragment => {
                    if let Some((info, receiver)) = &mut welcome
                        && let Some(auth) = receiver.accept(map, &p)
                    {
                        socket.set_read_timeout(None)?;
                        socket.set_nonblocking(true)?;
                        let client = Client::new(info.physics, &auth);
                        let (info, receiver) = welcome.context("missing welcome")?;
                        return Ok(Self {
                            socket,
                            token,
                            physics: info.physics,
                            info,
                            change: None,
                            client,
                            receiver,
                            stats: NetworkStats::default(),
                            peers: PeerView::default(),
                            scores: scores::Scores::default(),
                            score_request: None,
                            zones: zones::Zones::default(),
                            zone_request: None,
                            last_board: None,
                            last_roster: None,
                            last_snapshot: Instant::now(),
                        });
                    }
                }
                _ => {}
            }
        }
        bail!("timed out connecting to {address}")
    }
    pub fn stats(&self) -> NetworkStats {
        self.stats
    }
    pub fn peers(&self) -> [Option<Avatar>; PLAYERS] {
        let Some(last) = self.last_roster else {
            return [None; PLAYERS];
        };
        if last.elapsed() > Duration::from_millis(500) {
            return [None; PLAYERS];
        }
        let period = self.physics.rate.dt() * self.physics.rate.ticks(0.05) as f32;
        self.peers.sample(last.elapsed().as_secs_f32() / period)
    }
    /// Only call while the user is looking at the scoreboard. Movement
    /// snapshots and player interpolation have no dependency on this path.
    pub fn request_scores(&mut self) -> Result<()> {
        ensure!(self.token != 0, "disconnected");
        let delay = if self.scores().is_some() { 500 } else { 250 };
        if self
            .score_request
            .is_some_and(|t| t.elapsed() < Duration::from_millis(delay))
        {
            return Ok(());
        }
        let packet = encode::score_request(self.token).context("could not encode score request")?;
        match self.socket.send(&packet) {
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
    /// Fetch just the active course while the overlay is enabled. Keep the
    /// completed copy for this level until another track is requested.
    pub fn request_zones(&mut self, track: u16) -> Result<()> {
        ensure!(self.token != 0, "disconnected");
        if self.change.is_some()
            || !self.info.zones
            || self.zones.current(track).is_some()
            || self
                .zone_request
                .is_some_and(|t| t.elapsed() < Duration::from_millis(200))
        {
            return Ok(());
        }
        let packet = self
            .zones
            .request(self.token, track)
            .context("could not encode zone request")?;
        match self.socket.send(&packet) {
            Ok(_) => self.zone_request = Some(Instant::now()),
            Err(e) if e.kind() == ErrorKind::WouldBlock => self.stats.blocked += 1,
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
    pub fn zones(&self, track: u16) -> &[carve_sim::game::Zone] {
        self.zones.current(track).unwrap_or_default()
    }
    pub fn age(&self) -> Duration {
        self.last_snapshot.elapsed()
    }
    pub fn poll(&mut self, map: &Map) -> Result<Adjust> {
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
            let Some(p) = decode(&buf[..n]).filter(|p| p.token == self.token) else {
                self.stats.invalid += 1;
                continue;
            };
            match p.kind {
                PacketKind::Zones => {
                    if self.zones.receive(&p).is_none() {
                        self.stats.invalid += 1;
                    }
                }
                PacketKind::Scores => match self.scores.receive(&p) {
                    Some(true) => self.last_board = Some(Instant::now()),
                    Some(false) => {}
                    None => self.stats.invalid += 1,
                },
                PacketKind::Peers => {
                    if let Some(peers) = p.peers()
                        && self.peers.receive(peers)
                    {
                        self.last_roster = Some(Instant::now());
                    }
                }
                PacketKind::State | PacketKind::Fragment => {
                    if let Some(state) = self.receiver.accept(map, &p)
                        && let Some(adjust) = self.client.reconcile(map, &state)
                    {
                        self.last_snapshot = Instant::now();
                        self.stats.snapshots += 1;
                        self.stats.corrections += u64::from(!adjust.matched);
                        self.stats.replayed += adjust.replayed as u64;
                        total.offset += adjust.offset;
                        total.cut |= adjust.cut;
                        total.matched &= adjust.matched;
                        total.replayed += adjust.replayed;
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
        }
        ensure!(
            self.change.is_some() || self.age() < Duration::from_secs(10),
            "server timed out"
        );
        Ok(total)
    }
    pub fn step(&mut self, map: &Map, cmd: UserCmd, command: Option<Text>) -> Result<Step> {
        ensure!(self.token != 0, "disconnected");
        if let Some(line) = command {
            ensure!(
                self.client.queue(&line),
                "too many commands awaiting acknowledgment"
            );
        }
        let batch = self.client.predict(map, cmd);
        let packet = encode::inputs(self.token, &batch).context("invalid movement batch")?;
        match self.socket.send(&packet) {
            Ok(_) => self.stats.inputs += 1,
            Err(e) if e.kind() == ErrorKind::WouldBlock => self.stats.blocked += 1,
            Err(e) => return Err(e.into()),
        }
        Ok(self.client.last_step)
    }
    pub fn view(&self) -> View {
        View {
            player: self.client.current.player,
            view_epoch: self.client.current.view_epoch,
            ..self.client.authority
        }
    }
    /// End the session as soon as the last input is sent. The final snapshot
    /// remains readable during potentially slow frame capture and readback.
    pub fn disconnect(&mut self) {
        let token = std::mem::take(&mut self.token);
        if token != 0
            && let Some(p) = encode::bye(token)
        {
            let _ = self.socket.send(&p);
        }
    }
}
impl Drop for Remote {
    fn drop(&mut self) {
        self.disconnect();
    }
}
