//! One pending CRV20 destination, shared by interactive play and timed captures.
use super::{Gpu, Options, Play, PreparedScene};
use crate::loading::{LoadProgress, Progress};
use anyhow::{Context, Result};
use carve_net::{
    WorldTransition,
    world::{Destination, Phase, Prepared},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use wgpu::TextureFormat;

pub(super) fn same_scene(a: &carve_net::ServerInfo, b: &carve_net::ServerInfo) -> bool {
    a.name == b.name
        && a.map == b.map
        && a.identity.content() == b.identity.content()
        && a.physics == b.physics
        && a.mode == b.mode
        && a.capacity == b.capacity
        && a.features == b.features
}

enum Source<'a> {
    World(&'a mut Play),
    Lobby(&'a mut carve_net::Remote, [u32; 2]),
}
impl Source<'_> {
    fn attempt(&self) -> u64 {
        match self {
            Self::World(p) => p.game.local_generation(),
            Self::Lobby(..) => 0,
        }
    }
    fn transition(&self) -> Option<WorldTransition> {
        match self {
            Self::World(p) => p.game.transition(),
            Self::Lobby(r, ..) => r.transition(),
        }
    }
    fn prepared(&mut self, ready: Prepared) -> Result<()> {
        match self {
            Self::World(p) => p.game.prepared(ready),
            Self::Lobby(r, ..) => r.prepared(ready),
        }
    }
}

type Worker = JoinHandle<Result<Box<PreparedScene>>>;

/// At most one other scene can own resources. Until Commit the current
/// connection continues to predict, present, send commands and receive chat.
struct Warm {
    offer: WorldTransition,
    attempt: u64,
    worker: Option<Worker>,
    scene: Option<Box<PreparedScene>>,
    started: Instant,
    progress: Arc<LoadProgress>,
    committing: bool,
    commit_received: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Transfer {
    warm: Option<Warm>,
    // One retirement slot. Never start a second loader while the first
    // still owns its scene, map buffers or GPU uploads.
    retired: Option<Worker>,
    tried: Option<Destination>,
    failure: Option<(Destination, anyhow::Error)>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Transfer {
    pub fn progress(&self) -> Option<(&str, Destination, Progress, bool)> {
        let w = self.warm.as_ref()?;
        if w.offer.destination.automatic() {
            return None;
        }
        Some((
            &w.offer.info.map,
            w.offer.destination,
            w.progress.snapshot(),
            w.committing,
        ))
    }

    pub fn take_failure(&mut self) -> Option<anyhow::Error> {
        self.take_failed_offer().map(|(_, error)| error)
    }

    pub fn take_failed_offer(&mut self) -> Option<(Destination, anyhow::Error)> {
        self.failure.take()
    }

    fn report(&mut self, destination: Destination, error: anyhow::Error) {
        if !destination.automatic() {
            self.failure = Some((destination, error));
        }
    }

    fn fail(&mut self, source: &mut Source<'_>, destination: Destination, error: anyhow::Error) {
        let _ = source.prepared(Prepared {
            destination,
            ready: false,
        });
        self.tried = Some(destination);
        self.report(destination, error);
    }

    /// The caller publishes this refusal on the same connection. Never
    /// forget the destination here. The old Prepare may still be in flight.
    pub fn cancel_pending(&mut self) -> Option<Prepared> {
        let w = self
            .warm
            .as_ref()
            .filter(|w| !w.committing && !w.offer.destination.automatic())?;
        let destination = w.offer.destination;
        self.retire();
        Some(Prepared {
            destination,
            ready: false,
        })
    }

    pub fn cancel(&mut self) {
        self.retire();
        self.failure = None;
        self.tried = None;
    }

    fn retire(&mut self) {
        if let Some(w) = self.warm.take() {
            w.cancel.store(true, Ordering::Release);
            self.retired = w.worker;
        }
    }

    /// Only transfer ownership of the queued request after dropping the
    /// previous worker's return value, including any successful late scene.
    pub fn take_when_idle<T>(&mut self, queued: &mut Option<T>) -> Option<T> {
        if self.warm.is_none() && self.reap() {
            queued.take()
        } else {
            None
        }
    }

    fn reap(&mut self) -> bool {
        if let Some(t) = self.retired.take_if(|t| t.is_finished()) {
            let _ = t.join();
        }
        self.retired.is_none()
    }

    /// Only called at final shutdown. A blocked OS read must not hold
    /// process teardown open indefinitely.
    pub fn finish(&mut self) {
        self.cancel();
        let start = Instant::now();
        while !self.reap() {
            if start.elapsed() >= Duration::from_secs(5) {
                eprintln!("prewarm worker did not stop within 5s at shutdown");
                self.retired.take();
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn prewarm(
        &mut self,
        offer: WorldTransition,
        source: &Source<'_>,
        options: &Options,
        gpu: &Gpu,
        format: TextureFormat,
    ) -> Result<()> {
        let (lease, size) = match source {
            Source::World(p) => (p.game.resume(), p.size),
            Source::Lobby(r, size) => (r.resume(), *size),
        };
        let route = lease.context("missing Hub grant")?.preflight(offer);
        let mut options = options.clone();
        if let Source::World(p) = source {
            options.mounted.clone_from(&p.mounted);
        }
        let progress = Arc::new(LoadProgress::default());
        options.progress = progress.clone();
        // An explicit CLI BSP or cache pins the initial join only.
        // Retain the endpoint and map library across a world change.
        let address = options.connect.context("missing Hub address")?;
        options.select_remote(address);
        let gpu = gpu.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let aborted = cancel.clone();
        let started = Instant::now();
        let thread = std::thread::Builder::new()
            .name("carve-prewarm".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let running = || !aborted.load(Ordering::Acquire);
                let scene =
                    PreparedScene::load(&options, &gpu, format, size, Some(&route), running)?;
                Ok(Box::new(scene))
            })?;
        self.warm = Some(Warm {
            offer,
            attempt: source.attempt(),
            worker: Some(thread),
            scene: None,
            progress,
            committing: false,
            commit_received: None,
            cancel,
            started,
        });
        Ok(())
    }

    /// Returns true only after a Commit has activated its authenticated scene.
    pub fn poll(
        &mut self,
        old: &mut Play,
        options: &Options,
        gpu: &Gpu,
        format: TextureFormat,
    ) -> Result<bool> {
        let Some((loaded, commit)) = self.advance(Source::World(old), options, gpu, format)? else {
            return Ok(false);
        };
        loaded.activate(old, options, commit)?;
        Ok(true)
    }
    pub fn poll_lobby(
        &mut self,
        visitor: &mut Option<Box<carve_net::Remote>>,
        lobby: &mut crate::lobby::Lobby,
        gpu: &Gpu,
        format: TextureFormat,
        size: [u32; 2],
    ) -> Result<Option<Box<Play>>> {
        let Some(remote) = visitor.as_deref_mut() else {
            return Ok(None);
        };
        let source = Source::Lobby(remote, size);
        let Some((loaded, commit)) = self.advance(source, &lobby.options, gpu, format)? else {
            return Ok(None);
        };
        let remote = visitor.take().context("missing Hub session")?;
        Ok(Some(Box::new(loaded.enter(
            &lobby.options,
            *remote,
            commit,
        )?)))
    }

    fn advance(
        &mut self,
        mut source: Source<'_>,
        options: &Options,
        gpu: &Gpu,
        format: TextureFormat,
    ) -> Result<Option<(Box<PreparedScene>, Instant)>> {
        if !self.reap() {
            return Ok(None);
        }
        let incoming = source.transition();
        let Some(w) = self.warm.as_mut() else {
            if let Some(t) = incoming
                && t.phase == Phase::Prepare
                && self.tried != Some(t.destination)
            {
                self.tried = Some(t.destination);
                if let Err(e) = self.prewarm(t, &source, options, gpu, format) {
                    self.fail(&mut source, t.destination, e)
                }
            }
            return Ok(None);
        };
        let destination = w.offer.destination;
        if incoming.is_none_or(|t| t.destination != destination || t.phase == Phase::Abort) {
            self.retire();
            if incoming.is_none_or(|t| t.destination == destination) {
                self.report(
                    destination,
                    anyhow::anyhow!("The Hub withdrew this destination."),
                );
            }
            return Ok(None);
        }
        if let Some(t) = incoming
            && !same_scene(&t.info, &w.offer.info)
        {
            self.cancel();
            anyhow::ensure!(t.phase != Phase::Commit, "prepared scene changed");
            self.tried = Some(destination);
            self.fail(
                &mut source,
                destination,
                anyhow::anyhow!("preload scene changed"),
            );
            return Ok(None);
        }
        if w.attempt != source.attempt() && w.scene.is_none() {
            self.cancel();
            self.tried = Some(destination);
            self.fail(&mut source, destination, anyhow::anyhow!("attempt changed"));
            return Ok(None);
        }
        if let Some(t) = w.worker.take_if(|t| t.is_finished()) {
            match t
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("preload worker stopped")))
            {
                Ok(scene) => w.scene = Some(scene),
                Err(e) => {
                    self.warm = None;
                    self.fail(&mut source, destination, e);
                    return Ok(None);
                }
            }
            // The Hub can accept immediately. Freeze cancellation before
            // publication, independently of when its Commit reaches us.
            w.committing = true;
            source.prepared(Prepared {
                destination,
                ready: true,
            })?;
            println!(
                "Map ready  {}  {:.1} ms",
                w.offer.info.map,
                w.started.elapsed().as_secs_f64() * 1000.
            );
        }
        let Some(offer) = incoming.filter(|o| o.phase == Phase::Commit) else {
            return Ok(None);
        };
        let commit = *w.commit_received.get_or_insert_with(Instant::now);
        let scene = w.scene.as_ref().context("missing prepared scene")?;
        let entered = match source {
            Source::World(old) => scene.poll_commit(&mut old.game, offer)?,
            Source::Lobby(remote, ..) => {
                anyhow::ensure!(
                    scene
                        .level
                        .info
                        .is_some_and(|i| same_scene(&i, &offer.info))
                        && offer.info.identity.same_gameplay(scene.arena.identity),
                    "prepared scene changed"
                );
                remote.poll_commit(&scene.arena.map, offer)?
            }
        };
        if !entered {
            return Ok(None);
        }
        let loaded = w.scene.take().context("missing destination")?;
        self.warm = None;
        self.tried = None;
        Ok(Some((loaded, commit)))
    }
}

#[cfg(test)]
mod loopback;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn cancel_does_not_wait_for_prewarm_and_reaps_or_drains_on_drop() -> Result<()> {
        for drop_at_exit in [false, true] {
            let (started, ready) = mpsc::sync_channel(0);
            let (unblock, wait) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let aborted = cancel.clone();
            let stopped = Arc::new(AtomicBool::new(false));
            let done = stopped.clone();
            let worker = std::thread::spawn(move || {
                started.send(())?;
                // Even a cooperative worker can be inside an uninterruptible read.
                wait.recv_timeout(Duration::from_secs(2))?;
                anyhow::ensure!(aborted.load(Ordering::Acquire), "lost cancellation");
                if drop_at_exit {
                    std::thread::sleep(Duration::from_millis(15));
                }
                done.store(true, Ordering::Release);
                anyhow::bail!("cancelled")
            });
            let offer = WorldTransition {
                phase: Phase::Prepare,
                destination: Destination {
                    serial: 1,
                    world_epoch: 2,
                },
                info: carve_net::ServerInfo {
                    name: Default::default(),
                    map: Default::default(),
                    identity: Default::default(),
                    physics: carve_sim::Physics::SURF,
                    mode: carve_sim::Mode::Surf,
                    players: 1,
                    capacity: 2,
                    features: 0,
                },
            };
            let mut transfer = Transfer {
                warm: Some(Warm {
                    offer,
                    attempt: 1,
                    worker: Some(worker),
                    scene: None,
                    started: Instant::now(),
                    committing: false,
                    progress: Arc::default(),
                    commit_received: None,
                    cancel: cancel.clone(),
                }),
                tried: Some(offer.destination),
                retired: None,
                failure: None,
            };
            ready.recv_timeout(Duration::from_secs(2))?;
            let start = Instant::now();
            transfer.warm.as_mut().unwrap().committing = true;
            assert!(transfer.cancel_pending().is_none());
            assert!(!cancel.load(Ordering::Acquire));
            transfer.warm.as_mut().unwrap().committing = false;
            assert_eq!(
                transfer.cancel_pending(),
                Some(Prepared {
                    destination: offer.destination,
                    ready: false
                })
            );
            assert_eq!(transfer.tried, Some(offer.destination));
            assert!(transfer.cancel_pending().is_none());
            assert!(transfer.take_failure().is_none());
            assert!(transfer.progress().is_none());
            let elapsed = start.elapsed();
            println!(
                "Transfer::cancel blocked-worker elapsed={elapsed:?} drain_on_drop={drop_at_exit}"
            );
            assert!(elapsed < Duration::from_millis(5));
            assert!(cancel.load(Ordering::Acquire));
            assert!(transfer.warm.is_none() && transfer.tried.is_some());
            transfer.cancel();
            assert!(transfer.tried.is_none());
            let mut queued = Some("resume");
            assert!(transfer.take_when_idle(&mut queued).is_none());
            assert_eq!(queued, Some("resume"));
            assert!(!transfer.reap());
            assert!(!stopped.load(Ordering::Acquire));
            unblock.send(())?;
            if !drop_at_exit {
                while !transfer.reap() {
                    assert!(start.elapsed() < Duration::from_secs(2));
                    std::thread::yield_now();
                }
                assert!(transfer.retired.is_none());
                assert_eq!(transfer.take_when_idle(&mut queued), Some("resume"));
                assert!(transfer.take_when_idle(&mut queued).is_none());
            }
            drop(transfer);
            assert!(stopped.load(Ordering::Acquire));
        }
        Ok(())
    }
}
