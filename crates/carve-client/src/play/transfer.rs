//! One pending CRV19 destination, shared by interactive play and timed captures.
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
    time::Instant,
};
use wgpu::TextureFormat;

/// At most one other scene can own resources. Until Commit the current
/// connection continues to predict, present, send commands and receive chat.
struct Warm {
    offer: WorldTransition,
    attempt: u64,
    worker: Option<JoinHandle<Result<Box<PreparedScene>>>>,
    scene: Option<Box<PreparedScene>>,
    started: Instant,
    committing: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Transfer {
    warm: Option<Warm>,
    tried: Option<Destination>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Transfer {
    pub fn cancel(&mut self) {
        if let Some(w) = self.warm.take() {
            w.cancel.store(true, Ordering::Release);
            if let Some(t) = w.worker {
                let _ = t.join();
            }
        }
        self.tried = None;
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
        if incoming.is_none_or(|t| {
            t.destination != destination || t.info != w.offer.info || t.phase == Phase::Abort
        }) {
            w.cancel.store(true, Ordering::Release);
            if w.worker.as_ref().is_none_or(|t| t.is_finished()) {
                self.cancel();
            }
            return Ok(false);
        }
        if w.attempt != old.game.attempt() && w.scene.is_none() {
            w.cancel.store(true, Ordering::Release);
            if w.worker.as_ref().is_none_or(|t| t.is_finished()) {
                self.cancel();
                Self::fail(old, destination, anyhow::anyhow!("attempt changed"));
            }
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
