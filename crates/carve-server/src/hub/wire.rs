use super::*;

impl Hub {
    fn route(&self, addr: SocketAddr, bytes: &[u8]) -> Option<usize> {
        if let Some(p) = decode(bytes) {
            match p.kind {
                PacketKind::Query => return self.featured(),
                PacketKind::Hello => {
                    return p
                        .hello()
                        .and_then(|h| {
                            self.worlds
                                .iter()
                                .position(|w| w.game.info.identity == h.identity)
                        })
                        .or_else(|| self.featured());
                }
                PacketKind::Prove => {
                    let time = auth::now();
                    return self
                        .worlds
                        .iter()
                        .position(|w| w.game.gate.validate(addr, &p, time).is_some());
                }
                _ => {}
            }
        }
        let token = auth::Session::routing(bytes)?;
        self.worlds
            .iter()
            .position(|w| w.game.peer(addr, token).is_some())
            .or_else(|| {
                self.worlds.iter().position(|w| {
                    w.game
                        .pending
                        .iter()
                        .any(|p| p.token == token && p.addr == addr)
                })
            })
    }
    fn receive(&mut self, addr: SocketAddr, bytes: &[u8], now: Instant) -> Option<()> {
        if let Some(reply) = carve_net::upgrade_reply(bytes) {
            transmit(&self.socket, &mut self.traffic, addr, &reply);
            return Some(());
        }
        let i = self.route(addr, bytes)?;
        if let Some(p) = decode(bytes)
            && p.is_query()
        {
            let mut info = self.worlds[i].game.info();
            info.players = self.population().min(self.config().capacity) as u16;
            let response = encode::info(p.token, info)?;
            transmit(&self.socket, &mut self.traffic, addr, &response);
            self.traffic.queries += 1;
            return Some(());
        }
        self.dispatch(i, addr, now, |game, check| {
            game.traffic.received += 1;
            game.handle_check(addr, bytes, now, check)
        })
    }

    fn dispatch(
        &mut self,
        i: usize,
        addr: SocketAddr,
        now: Instant,
        action: impl FnOnce(&mut Dedicated, &mut AdmissionFilter) -> Option<()>,
    ) -> Option<()> {
        let max = self.config().capacity;
        let (left, rest) = self.worlds.split_at_mut(i);
        let (target, right) = rest.split_first_mut()?;
        let epoch = target.epoch();
        let kind = target.state;
        let info = target.game.info();
        let old = target.game.traffic;
        let mut from = None;
        let mut check = |account: carve_db::AccountId,
                         prior: Option<SessionId>,
                         existing: bool,
                         name: &str|
         -> Result<()> {
            let key = carve_net::chat::name_key(name)?;
            let mut total = usize::from(info.players);
            ensure!(kind.role().is_some(), "world is still preparing");
            for w in left.iter_mut().chain(right.iter_mut()) {
                total += w.population();
                w.game.server.check_admission(account, Some(addr.ip()))?;
                ensure!(
                    !w.game
                        .server
                        .slots
                        .iter()
                        .flatten()
                        .any(|s| Some(s.session) != prior && s.chat.key == key),
                    "name in use in another world"
                );
                if let Some(s) = prior
                    && let Some(slot) = w.game.server.lookup(s)
                {
                    let peer = w.game.peers[slot].as_ref().context("stale session")?;
                    let travel = peer.travel.context("request a world transfer first")?;
                    ensure!(
                        travel.target == epoch && travel.commit.is_some(),
                        "transfer has not committed"
                    );
                    let session = w.game.server.session(slot).context("runner disconnected")?;
                    ensure!(session.runner.id == account, "different account");
                    ensure!(
                        !travel.automatic || !session.protected_run(),
                        "active run protected"
                    );
                    from = Some((w.epoch(), slot, s, travel));
                } else if !account.unranked() {
                    ensure!(
                        !w.game
                            .server
                            .slots
                            .iter()
                            .flatten()
                            .any(|s| s.runner.id == account),
                        "account already connected to Hub"
                    )
                }
            }
            ensure!(total < max || from.is_some() || existing, "Hub full");
            ensure!(
                !matches!(kind, Lifecycle::Draining { .. }) || prior.is_some(),
                "world is draining"
            );
            Ok(())
        };
        let mut accepted = false;
        target.guard(|w| {
            accepted = action(&mut w.game, &mut check).is_some();
        });
        if target.game.traffic.joined != old.joined {
            self.dirty = true;
            if let Some((origin, old_slot, session, travel)) = from
                && let Some(slot) = target.game.server.lookup(session)
            {
                if let Some(source) = left
                    .iter_mut()
                    .chain(right.iter_mut())
                    .find(|w| w.epoch() == origin)
                {
                    if let Some(prev) = source.game.server.session_mut(old_slot)
                        && let Some(next) = target.game.server.session_mut(slot)
                    {
                        next.chat.follow(&mut prev.chat);
                    }
                    source.game.leave(old_slot);
                }
                if let Some(watch) = travel.watch
                    && let Err(e) = target.game.server.watch(slot, watch)
                    && let Some(s) = target.game.server.session_mut(slot)
                {
                    s.runner.notice(format_args!("{e}"))
                }
                let elapsed = now.saturating_duration_since(travel.commit.unwrap_or(now));
                println!(
                    "Transferred #{session}  {origin} → {epoch}  {:.3} ms after commit",
                    elapsed.as_secs_f64() * 1000.
                );
            }
        }
        accepted.then_some(())
    }
    pub(super) fn poll(&mut self, now: Instant) -> io::Result<()> {
        for i in 0..self.worlds.len() {
            for j in (0..self.worlds[i].game.pending.len()).rev() {
                let invite = &self.worlds[i].game.pending[j];
                if invite.login.is_some() {
                    self.dispatch(i, invite.addr, now, |game, check| {
                        game.complete_login(j, now, check)
                    });
                }
            }
        }
        let mut bytes = [0u8; MAX_PACKET + 1];
        for _ in 0..self.config().capacity.max(32) * 8 {
            match self.socket.recv_from(&mut bytes) {
                Ok((n, addr)) => {
                    self.traffic.received += 1;
                    if self.receive(addr, &bytes[..n], now).is_none() {
                        self.traffic.invalid += 1;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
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
        Ok(())
    }
    pub(super) fn navigate(&mut self, id: SessionId, nav: Navigate, now: Instant) -> Result<()> {
        let (i, p) = self.locate(id).context("not connected")?;
        let (j, watch) = match nav {
            Navigate::Invite(_) | Navigate::Report(_) | Navigate::Record(_) => {
                anyhow::bail!("navigation must be resolved at origin")
            }
            Navigate::World(g) => (self.find(g).context("world unavailable")?, None),
            Navigate::Watch(s) | Navigate::Join(s) => {
                let (j, _) = self.locate(s).context("runner unavailable")?;
                (j, matches!(nav, Navigate::Watch(_)).then_some(s))
            }
        };
        if j == i {
            if let Some(s) = watch {
                self.worlds[i].game.server.watch(p, s)?
            } else {
                self.note(id, format_args!("Already in this world"))
            }
            return Ok(());
        }
        ensure!(
            matches!(
                self.worlds[j].state,
                Lifecycle::Overtime | Lifecycle::Featured { .. } | Lifecycle::Rally { .. }
            ),
            "world closed"
        );
        self.prepare(i, p, j, false, watch, now)
    }
    pub(super) fn prepare(
        &mut self,
        i: usize,
        p: usize,
        j: usize,
        auto: bool,
        watch: Option<SessionId>,
        now: Instant,
    ) -> Result<()> {
        let target = self.worlds[j].epoch();
        let info = self.worlds[j].game.info();
        let src = &mut self.worlds[i].game;
        let peer = src
            .peers
            .get(p)
            .and_then(Option::as_ref)
            .context("runner disconnected")?;
        if auto {
            let s = src.server.session(p).context("runner missing")?;
            if s.protected_run() || s.runner.watching() || peer.travel.is_some() {
                return Ok(());
            }
        }
        ensure!(
            peer.travel.is_none_or(|t| t.commit.is_none()),
            "transfer in progress"
        );
        self.serial = self.serial.wrapping_add(1).max(1);
        let destination = Destination {
            serial: self.serial,
            world_epoch: target,
        };
        src.transition(
            p,
            Some(WorldTransition {
                destination,
                phase: Phase::Prepare,
                info,
            }),
        )?;
        let peer = src.peers[p].as_mut().context("runner missing")?;
        peer.travel = Some(Travel {
            target,
            automatic: auto,
            watch,
            started: now,
            commit: None,
        });
        Ok(())
    }
    pub(super) fn transfers(&mut self, now: Instant) {
        let mut destinations = ArrayVec::<_, { world::WORLDS }>::new();
        for w in &self.worlds {
            if !w.quarantined {
                destinations.push((w.epoch(), w.state))
            }
        }
        for w in &mut self.worlds {
            let g = &mut w.game;
            if g.server.online() == 0 {
                continue;
            }
            for p in 0..g.peers.len() {
                let Some(peer) = g.peers[p].as_mut() else {
                    continue;
                };
                let Some(s) = g.server.session(p) else {
                    continue;
                };
                if let Some(nav) = peer.navigation.take() {
                    self.commands.push_back(Request {
                        from: s.session,
                        action: Action::Travel(nav),
                    })
                }
                let (Some(mut offer), Some(travel)) = (peer.offer, peer.travel) else {
                    continue;
                };
                let to = destinations
                    .iter()
                    .find(|(id, _)| *id == travel.target)
                    .map(|p| p.1);
                let running = s.protected_run();
                let ready = peer.ready.map(|v| v.ready);
                if to.is_none() || travel.abort(now, running, ready) {
                    peer.travel = None;
                    let _ = g.transition(p, None);
                    continue;
                }
                if travel.commit.is_some()
                    || ready != Some(true)
                    || travel.automatic && !to.is_some_and(Lifecycle::featured)
                {
                    continue;
                }
                offer.phase = Phase::Commit;
                if g.transition(p, Some(offer)).is_ok()
                    && let Some(t) = g.peers[p].as_mut().and_then(|p| p.travel.as_mut())
                {
                    t.commit = Some(now)
                }
            }
        }
    }
}
