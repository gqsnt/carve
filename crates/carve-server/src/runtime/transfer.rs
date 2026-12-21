//! Two-phase map activation. Enter is the first packet sent after receiving
//! Commit. No new cookie, key exchange, login, lease redemption or socket.
use super::*;

impl ServerRuntime {
    pub(super) fn attempt(&self, id: SessionId) -> Option<(u32, u64)> {
        if self.lobby.sessions.contains_key(&id) {
            return Some((0, 0));
        }
        let (i, p) = self.locate(id)?;
        let w = &self.worlds[i];
        Some((w.epoch(), w.game.server.session(p)?.runner.attempt()))
    }

    pub(super) fn navigate(&mut self, id: SessionId, nav: Navigate, now: Instant) -> Result<()> {
        let (j, watch) = match nav {
            Navigate::Channel(key) => return self.request_channel(id, key, now),
            Navigate::World(g) => (self.find(g).context("runner unavailable")?, None),
            Navigate::Watch(s) => {
                let (j, _) = self.locate(s).context("runner unavailable")?;
                (j, Some(s))
            }
        };
        let v = self.viewer(id)?;
        ensure!(
            self.authorize(v, &self.worlds[j], Action::for_target(watch)),
            "runner unavailable"
        );
        if self.lobby.sessions.contains_key(&id) {
            return self.prepare_visitor(v, j, watch, now);
        }
        let (i, p) = self.locate(id).context("not connected")?;
        if i == j {
            if let Some(target) = watch {
                self.worlds[i]
                    .guarded(|w| w.game.server.watch(p, target))
                    .context("runner unavailable")??;
                self.remember(i, p);
            } else {
                self.note(id, format_args!("Already in this world"));
            }
            return Ok(());
        }
        self.prepare(i, p, j, false, watch, now)
    }
    pub(super) fn can_enter(&self, v: Viewer, j: usize, watch: Option<SessionId>) -> bool {
        let w = &self.worlds[j];
        self.authorize(v, w, Action::for_target(watch))
            && !w.evacuating
            && (w.state.active() || watch.is_some() && w.state.is_overtime())
            && watch.is_none_or(|id| {
                w.game
                    .server
                    .lookup(id)
                    .and_then(|p| w.game.server.session(p))
                    .is_some_and(|s| !s.runner.watching())
            })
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
        ensure!(
            !self.worlds[i].quarantined && !self.worlds[j].quarantined,
            "runner unavailable"
        );
        let source = &self.worlds[i].game.server;
        let claim = source.session(p).context("runner unavailable")?.claim;
        source.check_claim(claim, auth::now())?;
        self.worlds[j].game.server.check_claim(claim, auth::now())?;
        let v = self.viewer_at(i, p).context("runner unavailable")?;
        let w = &self.worlds[j];
        let prewarm = auto
            && self
                .channels
                .iter()
                .any(|ch| ch.plan().and_then(|p| p.ready) == Some(w.epoch()));
        ensure!(
            i != j
                && (self.can_enter(v, j, watch) || prewarm && self.authorize(v, w, Action::Play)),
            "runner unavailable"
        );
        ensure!(
            w.population() < usize::from(w.target.capacity),
            "destination full"
        );
        w.game.server.check_admission(
            v.account,
            self.worlds[i]
                .game
                .server
                .session(p)
                .and_then(|s| s.address),
        )?;
        let target = w.epoch();
        let info = w.game.info();
        let src = &self.worlds[i].game;
        let peer = src
            .peers
            .get(p)
            .and_then(Option::as_ref)
            .context("runner disconnected")?;
        if auto {
            let s = src.server.session(p).context("runner missing")?;
            // An explicit camera on an overtime attempt may follow that
            // attempt through a re-promotion. It cannot outlive the runner.
            if s.protected_run() && !s.runner.watching()
                || peer.link.travel.is_some()
                || s.watch_only && src.server.focus(p).is_some_and(Session::protected_run)
            {
                return Ok(());
            }
        }
        ensure!(
            peer.link.travel.is_none_or(|t| t.commit.is_none()),
            "transfer in progress"
        );
        let destination = Destination::allocate(&mut self.serial, target, auto);
        self.worlds[i]
            .guarded(|w| -> Result<()> {
                let src = &mut w.game;
                src.transition(
                    p,
                    Some(WorldTransition {
                        destination,
                        phase: Phase::Prepare,
                        info,
                    }),
                )?;
                let peer = src.peers[p].as_mut().context("runner missing")?;
                peer.link.travel = Some(Travel {
                    attempt: src
                        .server
                        .session(p)
                        .context("runner missing")?
                        .runner
                        .attempt(),
                    target,
                    automatic: auto,
                    watch,
                    started: now,
                    commit: None,
                });
                Ok(())
            })
            .context("source quarantined")?
    }
    fn commit(&mut self, i: usize, p: usize, now: Instant) {
        let game = &self.worlds[i].game;
        let Some(peer) = game.peers[p].as_ref() else {
            return;
        };
        let (Some(mut offer), Some(travel)) = (peer.link.offer, peer.link.travel) else {
            return;
        };
        let Some(s) = game.server.session(p) else {
            return;
        };
        let running = s.protected_run() && !s.runner.watching();
        let ready = peer.link.ready.map(|v| v.ready);
        let target = self.find(travel.target);
        let cancel = target.is_none()
            || travel.attempt != s.runner.attempt()
            || travel.abort(
                now,
                running,
                ready,
                offer.info.has(carve_net::ServerInfo::FASTDL),
            );
        if !cancel {
            if travel.commit.is_some() || ready != Some(true) {
                return;
            }
            if travel.automatic
                && self
                    .channels
                    .iter()
                    .any(|ch| ch.plan().and_then(|p| p.ready) == Some(travel.target))
            {
                return;
            }
            if let Some(j) = target
                && let Some(v) = self.viewer_at(i, p)
                && game.server.check_claim(s.claim, auth::now()).is_ok()
                && self.worlds[j]
                    .game
                    .server
                    .check_claim(s.claim, auth::now())
                    .is_ok()
                && self.can_enter(v, j, travel.watch)
                && self.worlds[j].population() < usize::from(self.worlds[j].target.capacity)
                && self.worlds[j]
                    .game
                    .server
                    .check_admission(v.account, s.address)
                    .is_ok()
            {
                self.worlds[i].guard(|w| {
                    let game = &mut w.game;
                    offer.phase = Phase::Commit;
                    if game.transition(p, Some(offer)).is_ok()
                        && let Some(t) = game.peers[p]
                            .as_mut()
                            .and_then(|peer| peer.link.travel.as_mut())
                    {
                        t.commit = Some(now);
                    }
                });
                return;
            }
        }
        self.worlds[i].guard(|w| {
            let game = &mut w.game;
            if let Some(peer) = &mut game.peers[p] {
                peer.link.travel = None;
            }
            let _ = game.transition(p, None);
            if !cancel && let Some(s) = game.server.session_mut(p) {
                s.notice(format_args!("runner unavailable"))
            }
        });
    }
    pub(super) fn transfers(&mut self, now: Instant) {
        let mut leaves = ArrayVec::<_, { carve_net::MAX_RUNNERS }>::new();
        let mut reads = ArrayVec::<_, 8>::new();
        let mut pending = ArrayVec::<_, { carve_net::MAX_RUNNERS }>::new();
        for (i, w) in self.worlds.iter_mut().enumerate() {
            if w.population() == 0 || w.quarantined {
                continue;
            }
            w.guard(|w| {
                for (p, peer) in w.game.peers.iter_mut().enumerate() {
                    let Some(peer) = peer else {
                        continue;
                    };
                    if peer.link.browse.leaving()
                        && let Some(request) = peer.link.browse.take(false)
                        && let Some(s) = w.game.server.session_mut(p)
                    {
                        // Retire the worker generation even if Leave fails.
                        // A late worker result cannot replace the failure notice.
                        s.browse.renew();
                        s.browse.waiting = false;
                        peer.link.retire_browse();
                        peer.link.navigation = None;
                        leaves.push((i, s.session, request.serial));
                        continue;
                    }
                    if !peer.link.replies.is_empty()
                        && let Some(s) = w.game.server.session_mut(p)
                    {
                        peer.link.flush_browse(&mut s.browse);
                    }
                    if peer.link.replies.is_empty()
                        && !peer.link.browse.is_empty()
                        && now >= peer.link.browse_at
                        && !reads.is_full()
                        && let Some(s) = w.game.server.session(p)
                        && !s.browse.waiting
                        && !peer
                            .link
                            .state
                            .sending(carve_net::reliable::Extension::Browse)
                        && let Some(request) = peer.link.browse.take(s.archive.is_some())
                    {
                        peer.link.browse_at = now + Duration::from_millis(80);
                        reads.push((i, p, request));
                    }
                    if let Some(nav) = peer.link.navigation.take()
                        && let Some(s) = w.game.server.session(p)
                    {
                        w.game
                            .server
                            .upcalls
                            .push_back(Upcall::Travel(s.session, TravelTarget::Route(nav)));
                    }
                    if peer.link.enter.is_some() || peer.link.travel.is_some() {
                        let _ = pending.try_push((i, p, peer.link.enter.take()));
                    }
                }
            });
        }
        for (i, id, serial) in leaves {
            let leave = carve_net::browse::Request {
                serial,
                ask: carve_net::browse::Ask::Leave,
            };
            if !self.worlds[i].quarantined {
                self.browse_request(id, leave, now);
            }
        }
        for (i, p, request) in reads {
            if !self.worlds[i].quarantined
                && let Some(s) = self.worlds[i].game.server.session(p)
            {
                let id = s.session;
                self.browse_request(id, request, now);
            }
        }
        for (i, p, enter) in pending {
            if self.worlds[i].quarantined {
                continue;
            }
            self.commit(i, p, now);
            if let Some(dest) = enter
                && !self.worlds[i].quarantined
                && let Err(e) = self.enter(i, p, dest, now)
            {
                self.worlds[i].guard(|w| {
                    if let Some(&reason) = e.downcast_ref::<carve_net::RejectReason>()
                        && matches!(
                            reason,
                            carve_net::RejectReason::AuthExpired
                                | carve_net::RejectReason::AuthRevoked
                        )
                    {
                        w.game.close_session(&self.net, p, reason);
                    } else {
                        w.game.stay(&self.net, p, dest, e);
                    }
                });
            }
        }
    }
    pub(super) fn enter(
        &mut self,
        i: usize,
        p: usize,
        dest: Destination,
        now: Instant,
    ) -> Result<()> {
        let j = self.find(dest.world_epoch).context("runner unavailable")?;
        ensure!(i != j, "runner unavailable");
        let game = &self.worlds[i].game;
        let peer = game.peers[p].as_ref().context("disconnected")?;
        let travel = peer.link.travel.context("transfer cancelled")?;
        ensure!(
            peer.link
                .offer
                .is_some_and(|o| o.destination == dest && o.phase == Phase::Commit)
                && travel.commit.is_some()
                && travel.target == dest.world_epoch,
            "stale transfer"
        );
        let old = game.server.session(p).context("runner disconnected")?;
        ensure!(old.runner.attempt() == travel.attempt, "new attempt");
        let viewer = self.viewer_at(i, p).context("runner unavailable")?;
        ensure!(
            self.can_enter(viewer, j, travel.watch),
            "runner unavailable"
        );
        let watch_only = !self.worlds[j].state.active()
            || !self.authorize(viewer, &self.worlds[j], Action::Play);
        ensure!(
            !travel.automatic
                || self.worlds[j].state.active() && (!old.protected_run() || old.runner.watching()),
            "active run protected"
        );
        let account = old.runner.id;
        let address = old.address;
        let claim = old.claim;
        let time = auth::now();
        for w in self.worlds.iter().filter(|w| !w.quarantined) {
            w.game.server.check_claim(claim, time)?;
            w.game.server.check_admission(account, address)?;
        }
        let (left, right) = self.worlds.split_at_mut(i.max(j));
        let (src, dst) = if i < j {
            (&mut left[i], &mut right[0])
        } else {
            (&mut right[0], &mut left[j])
        };
        ensure!(!dst.quarantined, "destination quarantined");
        let destination = dst;
        let source_realm = src;
        let src = &mut source_realm.game;
        let source = src.peers[p].as_mut().context("peer")?;
        let prev = src.server.session_mut(p).context("runner")?;
        let session = prev.session;
        ensure!(
            destination.game.server.lookup(session).is_none(),
            "session in destination"
        );
        let provider = prev
            .principal
            .as_ref()
            .map_or("guest", |a| a.provider.as_str());
        // Join runs all fallible admission and spawn work while the original
        // route and runner are still intact. Nothing below needs another slot.
        let slot = destination
            .guarded(|w| -> Result<_> {
                #[cfg(feature = "test-support")]
                assert!(!w.panic_on_join, "transfer fixture");
                let server = &mut w.game.server;
                let slot = server.join_as(account, provider, &prev.runner.name, false)?;
                if let Some(watch) = travel.watch
                    && let Err(e) = server.start_watch(slot, watch)
                    && let Some(s) = server.session_mut(slot)
                {
                    s.runner.notice(format_args!("{e}"))
                }
                Ok(slot)
            })
            .context("destination quarantined during transfer")??;
        let status = destination.status(viewer);
        let dst = &mut destination.game;
        let next = dst.server.session_mut(slot).context("new slot")?;
        let temp = std::mem::replace(&mut next.session, session);
        next.principal = prev.principal.take();
        next.claim = prev.claim;
        next.watch_only = watch_only;
        next.address = prev.address;
        next.chat.level = prev.chat.level;
        next.chat.follow(&mut prev.chat);
        prev.drain_notices();
        next.ordered = prev.ordered.take();
        next.drain_notices();
        dst.server.by_session.remove(&temp);
        dst.server.by_session.insert(session, slot);

        let route = (source.link.invite.addr, source.link.invite.token);
        src.routes.remove(&route);
        let peer = src.peers[p].take().context("source peer")?;
        let mut moved = Peer::new(peer.link.invite, peer.link.holder, now, dst.server.clock());
        moved.link.invite.security.enter_world(dest.serial);
        moved.link.status = peer.link.status.map(|_| status);
        moved.event_counts = peer.event_counts;
        moved.ping_ms = peer.ping_ms;
        moved.credits = peer.credits;
        dst.peers[slot] = Some(Box::new(moved));
        dst.routes.insert(route, slot);
        self.routes.insert(route, j);
        source_realm.guard(|w| w.game.server.leave(p));
        dst.traffic.transfers += 1;
        if destination
            .guarded(|w| w.game.snapshot(&self.net, slot, true, now))
            .is_some()
        {
            self.remember(j, slot);
        }
        self.dirty = true;
        Ok(())
    }
}

impl Endpoint {
    pub(super) fn stay(&mut self, net: &Network, p: usize, dest: Destination, err: anyhow::Error) {
        self.traffic.declined += 1;
        let Some(peer) = self.peers[p].as_mut() else {
            return;
        };
        if let Some(reply) = dest.stay(peer.link.invite.token) {
            protected(
                &net.socket,
                &mut self.traffic,
                peer.link.invite.addr,
                &mut peer.link.invite.security,
                &reply,
            );
        }
        if peer.link.offer.is_some_and(|o| o.destination == dest) {
            peer.link.travel = None;
            let _ = self.transition(p, None);
            if let Some(s) = self.server.session_mut(p) {
                s.notice(format_args!("Transfer cancelled · {err}"));
            }
        }
    }
}
