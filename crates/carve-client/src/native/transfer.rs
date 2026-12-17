use super::*;
use anyhow::Context;
use carve_client::play::PreparedScene;
use carve_net::{
    WorldTransition,
    world::{Destination, Phase, Prepared},
};

/// At most one other scene can own resources. Until Commit the current
/// connection continues to predict, present, send commands and receive chat.
pub(super) struct Warm {
    offer: WorldTransition,
    attempt: u64,
    worker: Option<JoinHandle<Result<Box<PreparedScene>>>>,
    scene: Option<Box<PreparedScene>>,
    started: Instant,
    committing: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

impl Session {
    pub(super) fn cancel_transfer(&mut self) {
        if let Some(w) = self.warm.take() {
            w.cancel.store(true, Ordering::Release);
            if let Some(t) = w.worker {
                let _ = t.join();
            }
        }
        self.tried = None;
    }
    fn prewarm(&mut self, offer: WorldTransition) -> Result<()> {
        let Screen::Game(play) = &self.screen else {
            return Ok(());
        };
        let route = play
            .game
            .resume()
            .context("missing Hub grant")?
            .preflight(offer);
        let mut options = self.lobby.options.clone();
        // An explicit CLI BSP or cache pins the initial join only.
        // Retain the endpoint and map library across a world change.
        let address = options.connect.context("missing Hub address")?;
        options.select_remote(address);
        let size = self.display.size();
        let format = self.display.format();
        let gpu = self.display.gpu.clone();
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

    fn fail_transfer(&mut self, destination: Destination, e: anyhow::Error) {
        if let Screen::Game(p) = &mut self.screen {
            let _ = p.game.prepared(Prepared {
                destination,
                ready: false,
            });
            p.ui.message(&format!("Transfer cancelled  •  {e}"));
        }
    }

    pub(super) fn transfer(&mut self) -> Result<()> {
        let Screen::Game(old) = &mut self.screen else {
            return Ok(());
        };
        let incoming = old.game.transition();
        let Some(w) = self.warm.as_mut() else {
            if let Some(t) = incoming
                && t.phase == Phase::Prepare
                && self.tried != Some(t.destination)
            {
                self.tried = Some(t.destination);
                if let Err(e) = self.prewarm(t) {
                    self.fail_transfer(t.destination, e)
                }
            }
            return Ok(());
        };
        let destination = w.offer.destination;
        if incoming.is_none_or(|t| {
            t.destination != destination || t.info != w.offer.info || t.phase == Phase::Abort
        }) {
            w.cancel.store(true, Ordering::Release);
            if w.worker.as_ref().is_none_or(|t| t.is_finished()) {
                self.cancel_transfer();
            }
            return Ok(());
        }
        if w.attempt != old.game.attempt() && w.scene.is_none() {
            w.cancel.store(true, Ordering::Release);
            if w.worker.as_ref().is_none_or(|t| t.is_finished()) {
                self.cancel_transfer();
                self.fail_transfer(destination, anyhow::anyhow!("attempt changed"));
            }
            return Ok(());
        }
        if let Some(t) = w.worker.take_if(|t| t.is_finished()) {
            match t
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("preload worker stopped")))
            {
                Ok(scene) => w.scene = Some(scene),
                Err(e) => {
                    self.warm = None;
                    self.fail_transfer(destination, e);
                    return Ok(());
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
            return Ok(());
        };
        let commit = *w.committing.get_or_insert_with(Instant::now);
        let scene = w.scene.as_ref().context("missing prepared scene")?;
        if !scene.poll_commit(&mut old.game, offer)? {
            return Ok(());
        }
        let loaded = w.scene.take().context("missing destination")?;
        loaded.activate(old, &self.lobby.options, commit)?;
        self.warm = None;
        if old.size != self.display.size() {
            old.resize(&self.display.gpu, self.display.size())?;
        }
        self.display
            .window
            .set_title(&format!("Carve  ·  {}", old.game.arena.name));
        if let Some(address) = self.lobby.options.connect {
            self.lobby.options.select_remote(address);
        }
        self.tried = None;

        self.last_tick = Instant::now();
        self.last_frame = self.last_tick;
        self.next_frame = self.last_tick;
        self.dirty = true;
        Ok(())
    }
}
