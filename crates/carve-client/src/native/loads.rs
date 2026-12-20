use super::*;

impl Session {
    pub(super) fn cancel_load(&mut self, scope: LoadScope) -> Result<()> {
        if scope == LoadScope::ColdConnect {
            return self.home();
        }
        let Some(reply) = self.transfer.cancel_pending() else {
            return Ok(());
        };
        // A withdrawal already in the receive queue is equivalent to our
        // refusal. Never convert an intentional cancellation to a failure.
        if let Some(r) = &mut self.visitor {
            let _ = r.prepared(reply);
        } else if let Screen::Game(p) = &mut self.screen {
            let _ = p.game.prepared(reply);
        }
        self.retry = None;
        self.cancel_until = Some(Instant::now() + Duration::from_millis(450));
        self.dirty = true;
        Ok(())
    }

    pub(super) fn retry_load(&mut self) -> Result<()> {
        match self.retry.take() {
            Some(RetryIntent::Cold {
                label,
                entry,
                address,
                link,
                commands,
            }) => {
                if let Some(addr) = address {
                    self.lobby.options.select_remote(addr);
                }
                self.lobby.options.link = link;
                self.lobby.options.commands = commands;
                self.load_with(label, entry)?;
            }
            Some(RetryIntent::Transfer(intent)) => {
                // Refusal and navigation have independent reliable lanes.
                // Wait for withdrawal so a fast Retry cannot overtake the
                // previous refusal and accidentally cancel its own offer.
                self.retry = Some(RetryIntent::Transfer(intent));
                self.retry_when_withdrawn = true;
                self.sync_transfer()?;
            }
            None => {}
        }
        Ok(())
    }

    pub(super) fn sync_transfer(&mut self) -> Result<()> {
        let now = Instant::now();
        if self.retry_when_withdrawn {
            let offer = match &self.screen {
                Screen::Game(p) => p.game.transition(),
                Screen::Menu(_) => self.visitor.as_ref().and_then(|r| r.transition()),
            };
            if offer.is_none_or(|t| t.phase == carve_net::world::Phase::Abort) {
                self.retry_when_withdrawn = false;
                if let Some(RetryIntent::Transfer(intent)) = self.retry.take() {
                    self.intent(intent)?;
                }
            }
        }
        if let Some((map, destination, progress, locked)) = self.transfer.progress() {
            if !matches!(
                self.lobby.dialog,
                Some(SystemDialog::Loading {
                    scope: LoadScope::Transfer,
                    cancelling: false,
                    ..
                })
            ) {
                if let Screen::Game(p) = &mut self.screen
                    && !p.paused()
                {
                    self.lobby.overlay(p, Page::Home);
                }
                self.cancel_until = None;
                self.retry
                    .get_or_insert(RetryIntent::Transfer(Intent::Navigate(
                        carve_net::world::Navigate::World(destination.world_epoch),
                    )));
                self.lobby.loading(LoadScope::Transfer, map.into());
                self.dirty = true;
            }
            self.dirty |= self.lobby.progress(progress, locked, now);
        } else if let Some(error) = self.transfer.take_failure() {
            if let Screen::Game(p) = &mut self.screen
                && !p.paused()
            {
                self.lobby.overlay(p, Page::Home);
            }
            self.lobby.load_error(error);
            self.dirty = true;
        } else if self.cancel_until.is_some_and(|until| now >= until) {
            self.cancel_until = None;
            if matches!(
                self.lobby.dialog,
                Some(SystemDialog::Loading {
                    cancelling: true,
                    ..
                })
            ) {
                self.lobby.set_dialog(None);
                self.dirty = true;
            }
        }
        Ok(())
    }
}
