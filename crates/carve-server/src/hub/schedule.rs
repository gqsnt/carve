use super::*;

impl Hub {
    fn retire(&mut self, work: impl FnOnce() + Send + 'static) -> Result<()> {
        self.retiring.push(
            thread::Builder::new()
                .name("carve-retire".into())
                .spawn(work)?,
        );
        Ok(())
    }
    pub(super) fn discard(&mut self, mut server: Server) -> Result<()> {
        self.retire(move || {
            if let Err(e) = server.flush_records() {
                eprintln!("preload discard  {e:#}");
            }
            // Worker queues join when the server is dropped, also on failure.
            drop(server);
        })
    }
    pub(super) fn enqueue(&mut self, caller: SessionId, map: &str, now: Instant) -> Result<()> {
        let name = self.rotation.resolve(map)?;
        ensure!(
            self.rotation
                .cycle
                .iter()
                .any(|m| m.eq_ignore_ascii_case(name)),
            "not in this rotation"
        );
        ensure!(
            self.index(name).is_none() && self.job.as_ref().is_none_or(|j| j.name != name),
            "map already available or loading"
        );
        let place = self
            .rallies
            .enqueue(caller, name, now, &self.rotation.config.hub)?;
        self.note(
            caller,
            format_args!("Rally queued  •  #{place}  •  opens at 15 runners"),
        );
        Ok(())
    }
    fn begin(&mut self, name: String, purpose: Purpose) -> Result<()> {
        ensure!(self.job.is_none(), "loader busy");
        let rotation = self.rotation.clone();
        let path = name.clone();
        let worker = thread::Builder::new()
            .name("carve-preload".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || rotation.load(&path))?;
        self.job = Some(Job {
            name,
            purpose,
            worker,
        });
        Ok(())
    }
    fn outcome(&mut self, ack: Option<i64>, ok: bool) {
        if let Some(seq) = ack {
            self.finished_seq = self.finished_seq.max(seq);
            self.activation = None;
            self.acknowledge = Some((seq, ok));
            self.retry_control()
        }
    }
    fn retry_control(&mut self) {
        if let Some((seq, ok)) = self.acknowledge
            && self.control.complete(seq, ok).is_ok()
        {
            self.acknowledge = None;
        }
        if let Some(name) = &self.blocked_request
            && self.control.request(name.clone()).is_ok()
        {
            self.blocked_request = None;
        }
    }
    fn failed(&mut self, name: &str, now: Instant, why: anyhow::Error) -> Result<()> {
        eprintln!("Hub could not load {name}  {why:#}");
        if let Some(plan) = self.planned.take() {
            self.outcome(plan.ack, false)
        }
        if let Some(i) = self.featured() {
            self.worlds[i]
                .game
                .server
                .broadcast(format_args!("Could not load {name}. Current map retained."));
            self.worlds[i].state = Lifecycle::Featured {
                until: now + seconds(self.config().featured_seconds),
            };
        }
        Ok(())
    }
    fn loaded(&mut self, now: Instant, budget: usize) -> Result<()> {
        let Some(job) = self.job.take_if(|j| j.worker.is_finished()) else {
            return Ok(());
        };
        let result = job
            .worker
            .join()
            .unwrap_or_else(|_| Err(anyhow::anyhow!("map worker panic")));
        match job.purpose {
            Purpose::Rotate { .. } => {
                let ready = result.and_then(|s| self.attach(s, Lifecycle::Preparing, now));
                match ready {
                    Ok(epoch) => self.prewarm(epoch, now)?,
                    Err(e) => self.failed(&job.name, now, e)?,
                }
            }
            Purpose::Rally(id) => {
                let present = self.locate(id).is_some();
                if !present || self.rally_count() >= budget {
                    if let Ok(server) = result {
                        self.discard(server)?;
                    }
                    if present {
                        self.rallies.defer(id, job.name);
                    }
                    return Ok(());
                }
                let ready = result.and_then(|s| {
                    if !self.config().permits(s.host.map_tier()) {
                        self.discard(s)?;
                        anyhow::bail!("map outside Rally tier range");
                    }
                    self.attach(
                        s,
                        Lifecycle::Rally {
                            until: now + seconds(self.config().rally_seconds),
                        },
                        now,
                    )
                });
                match ready {
                    Ok(epoch) => {
                        for w in &mut self.worlds {
                            if matches!(
                                w.state,
                                Lifecycle::Featured { .. } | Lifecycle::Rally { .. }
                            ) {
                                w.game.server.broadcast(format_args!(
                                    "Rally  •  {}  •  !world {epoch}",
                                    job.name
                                ));
                            }
                        }
                        if let Err(e) = self.navigate(id, Navigate::World(epoch), now) {
                            self.note(id, format_args!("{e}"))
                        }
                    }
                    Err(e) => {
                        eprintln!("Rally failed  {e:#}");
                        self.note(id, format_args!("Rally failed  •  {e}"))
                    }
                }
            }
        }
        Ok(())
    }
    pub(super) fn rally_count(&self) -> usize {
        self.worlds
            .iter()
            .filter(|w| matches!(w.state, Lifecycle::Rally { .. }))
            .count()
    }
    fn prewarm(&mut self, epoch: u32, now: Instant) -> Result<()> {
        let j = self.find(epoch).context("prewarm target missing")?;
        self.planned
            .as_mut()
            .context("missing rotation plan")?
            .ready = Some(epoch);
        if let Some(i) = self.featured()
            && i != j
        {
            for p in 0..self.worlds[i].game.peers.len() {
                if self.worlds[i].game.peers[p].is_some() {
                    let _ = self.prepare(i, p, j, true, None, now);
                }
            }
        }
        Ok(())
    }
    pub(super) fn promote(&mut self, to: usize, now: Instant) -> Result<()> {
        let config = &self.rotation.config.hub;
        self.worlds[to].state.promote(now, config)?;
        for (i, w) in self.worlds.iter_mut().enumerate() {
            if i != to && w.state.featured() {
                w.state = Lifecycle::Overtime
            }
            w.game.server.host.set_featured(i == to);
        }
        let w = &self.worlds[to];
        println!("Featured  {}  generation {}", w.name(), w.epoch());
        self.dirty = true;
        Ok(())
    }
    pub(super) fn rotate(&mut self, now: Instant) -> Result<()> {
        if self.acknowledge.is_some() {
            return Ok(());
        }
        if self.planned.is_none() {
            if let Some(cmd) = self.pending.take() {
                match self.rotation.resolve(&cmd.map) {
                    Ok(name) => {
                        self.planned = Some(RotationPlan {
                            map: name.into(),
                            due: now + self.config().countdown(),
                            ack: Some(cmd.seq),
                            ready: None,
                        })
                    }
                    Err(_) => self.outcome(Some(cmd.seq), false),
                }
            } else if let Some(i) = self.featured() {
                let w = &mut self.worlds[i];
                let Lifecycle::Featured { until } = &mut w.state else {
                    return Ok(());
                };
                if let Some(d) = w.game.server.host.take_extension() {
                    *until += d
                }
                let countdown = self.rotation.config.hub.countdown();
                let (map, due) = if let Some(map) = w.game.server.host.take_change() {
                    (map, now + countdown)
                } else if *until <= now + countdown {
                    let cycle = &self.rotation.cycle;
                    let p = cycle
                        .iter()
                        .position(|m| m == w.game.info.map.as_str())
                        .map_or(0, |p| (p + 1) % cycle.len());
                    (cycle[p].clone(), *until)
                } else {
                    return Ok(());
                };
                self.planned = Some(RotationPlan {
                    map,
                    due,
                    ack: None,
                    ready: None,
                });
            }
        }
        if let Some(plan) = &self.planned {
            if let Some(epoch) = plan.ready {
                if let Some(seq) = plan.ack
                    && self.activation != Some((seq, true))
                {
                    if self.activation.is_none() && self.control.activate(seq).is_ok() {
                        self.activation = Some((seq, false));
                    }
                    return Ok(());
                }
                if now >= plan.due {
                    let plan = self.planned.take().context("missing plan")?;
                    if let Some(to) = self.find(epoch) {
                        self.promote(to, now)?;
                        self.outcome(plan.ack, true);
                    } else {
                        self.outcome(plan.ack, false)
                    }
                }
            } else if let Some(i) = self.index(&plan.map) {
                if self.worlds[i].state.featured() {
                    // A replayed persisted command is already satisfied.
                    let ack = plan.ack;
                    self.planned = None;
                    self.worlds[i].state = Lifecycle::Featured {
                        until: now + seconds(self.config().featured_seconds),
                    };
                    self.outcome(ack, true);
                } else {
                    self.prewarm(self.worlds[i].epoch(), now)?;
                }
            } else if self.job.is_none()
                && self.worlds.len() < self.config().max_worlds
                && self.retiring.len() < self.config().max_worlds
            {
                let map = plan.map.clone();
                let purpose = Purpose::Rotate {
                    ack: plan.ack,
                    due: plan.due,
                };
                if let Err(e) = self.begin(map.clone(), purpose) {
                    self.failed(&map, now, e)?
                }
            }
        }
        Ok(())
    }
    fn cleanup(&mut self, now: Instant) -> Result<()> {
        let protected = self.planned.as_ref().and_then(|p| p.ready);
        let away = seconds(self.config().afk_seconds);
        let maintain = now >= self.housekeeping;
        if maintain {
            self.housekeeping = now + seconds(1);
            if let Err(e) = self.control.population(self.population() as u16) {
                eprintln!("Hub heartbeat  {e}")
            }
        }
        let mut i = 0;
        while i < self.worlds.len() {
            let w = &mut self.worlds[i];
            if maintain && !w.quarantined {
                for p in 0..w.game.peers.len() {
                    let Some(peer) = &w.game.peers[p] else {
                        continue;
                    };
                    if now.saturating_duration_since(peer.last_active) > away
                        && now.saturating_duration_since(peer.last) < EXPIRY
                        && peer.travel.is_none()
                        && w.game
                            .server
                            .session(p)
                            .is_some_and(|s| !s.protected_run() && !s.runner.watching())
                    {
                        w.game.server.leave(p);
                    }
                }
                w.game.disconnect_removed();
            }
            let old = w.state;
            w.state
                .advance(now, w.population() != 0, protected == Some(w.epoch()));
            self.dirty |= old != w.state;
            if w.state == Lifecycle::Despawned || w.quarantined {
                let mut dead = self.worlds.swap_remove(i);
                self.traffic.include_world(dead.game.traffic);
                println!("Despawned  {} generation {}", dead.name(), dead.epoch());
                self.retire(move || {
                    if !dead.quarantined
                        && let Err(e) = dead.game.server.flush_records()
                    {
                        eprintln!("retirement  {e}")
                    }
                })?;
                self.dirty = true;
                continue;
            }
            i += 1;
        }
        self.retiring.retain(|h| !h.is_finished());
        if self.featured().is_none() {
            if let Some(i) = self.worlds.iter().position(|w| w.state.role().is_some()) {
                self.promote(i, now)?;
            } else if self.planned.is_none() {
                self.planned = Some(RotationPlan {
                    map: self.rotation.first.clone(),
                    ack: None,
                    due: now,
                    ready: None,
                });
            }
        }
        Ok(())
    }
    pub(super) fn schedule(&mut self, now: Instant) -> Result<()> {
        self.retry_control();
        while let Some(event) = self.control.poll() {
            match event {
                Update::Persisted(seq) => println!("Persisted  {seq}"),
                Update::Stale(seq) => {
                    if self.planned.as_ref().and_then(|p| p.ack) == Some(seq) {
                        self.planned = None;
                        self.activation = None;
                    }
                    eprintln!("Control request {seq} already closed")
                }
                Update::Pending(command) => {
                    if command.seq <= self.finished_seq {
                        continue;
                    }
                    if command.activated {
                        self.activation = Some((command.seq, true));
                    }
                    if self.planned.as_ref().and_then(|p| p.ack) != Some(command.seq) {
                        self.pending = Some(command)
                    }
                }
                Update::Applied(seq) => println!("Applied  {seq}"),
                Update::Failed(seq) => eprintln!("Failed  {seq}"),
                Update::Error(e) => eprintln!("Hub control storage  {e}"),
                Update::Presence(p) => self.global = p,
            }
        }
        self.cleanup(now)?;
        let budget = self.rallies.budget(now, self.population());
        self.loaded(now, budget)?;
        self.rotate(now)?;
        if self.job.is_none()
            && self.planned.is_none()
            && self.rally_count() < budget
            && self.worlds.len() < self.config().max_worlds
            && self.retiring.len() < self.config().max_worlds
            && let Some((id, map)) = self.rallies.next()
            && self.locate(id).is_some()
        {
            if self.index(&map).is_some() {
                self.note(id, format_args!("Rally map already active"))
            } else if let Err(e) = self.begin(map, Purpose::Rally(id)) {
                self.note(id, format_args!("Rally failed  •  {e}"))
            }
        }
        Ok(())
    }
}
