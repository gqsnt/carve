//! A Solo Room reserves one private seat per account. A replacement can
//! overlap only its own source. Neither consumes a channel or rotation tail.
use super::*;
use crate::endpoint::Link;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Room {
    account: AccountId,
    session: SessionId,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Request {
    pub room: Room,
    source: (u32, u64),
    serial: u32,
}
impl Slot {
    /// Apply this at every entry point, including signed resume, preflight
    /// and staff watch. Knowing the generation is never an invitation.
    pub(super) fn authorize(self, policy: &Spec, viewer: Viewer, action: Action) -> bool {
        match self {
            Slot::Solo(room) => {
                viewer.id == room.session
                    && viewer.account == room.account
                    && viewer.grants.vip
                    && action == Action::Play
            }
            _ => policy.authorize(viewer, action),
        }
    }
}

impl ServerRuntime {
    fn link(&self, id: SessionId) -> Option<&Link> {
        if let Some(v) = self.lobby.sessions.get(&id) {
            return Some(&v.link);
        }
        let (i, p) = self.locate(id)?;
        Some(&self.worlds[i].game.peers[p].as_ref()?.link)
    }
    fn room_error(&mut self, request: Request, message: &str) {
        let id = request.room.session;
        if let Some(v) = self.lobby.sessions.get_mut(&id) {
            v.link.notice(request.serial, format_args!("{message}"));
        } else if let Some((i, p)) = self.locate(id)
            && let Some(peer) = &mut self.worlds[i].game.peers[p]
        {
            peer.link.notice(request.serial, format_args!("{message}"));
        }
    }
    pub(super) fn room_available(&self, room: Room) -> bool {
        let mut owners = ArrayVec::<_, { world::WORLDS }>::new();
        let mut switching = false;
        for w in &self.worlds {
            if let Slot::Solo(other) = w.reservation.slot {
                if room.account == other.account {
                    if switching || room != other || w.game.server.lookup(room.session).is_none() {
                        return false;
                    }
                    switching = true;
                }
                if !owners.contains(&other.account) {
                    owners.push(other.account)
                }
            }
        }
        for load in self.pending_loads() {
            if let Slot::Solo(other) = load.reservation.slot {
                if room.account == other.account {
                    return false;
                }
                if !owners.contains(&other.account) {
                    owners.push(other.account)
                }
            }
        }
        switching || owners.len() < self.config().solo_reserve
    }
    pub(super) fn open_room(&mut self, viewer: Viewer, name: &str, serial: u32) -> Result<()> {
        ensure!(viewer.grants.vip, "VIP membership required");
        ensure!(
            self.config().solo_reserve > 0
                && self.config().ruleset.is_some()
                && self
                    .landing()
                    .is_some_and(|s| s.host.competition().ranked()),
            "Solo Rooms are unavailable on this Hub"
        );
        let room = Room {
            account: viewer.account,
            session: viewer.id,
        };
        let source = self.attempt(viewer.id).context("Not connected")?;
        ensure!(
            self.link(viewer.id)
                .is_some_and(|link| link.travel.is_none())
                && !self
                    .pending_loads()
                    .any(|l| l.reservation.slot == Slot::Solo(room)),
            "Transfer in progress"
        );
        let name = self
            .rotation
            .cycle
            .iter()
            .find(|m| m.as_str() == name)
            .context("Map outside the certified pool")?
            .clone();
        ensure!(
            !self
                .worlds
                .iter()
                .any(|w| w.reservation.slot == Slot::Solo(room) && w.name() == name),
            "This map is already open in your room"
        );
        let target = Target(
            Arc::new(Spec {
                id: 0,
                slug: "solo".into(),
                label: "Solo Room".into(),
                capacity: 1,
                presence: Presence::Lazy,
                listing: Listing::Hidden,
                access: Access::default(),
                control: Control::Locked,
                pool: Pool::CertifiedCatalog,
                lease_offset: 0,
            }),
            self.rotation.cycle.clone(),
        );
        let load = self.reserve(
            target,
            name,
            Purpose::Solo(Request {
                room,
                source,
                serial,
            }),
        )?;
        self.queue_load(load);
        Ok(())
    }
    pub(super) fn finish_room(
        &mut self,
        request: Request,
        load: Load,
        result: Result<Server>,
        now: Instant,
    ) -> Result<()> {
        let id = request.room.session;
        if self.attempt(id) != Some(request.source)
            || !self
                .viewer(id)
                .is_ok_and(|v| v.grants.vip && v.account == request.room.account)
            || self.link(id).is_none_or(|link| link.travel.is_some())
        {
            if let Ok(server) = result {
                self.discard(server, load.reservation)?;
            }
            self.room_error(request, "Room request cancelled");
            return Ok(());
        }
        // The same certified-world loader and proof policy serve both
        // private and public maps. A private room never rotates by lease.
        let active = Lifecycle::Active {
            lease: now + seconds(self.config().rotation_seconds),
        };
        let result = result
            .and_then(|s| self.attach(s, load, active, now))
            .and_then(|epoch| self.navigate(id, Navigate::World(epoch), now));
        if let Err(e) = result {
            eprintln!("Solo Room load failed  {e:#}");
            self.room_error(
                request,
                "Could not open this Solo Room. Your current session is unchanged.",
            );
        }
        Ok(())
    }
    pub(super) fn reap_rooms(&mut self, now: Instant) -> Result<()> {
        if self.config().solo_reserve == 0 {
            return Ok(());
        }
        let mut i = 0;
        while i < self.worlds.len() {
            let w = &self.worlds[i];
            let Slot::Solo(room) = w.reservation.slot else {
                i += 1;
                continue;
            };
            let id = room.session;
            let epoch = w.epoch();
            if let Some(p) = w.game.server.lookup(id) {
                let entitled = self.viewer_at(i, p).is_some_and(|v| v.grants.vip);
                let peer = w.game.peers[p].as_ref();
                if peer.is_none_or(|p| now.saturating_duration_since(p.link.last) >= EXPIRY) {
                    self.worlds[i].game.leave(p);
                } else if !entitled
                    && peer.is_some_and(|p| p.link.travel.is_none_or(|t| t.commit.is_none()))
                {
                    if let Err(e) = self.leave_channel(i, p, now) {
                        // Keep the seat and retry next turn. Do not publish a
                        // stale VIP grant, despawn an occupied room or fail the Hub.
                        eprintln!("Could not park Solo Room visitor  {e:#}");
                        i += 1;
                        continue;
                    }
                    self.note(
                        id,
                        format_args!("Solo Room closed · VIP membership expired"),
                    );
                } else {
                    i += 1;
                    continue;
                }
            }
            if self
                .link(id)
                .and_then(|l| l.travel)
                .is_some_and(|t| t.target == epoch)
            {
                i += 1;
                continue;
            }
            self.despawn(i, now)?;
        }
        Ok(())
    }
}
