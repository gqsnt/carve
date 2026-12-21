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
        ensure!(ch.retry_at() <= now, "channel temporarily unavailable");
        if ch.plan().is_none() {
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
        for (i, ch) in self.channels.iter_mut().enumerate() {
            ch.pending.retain(|cmd| cmd.seq != seq);
            if ch.plan().and_then(|p| p.ack) == Some(seq) {
                self.cancel_rotation(i);
                if let Some(ids) = self.channels[i].waiters.take() {
                    for (id, _) in ids {
                        self.note(id, format_args!("Channel request cancelled"));
                    }
                }
                break;
            }
        }
    }
    fn retire_preload(&mut self, i: usize) {
        let ready = self.channels[i].plan().and_then(|p| p.ready);
        if let Some(w) = self.worlds.iter_mut().find(|w| Some(w.epoch()) == ready)
            && w.state == Lifecycle::Preparing
        {
            w.state = Lifecycle::Despawned;
        }
        // A running job keeps its physical reservation until finish_load,
        // which discards the obsolete ticket even for an identical map.
        self.loader
            .queue
            .retain(|load| load.purpose != Purpose::Rotate(i));
        self.occupancy = self.occupancy.wrapping_add(1);
    }
    pub(super) fn cancel_rotation(&mut self, i: usize) {
        self.retire_preload(i);
        self.channels[i].cancel();
        self.project_access(i, true);
        self.dirty = true;
    }
    fn project_access(&mut self, i: usize, reset: bool) {
        if let Some(j) = self.head(i) {
            let access = self.channels[i].access();
            self.worlds[j].guard(|w| {
                let b = w.game.server.host.ballot();
                if reset {
                    b.reset_state();
                }
                b.set_access(access);
            });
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
                    if ch.plan().and_then(|p| p.ack) == Some(cmd.seq) {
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
        self.abort_rotation(i, name, now, why, true);
    }
    fn abort_rotation(
        &mut self,
        i: usize,
        name: &str,
        now: Instant,
        why: anyhow::Error,
        retryable: bool,
    ) {
        eprintln!("Hub could not load {name}  {why:#}");
        self.retire_preload(i);
        if let Some(plan) = self.channels[i].abort(now, &self.rotation.config.hub, retryable) {
            self.outcome(i, plan.ack, false);
        }
        self.project_access(i, true);
        if let Some(j) = self.head(i) {
            self.worlds[j].guard(|w| {
                w.game
                    .server
                    .broadcast(format_args!("Could not load {name}. Current map retained."))
            });
        }
        if let Some(waiters) = self.channels[i].waiters.take() {
            for (id, _) in waiters {
                self.note(id, format_args!("Channel temporarily unavailable"));
            }
        }
        self.dirty = true;
    }
    pub(super) fn prewarm(&mut self, i: usize, epoch: u32, now: Instant) -> Result<()> {
        let j = self.find(epoch).context("prewarm target missing")?;
        let w = &self.worlds[j];
        self.channels[i].preloaded(epoch, w.name(), w.target.id)?;
        self.prewarm_wave(i, j, now);
        Ok(())
    }
    fn prewarm_wave(&mut self, i: usize, j: usize, now: Instant) {
        let Some(from) = self.head(i).filter(|&from| from != j) else {
            return;
        };
        let fastdl = self.worlds[j].game.info.has(ServerInfo::FASTDL);
        let mut cursor = {
            let Some(plan) = self.channels[i].plan() else {
                return;
            };
            plan.cursor
        };
        // Collect only the peers that fit in the current offer budget without
        // cloning the RTV voter set on every scheduler tick.
        let mut batch = ArrayVec::<usize, 8>::new();
        {
            let Some(plan) = self.channels[i].plan() else {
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
            let _ = self.prepare(from, slot, j, true, None, now);
        }
        self.channels[i].move_cursor(cursor);
    }
    pub(super) fn promote(&mut self, i: usize, to: usize, now: Instant) -> Result<bool> {
        self.promote_with_rtv(i, to, now, None)
    }
    fn promote_with_rtv(
        &mut self,
        i: usize,
        to: usize,
        now: Instant,
        rtv_voters: Option<Arc<HashSet<carve_db::AccountId>>>,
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
        let duration = config.rotation_seconds;
        state.promote()?;
        let Some(()) = self.worlds[to].guarded(|w| {
            w.game.server.host.set_control(w.target.control);
            w.game.server.host.ballot().reset_state();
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
        ch.activate(epoch, cursor, now, duration);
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
            if let Some(n) = self.channels[i].target.index(&cmd.map) {
                let ch = &mut self.channels[i];
                let map = ch.target.maps()[n].clone();
                ch.activation = cmd.activated.then_some((cmd.seq, true));
                ch.select(map, now + countdown, Some(cmd.seq), None);
                self.project_access(i, false);
                self.dirty = true;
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
        let enabled = w.game.server.host.setup().features.mapvote;
        if enabled && w.population() != 0 {
            let Some(request) = w.guarded(|w| {
                let server = &mut w.game.server;
                server.host.advance_ballot(now);
                server.host.ballot().take()
            }) else {
                return;
            };
            if let Some(decision) = request {
                self.channels[i].consume(decision, now, &self.rotation.config.hub);
                self.project_access(i, false);
                self.dirty = true;
            } else if self.channels[i].should_open(now, self.config(), self.occupancy) {
                self.open_vote(i, j, now);
            }
        } else if enabled
            && (!self.channels[i].armed() || w.game.server.host.ballot().pending().is_some())
        {
            self.channels[i].rearm();
            self.project_access(i, true);
        }
        let ch = &self.channels[i];
        let Some(due) = ch
            .lease()
            .filter(|due| *due <= now + countdown && ch.plan().is_none())
        else {
            return;
        };
        let name = match ch.selected() {
            Some(map) => map.to_owned(),
            None => match self.next_map(i, true) {
                Some((name, _)) => name,
                None => return,
            },
        };
        self.channels[i].select(name, due, None, None);
        self.project_access(i, false);
        self.dirty = true;
    }
    fn open_vote(&mut self, i: usize, j: usize, now: Instant) {
        let Some(lease) = self.channels[i].lease() else {
            return;
        };
        #[cfg(feature = "test-support")]
        {
            self.channels[i].candidate_builds += 1;
        }
        // A pool is immutable for a head. A negative result remains valid
        // until a public reservation is added or removed.
        let w = &self.worlds[j];
        let available: Vec<_> = w
            .target
            .maps()
            .iter()
            .enumerate()
            .filter(|(_, name)| {
                !name.eq_ignore_ascii_case(w.name())
                    && (!w.target.public() || !self.busy(name, Some(w.target.id)))
            })
            .map(|(index, _)| index)
            .collect();
        let remaining = lease.saturating_duration_since(now).as_secs();
        let election = self.worlds[j]
            .guarded(|w| {
                let server = &mut w.game.server;
                server
                    .host
                    .start_extend_vote(&available, remaining)
                    .then(|| server.host.ballot().election_id())
            })
            .flatten();
        self.channels[i].opened(election, self.occupancy);
    }
    fn delay(&mut self, i: usize, now: Instant) {
        let Some(j) = self.head(i) else { return };
        if self.channels[i].delay(now, self.rotation.config.hub.countdown()) {
            self.worlds[j].guard(|w| {
                w.game
                    .server
                    .broadcast(format_args!("Rotation delayed — protecting active runs"))
            });
        }
    }
    pub(super) fn rotate(&mut self, i: usize, now: Instant) -> Result<()> {
        if self.channels[i].acknowledge.is_some() || self.loading(Purpose::Wake(i)) {
            return Ok(());
        }
        if self.channels[i].plan().is_none() {
            self.plan(i, now);
        }
        let ch = &self.channels[i];
        let Some(plan) = ch.plan() else {
            return Ok(());
        };
        // The channel may be dormant while its old head still tears down.
        // Leave the durable plan in place until the dedicated slot is free.
        if ch.head().is_none()
            && self
                .retiring
                .iter()
                .any(|r| r.reservation.slot == Slot::Head(ch.target.id))
        {
            return Ok(());
        }
        if now < ch.retry_at() {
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
                let ack = plan.ack;
                let voters = plan.rtv_voters.clone();
                let promoted = match self.find(epoch) {
                    Some(to)
                        if self.worlds[to].name() == plan.map
                            && self.worlds[to].target.id == ch.target.id =>
                    {
                        self.promote_with_rtv(i, to, now, voters)
                    }
                    _ => Ok(false),
                };
                match promoted {
                    Ok(true) => {
                        self.channels[i].complete();
                        self.outcome(i, ack, true);
                        for (id, attempt) in self.channels[i].waiters.take().unwrap_or_default() {
                            if self.attempt(id) != Some(attempt) {
                                continue;
                            }
                            let _ = self.navigate(id, Navigate::World(epoch), now);
                        }
                    }
                    other => {
                        let map = self.channels[i].plan().context("missing plan")?.map.clone();
                        self.failed(
                            i,
                            &map,
                            now,
                            other
                                .err()
                                .unwrap_or_else(|| anyhow::anyhow!("promotion failed")),
                        );
                    }
                }
            }
        } else if let Some(j) = self
            .worlds
            .iter()
            .position(|w| !w.quarantined && w.target.id == ch.target.id && w.name() == plan.map)
        {
            if ch.head() == Some(self.worlds[j].epoch()) {
                // Recovery of an already promoted head is idempotent.
                let ack = plan.ack;
                self.channels[i].complete();
                let promoted = self.promote(i, j, now)?;
                self.outcome(i, ack, promoted);
            } else {
                self.prewarm(i, self.worlds[j].epoch(), now)?;
            }
        } else if !self.loading(Purpose::Rotate(i)) {
            if ch.target.public() && self.busy(&plan.map, None) {
                let name = plan.map.clone();
                self.abort_rotation(
                    i,
                    &name,
                    now,
                    anyhow::anyhow!("map public elsewhere"),
                    false,
                );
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
            if hot && ch.plan().is_none() {
                if let Some(j) = self.head(i) {
                    if self.worlds[j].state.is_draining() {
                        self.promote(i, j, now)?;
                    }
                } else if ch.waiters.is_none() && now >= ch.retry_at() && self.wake(i, now).is_err()
                {
                    self.channels[i].defer_wake(now);
                }
            }
        }
        let overtime = self.config().overtime_seconds;
        for w in &mut self.worlds {
            let epoch = w.epoch();
            let channel = self.channels.iter().find(|ch| ch.head() == Some(epoch));
            w.guard(|world| world.sync_map_timer(now, overtime, channel));
        }
        self.start_load(now)
    }
}
