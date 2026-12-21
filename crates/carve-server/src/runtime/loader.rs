//! A single cold reader. Priority is chosen at dequeue, so a hot rotation
//! waits for at most the one job already running. A slot never disappears
//! between queuing, activation and the end of asynchronous teardown.
use super::*;

impl ServerRuntime {
    pub(super) fn reservations(&self) -> impl Iterator<Item = &WorldReservation> {
        self.worlds
            .iter()
            .map(|w| &w.reservation)
            .chain(self.loader.job.iter().map(|j| &j.load.reservation))
            .chain(self.loader.queue.iter().map(|load| &load.reservation))
            .chain(self.retiring.iter().map(|r| &r.reservation))
    }
    pub(super) fn pending_loads(&self) -> impl Iterator<Item = &Load> {
        self.loader
            .queue
            .iter()
            .chain(self.loader.job.iter().map(|j| &j.load))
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
    fn fits(&self, r: &WorldReservation) -> bool {
        let limit = match r.slot {
            Slot::Head(_) => 1,
            Slot::Tail => self.config().tail_reserve,
            Slot::Solo(room) => return self.room_available(room),
        };
        self.reservations().filter(|v| v.slot == r.slot).count() < limit
    }
    pub(super) fn reserve(&self, target: Target, name: String, purpose: Purpose) -> Result<Load> {
        let slot = match purpose {
            Purpose::Wake(_) => Slot::Head(target.id),
            Purpose::Solo(request) => Slot::Solo(request.room),
            Purpose::Rotate(i) if self.head(i).is_none() => Slot::Head(target.id),
            Purpose::Rotate(_) => Slot::Tail,
        };
        let warm = self.rotation.warm(&name);
        let reservation = WorldReservation { slot };
        if matches!(slot, Slot::Solo(_)) {
            ensure!(
                self.fits(&reservation),
                "All Solo Rooms are in use. Try again shortly."
            );
        } else {
            ensure!(self.fits(&reservation), "world budget busy");
        }
        let ticket = match purpose {
            Purpose::Rotate(i) => self.channels[i].ticket(),
            _ => None,
        };
        Ok(Load {
            ticket,
            target,
            purpose,
            name,
            reservation,
            warm,
        })
    }
    pub(super) fn queue_load(&mut self, load: Load) {
        self.occupancy = self.occupancy.wrapping_add(1);
        let priority = load.priority();
        let index = self
            .loader
            .queue
            .partition_point(|v| v.priority() <= priority);
        self.loader.queue.insert(index, load);
        self.dirty = true;
    }
    pub(super) fn start_load(&mut self, now: Instant) -> Result<()> {
        if self.loader.job.is_none()
            // Releasing a private seat is immediate. Bound asynchronous
            // teardown separately, without delaying rotation or public wakes.
            && self.loader.queue.front().is_some_and(|load|
                !matches!(load.purpose,Purpose::Solo(_)) ||
                self.retiring.iter().filter(|r|matches!(r.reservation.slot,Slot::Solo(_))).count()<self.config().solo_reserve)
            && let Some(mut load) = self.loader.queue.pop_front()
        {
            let rotation = self.rotation.clone();
            let name = load.name.clone();
            let target = load.target.clone();
            let warm = load.warm.take();
            #[cfg(feature = "test-support")]
            let delay = self.loader.delay;
            match thread::Builder::new()
                .name("carve-preload".into())
                .stack_size(4 * 1024 * 1024)
                .spawn(move || {
                    #[cfg(feature = "test-support")]
                    if !delay.is_zero() {
                        thread::sleep(delay);
                    }
                    rotation.load_world(&name, &target, warm)
                }) {
                Ok(worker) => self.loader.job = Some(Job { load, worker }),
                Err(e) => self.finish_load(load, Err(e.into()), now)?,
            }
        }
        Ok(())
    }
    pub(super) fn loaded(&mut self, now: Instant) -> Result<()> {
        if let Some(job) = self.loader.job.take_if(|j| j.worker.is_finished()) {
            let result = job
                .worker
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("map worker panic")));
            self.finish_load(job.load, result, now)?;
        }
        Ok(())
    }
    fn finish_load(&mut self, load: Load, result: Result<Server>, now: Instant) -> Result<()> {
        self.occupancy = self.occupancy.wrapping_add(1);
        let purpose = load.purpose;
        match purpose {
            Purpose::Solo(request) => return self.finish_room(request, load, result, now),
            Purpose::Rotate(i) | Purpose::Wake(i) => {
                let name = load.name.clone();
                let rotation = matches!(purpose, Purpose::Rotate(_));
                if rotation
                    && (load.ticket.is_none()
                        || load.ticket != self.channels[i].ticket()
                        || self.channels[i]
                            .plan()
                            .is_none_or(|p| p.map != name || p.ready.is_some()))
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
                        if !self.promote(i, j, now)? {
                            self.failed(i, &name, now, anyhow::anyhow!("promotion quarantined"));
                            return Ok(());
                        }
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
            .spawn(move || {
                if catch_unwind(AssertUnwindSafe(work)).is_err() {
                    eprintln!("world retirement panicked");
                }
            })?;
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
