use super::*;

use carve_net::world::{Destination, Navigate, Phase};

#[derive(Clone, Copy)]
pub(super) struct Retry {
    destination: Destination,
    attempt: u64,
    action: Intent,
}

impl Retry {
    // Bind only after an actual Prepare. A denied or same-world request
    // has no offer and can never become a retry. Private rooms are reaped
    // on refusal, so those must be reopened by map rather than by epoch.
    fn bind(
        destination: Destination,
        attempt: u64,
        map: &str,
        room: Option<(carve_net::Text, u64, Instant)>,
    ) -> Self {
        let action = match room {
            Some((name, owner, at))
                if owner == attempt
                    && name.as_str() == map
                    && at.elapsed() < Duration::from_secs(30) =>
            {
                Intent::Browse(carve_net::browse::Ask::Solo(name))
            }
            _ => Intent::Navigate(Navigate::World(destination.world_epoch)),
        };
        Self {
            destination,
            attempt,
            action,
        }
    }
}

impl Session {
    pub(super) fn attempt(&self) -> u64 {
        match &self.screen {
            Screen::Game(p) => p.game.attempt(),
            Screen::Menu(_) => 0,
        }
    }

    pub(super) fn cancel_load(&mut self, scope: LoadScope) -> Result<()> {
        if scope == LoadScope::ColdConnect {
            return self.home();
        }
        let Some(reply) = self.transfer.cancel_pending() else {
            if let Some((map, dest, progress, _)) = self.transfer.progress() {
                self.lobby.bind_transfer(dest, map);
                self.lobby.progress(progress, true, Instant::now());
            } else {
                self.lobby.dismiss_transfer();
                self.retry = None;
                self.transfer.take_failed_offer();
            }
            self.cancel_until = None;
            self.dirty = true;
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
        let offer = match &self.screen {
            Screen::Game(p) => p.game.transition(),
            Screen::Menu(_) => self.visitor.as_ref().and_then(|r| r.transition()),
        };
        let attempt = self.attempt();
        if let Some(RetryIntent::Transfer(retry)) = self.retry {
            if offer.is_some_and(|t| t.destination != retry.destination) {
                self.retry_when_withdrawn = false;
                self.retry = None;
            } else if self.retry_when_withdrawn && offer.is_none_or(|t| t.phase == Phase::Abort) {
                self.retry_when_withdrawn = false;
                self.retry = None;
                if retry.attempt == attempt {
                    self.dispatch(retry.action, None, None)?;
                } else {
                    self.lobby
                        .error("The run changed. Please select the action again.");
                }
            }
        }
        if let Some((map, destination, progress, locked)) = self.transfer.progress() {
            if self.lobby.bind_transfer(destination, map) {
                if let Screen::Game(p) = &mut self.screen
                    && !p.paused()
                {
                    self.lobby.overlay(p, Page::Home);
                }
                self.cancel_until = None;
                self.retry = Some(RetryIntent::Transfer(Retry::bind(
                    destination,
                    attempt,
                    map,
                    self.requested_room.take(),
                )));
                self.dirty = true;
            }
            self.dirty |= self.lobby.progress(progress, locked, now);
        } else if let Some((destination, error)) = self.transfer.take_failed_offer() {
            if !matches!(self.retry, Some(RetryIntent::Transfer(r)) if r.destination == destination)
            {
                let map = offer.as_ref().map_or("", |t| t.info.map.as_str());
                self.retry = Some(RetryIntent::Transfer(Retry::bind(
                    destination,
                    attempt,
                    map,
                    self.requested_room.take(),
                )));
            }
            if let Screen::Game(p) = &mut self.screen
                && !p.paused()
            {
                self.lobby.overlay(p, Page::Home);
            }
            self.lobby.load_error(error);
            self.dirty = true;
        } else if self.cancel_until.is_none_or(|until| now >= until) {
            self.cancel_until = None;
            if self.lobby.dismiss_transfer() {
                self.retry = None;
                self.dirty = true;
            }
        }
        Ok(())
    }
}

#[test]
fn retry_is_bound_to_the_actual_offer_and_attempt() -> Result<()> {
    let name = carve_net::Text::from("surf_test")?;
    let room = Some((name, 8, Instant::now()));
    let dest = Destination {
        serial: 20,
        world_epoch: 7,
    };
    for (attempt, map) in [(9, "surf_test"), (8, "surf_other")] {
        let r = Retry::bind(dest, attempt, map, room);
        assert_eq!(r.action, Intent::Navigate(Navigate::World(7)));
        assert_eq!(r.attempt, attempt);
        assert_eq!(r.destination, dest);
    }
    assert_eq!(
        Retry::bind(dest, 8, &name, room).action,
        Intent::Browse(carve_net::browse::Ask::Solo(name))
    );
    Ok(())
}
