use super::*;
use carve_db::admin::{Grants, Role};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Play,
    Spectate,
}
impl Action {
    pub fn for_target(watch: Option<SessionId>) -> Self {
        if watch.is_some() {
            Self::Spectate
        } else {
            Self::Play
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Grant {
    pub claim: Option<auth::ClaimScope>,
    pub epoch: u32,
    pub account: AccountId,
    pub holder: carve_sim::Hash,
    pub expires: Instant,
    pub watch: Option<SessionId>,
}

impl Grant {
    // Limit the routing hint as well as the signed lease. The absolute
    // claim time is checked separately, including on clock adjustments.
    pub(super) fn deadline(
        last: Instant,
        claim: Option<auth::ClaimScope>,
        now: Instant,
        wall: u64,
    ) -> Instant {
        let grace = last + GRACE;
        claim.map_or(grace, |c| {
            grace.min(now + GRACE.min(Duration::from_secs(c.exp.saturating_sub(wall))))
        })
    }
}

/// The snapshot belongs to the calling session. An empty destination
/// need not run ticks to receive a fresh decision.
#[derive(Clone, Copy)]
pub(super) struct Viewer {
    pub id: SessionId,
    pub account: AccountId,
    pub grants: Grants,
}
impl Viewer {
    pub fn new(id: SessionId, account: AccountId, server: &World) -> Self {
        let time = auth::now() as i64;
        let grants = if account.0 > 0 && server.admin.owners.contains(&account.0) {
            Grants::OWNER
        } else {
            server
                .host
                .access()
                .map_or_else(Grants::default, |a| a.grants(account, time))
        };
        Self {
            id,
            account,
            grants,
        }
    }
}

impl AccessGate {
    fn permits(&self, grants: Grants) -> bool {
        match self {
            Self::Public => true,
            Self::Staff(Role::Owner) => grants.owner,
            Self::Staff(Role::Admin) => grants.admin,
            Self::Staff(Role::Moderator) => grants.moderate,
            Self::Staff(Role::ZoneMapper) => grants.edit,
            Self::Staff(Role::Player) => false,
        }
    }
}
impl Spec {
    pub(super) fn authorize(&self, viewer: Viewer, action: Action) -> bool {
        self.permits(viewer.grants, action)
    }
    pub(super) fn permits(&self, grants: Grants, action: Action) -> bool {
        match action {
            Action::Play => self.access.play.permits(grants),
            Action::Spectate => self.access.watch.permits(grants),
        }
    }
}
impl ServerRuntime {
    pub(super) fn viewer(&self, id: SessionId) -> Result<Viewer> {
        if let Some(v) = self.lobby.sessions.get(&id) {
            return Ok(Viewer::new(
                id,
                v.account,
                self.landing().context("Hub unavailable")?,
            ));
        }
        let (i, p) = self.locate(id).context("not connected")?;
        self.viewer_at(i, p).context("not connected")
    }
    pub(super) fn viewer_at(&self, i: usize, p: usize) -> Option<Viewer> {
        let server = &self.worlds.get(i)?.game.server;
        let s = server.session(p)?;
        Some(Viewer::new(s.session, s.runner.id, server))
    }
    pub(super) fn authorize(&self, v: Viewer, w: &Realm, action: Action) -> bool {
        !w.quarantined
            && w.reservation.slot.authorize(&w.target, v, action)
            && (!matches!(w.reservation.slot, Slot::Solo(_))
                || Viewer::new(v.id, v.account, &w.game.server).grants.vip)
    }
    pub(super) fn visible(&self, v: Viewer, w: &Realm) -> bool {
        w.target.listing == Listing::Listed
            || self.authorize(v, w, Action::Play)
            || self.authorize(v, w, Action::Spectate)
    }
    pub(super) fn watch_name(&mut self, from: SessionId, name: &str, now: Instant) -> Result<()> {
        let v = self.viewer(from)?;
        let target = self
            .worlds
            .iter()
            .filter(|w| self.authorize(v, w, Action::Spectate))
            .find_map(|w| w.game.server.find_chat(name))
            .context("runner unavailable")?
            .0;
        self.navigate(from, Navigate::Watch(target), now)
    }
    pub(super) fn remember(&mut self, i: usize, p: usize) {
        let w = &self.worlds[i];
        let (Some(s), Some(peer)) = (w.game.server.session(p), w.game.peers[p].as_ref()) else {
            return;
        };
        let Some(holder) = peer.link.holder else {
            return;
        };
        self.grants.insert(
            s.session,
            Grant {
                claim: s.claim,
                epoch: w.epoch(),
                account: s.runner.id,
                holder,
                expires: Grant::deadline(peer.link.last, s.claim, peer.link.last, auth::now()),
                watch: s.target().map(|t| t.session),
            },
        );
    }
}
