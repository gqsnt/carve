//! An opt-in metadata feed for a Discord Rich Presence adapter. There is
//! no external connection or Discord dependency in the client. A consumer
//! must clear its activity on channel close. No tickets, keys or chat.
use crate::{
    game::{CameraFeed, Game},
    link::{Link, Route},
};
use carve_net::{SessionId, Text};
use carve_sim::{Mode, game::Phase};
use std::{
    net::SocketAddr,
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Running,
    Practice,
    Ready,
    Watching,
    Replay,
    Finished,
    Exploring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RichPresence {
    pub mode: Mode,
    pub map: Text,
    pub activity: Activity,
    pub hub: bool,
    pub party_size: u8,
    pub party_capacity: u8,
    pub join: Option<Link>,
    pub watch: Option<Link>,
}

fn invites(
    address: Option<SocketAddr>,
    session: Option<SessionId>,
    hub: bool,
) -> (Option<Link>, Option<Link>) {
    let Some(address) = address else {
        return (None, None);
    };
    if let Some(id) = session.filter(|id| hub && id.0 != 0) {
        (
            Some(Link {
                address: crate::link::Endpoint::Ip(address),
                route: Route::Join(id),
            }),
            Some(Link {
                address: crate::link::Endpoint::Ip(address),
                route: Route::Watch(id),
            }),
        )
    } else {
        (
            Some(Link {
                address: crate::link::Endpoint::Ip(address),
                route: Route::Connect,
            }),
            None,
        )
    }
}
impl RichPresence {
    fn from_game(game: &Game, address: Option<SocketAddr>) -> Self {
        let hub = game.hub();
        let activity = match game.camera_feed() {
            CameraFeed::ReplayTimeline(_) => Activity::Replay,
            CameraFeed::LiveSpectate(_) => Activity::Watching,
            CameraFeed::LocalRunner => match game.view.hud.phase {
                Phase::Running => Activity::Running,
                Phase::Practice => Activity::Practice,
                Phase::Ready => Activity::Ready,
                Phase::Finished => Activity::Finished,
                _ => Activity::Exploring,
            },
        };
        let session = game.resume().and_then(|r| r.session_id());
        // Never publish the location of a non-listed runner to integrations.
        let public = hub.map_or_else(
            || game.resume().is_none(),
            |h| h.worlds.iter().any(|w| w.epoch == game.view.world_epoch),
        );
        let (join, watch) = invites(address.filter(|_| public), session, hub.is_some());
        Self {
            mode: game.mode(),
            map: if public {
                Text::from(&game.arena.name).unwrap_or_default()
            } else {
                Text::new()
            },
            activity,
            hub: hub.is_some(),
            party_size: game.personal().map_or(1, |h| h.party.len().max(1) as u8),
            party_capacity: if hub.is_some() { 5 } else { 1 },
            join,
            watch,
        }
    }
}
#[derive(Default)]
pub(crate) struct Publisher {
    output: Option<SyncSender<RichPresence>>,
    last: Option<RichPresence>,
}
impl Publisher {
    pub fn subscribe(&mut self) -> Receiver<RichPresence> {
        let (tx, rx) = mpsc::sync_channel(2);
        self.output = Some(tx);
        self.last = None;
        rx
    }
    pub fn update(&mut self, game: &Game, addr: Option<SocketAddr>) {
        if self.output.is_some() {
            self.publish(RichPresence::from_game(game, addr))
        }
    }
    fn publish(&mut self, event: RichPresence) {
        if self.last != Some(event)
            && let Some(s) = &self.output
        {
            match s.try_send(event) {
                Ok(()) => self.last = Some(event),
                Err(TrySendError::Disconnected(_)) => *self = Self::default(),
                Err(TrySendError::Full(_)) => {} // Retry the latest state at the next update.
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_deep_links_coalesce_and_clear() -> anyhow::Result<()> {
        let addr = Some("[::1]:27025".parse()?);
        let id = Some(SessionId(51));
        assert_eq!(invites(None, id, true), (None, None));
        let (join, watch) = invites(addr, id, true);
        for link in [join.unwrap(), watch.unwrap()] {
            assert_eq!(Link::parse(&link.to_string())?, link);
        }
        let mut feed = Publisher::default();
        let rx = feed.subscribe();
        let mut event = RichPresence {
            mode: Mode::Surf,
            map: Text::from("surf_test").unwrap(),
            activity: Activity::Ready,
            hub: true,
            party_size: 2,
            party_capacity: 5,
            join,
            watch,
        };
        for _ in 0..10 {
            feed.publish(event);
        }
        assert_eq!(rx.try_recv()?, event);
        assert!(rx.try_recv().is_err());
        for n in 3..=5 {
            event.party_size = n;
            feed.publish(event);
        }
        assert_eq!(rx.try_iter().count(), 2);
        feed.publish(event);
        assert_eq!(rx.try_recv()?, event);
        drop(feed);
        assert!(rx.recv().is_err());
        Ok(())
    }
}
