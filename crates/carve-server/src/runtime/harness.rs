use super::*;
use crate::test_support::{ChannelStatus, RuntimeHarness, Snapshot, WorldStatus};
use std::sync::atomic::Ordering;

impl RuntimeHarness {
    pub fn bind(rotation: Rotation) -> Result<Self> {
        Ok(Self(ServerRuntime::bind(rotation)?))
    }
    /// Advance the same scheduler, using the supplied timestamp for every
    /// catch-up round. Use step() instead for wall-clock latency measurements.
    pub fn advance_to(&mut self, now: Instant) -> Result<()> {
        self.0.run_due(now, None)
    }
    pub fn flush(&mut self) -> Result<()> {
        for w in &mut self.0.worlds {
            w.game.server.flush_records()?;
        }
        Ok(())
    }
    pub fn read_pending(&self, world: usize, slot: usize) -> bool {
        self.world(world)
            .session(slot)
            .is_some_and(|s| s.browse.waiting)
    }
    pub fn fail_next_leave_poll(&mut self) {
        self.0.lobby.fail_leave_poll = true;
    }
    pub fn leave_poll_failed(&self) -> bool {
        !self.0.lobby.fail_leave_poll
    }
    pub fn malformed_tools(&mut self, session: SessionId, invalid: bool) -> Result<()> {
        let (i, p) = self.locate(session).context("not in a channel")?;
        self.0.worlds[i].game.peers[p]
            .as_mut()
            .context("missing peer")?
            .malformed_tools = invalid;
        Ok(())
    }
    pub fn lose_leave_ack(&mut self, session: SessionId) -> Result<()> {
        let (i, p) = self.locate(session).context("not in a channel")?;
        self.0.worlds[i].game.peers[p]
            .as_mut()
            .context("missing peer")?
            .link
            .lose_leave_ack = true;
        Ok(())
    }
    pub fn lobby_confirmed(&self, session: SessionId) -> bool {
        self.0
            .lobby
            .sessions
            .get(&session)
            .is_some_and(|v| !v.draining_inputs && !v.link.lose_leave_ack)
    }
    pub fn inject_loader_delay(&mut self, delay: Duration) {
        self.0.loader.delay = delay;
    }
    pub fn inject_verifier_delay(&self, delay: Duration) {
        self.service().counters().verifier_delay_ns.store(
            delay.as_nanos().min(u128::from(u64::MAX)) as u64,
            Ordering::Release,
        );
    }
    pub fn tick_load(&self, i: usize) -> (u32, u8) {
        let w = &self.0.worlds[i];
        (w.overrun_streak, w.game.load)
    }
    pub fn inject_tick_delay(&mut self, i: usize, delay: Duration) {
        self.0.worlds[i].game.planted_delay = delay;
    }
    pub fn inject_inputs(&mut self, i: usize, accepted: fn(&World, &mut [Option<TickInput>])) {
        self.0.worlds[i].game.accepted = Some(accepted);
    }
    pub fn snapshot(&self) -> Snapshot {
        let h = &self.0;
        Snapshot {
            worlds: h.worlds.len(),
            next_generation: h.next_generation,
            loading: h.loader.job.is_some(),
            queued: h.loader.queue.len(),
            retiring: h.retiring.len(),
            reservations: h.reservations().count(),
            directory_encodes: h.directory.encodes,
            arena_loads: h.rotation.arena_loads(),
            verifications: self
                .service()
                .counters()
                .verifications
                .load(Ordering::Acquire),
        }
    }
    pub fn status(&self, i: usize) -> WorldStatus<'_> {
        let w = &self.0.worlds[i];
        WorldStatus {
            id: w.id,
            state: w.state,
            info: w.game.info(),
            next: w.next,
            traffic: w.game.traffic,
            timings: &w.timings,
            evacuating: w.evacuating,
            quarantined: w.quarantined,
            probes: w.game.probes(),
        }
    }
    pub fn channel(&self, i: usize) -> ChannelStatus {
        let c = &self.0.channels[i];
        ChannelStatus {
            lease: c.lease(),
            candidate_builds: c.candidate_builds,
            election: c.plan().and_then(|p| p.election),
            voters: c
                .plan()
                .and_then(|p| p.rtv_voters.as_ref())
                .map(|v| v.len()),
            due: c.plan().map(|p| p.due),
            ready: c.plan().and_then(|p| p.ready),
            pending: c.pending.len(),
            activation: c.activation,
            acknowledge: c.acknowledge,
            finished_seq: c.finished_seq,
            cursor: c.cursor,
            waiters: c.waiters.as_ref().map_or(0, Vec::len),
        }
    }
    pub fn config(&self) -> &Config {
        self.0.config()
    }
    pub fn pool(&self, channel: usize) -> &[String] {
        self.0.channels[channel].target.maps()
    }
    pub fn service(&self) -> &carve_db::StorageService {
        self.0
            .rotation
            .storage
            .as_ref()
            .expect("configured test storage")
    }
    pub fn world(&self, i: usize) -> &World {
        &self.0.worlds[i].game.server
    }
    pub fn world_mut(&mut self, i: usize) -> &mut World {
        &mut self.0.worlds[i].game.server
    }
    pub fn head(&self, channel: usize) -> Option<usize> {
        self.0.head(channel)
    }
    pub fn find(&self, epoch: u32) -> Option<usize> {
        self.0.find(epoch)
    }
    pub fn locate(&self, id: SessionId) -> Option<(usize, usize)> {
        self.0.locate(id)
    }
    pub fn granted_epoch(&self, id: SessionId) -> Option<u32> {
        self.0.grants.get(&id).map(|g| g.epoch)
    }
    pub fn arrival(&self, prior: Option<&auth::Resume>) -> Option<usize> {
        prior
            .and_then(auth::Resume::session_id)
            .and_then(|id| self.0.grants.get(&id))
            .and_then(|g| self.find(g.epoch))
            .or_else(|| self.0.gravity())
    }
    pub fn warm(&self, name: &str) -> Option<Arc<Arena>> {
        self.0.rotation.warm(name)
    }
    pub fn load(&self, channel: usize, name: &str) -> Result<World> {
        self.0
            .rotation
            .load_world(name, &self.0.channels[channel].target, None)
    }
    pub fn mount(
        &mut self,
        channel: usize,
        world: World,
        state: Lifecycle,
        now: Instant,
    ) -> Result<u32> {
        let target = self.0.channels[channel].target.clone();
        let load = self
            .0
            .reserve(target, world.arena.name.clone(), Purpose::Rotate(channel))?;
        self.0.attach(world, load, state, now)
    }
    /// Simulate a loader completing after cancellation. Normal stale-job
    /// handling must schedule teardown away from the release thread.
    pub fn finish_cancelled_load(&mut self, channel: usize, world: World) -> Result<()> {
        ensure!(self.0.loader.job.is_none(), "loader busy");
        let target = self.0.channels[channel].target.clone();
        let load = self
            .0
            .reserve(target, world.arena.name.clone(), Purpose::Rotate(channel))?;
        let worker = thread::spawn(move || Ok(world));
        while !worker.is_finished() {
            thread::yield_now();
        }
        self.0.loader.job = Some(Job { load, worker });
        Ok(())
    }
    pub fn plan(&mut self, channel: usize, map: &str, due: Instant) {
        self.0.channels[channel].select(map.into(), due, None, None);
    }
    pub fn cancel_plan(&mut self, channel: usize) -> Option<u32> {
        self.0.channels[channel].cancel()?.ready
    }
    pub fn prewarm(&mut self, channel: usize, epoch: u32, now: Instant) -> Result<()> {
        self.0.prewarm(channel, epoch, now)
    }
    pub fn promote(&mut self, channel: usize, i: usize, now: Instant) -> Result<()> {
        ensure!(self.0.promote(channel, i, now)?, "world quarantined");
        Ok(())
    }
    pub fn detach(&mut self, i: usize, now: Instant) -> Result<()> {
        self.0.detach(i, None, now)
    }
    pub fn rotate(&mut self, channel: usize, now: Instant) -> Result<()> {
        self.0.rotate(channel, now)
    }
    pub fn activate(&self, seq: i64) -> Result<()> {
        self.0
            .control
            .as_ref()
            .context("missing control")?
            .activate(seq)
    }
    pub fn schedule(&mut self, now: Instant) -> Result<()> {
        self.0.schedule(now)
    }
    pub fn maintain_at(&mut self, now: Instant) {
        self.0.housekeeping = now;
    }
    pub fn release_at(&mut self, i: usize, now: Instant) {
        let w = &mut self.0.worlds[i];
        w.next = now;
        w.idle = false;
    }
    pub fn release_all(&mut self, now: Instant) {
        for i in 0..self.0.worlds.len() {
            self.release_at(i, now)
        }
    }
    pub fn reset_timings(&mut self) {
        for w in &mut self.0.worlds {
            w.timings = Default::default();
        }
    }
    pub fn tick(&mut self, i: usize, now: Instant) -> TickStats {
        self.0.worlds[i].game.tick(&self.0.net, now)
    }
    pub fn released_tick(&mut self, i: usize, now: Instant, due: Instant) -> Duration {
        self.0.worlds[i].game.released_tick(&self.0.net, now, due)
    }
    pub fn panic_on_admission(&mut self, destination: usize) {
        self.0.worlds[destination].panic_on_join = true;
    }
    /// Inject at the actual admission boundary after transfer validation.
    pub fn assert_isolated_join_panic(
        &mut self,
        id: SessionId,
        destination: Destination,
    ) -> Result<()> {
        let h = &mut self.0;
        let (i, p) = h.locate(id).context("source missing")?;
        let j = h
            .find(destination.world_epoch)
            .context("destination missing")?;
        let routes = h.routes.clone();
        let grants = h.grants.clone();
        let exchanges = h.exchanges.clone();
        let heads = h
            .channels
            .iter()
            .map(|ch| (ch.head(), ch.lease(), ch.ticket()))
            .collect::<Vec<_>>();
        h.worlds[j].panic_on_join = true;
        assert!(h.enter(i, p, destination, Instant::now()).is_err());
        assert!(h.worlds[j].quarantined);
        assert!(
            h.worlds
                .iter()
                .enumerate()
                .all(|(n, w)| (n == j) == w.quarantined)
        );
        assert_eq!(routes, h.routes);
        assert!(exchanges == h.exchanges);
        assert_eq!(grants.len(), h.grants.len());
        for (session, grant) in grants {
            let other = &h.grants[&session];
            assert_eq!(
                (grant.epoch, grant.expires, grant.watch, grant.account),
                (other.epoch, other.expires, other.watch, other.account)
            );
        }
        assert!(
            heads.into_iter().eq(h
                .channels
                .iter()
                .map(|ch| (ch.head(), ch.lease(), ch.ticket())))
        );
        Ok(())
    }
    pub fn inject_panic(&mut self, i: usize) {
        self.0.worlds[i].guard(|_| panic!("intentional per-world panic fixture"))
    }
    pub fn poll(&mut self, now: Instant) -> io::Result<()> {
        self.0
            .drain_until(now, Instant::now() + Duration::from_millis(2))
    }
    pub fn drain_until(&mut self, now: Instant, until: Instant) -> io::Result<()> {
        self.0.drain_until(now, until)
    }
    pub fn discard_datagram(&self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.net.socket.recv(bytes)
    }
    pub fn drain_commands(&mut self, now: Instant) {
        self.0.drain_commands(now)
    }
    pub fn transfers(&mut self, now: Instant) {
        self.0.transfers(now)
    }
    pub fn navigate(&mut self, id: SessionId, nav: Navigate, now: Instant) -> Result<()> {
        self.0.navigate(id, nav, now)
    }
    pub fn travelling(&self, i: usize, p: usize) -> bool {
        self.0.worlds[i].game.peers[p]
            .as_ref()
            .is_some_and(|v| v.link.travel.is_some())
    }
    pub fn cancel_travel(&mut self, i: usize, p: usize) -> Result<()> {
        self.0.worlds[i].game.peers[p]
            .as_mut()
            .context("peer")?
            .link
            .travel = None;
        Ok(())
    }
    pub fn last_seen(&mut self, i: usize, p: usize, at: Instant) -> Result<()> {
        self.0.worlds[i].game.peers[p]
            .as_mut()
            .context("peer")?
            .link
            .last = at;
        Ok(())
    }
    pub fn last_active(&mut self, i: usize, p: usize, at: Instant) -> Result<()> {
        self.0.worlds[i].game.peers[p]
            .as_mut()
            .context("peer")?
            .last_active = at;
        Ok(())
    }
}

impl RuntimeHarness {
    pub fn hold_retirement(&mut self, channel: usize) -> Result<std::sync::mpsc::Sender<()>> {
        let target = self.0.channels[channel].target.clone();
        let name = target.maps()[0].clone();
        let load = self.0.reserve(target, name, Purpose::Wake(channel))?;
        let (tx, rx) = std::sync::mpsc::channel();
        self.0.retire(load.reservation, move || {
            let _ = rx.recv();
        })?;
        Ok(tx)
    }
    pub fn plan_activation(&mut self, channel: usize, map: &str, due: Instant, seq: i64) {
        self.0.channels[channel].select(map.into(), due, Some(seq), None);
    }
    pub fn queued_maps(&self) -> impl Iterator<Item = &str> {
        self.0.loader.queue.iter().map(|l| l.name.as_str())
    }
    pub fn attempt(&self, id: SessionId) -> Option<(u32, u64)> {
        self.0.attempt(id)
    }
    pub fn waiting(&self, channel: usize, id: SessionId) -> bool {
        self.0.channels[channel]
            .waiters
            .as_ref()
            .is_some_and(|ids| {
                ids.iter()
                    .any(|&(u, a)| u == id && Some(a) == self.attempt(u))
            })
    }
    pub fn watch_only(&self, i: usize, p: usize) -> bool {
        self.world(i).session(p).is_some_and(|s| s.watch_only)
    }
    pub fn directory(&self, id: SessionId) -> Result<HubSummary> {
        Ok(self.0.summary(self.0.viewer(id)?.grants))
    }
    pub fn publish(&mut self) {
        self.0.publish(Instant::now())
    }
    pub fn corrupt_directory(&mut self, i: usize, p: usize, until: Instant) -> Result<()> {
        self.0.dirty = false;
        self.0.summary_at = until;
        let peer = self.0.worlds[i].game.peers[p]
            .as_mut()
            .context("missing peer")?;
        peer.link.state.publish(Key::Hub, Some(Arc::from([255])))?;
        Ok(())
    }
}
impl RuntimeHarness {
    pub fn swap_routes(&mut self, a: usize, b: usize) {
        self.0.worlds.swap(a, b);
        for i in self.0.routes.values_mut() {
            if *i == a {
                *i = b
            } else if *i == b {
                *i = a
            }
        }
    }
}
