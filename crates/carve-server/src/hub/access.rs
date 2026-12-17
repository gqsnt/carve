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
    pub epoch: u32,
    pub account: AccountId,
    pub holder: carve_sim::Hash,
    pub expires: Instant,
    pub watch: Option<SessionId>,
}

/// The snapshot belongs to the calling session. An empty destination
/// need not run ticks to receive a fresh decision.
#[derive(Clone, Copy)]
pub(super) struct Viewer<'a> {
    pub id: SessionId,
    pub account: AccountId,
    pub grants: Grants,
    server: &'a MapWorld,
    time: i64,
}
impl<'a> Viewer<'a> {
    pub fn new(id: SessionId, account: AccountId, server: &'a MapWorld) -> Self {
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
            server,
            grants,
            time,
        }
    }
    pub fn staff(self) -> bool {
        self.grants.level() > 0
    }
    pub fn claim(self, tag: &str) -> bool {
        self.server
            .host
            .access()
            .is_some_and(|a| a.claims(self.account, tag, self.time))
    }
    pub fn vip(self) -> bool {
        self.staff() || self.claim("vip")
    }
}

pub(super) struct Policy<'a> {
    pub spec: &'a Spec,
    pub owner: Option<AccountId>,
    pub invited: Option<&'a HashSet<SessionId>>,
    pub parties: &'a party::Parties,
    pub grants: &'a HashMap<SessionId, Grant>,
}
impl Policy<'_> {
    /// All gates (including admission after the asynchronous account lookup)
    /// use this predicate. State and capacity are checked separately so a
    /// directory can describe a full channel without handing out a slot.
    pub fn authorize(&self, v: Viewer<'_>, action: Action) -> bool {
        let spec = self.spec;
        if action == Action::Spectate && spec.ledger.ranked() && v.staff() {
            return true;
        }
        if spec.listing == Listing::Hidden && !v.staff() {
            return false;
        }
        if self.owner == Some(v.account)
            && spec.presence.spawn() == Some(SpawnPolicy::Vip)
            && !v.vip()
        {
            return false;
        }
        let gate = match action {
            Action::Play => &spec.access.play,
            Action::Spectate => &spec.access.watch,
        };
        self.satisfies(v, gate)
    }
    fn satisfies(&self, v: Viewer<'_>, gate: &Gate) -> bool {
        if v.account.0 <= 0 {
            return gate.public();
        }
        match gate {
            Gate::Public => true,
            Gate::RankAtMost(n) => v
                .server
                .host
                .standing(v.account)
                .is_some_and(|rank| rank <= *n),
            Gate::Claim(tag) => v.claim(tag),
            Gate::Staff(role) => match role {
                Role::Owner => v.grants.owner,
                Role::Admin => v.grants.admin,
                Role::Moderator => v.grants.moderate,
                Role::ZoneMapper => v.grants.edit,
                Role::Player => false,
            },
            Gate::Owner => self.owner == Some(v.account),
            Gate::Invited => self.invited.is_some_and(|ids| ids.contains(&v.id)),
            Gate::Party => self.owner.is_some_and(|owner| {
                self.parties
                    .members(v.id)
                    .iter()
                    .any(|id| self.grants.get(id).is_some_and(|g| g.account == owner))
            }),
            Gate::Roster => self.spec.roster.contains(&v.account.0),
            Gate::Any(gates) => gates.iter().any(|g| self.satisfies(v, g)),
        }
    }
}

impl Hub {
    pub(super) fn viewer(&self, id: SessionId) -> Result<Viewer<'_>> {
        let (i, p) = self.locate(id).context("not connected")?;
        self.viewer_at(i, p).context("not connected")
    }
    pub(super) fn viewer_at(&self, i: usize, p: usize) -> Option<Viewer<'_>> {
        let server = &self.worlds.get(i)?.game.server;
        let s = server.session(p)?;
        Some(Viewer::new(s.session, s.runner.id, server))
    }
    pub(super) fn policy<'a>(&'a self, spec: &'a Spec, owner: Option<AccountId>) -> Policy<'a> {
        Policy {
            spec,
            owner,
            invited: None,
            parties: &self.parties,
            grants: &self.grants,
        }
    }
    pub(super) fn authorize(&self, v: Viewer<'_>, w: &Realm, action: Action) -> bool {
        !w.quarantined
            && Policy {
                invited: Some(&w.invited),
                ..self.policy(&w.target, w.reservation.owner)
            }
            .authorize(v, action)
    }
    pub(super) fn visible(&self, v: Viewer<'_>, w: &Realm) -> bool {
        w.target.listing == Listing::Listed
            || self.authorize(v, w, Action::Play)
            || self.authorize(v, w, Action::Spectate)
    }
    pub(super) fn by_name(
        &mut self,
        from: SessionId,
        name: &str,
        action: Action,
        now: Instant,
    ) -> Result<()> {
        let v = self.viewer(from)?;
        let target = self
            .worlds
            .iter()
            .filter(|w| self.authorize(v, w, action))
            .find_map(|w| w.game.server.find_chat(name))
            .context("runner unavailable")?
            .0;
        let nav = match action {
            Action::Play => Navigate::Join(target),
            Action::Spectate => Navigate::Watch(target),
        };
        self.navigate(from, nav, now)
    }
    pub(super) fn remember(&mut self, i: usize, p: usize) {
        let w = &self.worlds[i];
        let (Some(s), Some(peer)) = (w.game.server.session(p), w.game.peers[p].as_ref()) else {
            return;
        };
        let Some(holder) = peer.holder else { return };
        self.grants.insert(
            s.session,
            Grant {
                epoch: w.epoch(),
                account: s.runner.id,
                holder,
                expires: peer.last + GRACE,
                watch: s.target().map(|t| t.session),
            },
        );
    }
}
