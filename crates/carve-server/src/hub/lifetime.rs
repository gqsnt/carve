use super::*;

impl Hub {
    pub(super) fn detach(&mut self, i: usize, successor: Option<u32>, now: Instant) {
        let w = &mut self.worlds[i];
        w.state = Lifecycle::Overtime { since: now };
        w.detached_at.get_or_insert(now);
        w.successor = successor;
        w.game.server.host.set_control(Control::Locked);
        w.game.server.host.set_overtime(true);
        self.dirty = true;
    }
    fn protected(&self, epoch: u32) -> bool {
        self.channels
            .iter()
            .any(|ch| ch.planned.as_ref().and_then(|p| p.ready) == Some(epoch))
    }
    pub(super) fn reclaim(&mut self, slot: Slot, now: Instant) -> Result<bool> {
        let cold = self.worlds.iter().position(|w| {
            w.reservation.slot == slot
                && matches!(w.state, Lifecycle::Draining { .. })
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
    fn despawn(&mut self, i: usize, now: Instant) -> Result<()> {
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
        self.traffic.include_world(dead.game.traffic);
        println!("Despawned  {} generation {epoch}", dead.name());
        self.retire(dead.reservation, move || {
            if !dead.quarantined
                && let Err(e) = dead.game.server.flush_records()
            {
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
        for w in &mut self.worlds {
            if w.quarantined {
                continue;
            }
            w.game.pending.expire(now);
            if w.population() == 0 {
                // Inactive destinations never simulate. Keep policy snapshots
                // current even when the last player left the landing channel.
                if let Err(e) = w.game.server.poll_storage() {
                    eprintln!("idle policy refresh  {e}");
                }
                continue;
            }
            for (p, peer) in w.game.peers.iter().enumerate() {
                let Some(peer) = peer else { continue };
                let Some(s) = w.game.server.session(p) else {
                    continue;
                };
                if let Some(g) = self.grants.get_mut(&s.session) {
                    g.expires = peer.last + GRACE;
                    g.watch = s.target().map(|t| t.session);
                }
                if now.saturating_duration_since(peer.last_active) > away
                    && now.saturating_duration_since(peer.last) < EXPIRY
                    && (s.runner.watching() || !s.protected_run())
                {
                    self.grants.remove(&s.session);
                    w.game.server.leave(p);
                    self.dirty = true;
                }
            }
            w.game.disconnect_removed();
        }
        self.routes.retain(|&(addr, token), j| {
            self.worlds.get(*j).is_some_and(|w| {
                w.game.peer(addr, token).is_some() || w.game.pending.lookup(addr, token).is_some()
            })
        });
        self.grants.retain(|_, g| g.expires > now);
        self.rooms.clean(now);
        if let Err(e) = self.control.population(self.public_population() as u16) {
            eprintln!("Hub heartbeat  {e}");
        }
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
        let to = self.successor(i);
        let landing = self.head(self.landing);
        for p in 0..self.worlds[i].game.peers.len() {
            let w = &self.worlds[i];
            let Some(peer) = &w.game.peers[p] else {
                continue;
            };
            let Some(s) = w.game.server.session(p) else {
                continue;
            };
            let returning = s.watch_only && !s.runner.watching();
            if peer.travel.is_some() || !returning && !matches!(w.state, Lifecycle::Overtime { .. })
            {
                continue;
            }
            if !returning && s.protected_run() && !s.runner.watching() {
                continue;
            }
            // Let finishers read the same event table through the normal
            // retirement grace. AFK/session expiry still runs first.
            if !returning
                && !w.evacuating
                && matches!(w.state,Lifecycle::Overtime{since} if now.saturating_duration_since(since)<GRACE)
                && w.game.server.standings(p).is_some()
            {
                continue;
            }
            let first = if returning { landing } else { to };
            if let Some(j) = first
                && i != j
                && self.prepare(i, p, j, true, None, now).is_ok()
            {
                continue;
            }
            if let Some(j) = landing
                && i != j
                && Some(j) != first
            {
                let _ = self.prepare(i, p, j, true, None, now);
            }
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
            for t in w.game.peers.iter().flatten().filter_map(|p| p.travel) {
                if !incoming.contains(&t.target) {
                    let _ = incoming.try_push(t.target);
                }
            }
        }
        let population = self.public_population();
        let ceiling = seconds(self.config().overtime_seconds);
        let mut i = 0;
        while i < self.worlds.len() {
            if self.worlds[i].quarantined {
                self.despawn(i, now)?;
                continue;
            }
            let w = &self.worlds[i];
            let epoch = w.epoch();
            let protected = self.protected(epoch) || incoming.contains(&epoch);
            let old = w.state;
            let reserved = w.reservation.slot;
            let runaway = reserved == Slot::Dynamic
                && w.streak >= self.config().overrun_limit
                && !w.evacuating;
            if runaway {
                self.worlds[i].evacuating = true;
                self.worlds[i]
                    .game
                    .server
                    .broadcast(format_args!("World over budget • returning to landing"));
                self.detach(i, None, now);
            } else if reserved == Slot::Dynamic
                && matches!(old,Lifecycle::Active{lease} if now>=lease)
            {
                self.detach(i, None, now);
            }
            let w = &mut self.worlds[i];
            if let Slot::Head(id) = reserved {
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
                        w.state = Lifecycle::Draining { since: now };
                    }
                    w.state.advance(now, false, false);
                } else if matches!(old, Lifecycle::Draining { .. }) {
                    w.state.promote(now, &self.rotation.config.hub)?;
                }
            } else {
                if let Lifecycle::Overtime { since } | Lifecycle::Draining { since } = w.state {
                    // Resume may toggle Draining and Overtime. It cannot
                    // restart either the course grace or the safety clock.
                    let elapsed =
                        now.saturating_duration_since(*w.detached_at.get_or_insert(since));
                    if elapsed >= GRACE || w.evacuating {
                        // Only an explicit promotion can reopen this course.
                        w.game.server.host.close_starts(true);
                    }
                    if elapsed >= ceiling {
                        w.evacuating = true;
                        for s in w.game.server.slots.iter_mut().flatten() {
                            if s.protected_run() {
                                s.runner.retire_attempt();
                                s.event = Default::default();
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
                w.state.advance(now, w.population() != 0, protected);
            }
            self.dirty |= old != w.state;
            if w.state == Lifecycle::Despawned {
                self.despawn(i, now)?;
                continue;
            }
            if w.population() != 0 && (maintain || runaway || old != w.state) {
                self.move_idle(i, now);
            }
            i += 1;
        }
        Ok(())
    }
}
