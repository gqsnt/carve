use super::*;
use anyhow::{Context, ensure};
use carve_client::play::PreparedScene;
use carve_net::{
    WorldTransition,
    world::{Destination, Phase, Prepared},
};
use std::sync::mpsc::{self, Receiver, SyncSender};

/// At most one other scene can own resources. Until Commit the current
/// connection continues to predict, present, send commands and receive chat.
pub(super) struct Warm {
    offer: WorldTransition,
    loaded: Receiver<()>,
    commit: SyncSender<()>,
    signalled: bool,
    committing: Option<Instant>,
    worker: Loading,
}

impl Session {
    pub(super) fn cancel_transfer(&mut self) {
        if let Some(w) = self.warm.take() {
            w.worker.cancel.store(true, Ordering::Release);
            drop(w.commit);
            let _ = w.worker.thread.join();
        }
        self.tried = None;
    }
    fn prewarm(&mut self, offer: WorldTransition) -> Result<()> {
        let mut options = self.lobby.options.clone();
        // An explicit CLI BSP or cache pins the initial join only.
        // Retain the endpoint and map library across a world change.
        let address = options.connect.context("missing Hub address")?;
        options.select_remote(address);
        let lease = match &self.screen {
            Screen::Game(p) => p.game.resume().cloned(),
            _ => None,
        };
        let size = self.display.size();
        let format = self.display.format();
        let gpu = self.display.gpu.clone();
        let (ready, loaded) = mpsc::sync_channel(1);
        let (commit, go) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let aborted = cancel.clone();
        let started = Instant::now();
        let thread = std::thread::Builder::new()
            .name("carve-prewarm".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let running = || !aborted.load(Ordering::Acquire);
                let scene =
                    PreparedScene::load(&options, &gpu, format, size, Some(offer.info), running)?;
                ready.send(()).context("transfer cancelled")?;
                go.recv().context("transfer cancelled")?;
                ensure!(running(), "transfer cancelled");
                let play = scene.resume(&options, lease.as_ref(), running)?;
                ensure!(
                    play.game.view.world_epoch == offer.destination.world_epoch,
                    "Hub generation changed"
                );
                Ok(Box::new(play))
            })?;
        self.warm = Some(Warm {
            offer,
            loaded,
            commit,
            signalled: false,
            committing: None,
            worker: Loading {
                thread,
                cancel,
                started,
            },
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
            w.worker.cancel.store(true, Ordering::Release);
            let _ = w.commit.try_send(());
        } else if !w.signalled && w.loaded.try_recv().is_ok() {
            old.game.prepared(Prepared {
                destination,
                ready: true,
            })?;
            w.signalled = true;
            println!(
                "Map ready  {}  {:.1} ms",
                w.offer.info.map,
                w.worker.started.elapsed().as_secs_f64() * 1000.
            );
        } else if w.signalled
            && w.committing.is_none()
            && incoming.is_some_and(|t| t.phase == Phase::Commit)
        {
            w.committing = Some(Instant::now());
            let _ = w.commit.try_send(());
        }
        let Some(w) = self.warm.take_if(|w| w.worker.thread.is_finished()) else {
            return Ok(());
        };
        let result = w
            .worker
            .thread
            .join()
            .unwrap_or_else(|_| Err(anyhow::anyhow!("preload worker stopped")));
        if w.worker.cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        match result {
            Err(e) => self.fail_transfer(destination, e),
            Ok(mut next) => {
                if next.size != self.display.size() {
                    next.resize(&self.display.gpu, self.display.size())?;
                }
                if !self.focused {
                    next.ui.open(&mut next.game, Panel::Menu);
                }
                self.display
                    .window
                    .set_title(&format!("Carve  ·  {}", next.game.arena.name));
                println!(
                    "Transferred  {}  {:.1} ms from Commit",
                    next.game.arena.name,
                    w.committing
                        .unwrap_or(w.worker.started)
                        .elapsed()
                        .as_secs_f64()
                        * 1000.
                );
                next.transfer_session(old);
                if let Some(address) = self.lobby.options.connect {
                    self.lobby.options.select_remote(address);
                }
                self.screen = Screen::Game(next);
                self.tried = None;
                self.lobby.open(Page::Home);
                self.last_tick = Instant::now();
                self.last_frame = self.last_tick;
                self.next_frame = self.last_tick;
                self.dirty = true;
            }
        }
        Ok(())
    }
}
