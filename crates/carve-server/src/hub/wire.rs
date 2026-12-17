use super::*;
use access::Policy;

impl Realm {
    /// Resolve a manifest request only through this session's own pending
    /// transfer. A map name, CRC or guessed epoch confers no authority.
    fn preview(&self, session: SessionId, serial: u32) -> Option<Travel> {
        let p = self.game.server.lookup(session)?;
        let peer = self.game.peers.get(p)?.as_ref()?;
        let offer = peer.offer?;
        let travel = peer.travel?;
        (!self.quarantined
            && offer.phase == Phase::Prepare
            && offer.destination.serial == serial
            && offer.destination.world_epoch == travel.target)
            .then_some(travel)
    }
}

impl Hub {
    fn reentry(&self, route: auth::ResumeRoute, now: Instant) -> Option<usize> {
        let grant = self.grants.get(&route.session)?;
        if now >= grant.expires || !route.valid(grant.holder) {
            return None;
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
    fn receive(&mut self, addr: SocketAddr, bytes: &[u8], now: Instant) -> Option<()> {
        if let Some(reply) = carve_net::upgrade_reply(bytes) {
            transmit(&self.socket, &mut self.traffic, addr, &reply);
            return Some(());
        }
        if let Some(p) = decode(bytes) {
            match p.kind {
                PacketKind::Query if p.is_query() => {
                    let i = self.gravity()?;
                    let mut info = self.worlds[i].game.info();
                    // Discovery reports the whole Hub. Keep the per-world
                    // capacity in signed offers and destination rows.
                    info.capacity = self.config().capacity as u16;
                    info.players = self.public_population().min(self.config().capacity) as u16;
                    let response = encode::info(p.token, info)?;
                    transmit(&self.socket, &mut self.traffic, addr, &response);
                    self.traffic.queries += 1;
                    return Some(());
                }
                PacketKind::Query | PacketKind::Hello => {
                    // Ignore client-declared map identity. Hello gets a
                    // stateless cookie at a public destination only.
                    let i = self.gravity()?;
                    return self.worlds[i].game.handle(addr, bytes, now);
                }
                PacketKind::Prove => {
                    let verified = self.gate.validate(addr, &p, auth::now())?;
                    let route = verified.route.and_then(|r| self.reentry(r, now));
                    if route.is_none() && verified.route.is_some_and(|r| r.preview != 0) {
                        let j = self.gravity()?;
                        self.worlds[j].game.reject(
                            addr,
                            verified.hello.nonce,
                            "runner unavailable",
                        );
                        return Some(());
                    }
                    let i = route.or_else(|| self.gravity())?;
                    let w = &mut self.worlds[i];
                    let old = w.game.pending.offered(addr, now).map(|p| p.token);
                    let mut accepted = None;
                    w.guard(|w| accepted = w.game.invite(addr, verified, now));
                    if let Some(token) = old {
                        self.routes.remove(&(addr, token));
                    }
                    if let Some(p) = w.game.pending.offered(addr, now) {
                        self.routes.insert((addr, p.token), i);
                    }
                    return accepted;
                }
                _ => return None,
            }
        }
        // The steady path uses two hash lookups, independent of world count.
        let token = auth::Session::routing(bytes)?;
        let &i = self.routes.get(&(addr, token))?;
        let w = self.worlds.get_mut(i)?;
        if w.game.peer(addr, token).is_some() {
            let mut accepted = None;
            w.guard(|w| {
                w.game.traffic.received += 1;
                accepted = w.game.handle(addr, bytes, now);
            });
            return accepted;
        }
        let pending = w.game.pending.lookup(addr, token)?;
        w.game.pending.offered(addr, now)?;
        let fleet = self.rotation.storage.clone();
        self.dispatch(i, addr, token, now, |game, check| {
            game.traffic.received += 1;
            game.join(pending, bytes, now, check, fleet.as_ref())
        })
    }

    fn dispatch(
        &mut self,
        i: usize,
        addr: SocketAddr,
        token: u64,
        now: Instant,
        action: impl FnOnce(&mut Dedicated, &mut AdmissionFilter) -> Option<()>,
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
        target.guard(|w| {
            let policy = Policy {
                spec: &w.target,
                owner: w.reservation.owner,
                invited: Some(&w.invited),
                parties: &self.parties,
                grants: &self.grants,
            };
            let mut check = |server: &MapWorld,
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
                        .context("runner unavailable")?;
                    ensure!(
                        travel.target == server.world_epoch
                            && !w.evacuating
                            && policy.authorize(v, Action::for_target(travel.watch)),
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
                    policy.authorize(v, Action::for_target(watch)),
                    "runner unavailable"
                );
                let Admission::Join { existing } = action else {
                    return Ok(());
                };
                let key = carve_net::chat::name_key(name)?;
                let mut total = server.online();
                let mut replacing = existing;
                for other in left.iter().chain(right.iter()) {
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
                ensure!(total < max || replacing, "Hub full");
                Ok(())
            };
            accepted = action(&mut w.game, &mut check);
        });
        if target.game.traffic.joined != old {
            let p = target.game.peer(addr, token)?;
            let id = target.game.server.session(p)?.session;
            for other in left.iter_mut().chain(right.iter_mut()) {
                if let Some(slot) = other.game.server.lookup(id) {
                    other.game.leave(slot);
                }
            }
            if let Some(session) = watch {
                let _ = target.game.server.watch(p, session);
            }
            let can_play = self.authorize(self.viewer_at(i, p)?, &self.worlds[i], Action::Play);
            self.worlds[i].game.server.session_mut(p)?.watch_only = !can_play;
            self.remember(i, p);
            self.dirty = true;
        }
        accepted
    }
    #[cfg(test)]
    pub(super) fn poll(&mut self, now: Instant) -> io::Result<()> {
        self.drain_until(now, Instant::now() + Duration::from_millis(2))
    }
    pub(super) fn drain_until(&mut self, now: Instant, until: Instant) -> io::Result<()> {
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
                    self.dispatch(i, addr, token, now, |game, check| {
                        game.complete_login(j, now, check)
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
            match self.socket.recv_from(&mut bytes) {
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
