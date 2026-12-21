use super::*;

use carve_net::RejectReason;
use std::net::IpAddr;

const PENDING_PER_IP: usize = 4;
const MAX_BUCKETS: usize = 512;

// A token costs one interval of saved time. Integer durations preserve
// fractional credit, including when several packets arrive in one poll.
#[cfg_attr(feature = "test-support", derive(Clone, PartialEq, Eq))]
struct Bucket {
    at: Instant,
    credit: Duration,
}
impl Bucket {
    fn full(now: Instant, capacity: Duration) -> Self {
        Self {
            at: now,
            credit: capacity,
        }
    }
    fn refill(&mut self, now: Instant, capacity: Duration) {
        self.credit = capacity.min(
            self.credit
                .saturating_add(now.saturating_duration_since(self.at)),
        );
        self.at = now.max(self.at);
    }
}

#[cfg_attr(feature = "test-support", derive(Clone, PartialEq, Eq))]
pub(super) struct Exchanges {
    global: Bucket,
    offers: Bucket,
    sources: HashMap<IpAddr, Bucket>,
    sweep: Instant,
}
impl Exchanges {
    // Pace automatic rotation separately at most at 50% of the Hub-wide
    // steady-state rate so ordinary player joins keep guaranteed headroom
    // during cold FastDL waves, while capping catch-up bursts after a stall.
    const OFFER_SCALE: u32 = 2;
    const WAVE: Duration = Self::GLOBAL.saturating_mul(4 * Self::OFFER_SCALE);
    fn offer_cost(fastdl: bool) -> Duration {
        // Cold clients authenticate the manifest twice, including the
        // final identity check after staging. Budget for both exchanges.
        let base = if fastdl {
            Self::GLOBAL * 2
        } else {
            Self::GLOBAL
        };
        base * Self::OFFER_SCALE
    }
    pub(super) fn has_offer(&mut self, now: Instant, fastdl: bool) -> bool {
        self.offers.refill(now, Self::WAVE);
        self.offers.credit >= Self::offer_cost(fastdl)
    }
    pub(super) fn offer(&mut self, now: Instant, fastdl: bool) -> bool {
        let cost = Self::offer_cost(fastdl);
        self.offers.refill(now, Self::WAVE);
        if self.offers.credit < cost {
            return false;
        }
        self.offers.credit -= cost;
        true
    }
    const GLOBAL: Duration = Duration::from_millis(8);
    const SOURCE: Duration = Duration::from_millis(125);
    const BURST: Duration = Self::GLOBAL.saturating_mul(32);
    const SOURCE_BURST: Duration = Self::SOURCE.saturating_mul(12);
    pub(super) fn new(now: Instant) -> Self {
        Self {
            global: Bucket::full(now, Self::BURST),
            offers: Bucket::full(now, Self::WAVE),
            sources: HashMap::new(),
            sweep: now + seconds(1),
        }
    }
    fn take(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.global.refill(now, Self::BURST);
        if self.global.credit < Self::GLOBAL {
            return false;
        }
        if now >= self.sweep {
            self.sources
                .retain(|_, bucket| now.saturating_duration_since(bucket.at) < Self::SOURCE_BURST);
            self.sweep = now + seconds(1);
        }
        if self.sources.len() >= MAX_BUCKETS && !self.sources.contains_key(&ip) {
            return false;
        }
        let source = self
            .sources
            .entry(ip)
            .or_insert_with(|| Bucket::full(now, Self::SOURCE_BURST));
        source.refill(now, Self::SOURCE_BURST);
        if source.credit < Self::SOURCE {
            return false;
        }
        source.credit -= Self::SOURCE;
        self.global.credit -= Self::GLOBAL;
        true
    }
}

impl Realm {
    /// Resolve a manifest request only through this session's own pending
    /// transfer. A map name, CRC or guessed epoch confers no authority.
    fn preview(&self, session: SessionId, serial: u32) -> Option<Travel> {
        let p = self.game.server.lookup(session)?;
        let peer = self.game.peers.get(p)?.as_ref()?;
        if self.quarantined {
            return None;
        }
        peer.link.preview(serial)
    }
}

impl ServerRuntime {
    fn reentry(&self, route: auth::ResumeRoute, grant: Grant) -> Option<usize> {
        if grant.epoch == 0 {
            let visitor = self.lobby.sessions.get(&route.session)?;
            let t = visitor.link.preview(route.preview)?;
            let j = self.find(t.target)?;
            let v = self.viewer(route.session).ok()?;
            return self.can_enter(v, j, t.watch).then_some(j);
        }
        let i = self.find(grant.epoch)?;
        let w = &self.worlds[i];
        if route.preview != 0 {
            let travel = w.preview(route.session, route.preview)?;
            let j = self.find(travel.target)?;
            let target = &self.worlds[j];
            let v = Viewer::new(route.session, grant.account, &w.game.server);
            return (!target.evacuating
                && self.authorize(v, target, Action::for_target(travel.watch)))
            .then_some(j);
        }
        if matches!(w.state, Lifecycle::Preparing | Lifecycle::Despawned) || w.evacuating {
            return None;
        }
        let server = &self.worlds[self.head(self.landing)?].game.server;
        let v = Viewer::new(route.session, grant.account, server);
        let watch = grant.watch.filter(|id| w.game.server.lookup(*id).is_some());
        self.authorize(v, w, Action::for_target(watch)).then_some(i)
    }
    fn prove(&mut self, addr: SocketAddr, verified: auth::Verified, now: Instant) -> Option<()> {
        let ip = addr.ip().to_canonical();
        let mut total = 0;
        let mut from_ip = 0;
        // Pending tables belong to worlds. The socket, IP budgets and
        // total capacity are shared. At most 32 constant-time lookups.
        for w in &mut self.worlds {
            let game = &mut w.game;
            game.pending.expire(now);
            if let Some(old) = game.pending.offered(addr, now) {
                if old.verified == verified && !w.quarantined {
                    transmit(&self.net.socket, &mut game.traffic, addr, &old.response);
                } else {
                    game.reject(
                        &self.net,
                        addr,
                        verified.hello.nonce,
                        RejectReason::RateLimited,
                    );
                }
                return Some(());
            }
            total += game.pending.len();
            from_ip += game.pending.count_for(ip);
        }
        let nonce = verified.hello.nonce;
        if total >= self.config().capacity.max(64)
            || from_ip >= PENDING_PER_IP
            || !self.exchanges.take(ip, now)
        {
            let j = self.gravity()?;
            self.worlds[j]
                .game
                .reject(&self.net, addr, nonce, RejectReason::RateLimited);
            return Some(());
        }
        // Resume route verification is itself public-key work. A cached
        // Prove above never verifies another signature or consumes tokens.
        let mut destination = None;
        if let Some(route) = verified.route {
            if let Some(&grant) = self.grants.get(&route.session)
                && route.valid(grant.holder)
            {
                if let Some(i) = self.find(grant.epoch)
                    && let Err(reason) = self.worlds[i]
                        .game
                        .server
                        .check_claim(grant.claim, auth::now())
                {
                    self.worlds[i].game.reject(&self.net, addr, nonce, reason);
                    return Some(());
                }
                if now < grant.expires {
                    destination = self.reentry(route, grant);
                }
            }
            if destination.is_none() && route.preview != 0 {
                let j = self.gravity()?;
                self.worlds[j]
                    .game
                    .reject(&self.net, addr, nonce, RejectReason::InvalidSession);
                return Some(());
            }
        }
        let i = destination.or_else(|| self.gravity())?;
        let w = &mut self.worlds[i];
        let accepted = w.guarded(|w| w.game.invite(&self.net, addr, verified, now))?;
        if let Some(p) = w.game.pending.offered(addr, now) {
            self.routes.insert((addr, p.token), i);
        }
        accepted
    }

    fn receive(&mut self, addr: SocketAddr, bytes: &[u8], now: Instant) -> Option<()> {
        if let Some(reply) = carve_net::upgrade_reply_for(bytes, self.config().min_version) {
            transmit(&self.net.socket, &mut self.traffic, addr, &reply);
            return Some(());
        }
        if let Some(p) = decode(bytes) {
            match p.kind {
                PacketKind::Query => {
                    let version = p.query_version()?;
                    let info = self.info()?;
                    let response = encode::info_at(p.token, info, version)?;
                    transmit(&self.net.socket, &mut self.traffic, addr, &response);
                    self.traffic.queries += 1;
                    return Some(());
                }
                PacketKind::Hello if p.token == 0 => {
                    let reply = self.gate.cookie(addr, p.hello()?, auth::now())?;
                    transmit(&self.net.socket, &mut self.traffic, addr, &reply);
                    return Some(());
                }
                PacketKind::Prove => {
                    let verified = self.gate.validate(addr, &p, auth::now())?;
                    return self.prove(addr, verified, now);
                }
                _ => return None,
            }
        }
        // The steady path uses two hash lookups, independent of world count.
        let token = auth::Session::routing(bytes)?;
        let Some(&i) = self.routes.get(&(addr, token)) else {
            return self.receive_lobby((addr, token), bytes, now);
        };
        let w = self.worlds.get_mut(i)?;
        if let Some(slot) = w.game.peer(addr, token) {
            return w.guarded(|w| {
                w.game.traffic.received += 1;
                w.game.handle(&self.net, slot, bytes, now)
            })?;
        }
        let pending = w.game.pending.lookup(addr, token)?;
        w.game.pending.offered(addr, now)?;
        let fleet = self.rotation.storage.clone();
        self.dispatch(i, addr, token, now, |net, game, check| {
            game.traffic.received += 1;
            game.join(net, pending, bytes, now, check, fleet.as_ref())
        })
    }

    fn dispatch(
        &mut self,
        i: usize,
        addr: SocketAddr,
        token: u64,
        now: Instant,
        action: impl FnOnce(&Network, &mut Endpoint, &mut AdmissionFilter) -> Option<()>,
    ) -> Option<()> {
        let max = self.config().capacity;
        let public = self.worlds[i].target.public()
            && self.worlds[i].state.active()
            && matches!(self.worlds[i].reservation.slot, Slot::Head(_))
            && (self.head(self.landing) == Some(i)
                || self.config().gravity == Gravity::MostPopulated);
        let (left, rest) = self.worlds.split_at_mut(i);
        let (target, right) = rest.split_first_mut()?;
        let old = target.game.traffic.joined;
        let mut accepted = None;
        let mut watch = None;
        let mut replacing_visitor = None;
        target.guard(|w| {
            let policy = &w.target;
            let mut check = |server: &World,
                             account: AccountId,
                             prior: Option<SessionId>,
                             action: Admission,
                             name: &str|
             -> Result<()> {
                let v = Viewer::new(prior.unwrap_or_default(), account, server);
                let grant = prior
                    .and_then(|id| self.grants.get(&id))
                    .filter(|g| g.account == account && now < g.expires);
                if let Admission::Catalog(serial) = action
                    && serial != 0
                {
                    let source = grant.and_then(|g| {
                        left.iter()
                            .chain(right.iter())
                            .find(|s| s.epoch() == g.epoch)
                    });
                    let travel = source
                        .and_then(|s| s.preview(v.id, serial))
                        .or_else(|| {
                            grant
                                .filter(|g| g.epoch == 0)
                                .and_then(|_| self.lobby.sessions.get(&v.id))?
                                .link
                                .preview(serial)
                        })
                        .context("runner unavailable")?;
                    ensure!(
                        travel.target == server.world_epoch
                            && !w.evacuating
                            && w.reservation.slot.authorize(
                                policy,
                                v,
                                Action::for_target(travel.watch)
                            ),
                        "runner unavailable"
                    );
                    return Ok(());
                }
                let grant = grant.filter(|g| g.epoch == server.world_epoch);
                // Admission can finish well after Prove. Require the exact
                // restored session for *every* non-public offer.
                ensure!(
                    (public || grant.is_some())
                        && !w.evacuating
                        && !matches!(w.state, Lifecycle::Preparing | Lifecycle::Despawned),
                    "runner unavailable"
                );
                watch = grant
                    .and_then(|g| g.watch)
                    .filter(|id| server.lookup(*id).is_some());
                ensure!(
                    w.reservation
                        .slot
                        .authorize(policy, v, Action::for_target(watch)),
                    "runner unavailable"
                );
                let Admission::Join { existing } = action else {
                    return Ok(());
                };
                let key = carve_net::chat::name_key(name)?;
                for (&id, visitor) in &self.lobby.sessions {
                    if Some(id) == prior {
                        ensure!(
                            visitor.account == account
                                && visitor.link.invite.verified.hello.name.as_str() == name,
                            RejectReason::InvalidSession
                        );
                        replacing_visitor = Some(id);
                        continue;
                    }
                    ensure!(visitor.key != key, "Name in use in Hub Lobby");
                    ensure!(
                        visitor.account != account,
                        "Account already connected to Hub"
                    );
                }
                let mut total = server.online() + self.lobby.sessions.len();
                let mut replacing = existing || replacing_visitor.is_some();
                for other in left.iter().chain(right.iter()).filter(|w| !w.quarantined) {
                    let s = &other.game.server;
                    total += other.population();
                    s.check_admission(account, Some(addr.ip()))?;
                    if let Some(slot) = prior.and_then(|id| s.lookup(id)) {
                        // Fallback after revocation is a signed reconnection.
                        // Leave the prior slot intact until the new join works.
                        ensure!(
                            public
                                && s.session(slot).is_some_and(
                                    |p| p.runner.id == account && p.runner.name == name
                                ),
                            "session already active in another world"
                        );
                        replacing = true;
                    }
                    ensure!(
                        !s.slots
                            .iter()
                            .flatten()
                            .any(|p| Some(p.session) != prior && p.chat.key == key),
                        "name in use in another world"
                    );
                    ensure!(
                        account.unranked()
                            || !s
                                .slots
                                .iter()
                                .flatten()
                                .any(|p| Some(p.session) != prior && p.runner.id == account),
                        "account already connected to Hub"
                    );
                }
                ensure!(total < max || replacing, RejectReason::ServerFull);
                Ok(())
            };
            accepted = action(&self.net, &mut w.game, &mut check);
        });
        if target.quarantined {
            return None;
        }
        if let Some(v) = target.game.lobby_login.take() {
            self.admit_visitor(watch::next_session(), v, now);
            self.traffic.joined += 1;
            return accepted;
        }
        if target.game.traffic.joined != old {
            let p = target.game.peer(addr, token)?;
            let id = target.game.server.session(p)?.session;
            // Finish destination setup before dropping the old session.
            if let Some(session) = watch {
                target.guarded(|w| {
                    let _ = w.game.server.watch(p, session);
                })?;
            }
            if replacing_visitor == Some(id) {
                self.lobby.remove(id);
            }
            for other in left.iter_mut().chain(right.iter_mut()) {
                if !other.quarantined
                    && let Some(slot) = other.game.server.lookup(id)
                {
                    other.guard(|w| w.game.leave(slot));
                }
            }
            let can_play = self.authorize(self.viewer_at(i, p)?, &self.worlds[i], Action::Play);
            self.worlds[i].game.server.session_mut(p)?.watch_only = !can_play;
            self.remember(i, p);
            self.dirty = true;
        }
        accepted
    }
    pub fn poll(&mut self) -> io::Result<()> {
        self.drain_until(Instant::now(), Instant::now() + Duration::from_millis(2))
    }
    pub(super) fn drain_until(&mut self, now: Instant, until: Instant) -> io::Result<()> {
        if self.stopped {
            return Err(io::Error::other("Hub stopped"));
        }
        let start = Instant::now();
        let admissions = start + until.saturating_duration_since(start) / 2;
        // Visit worlds round-robin. One world with slow sign-ins must not
        // consume the entire receive window.
        let worlds = self.worlds.len();
        for _ in 0..worlds {
            let i = self.poll_start % worlds;
            self.poll_start = i + 1;
            for _ in 0..self.worlds[i].game.pending.len() {
                if Instant::now() >= admissions {
                    break;
                }
                if let Some((j, addr)) = self.worlds[i].game.pending.next()
                    && let Some(token) = self.worlds[i].game.pending.get(j).map(|p| p.token)
                {
                    self.dispatch(i, addr, token, now, |net, game, check| {
                        game.complete_login(net, j, now, check)
                    });
                }
            }
            if Instant::now() >= admissions {
                break;
            }
        }
        let mut bytes = [0u8; MAX_PACKET + 1];
        for _ in 0..self.config().capacity.max(32) * 8 {
            if Instant::now() >= until {
                self.traffic.deadline_yields += 1;
                return Ok(());
            }
            match self.net.socket.recv_from(&mut bytes) {
                Ok((n, addr)) => {
                    self.traffic.received += 1;
                    if self.receive(addr, &bytes[..n], now).is_none() {
                        self.traffic.invalid += 1;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(());
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::Interrupted
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionRefused
                    ) =>
                {
                    continue;
                }
                #[cfg(windows)]
                Err(e) if e.raw_os_error() == Some(10040) => continue,
                Err(e) => return Err(e),
            }
        }
        self.traffic.drain_yields += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
