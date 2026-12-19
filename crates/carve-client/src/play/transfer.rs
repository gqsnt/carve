//! One pending CRV20 destination, shared by interactive play and timed captures.
use super::{Gpu, Options, Play, PreparedScene};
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

type Worker = JoinHandle<Result<Box<PreparedScene>>>;

/// At most one other scene can own resources. Until Commit the current
/// connection continues to predict, present, send commands and receive chat.
struct Warm {
    offer: WorldTransition,
    attempt: u64,
    worker: Option<Worker>,
    scene: Option<Box<PreparedScene>>,
    started: Instant,
    committing: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Transfer {
    warm: Option<Warm>,
    // One retirement slot. Never start a second loader while the first
    // still owns its scene, map buffers or GPU uploads.
    retired: Option<Worker>,
    tried: Option<Destination>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Transfer {
    pub fn cancel(&mut self) {
        if let Some(w) = self.warm.take() {
            w.cancel.store(true, Ordering::Release);
            self.retired = w.worker;
        }
        self.tried = None;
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
        play: &Play,
        options: &Options,
        gpu: &Gpu,
        format: TextureFormat,
    ) -> Result<()> {
        let route = play
            .game
            .resume()
            .context("missing Hub grant")?
            .preflight(offer);
        let mut options = options.clone();
        // An explicit CLI BSP or cache pins the initial join only.
        // Retain the endpoint and map library across a world change.
        let address = options.connect.context("missing Hub address")?;
        options.select_remote(address);
        let size = play.size;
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
            attempt: play.game.attempt(),
            worker: Some(thread),
            scene: None,
            committing: None,
            cancel,
            started,
        });
        Ok(())
    }

    fn fail(p: &mut Play, destination: Destination, e: anyhow::Error) {
        let _ = p.game.prepared(Prepared {
            destination,
            ready: false,
        });
        p.ui.message(&format!("Transfer cancelled  •  {e}"));
    }

    /// Returns true only after a Commit has activated its authenticated scene.
    pub fn poll(
        &mut self,
        old: &mut Play,
        options: &Options,
        gpu: &Gpu,
        format: TextureFormat,
    ) -> Result<bool> {
        if !self.reap() {
            return Ok(false);
        }
        let incoming = old.game.transition();
        let Some(w) = self.warm.as_mut() else {
            if let Some(t) = incoming
                && t.phase == Phase::Prepare
                && self.tried != Some(t.destination)
            {
                self.tried = Some(t.destination);
                if let Err(e) = self.prewarm(t, old, options, gpu, format) {
                    Self::fail(old, t.destination, e)
                }
            }
            return Ok(false);
        };
        let destination = w.offer.destination;
        if incoming.is_none_or(|t| t.destination != destination || t.phase == Phase::Abort) {
            self.cancel();
            return Ok(false);
        }
        if let Some(t) = incoming
            && !same_scene(&t.info, &w.offer.info)
        {
            self.cancel();
            anyhow::ensure!(t.phase != Phase::Commit, "prepared scene changed");
            self.tried = Some(destination);
            Self::fail(old, destination, anyhow::anyhow!("preload scene changed"));
            return Ok(false);
        }
        if w.attempt != old.game.attempt() && w.scene.is_none() {
            self.cancel();
            self.tried = Some(destination);
            Self::fail(old, destination, anyhow::anyhow!("attempt changed"));
            return Ok(false);
        }
        if let Some(t) = w.worker.take_if(|t| t.is_finished()) {
            match t
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("preload worker stopped")))
            {
                Ok(scene) => w.scene = Some(scene),
                Err(e) => {
                    self.warm = None;
                    Self::fail(old, destination, e);
                    return Ok(false);
                }
            }
            old.game.prepared(Prepared {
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
            return Ok(false);
        };
        let commit = *w.committing.get_or_insert_with(Instant::now);
        let scene = w.scene.as_ref().context("missing prepared scene")?;
        if !scene.poll_commit(&mut old.game, offer)? {
            return Ok(false);
        }
        let loaded = w.scene.take().context("missing destination")?;
        loaded.activate(old, options, commit)?;
        self.warm = None;
        self.tried = None;
        Ok(true)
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
                    committing: None,
                    cancel: cancel.clone(),
                }),
                tried: Some(offer.destination),
                retired: None,
            };
            ready.recv_timeout(Duration::from_secs(2))?;
            let start = Instant::now();
            transfer.cancel();
            let elapsed = start.elapsed();
            println!(
                "Transfer::cancel blocked-worker elapsed={elapsed:?} drain_on_drop={drop_at_exit}"
            );
            assert!(elapsed < Duration::from_millis(5));
            assert!(cancel.load(Ordering::Acquire));
            assert!(transfer.warm.is_none() && transfer.tried.is_none());
            transfer.cancel();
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
