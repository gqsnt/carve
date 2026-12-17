//! A single cold reader. Priority is chosen at dequeue, so a hot rotation
//! waits for at most the one job already running. A slot never disappears
//! between queuing, activation and the end of asynchronous teardown.
use super::*;

impl Hub {
    pub(super) fn reservations(&self) -> impl Iterator<Item = &WorldReservation> {
        self.worlds
            .iter()
            .map(|w| &w.reservation)
            .chain(self.job.iter().map(|j| &j.load.reservation))
            .chain(self.queue.iter().map(|load| &load.reservation))
            .chain(self.retiring.iter().map(|r| &r.reservation))
    }
    pub(super) fn pending_loads(&self) -> impl Iterator<Item = &Load> {
        self.queue.iter().chain(self.job.iter().map(|j| &j.load))
    }
    pub(super) fn loading(&self, purpose: Purpose) -> bool {
        self.pending_loads().any(|load| load.purpose == purpose)
    }
    pub(super) fn busy(&self, name: &str, except: Option<u16>) -> bool {
        self.worlds
            .iter()
            .any(|w| w.target.public() && w.name() == name && Some(w.target.id) != except)
            || self
                .pending_loads()
                .any(|load| load.target.public() && load.name == name)
    }
    pub(super) fn charge(target: &Target, arena: u64) -> u64 {
        // Estimate a filled roster including boxed peers and runner capture
        // buffers. Charge every reservation for a full arena, even on a hit.
        let seat = (size_of::<Peer>() + size_of::<Session>() + size_of::<TickInput>()) as u64
            + (128 << 10);
        arena.saturating_add(size_of::<Realm>() as u64 + u64::from(target.capacity) * seat)
    }
    pub(super) fn fits(&self, r: &WorldReservation) -> bool {
        let c = self.config();
        let limit = match r.slot {
            Slot::Head(_) => 1,
            Slot::Tail => c.tail_reserve,
            Slot::Dynamic => c.max_worlds - self.channels.len() - c.tail_reserve,
        };
        let mut bytes = r.estimated_bytes;
        let mut occupied = 0;
        for other in self.reservations().filter(|v| v.slot == r.slot) {
            occupied += 1;
            bytes = bytes.saturating_add(other.estimated_bytes);
        }
        occupied < limit && (r.slot != Slot::Dynamic || bytes <= (c.dynamic_budget_mb as u64) << 20)
    }
    pub(super) fn reserve(
        &self,
        target: Target,
        name: String,
        purpose: Purpose,
        owner: Option<AccountId>,
    ) -> Result<Load> {
        let slot = match purpose {
            Purpose::Wake(_) => Slot::Head(target.id),
            Purpose::Rotate(i) if self.head(i).is_none() => Slot::Head(target.id),
            Purpose::Rotate(_) => Slot::Tail,
            Purpose::Room { .. } => Slot::Dynamic,
        };
        let warm = self.rotation.warm(&name);
        let estimate = warm
            .as_ref()
            .map_or_else(|| self.rotation.estimate(&name), |a| Ok(a.bytes()))?;
        let reservation = WorldReservation {
            slot,
            estimated_bytes: Self::charge(&target, estimate),
            owner,
        };
        ensure!(self.fits(&reservation), "world budget busy");
        Ok(Load {
            target,
            purpose,
            name,
            reservation,
            warm,
            pledges: Vec::new(),
            requested: if let Purpose::Room { caller, .. } = purpose {
                self.attempt(caller)
            } else {
                None
            },
        })
    }
    pub(super) fn queue_load(&mut self, load: Load) {
        let priority = load.priority();
        let index = self.queue.partition_point(|v| v.priority() <= priority);
        self.queue.insert(index, load);
        self.dirty = true;
    }
    pub(super) fn start_load(&mut self, now: Instant) -> Result<()> {
        if self.job.is_none()
            && let Some(mut load) = self.queue.pop_front()
        {
            let rotation = self.rotation.clone();
            let name = load.name.clone();
            let target = load.target.clone();
            let warm = load.warm.take();
            match thread::Builder::new()
                .name("carve-preload".into())
                .stack_size(4 * 1024 * 1024)
                .spawn(move || rotation.load_world(&name, &target, warm))
            {
                Ok(worker) => self.job = Some(Job { load, worker }),
                Err(e) => self.finish_load(load, Err(e.into()), now, 0)?,
            }
        }
        Ok(())
    }
    pub(super) fn loaded(&mut self, now: Instant, budget: usize) -> Result<()> {
        if let Some(job) = self.job.take_if(|j| j.worker.is_finished()) {
            let result = job
                .worker
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("map worker panic")));
            self.finish_load(job.load, result, now, budget)?;
        }
        Ok(())
    }
    fn finish_load(
        &mut self,
        load: Load,
        result: Result<Server>,
        now: Instant,
        budget: usize,
    ) -> Result<()> {
        let purpose = load.purpose;
        match purpose {
            Purpose::Rotate(i) | Purpose::Wake(i) => {
                let name = load.name.clone();
                let rotation = matches!(purpose, Purpose::Rotate(_));
                if rotation
                    && self.channels[i]
                        .planned
                        .as_ref()
                        .is_none_or(|p| p.map != name)
                {
                    if let Ok(server) = result {
                        self.discard(server, load.reservation)?;
                    }
                    return Ok(());
                }
                let ready = result.and_then(|s| self.attach(s, load, Lifecycle::Preparing, now));
                match ready {
                    Err(e) => self.failed(i, &name, now, e),
                    Ok(epoch) if rotation => self.prewarm(i, epoch, now)?,
                    Ok(epoch) => {
                        let j = self.find(epoch).context("new head missing")?;
                        self.promote(i, j, now)?;
                        let waiters = self.channels[i].waiters.take().unwrap_or_default();
                        for (id, attempt) in waiters {
                            if self.attempt(id) != Some(attempt) {
                                continue;
                            }
                            if let Err(e) = self.navigate(id, Navigate::World(epoch), now) {
                                self.note(id, format_args!("{e}"));
                            }
                        }
                    }
                }
            }
            Purpose::Room { caller, previous } => {
                self.room_loaded(load, result, caller, previous, now, budget)?
            }
        }
        Ok(())
    }
    pub(super) fn retire(
        &mut self,
        reservation: WorldReservation,
        work: impl FnOnce() + Send + 'static,
    ) -> Result<()> {
        let task = thread::Builder::new()
            .name("carve-retire".into())
            .spawn(work)?;
        self.retiring.push(Retiring { reservation, task });
        Ok(())
    }
    pub(super) fn discard(
        &mut self,
        mut server: Server,
        reservation: WorldReservation,
    ) -> Result<()> {
        self.retire(reservation, move || {
            if let Err(e) = server.flush_records() {
                eprintln!("preload discard  {e:#}");
            }
        })
    }
}
