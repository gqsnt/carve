use super::*;

use carve_net::world::{Destination, Navigate, Phase};

#[derive(Clone, Copy)]
pub(super) struct RoomRequest {
    pub serial: u32,
    pub map: carve_net::Text,
    pub attempt: u64,
    pub sent: Instant,
}

impl RoomRequest {
    fn current(self, browse: &carve_client::lobby::Browse, attempt: u64, now: Instant) -> bool {
        self.attempt == attempt
            && now.saturating_duration_since(self.sent) < Duration::from_secs(30)
            && browse.awaiting_action(self.serial)
    }
}

#[derive(Clone, Copy)]
pub(super) struct WatchRequest {
    pub target: carve_net::SessionId,
    pub attempt: u64,
    pub sent: Instant,
}

impl WatchRequest {
    fn current(self, attempt: u64, now: Instant) -> bool {
        self.attempt == attempt
            && now.saturating_duration_since(self.sent) < Duration::from_secs(30)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Retry {
    deferred: bool,
    destination: Destination,
    attempt: u64,
    action: Intent,
}

impl Retry {
    // Bind only after an actual Prepare. A denied or same-world request
    // has no offer and can never become a retry. Private rooms are reaped
    // on refusal, so those must be reopened by map rather than by epoch,
    // and cross-world Watch transfers must keep their target session.
    fn bind(
        destination: Destination,
        attempt: u64,
        map: &str,
        room: Option<RoomRequest>,
        watch: Option<WatchRequest>,
    ) -> Self {
        let action = match (room, watch) {
            (Some(room), _) if room.attempt == attempt && room.map.as_str() == map => {
                Intent::Browse(carve_net::browse::Ask::Solo(room.map))
            }
            (_, Some(watch)) if watch.attempt == attempt => {
                Intent::Navigate(Navigate::Watch(watch.target))
            }
            _ => Intent::Navigate(Navigate::World(destination.world_epoch)),
        };
        Self {
            deferred: false,
            destination,
            attempt,
            action,
        }
    }

    fn superseded(self, offer: Option<(Destination, Phase)>) -> bool {
        offer.is_some_and(|(dest, _)| !dest.automatic() && dest != self.destination)
    }

    fn ready_to_dispatch(self, offer: Option<(Destination, Phase)>) -> bool {
        self.deferred && offer.is_none_or(|(dest, phase)| dest.automatic() || phase == Phase::Abort)
    }
}

impl Session {
    /// Stay on an already mounted channel for an invitation to this Hub.
    /// New addresses use the same signed discovery / join path as other links.
    pub(super) fn watch_on_current_hub(&mut self, link: carve_client::link::Link) -> bool {
        let carve_client::link::Route::Record { id, tick } = link.route else {
            return false;
        };
        let Screen::Game(play) = &mut self.screen else {
            return false;
        };
        if !self.lobby.same_hub(link.address) {
            return false;
        }
        if play.paused() {
            self.lobby.back_to_game(play);
            self.frame_period = super::frame_period(self.lobby.options.fps);
            self.last_tick = Instant::now();
        }
        if let Err(e) = play.ui.watch_record(&mut play.game, id, tick) {
            play.ui.message(&e.to_string());
        }
        true
    }

    pub(super) fn attempt(&self) -> u64 {
        match &self.screen {
            Screen::Game(p) => p.game.local_generation(),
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
            Some(RetryIntent::Transfer(mut intent)) => {
                // Refusal and navigation have independent reliable lanes.
                // Wait for withdrawal so a fast Retry cannot overtake the
                // previous refusal and accidentally cancel its own offer.
                intent.deferred = true;
                self.retry = Some(RetryIntent::Transfer(intent));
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
        self.requested_room
            .take_if(|r| !r.current(&self.lobby.browse, attempt, now));
        self.requested_watch.take_if(|w| {
            !w.current(attempt, now)
                || matches!(&self.screen, Screen::Game(p) if p.game.view.focus == Some(w.target))
        });
        let offer_state = offer.map(|t| (t.destination, t.phase));
        if let Some(RetryIntent::Transfer(retry)) = self.retry {
            if retry.superseded(offer_state) {
                self.retry = None;
            } else if retry.ready_to_dispatch(offer_state) {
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
                    self.requested_watch.take(),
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
                    self.requested_watch.take(),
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
    let mut browse = carve_client::lobby::Browse::default();
    let serial = browse.request(carve_net::browse::Ask::Solo(name)).serial;
    let sent = Instant::now();
    let request = RoomRequest {
        serial,
        map: name,
        attempt: 8,
        sent,
    };
    assert!(request.current(&browse, 8, sent));
    assert!(!request.current(&browse, 9, sent));
    assert!(!request.current(&browse, 8, sent + Duration::from_secs(30)));
    browse.leave();
    assert!(!request.current(&browse, 8, sent));
    let room = Some(request);
    let dest = Destination {
        serial: 20,
        world_epoch: 7,
    };
    for (attempt, map) in [(9, "surf_test"), (8, "surf_other")] {
        let r = Retry::bind(dest, attempt, map, room, None);
        assert_eq!(r.action, Intent::Navigate(Navigate::World(7)));
        assert_eq!(r.attempt, attempt);
        assert_eq!(r.destination, dest);
    }
    assert_eq!(
        Retry::bind(dest, 8, &name, room, None).action,
        Intent::Browse(carve_net::browse::Ask::Solo(name))
    );
    let watch_req = WatchRequest {
        target: carve_net::SessionId(42),
        attempt: 8,
        sent,
    };
    assert!(watch_req.current(8, sent));
    assert!(!watch_req.current(9, sent));
    assert!(!watch_req.current(8, sent + Duration::from_secs(30)));
    let watch = Some(watch_req);
    assert_eq!(
        Retry::bind(dest, 8, "surf_other", None, watch).action,
        Intent::Navigate(Navigate::Watch(carve_net::SessionId(42)))
    );
    assert_eq!(
        Retry::bind(dest, 9, "surf_other", None, watch).action,
        Intent::Navigate(Navigate::World(7))
    );
    let mut counter = 1;
    let auto_offer = (Destination::allocate(&mut counter, 9, true), Phase::Prepare);
    let explicit_offer = (
        Destination::allocate(&mut counter, 10, false),
        Phase::Prepare,
    );
    let mut retry = Retry::bind(dest, 8, "surf_other", None, watch);
    assert!(!retry.superseded(Some(auto_offer)));
    assert!(retry.superseded(Some(explicit_offer)));
    retry.deferred = true;
    assert!(retry.ready_to_dispatch(Some(auto_offer)));
    assert!(!retry.ready_to_dispatch(Some(explicit_offer)));
    Ok(())
}
