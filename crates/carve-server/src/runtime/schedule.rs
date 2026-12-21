use super::*;

impl ServerRuntime {
    pub(super) fn next_map(&self, i: usize, advance: bool) -> Option<(String, usize)> {
        let ch = &self.channels[i];
        let maps = ch.target.maps();
        (0..maps.len())
            .map(|n| (ch.cursor + n + usize::from(advance)) % maps.len())
            .find(|&n| !ch.target.public() || !self.busy(&maps[n], Some(ch.target.id)))
            .map(|n| (maps[n].clone(), n))
    }
    fn wake(&mut self, i: usize, now: Instant) -> Result<()> {
        let ch = &self.channels[i];
        if ch.waiters.is_some() {
            return Ok(());
        }
        ensure!(ch.retry <= now, "channel temporarily unavailable");
        if ch.planned.is_none() {
            let (name, cursor) = self
                .next_map(i, false)
                .context("channel has no available map")?;
            let load = self.reserve(ch.target.clone(), name, Purpose::Wake(i))?;
            self.channels[i].cursor = cursor;
            self.queue_load(load);
        }
        self.channels[i].waiters = Some(Vec::new());
        Ok(())
    }
    pub(super) fn request_channel(&mut self, id: SessionId, key: u16, now: Instant) -> Result<()> {
        let i = self
            .channels
            .iter()
            .position(|ch| ch.target.id == key)
            .context("runner unavailable")?;
        let ch = &self.channels[i];
        ensure!(
            ch.target.authorize(self.viewer(id)?, Action::Play),
            "runner unavailable"
        );
        if let Some(j) = self.head(i) {
            ensure!(
                !self.worlds[j].evacuating,
                "channel temporarily unavailable"
            );
            if self.worlds[j].state.is_draining() {
                self.promote(i, j, now)?;
            }
            return self.navigate(id, Navigate::World(self.worlds[j].epoch()), now);
        }
        self.wake(i, now)?;
        let cap = usize::from(self.channels[i].target.capacity);
        let attempt = self.attempt(id).context("runner unavailable")?;
        let waiters = self.channels[i]
            .waiters
            .as_mut()
            .context("missing waiter list")?;
        if let Some((_, a)) = waiters.iter_mut().find(|(v, _)| *v == id) {
            *a = attempt;
        } else {
            ensure!(waiters.len() < cap, "channel full");
            waiters.push((id, attempt));
        }
        self.note(
            id,
            format_args!("Preparing channel • keep playing until ready"),
        );
        Ok(())
    }
    fn outcome(&mut self, i: usize, ack: Option<i64>, ok: bool) {
        if let Some(seq) = ack {
            let ch = &mut self.channels[i];
            ch.finished_seq = ch.finished_seq.max(seq);
            ch.activation = None;
            ch.acknowledge = Some((seq, ok));
            self.retry_control();
        }
    }
    fn retry_control(&mut self) {
        let Some(control) = &self.control else { return };
        for ch in &mut self.channels {
            if let Some((seq, ok)) = ch.acknowledge
                && control.complete(seq, ok).is_ok()
            {
                ch.acknowledge = None;
            }
        }
        if let Some((i, name)) = &self.blocked_request
            && control
                .rotate(&self.channels[*i].target.slug, name.clone())
                .is_ok()
        {
            self.blocked_request = None;
        }
    }
    fn stale(&mut self, seq: i64) {
        for ch in &mut self.channels {
            ch.pending.retain(|cmd| cmd.seq != seq);
            if ch.planned.as_ref().and_then(|p| p.ack) != Some(seq) {
                continue;
            }
            ch.activation = None;
            if let Some(epoch) = ch.planned.take().and_then(|p| p.ready)
                && let Some(w) = self.worlds.iter_mut().find(|w| w.epoch() == epoch)
                && w.state == Lifecycle::Preparing
            {
                // A former head can go back to overtime. A newly preloaded
                // world has no other custodian for its reservation.
                w.state = Lifecycle::Despawned;
            }
            if let Some(head) = ch.head
                && let Some(w) = self.worlds.iter_mut().find(|w| w.epoch() == head)
            {
                w.guard(|w| w.game.server.host.ballot().reset_cycle());
            }
            if let Some(ids) = ch.waiters.take() {
                for (id, _) in ids {
                    self.note(id, format_args!("Channel request cancelled"));
                }
            }
            self.dirty = true;
            break;
        }
    }
    fn poll_control(&mut self) {
        self.retry_control();
        while let Some(event) = self.control.as_ref().and_then(HubControl::poll) {
            match event {
                Update::Persisted(seq) => println!("Persisted  {seq}"),
                Update::Stale(seq) => {
                    self.stale(seq);
                    eprintln!("Control request {seq} already closed")
                }
                Update::Pending(cmd) => {
                    let Some(i) = self.channel(&cmd.channel) else {
                        if let Some(ctrl) = &self.control
                            && let Err(e) = ctrl.complete(cmd.seq, false)
                        {
                            eprintln!("Unknown channel  {e}");
                        }
                        continue;
                    };
                    let ch = &mut self.channels[i];
                    if cmd.seq <= ch.finished_seq {
                        continue;
                    }
                    if ch.planned.as_ref().and_then(|p| p.ack) == Some(cmd.seq) {
                        if cmd.activated {
                            ch.activation = Some((cmd.seq, true));
                        }
                    } else if let Some(old) = ch.pending.iter_mut().find(|c| c.seq == cmd.seq) {
                        *old = cmd;
                    } else {
                        // One FIFO front per slug. The legacy unnamed slug
                        // and the landing slug can both be pending.
                        let n = ch.pending.partition_point(|c| c.seq < cmd.seq);
                        ch.pending.insert(n, cmd);
                    }
                }
                Update::Applied(seq) => println!("Applied  {seq}"),
                Update::Failed(seq) => eprintln!("Failed  {seq}"),
                Update::Error(e) => eprintln!("Hub control storage  {e}"),
            }
        }
    }
    pub(super) fn failed(&mut self, i: usize, name: &str, now: Instant, why: anyhow::Error) {
        eprintln!("Hub could not load {name}  {why:#}");
        if let Some(plan) = self.channels[i].planned.take() {
            self.outcome(i, plan.ack, false);
        }
        if let Some(j) = self.head(i) {
            let lease = now + seconds(self.config().rotation_seconds);
            self.worlds[j].guard(|w| {
                w.game.server.host.ballot().reset_cycle();
                w.game
                    .server
                    .broadcast(format_args!("Could not load {name}. Current map retained."));
                if let Lifecycle::Active { lease: current } = &mut w.state {
                    *current = lease;
                }
            });
        }
        if let Some(waiters) = self.channels[i].waiters.take() {
            for (id, _) in waiters {
                self.note(id, format_args!("Channel temporarily unavailable"));
            }
        }
        self.channels[i].retry = now + seconds(10);
        self.dirty = true;
    }
    pub(super) fn prewarm(&mut self, i: usize, epoch: u32, now: Instant) -> Result<()> {
        let j = self.find(epoch).context("prewarm target missing")?;
        self.channels[i]
            .planned
            .as_mut()
            .context("missing rotation plan")?
            .ready = Some(epoch);
        self.prewarm_wave(i, j, now);
        Ok(())
    }
    fn prewarm_wave(&mut self, i: usize, j: usize, now: Instant) {
        let Some(from) = self.head(i).filter(|&from| from != j) else {
            return;
        };
        let fastdl = self.worlds[j].game.info.has(ServerInfo::FASTDL);
        let mut cursor = {
            let Some(plan) = &self.channels[i].planned else {
                return;
            };
            plan.cursor
        };
        // Collect only the peers that fit in the current offer budget without
        // cloning the RTV voter set on every scheduler tick.
        let mut batch = ArrayVec::<usize, 8>::new();
        {
            let Some(plan) = &self.channels[i].planned else {
                return;
            };
            let world = &self.worlds[from];
            while cursor < world.game.peers.len() && !batch.is_full() {
                let eligible =
                    world.game.peers[cursor]
                        .as_ref()
                        .is_some_and(|p| p.link.travel.is_none())
                        && match &plan.rtv_voters {
                            None => true,
                            Some(voters) => world.game.server.session(cursor).is_some_and(|s| {
                                s.runner.watching() || voters.contains(&s.runner.id)
                            }),
                        };
                if eligible {
                    if !self.exchanges.offer(now, fastdl) {
                        break;
                    }
                    batch.push(cursor);
                }
                cursor += 1;
            }
        }
        for slot in batch {
            self.guard_world(from, |hub| {
                let _ = hub.prepare(from, slot, j, true, None, now);
            });
        }
        if let Some(plan) = &mut self.channels[i].planned {
            plan.cursor = cursor;
        }
    }
    pub(super) fn promote(&mut self, i: usize, to: usize, now: Instant) -> Result<bool> {
        self.promote_with_rtv(i, to, now, None)
    }
    fn promote_with_rtv(
        &mut self,
        i: usize,
        to: usize,
        now: Instant,
        rtv_voters: Option<HashSet<carve_db::AccountId>>,
    ) -> Result<bool> {
        let config = &self.rotation.config.hub;
        let overtime_seconds = config.overtime_seconds;
        let key = self.channels[i].target.id;
        let epoch = self.worlds[to].epoch();
        ensure!(self.worlds[to].target.id == key, "cross-channel promotion");
        let from = self.head(i);
        let cursor = self.channels[i]
            .target
            .index(self.worlds[to].name())
            .context("promoted map outside channel")?;
        // A fault preparing the new head leaves the old head in service.
        let mut state = self.worlds[to].state;
        state.promote(now, config)?;
        let Some(()) = self.worlds[to].guarded(|w| {
            w.game.server.host.set_control(w.target.control);
            w.game.server.host.ballot().reset_cycle();
            w.game.server.host.close_starts(false);
            w.game.server.host.set_overtime(false);
        }) else {
            return Ok(false);
        };
        let next_map = self.worlds[to].name().to_owned();
        if let Some(old) = from
            && old != to
        {
            self.detach_with_voters(old, Some(epoch), now, rtv_voters)?;
            self.worlds[old].reservation.slot = Slot::Tail;
            let mins = overtime_seconds / 60;
            let secs = overtime_seconds % 60;
            self.worlds[old].guard(|w| {
                w.game.server.broadcast(format_args!(
                    "Channel moved to {next_map} • {mins}:{secs:02} left here — !follow or Tab to follow"
                ));
            });
        }
        let w = &mut self.worlds[to];
        w.state = state;
        w.reservation.slot = Slot::Head(key);
        w.successor = None;
        w.evacuating = false;
        w.overrun_streak = 0;
        w.initial_movers = None;
        let ch = &mut self.channels[i];
        ch.head = Some(epoch);
        ch.cursor = cursor;
        println!(
            "Channel {}  {}  generation {}",
            ch.target.slug,
            w.name(),
            epoch
        );
        self.dirty = true;
        Ok(true)
    }
    fn plan(&mut self, i: usize, now: Instant) {
        let countdown = self.config().countdown();
        if let Some(cmd) = self.channels[i].pending.pop_front() {
            if cmd.activated {
                self.channels[i].activation = Some((cmd.seq, true));
            }
            if let Some(n) = self.channels[i].target.index(&cmd.map) {
                let map = self.channels[i].target.maps()[n].clone();
                if let Some(j) = self.head(i) {
                    self.worlds[j].guard(|w| w.game.server.host.ballot().lock_for_rotation());
                }
                self.channels[i].planned = Some(RotationPlan {
                    cursor: 0,
                    map,
                    due: now + countdown,
                    ack: Some(cmd.seq),
                    ready: None,
                    rtv_voters: None,
                });
            } else {
                self.outcome(i, Some(cmd.seq), false);
            }
            return;
        }
        let Some(j) = self.head(i) else { return };
        let w = &mut self.worlds[j];
        if w.target.control != Control::Vote || !w.state.active() {
            return;
        }
        // A final disconnect can arrive before lifecycle advances to drain.
        if w.target.presence == Presence::Lazy && w.population() == 0 {
            w.guard(|w| {
                w.game.server.ballot();
            });
            return;
        }
        let rotation_seconds = self.config().rotation_seconds;
        let Some(request) = self.worlds[j].guarded(|w| w.game.server.ballot()) else {
            return;
        };
        let Lifecycle::Active { mut lease } = self.worlds[j].state else {
            return;
        };
        match &request {
            Some(Upcall::Extend(d)) => {
                lease = (lease + *d).min(now + seconds(u32::from(u16::MAX)));
                self.worlds[j].state = Lifecycle::Active { lease };
            }
            Some(Upcall::ResetLease) => {
                lease = now + seconds(rotation_seconds);
                self.worlds[j].state = Lifecycle::Active { lease };
            }
            _ => {}
        }
        // Trigger the 3-minute pre-end Extend -> Map Vote when there is enough
        // time for both 30s stages plus the rotation countdown.
        const VOTE_LEAD_SECONDS: u32 = 180;
        const MIN_AUTO_VOTE_ROOM: u32 = 65;
        if request.is_none()
            && rotation_seconds > VOTE_LEAD_SECONDS
            && lease <= now + seconds(VOTE_LEAD_SECONDS)
            && lease > now + countdown + seconds(MIN_AUTO_VOTE_ROOM)
            && self.worlds[j].population() > 0
            && !self.worlds[j].game.server.host.ballot().auto_vote_done()
        {
            let target_id = self.worlds[j].target.id;
            let public = self.worlds[j].target.public();
            let current = self.worlds[j].name().to_owned();
            let available: Vec<usize> = self.worlds[j]
                .target
                .maps()
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    !m.eq_ignore_ascii_case(&current) && (!public || !self.busy(m, Some(target_id)))
                })
                .map(|(idx, _)| idx)
                .collect();
            let reset_mins = (rotation_seconds / 60).max(1) as u16;
            let remaining_secs = lease.saturating_duration_since(now).as_secs();
            self.worlds[j].guard(|w| {
                let arena = w.game.server.arena.clone();
                w.game.server.host.start_extend_vote(
                    &arena.map,
                    &available,
                    reset_mins,
                    remaining_secs,
                );
            });
        }
        let (map, due, rtv_voters) = if let Some(Upcall::Rotate { map: index, rtv }) = request {
            let Some(name) = self.worlds[j].target.maps().get(index).cloned() else {
                return;
            };
            let voters = rtv.then(|| {
                self.worlds[j]
                    .game
                    .server
                    .host
                    .ballot()
                    .take_rtv_voters()
                    .into_iter()
                    .collect()
            });
            (name, now + countdown, voters)
        } else if lease <= now + countdown {
            let due = lease;
            let scheduled_name = self.worlds[j]
                .game
                .server
                .host
                .ballot()
                .scheduled_next()
                .and_then(|idx| self.worlds[j].target.maps().get(idx).cloned());
            let voted = scheduled_name.as_ref().filter(|m| {
                !self.worlds[j].target.public() || !self.busy(m, Some(self.worlds[j].target.id))
            });
            let map = match voted {
                Some(m) => m.clone(),
                None => match self.next_map(i, true) {
                    Some((m, _)) => {
                        if let Some(wanted) = scheduled_name {
                            self.worlds[j].guard(|w| {
                                w.game.server.broadcast(format_args!(
                                    "Voted map {wanted} is busy on another channel • changing to {m}"
                                ));
                            });
                        }
                        m
                    }
                    None => return,
                },
            };
            (map, due, None)
        } else {
            return;
        };
        self.worlds[j].guard(|w| w.game.server.host.ballot().lock_for_rotation());
        self.channels[i].planned = Some(RotationPlan {
            cursor: 0,
            map,
            due,
            ack: None,
            ready: None,
            rtv_voters,
        });
        self.dirty = true;
    }
    fn delay(&mut self, i: usize, now: Instant) {
        let Some(j) = self.head(i) else { return };
        let Some(plan) = &mut self.channels[i].planned else {
            return;
        };
        if plan.due > now + self.rotation.config.hub.countdown() {
            return;
        }
        self.worlds[j].guard(|w| {
            let Lifecycle::Active { lease } = &mut w.state else {
                return;
            };
            w.game.server.host.delay_rotation();
            if let Some(Upcall::Extend(extension)) = w.game.server.ballot() {
                plan.due = now + extension;
                *lease = plan.due;
                w.game
                    .server
                    .broadcast(format_args!("Rotation delayed — protecting active runs"));
            }
        });
    }
    pub(super) fn rotate(&mut self, i: usize, now: Instant) -> Result<()> {
        if self.channels[i].acknowledge.is_some() || self.loading(Purpose::Wake(i)) {
            return Ok(());
        }
        if self.channels[i].planned.is_none() {
            self.plan(i, now);
        }
        let ch = &self.channels[i];
        let Some(plan) = ch.planned.as_ref() else {
            return Ok(());
        };
        // The channel may be dormant while its old head still tears down.
        // Leave the durable plan in place until the dedicated slot is free.
        if ch.head.is_none()
            && self
                .retiring
                .iter()
                .any(|r| r.reservation.slot == Slot::Head(ch.target.id))
        {
            return Ok(());
        }
        if let Some(epoch) = plan.ready {
            if let Some(seq) = plan.ack
                && ch.activation != Some((seq, true))
            {
                if ch.activation.is_none()
                    && self
                        .control
                        .as_ref()
                        .is_some_and(|control| control.activate(seq).is_ok())
                {
                    self.channels[i].activation = Some((seq, false));
                }
                return Ok(());
            }
            if now < plan.due
                && let Some(to) = self.find(epoch)
            {
                self.prewarm_wave(i, to, now);
            } else if now >= plan.due {
                let plan = self.channels[i].planned.take().context("missing plan")?;
                let promoted = match self.find(epoch) {
                    Some(to) => self.promote_with_rtv(i, to, now, plan.rtv_voters),
                    None => Ok(false),
                };
                match promoted {
                    Ok(true) => {
                        self.outcome(i, plan.ack, true);
                        for (id, attempt) in self.channels[i].waiters.take().unwrap_or_default() {
                            if self.attempt(id) != Some(attempt) {
                                continue;
                            }
                            let _ = self.navigate(id, Navigate::World(epoch), now);
                        }
                    }
                    other => {
                        if let Some(j) = self.head(i) {
                            self.worlds[j].guard(|w| w.game.server.host.ballot().reset_cycle());
                        }
                        self.outcome(i, plan.ack, false);
                        other?;
                    }
                }
            }
        } else if let Some(j) = self
            .worlds
            .iter()
            .position(|w| !w.quarantined && w.target.id == ch.target.id && w.name() == plan.map)
        {
            if ch.head == Some(self.worlds[j].epoch()) {
                // Recovery of an already promoted head is idempotent.
                let ack = plan.ack;
                self.channels[i].planned = None;
                let promoted = self.promote(i, j, now)?;
                self.outcome(i, ack, promoted);
            } else {
                self.prewarm(i, self.worlds[j].epoch(), now)?;
            }
        } else if !self.loading(Purpose::Rotate(i)) {
            if ch.target.public() && self.busy(&plan.map, None) {
                let name = plan.map.clone();
                self.failed(i, &name, now, anyhow::anyhow!("map public elsewhere"));
            } else if self.head(i).is_some()
                && self.reservations().filter(|r| r.slot == Slot::Tail).count()
                    >= self.config().tail_reserve
            {
                if !self.reclaim(Slot::Tail, now)?
                    && !self
                        .retiring
                        .iter()
                        .any(|r| r.reservation.slot == Slot::Tail)
                {
                    self.delay(i, now);
                }
            } else {
                let load = self.reserve(ch.target.clone(), plan.map.clone(), Purpose::Rotate(i))?;
                self.queue_load(load);
            }
        }
        Ok(())
    }
    pub(super) fn schedule(&mut self, now: Instant) -> Result<()> {
        self.poll_control();
        self.cleanup(now)?;
        let population = self.public_population();
        self.loaded(now)?;
        for i in 0..self.channels.len() {
            self.rotate(i, now)?;
            let ch = &self.channels[i];
            let hot = match ch.target.presence {
                Presence::AlwaysHot => true,
                Presence::Above(n) => population >= usize::from(n),
                _ => false,
            };
            if hot && ch.planned.is_none() {
                if let Some(j) = self.head(i) {
                    if self.worlds[j].state.is_draining() {
                        self.promote(i, j, now)?;
                    }
                } else if ch.waiters.is_none() && now >= ch.retry && self.wake(i, now).is_err() {
                    self.channels[i].retry = now + seconds(1);
                }
            }
        }
        let overtime = self.config().overtime_seconds;
        for w in &mut self.worlds {
            let epoch = w.epoch();
            let planned_due = self
                .channels
                .iter()
                .find(|ch| ch.head == Some(epoch))
                .and_then(|ch| ch.planned.as_ref().map(|p| p.due));
            w.guard(|world| world.sync_map_timer(now, overtime, planned_due));
        }
        self.start_load(now)
    }
}
