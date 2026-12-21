use super::*;

impl ServerRuntime {
    pub(super) fn detach(&mut self, i: usize, successor: Option<u32>, now: Instant) -> Result<()> {
        self.detach_with_voters(i, successor, now, None)
    }
    pub(super) fn detach_with_voters(
        &mut self,
        i: usize,
        successor: Option<u32>,
        now: Instant,
        rtv_voters: Option<HashSet<carve_db::AccountId>>,
    ) -> Result<()> {
        let w = &mut self.worlds[i];
        w.state.enter_overtime(now)?;
        w.successor = successor;
        // Snapshot the exact set of (account, attempt) pairs eligible for the
        // initial post-rotation transfer wave at promotion time so paced wave
        // timing never auto-kicks a runner who starts or finishes a new attempt
        // after the map entered overtime.
        let movers: HashMap<_, _> = if successor.is_some() {
            (0..w.game.peers.len())
                .filter_map(|p| {
                    let s = w.game.server.session(p)?;
                    if s.runner.watching() {
                        return Some((s.runner.id, s.runner.attempt()));
                    }
                    if s.protected_run() {
                        return None;
                    }
                    if let Some(voters) = &rtv_voters
                        && !voters.contains(&s.runner.id)
                    {
                        return None;
                    }
                    Some((s.runner.id, s.runner.attempt()))
                })
                .collect()
        } else {
            HashMap::new()
        };
        if !movers.is_empty() {
            w.initial_movers = Some(movers);
            w.idle_cursor = Some(0);
        } else {
            w.initial_movers = None;
        }
        w.guard(|w| {
            w.game.server.host.set_control(Control::Locked);
            w.game.server.host.set_overtime(true);
        });
        self.dirty = true;
        Ok(())
    }
    fn protected(&self, epoch: u32) -> bool {
        self.channels
            .iter()
            .any(|ch| ch.planned.as_ref().and_then(|p| p.ready) == Some(epoch))
    }
    pub(super) fn reclaim(&mut self, slot: Slot, now: Instant) -> Result<bool> {
        let cold = self.worlds.iter().position(|w| {
            w.reservation.slot == slot
                && w.state.is_draining()
                && w.population() == 0
                && !self.protected(w.epoch())
                && !self
                    .grants
                    .values()
                    .any(|g| g.epoch == w.epoch() && g.expires > now)
        });
        if let Some(i) = cold {
            self.despawn(i, now)?;
        }
        Ok(cold.is_some())
    }
    pub(super) fn despawn(&mut self, i: usize, now: Instant) -> Result<()> {
        let mut dead = self.worlds.swap_remove(i);
        let epoch = dead.epoch();
        let moved = self.worlds.len();
        self.routes.retain(|_, j| {
            if *j == i {
                return false;
            }
            if *j == moved {
                *j = i;
            }
            true
        });
        self.grants.retain(|_, g| g.epoch != epoch);
        if let Some(ch) = self.channels.iter().position(|ch| ch.head == Some(epoch)) {
            self.channels[ch].head = None;
            // A surviving compatible former head can take over immediately.
            // Never promote an unrelated public, private or staff world.
            if dead.quarantined
                && let Some(j) = self.worlds.iter().position(|w| {
                    !w.quarantined
                        && w.target.id == dead.target.id
                        && w.reservation.slot == Slot::Tail
                        && !matches!(w.state, Lifecycle::Preparing | Lifecycle::Despawned)
                })
            {
                dead.reservation.slot = Slot::Tail;
                self.promote(ch, j, now)?;
            }
        }
        if dead.quarantined {
            self.quarantined_total += 1;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| dead.game.close(&self.net)));
        self.traffic.include_world(dead.game.traffic);
        println!("Despawned  {} generation {epoch}", dead.name());
        self.retire(dead.reservation, move || {
            if let Err(e) = dead.game.server.flush_records() {
                eprintln!("retirement  {e}");
            }
            drop(dead.game);
        })?;
        self.dirty = true;
        Ok(())
    }
    fn maintain(&mut self, now: Instant) {
        self.housekeeping = now + seconds(1);
        let away = seconds(self.config().afk_seconds);
        let wall = auth::now();
        for w in &mut self.worlds {
            w.guard(|w| {
                w.game.pending.expire(now);
                if w.population() == 0 {
                    // Inactive destinations never simulate. Keep policy snapshots
                    // current even when the last player left the landing channel.
                    if let Err(e) = w.game.server.drain_idle() {
                        eprintln!("idle storage  {e}");
                    }
                    return;
                }
                for (p, peer) in w.game.peers.iter().enumerate() {
                    let Some(peer) = peer else { continue };
                    let Some(s) = w.game.server.session(p) else {
                        continue;
                    };
                    if let Some(g) = self.grants.get_mut(&s.session) {
                        g.expires = Grant::deadline(peer.link.last, g.claim, now, wall);
                        g.watch = s.target().map(|t| t.session);
                    }
                    if now.saturating_duration_since(peer.last_active) > away
                        && now.saturating_duration_since(peer.link.last) < EXPIRY
                        && (s.runner.watching() || !s.protected_run())
                    {
                        self.grants.remove(&s.session);
                        w.game.server.leave(p);
                        self.dirty = true;
                    }
                }
                w.game.disconnect_removed(&self.net);
            });
        }
        self.routes.retain(|&(addr, token), j| {
            self.worlds.get(*j).is_some_and(|w| {
                w.game.peer(addr, token).is_some() || w.game.pending.lookup(addr, token).is_some()
            })
        });
        self.grants.retain(|_, g| g.expires > now);
    }
    fn successor(&self, i: usize) -> Option<usize> {
        let w = &self.worlds[i];
        self.channels
            .iter()
            .find(|ch| ch.target.id == w.target.id)
            .and_then(|ch| self.find(ch.head?))
            .or_else(|| w.successor.and_then(|e| self.find(e)))
            .filter(|&j| self.worlds[j].state.active() && i != j)
            .or_else(|| self.head(self.landing))
    }
    pub(super) fn move_idle(&mut self, i: usize, now: Instant) {
        let to = self.successor(i).filter(|&j| j != i);
        let landing = self.head(self.landing).filter(|&j| j != i);
        let has_initial_wave = self.worlds[i].initial_movers.is_some();
        let evacuating = self.worlds[i].evacuating;
        let start = self.worlds[i].idle_cursor.take().unwrap_or_default();
        if to.is_none() && landing.is_none() {
            return;
        }
        let mut deferred_any = false;
        for p in start..self.worlds[i].game.peers.len() {
            let w = &self.worlds[i];
            let Some(peer) = &w.game.peers[p] else {
                continue;
            };
            let Some(s) = w.game.server.session(p) else {
                continue;
            };
            let returning = s.watch_only && !s.runner.watching();
            if peer.link.travel.is_some() || !returning && !w.state.is_overtime() {
                continue;
            }
            // After the initial rotation transfer wave, never auto-kick runners
            // who stayed on the overtime map on finish or fail — only move them
            // once the hard overtime deadline expires (evacuating) or they Follow.
            if !returning && !evacuating {
                let Some(movers) = &w.initial_movers else {
                    continue;
                };
                if movers.get(&s.runner.id) != Some(&s.runner.attempt()) {
                    continue;
                }
                if s.protected_run() && !s.runner.watching() {
                    continue;
                }
            } else if !returning && s.protected_run() && !s.runner.watching() {
                continue;
            }
            let first = if returning { landing } else { to };
            let second = landing.filter(|&j| Some(j) != first);
            let mut candidates = [first, second].into_iter().flatten();
            let Some(primary) = candidates.next() else {
                continue;
            };
            let mut deferred = false;
            for j in std::iter::once(primary).chain(candidates) {
                let fastdl = self.worlds[j].game.info.has(ServerInfo::FASTDL);
                if !self.exchanges.has_offer(now, fastdl) {
                    deferred = true;
                    break;
                }
                if self.prepare(i, p, j, true, None, now).is_ok() {
                    if self.worlds[i].game.peers[p]
                        .as_ref()
                        .is_some_and(|peer| peer.link.travel.is_some())
                    {
                        let _ = self.exchanges.offer(now, fastdl);
                    }
                    deferred = false;
                    break;
                }
            }
            if deferred {
                self.worlds[i].idle_cursor = Some(p);
                deferred_any = true;
                break;
            }
        }
        if !deferred_any && has_initial_wave {
            self.worlds[i].initial_movers = None;
        }
    }
    pub(super) fn cleanup(&mut self, now: Instant) -> Result<()> {
        self.retiring.retain(|r| !r.task.is_finished());
        let maintain = now >= self.housekeeping;
        if maintain {
            self.maintain(now);
        }
        let mut incoming = ArrayVec::<_, { world::WORLDS }>::new();
        for w in &self.worlds {
            if w.population() == 0 {
                continue;
            }
            for t in w.game.peers.iter().flatten().filter_map(|p| p.link.travel) {
                if !incoming.contains(&t.target) {
                    let _ = incoming.try_push(t.target);
                }
            }
        }
        let population = self.public_population();
        let ceiling = seconds(self.config().overtime_seconds);
        let mut i = 0;
        for t in self.lobby.sessions.values().filter_map(|v| v.link.travel) {
            if !incoming.contains(&t.target) {
                let _ = incoming.try_push(t.target);
            }
        }
        while i < self.worlds.len() {
            if self.worlds[i].quarantined {
                self.despawn(i, now)?;
                continue;
            }
            // Private worlds have no rotation, overtime or resume grace.
            // Reap them after transfers so the source survives through Enter.
            if matches!(self.worlds[i].reservation.slot, Slot::Solo(_)) {
                i += 1;
                continue;
            }
            let old = self.worlds[i].state;
            let mut result = Ok(());
            self.guard_world(i, |hub| {
                result = hub.advance_lifecycle(i, now, &incoming, population, ceiling)
            });
            result?;
            let w = &self.worlds[i];
            if w.quarantined || w.state == Lifecycle::Despawned {
                self.despawn(i, now)?;
                continue;
            }
            if w.population() != 0 && (maintain || old != w.state || w.idle_cursor.is_some()) {
                self.guard_world(i, |hub| hub.move_idle(i, now));
            }
            i += 1;
        }
        Ok(())
    }
    fn advance_lifecycle(
        &mut self,
        i: usize,
        now: Instant,
        incoming: &[u32],
        population: usize,
        ceiling: Duration,
    ) -> Result<()> {
        let w = &self.worlds[i];
        let epoch = w.epoch();
        let protected = self.protected(epoch) || incoming.contains(&epoch);
        let old = w.state;
        let reserved = w.reservation.slot;
        // Keep the lazy head's own reservation until teardown. Neither
        // this fallback nor its protected runs borrow a rotation slot.
        if old.active()
            && w.target.presence == Presence::Lazy
            && w.overrun_streak >= self.config().overrun_limit
        {
            self.worlds[i].evacuating = true;
            self.worlds[i]
                .game
                .server
                .broadcast(format_args!("World over budget • returning to landing"));
            self.detach(i, None, now)?;
        }
        let w = &mut self.worlds[i];
        if let Slot::Head(id) = reserved
            && !w.evacuating
        {
            let hot = match w.target.presence {
                Presence::Lazy => false,
                Presence::Above(n) => population >= usize::from(n),
                _ => true,
            };
            if !hot
                && w.population() == 0
                && !protected
                && !self
                    .channels
                    .iter()
                    .any(|c| c.target.id == id && c.planned.is_some())
            {
                if w.state.active() {
                    w.guard(|w| {
                        w.game.server.ballot();
                    });
                    w.state = Lifecycle::draining(now);
                }
                w.state.advance(now, false, false)?;
            } else if old.is_draining() {
                w.state.promote(now, &self.rotation.config.hub)?;
            }
        } else {
            if let Some(since) = w.state.detached_since() {
                // Resume may toggle Draining and Overtime. It cannot
                // restart the safety deadline. Starts stay open during the
                // overtime grace window until evacuation begins.
                let elapsed = now.saturating_duration_since(since);
                if w.evacuating {
                    w.game.server.host.close_starts(true);
                }
                if elapsed >= ceiling {
                    if !w.evacuating {
                        w.evacuating = true;
                        w.initial_movers = None;
                        w.idle_cursor = Some(0);
                        w.game.server.host.close_starts(true);
                        w.game
                            .server
                            .broadcast(format_args!("Overtime ended — moving to channel map"));
                    }
                    for s in w.game.server.slots.iter_mut().flatten() {
                        if s.protected_run() {
                            s.runner.retire_attempt();
                        }
                    }
                    // A broken peer that keeps sending movement but never
                    // completes a handoff gets a full additional grace
                    // (longer than Prepare + Commit) to return to landing.
                    if elapsed >= ceiling + GRACE {
                        for p in 0..w.game.peers.len() {
                            if let Some(s) = w.game.server.session(p) {
                                self.grants.remove(&s.session);
                                w.game.leave(p);
                            }
                        }
                    }
                }
            }
            w.state.advance(now, w.population() != 0, protected)?;
        }
        self.dirty |= old != w.state;
        Ok(())
    }
}
