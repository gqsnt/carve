use super::*;
use world::Member;

#[derive(Default)]
pub(super) struct Cache {
    pub shared: Option<Arc<[u8]>>,
    audiences: HashMap<Personal, (Arc<[u8]>, u64)>,
    publication: u64,
    pub public_encodes: u64,
    pub personal_encodes: u64,
}
impl Cache {
    fn audience(&mut self, panel: Personal) -> Option<Arc<[u8]>> {
        use std::collections::hash_map::Entry;
        let (bytes, seen) = match self.audiences.entry(panel) {
            Entry::Occupied(o) => o.into_mut(),
            Entry::Vacant(v) => {
                let bytes = v.key().encode()?;
                self.personal_encodes += 1;
                v.insert((bytes, self.publication))
            }
        };
        *seen = self.publication;
        Some(bytes.clone())
    }
}

fn describe(spec: &Spec, live: Option<&Realm>, channel: bool) -> DirectoryRow {
    let mut flags = if channel { flags::CHANNEL } else { 0 };
    if spec.listing != Listing::Listed {
        flags |= flags::PRIVATE | flags::UNLISTED;
    } else if !spec.access.play.public() {
        flags |= flags::LOCKED;
    }
    if !spec.ledger.ranked() {
        flags |= flags::UNRANKED;
    }
    DirectoryRow {
        channel_id: spec.id,
        epoch: live.map_or(0, Realm::epoch),
        state: live.map_or(DirectoryState::Dormant, |w| w.state.directory()),
        flags,
        players: live.map_or(0, |w| w.population() as u16),
        capacity: spec.capacity,
        tier: live.and_then(|w| w.game.server.host.map_tier()),
        label: arrayvec::ArrayString::from(&spec.label).unwrap_or_default(),
        map: live.map(|w| w.game.info.map),
    }
}
impl Hub {
    fn channel_row(&self, ch: &Channel) -> DirectoryRow {
        let w = ch
            .head
            .and_then(|epoch| self.find(epoch))
            .map(|i| &self.worlds[i]);
        let mut row = describe(&ch.target, w, true);
        if w.is_none() {
            if ch.waiters.is_some() {
                row.state = DirectoryState::Preparing;
            }
            row.map = Text::from(&ch.target.maps()[ch.cursor]).ok();
        }
        if ch.planned.is_some() {
            row.flags |= flags::ROTATING;
        }
        row
    }
    fn summary(&self) -> HubSummary {
        let mut shared = HubSummary {
            landing: self.channels[self.landing].target.id,
            total: self.global.total.max(self.public_population() as u32),
            recommended: ServerName::from(&self.global.recommended).unwrap_or_default(),
            address: ServerName::from(&self.global.endpoint).unwrap_or_default(),
            ..Default::default()
        };
        for ch in &self.channels {
            if ch.target.listing == Listing::Listed {
                shared.worlds.push(self.channel_row(ch));
            }
        }
        let first = shared.worlds.len();
        for w in &self.worlds {
            if w.quarantined || matches!(w.state, Lifecycle::Preparing | Lifecycle::Despawned) {
                continue;
            }
            match w.target.listing {
                Listing::Hidden => {}
                Listing::Unlisted => shared.hidden_rooms += 1,
                Listing::Listed if !self.channels.iter().any(|ch| ch.head == Some(w.epoch())) => {
                    let mut row = describe(&w.target, Some(w), false);
                    if !w.state.active() {
                        row.flags |= flags::WATCH_ONLY;
                    }
                    shared.worlds.push(row);
                }
                Listing::Listed => {}
            }
        }
        shared.worlds[first..].sort_unstable_by_key(|r| (r.state as u8, r.epoch));
        shared
    }
    fn personal(&self, v: Viewer<'_>) -> Personal {
        let mut panel = Personal::default();
        for &id in self.parties.members(v.id) {
            if let Some((i, p)) = self.locate(id)
                && let Some(s) = self.worlds[i].game.server.session(p)
                && let Ok(name) = carve_net::Name::from(&s.runner.name)
            {
                let w = &self.worlds[i];
                let epoch = if self.visible(v, w) { w.epoch() } else { 0 };
                panel.party.push(Member {
                    session: id,
                    name,
                    epoch,
                });
            }
        }
        if v.staff() {
            panel.viewer_caps |= world::IS_STAFF;
        }
        if v.vip() && self.template(SpawnPolicy::Vip).is_some() {
            panel.viewer_caps |= world::CAN_CREATE_VIP;
        }
        let mut ordinal = 0;
        for ch in &self.channels {
            let policy = self.policy(&ch.target, None);
            let play = policy.authorize(v, Action::Play);
            if ch.target.listing == Listing::Listed {
                if play {
                    panel.viewer_caps |= 1 << ordinal;
                }
                ordinal += 1;
            } else if play || policy.authorize(v, Action::Spectate) {
                let mut row = self.channel_row(ch);
                if !play {
                    row.flags |= flags::WATCH_ONLY;
                }
                let _ = panel.private_worlds.try_push(row);
            }
        }
        // List owned rooms before other private audiences. An auditor can
        // still target a runner by session beyond the eight directory rows.
        for own in [true, false] {
            for w in &self.worlds {
                if w.target.listing == Listing::Listed
                    || w.quarantined
                    || matches!(w.state, Lifecycle::Preparing | Lifecycle::Despawned)
                    || self.channels.iter().any(|ch| ch.head == Some(w.epoch()))
                    || own != (w.reservation.owner == Some(v.account))
                {
                    continue;
                }
                let play = w.state.active() && self.authorize(v, w, Action::Play);
                if play || self.authorize(v, w, Action::Spectate) {
                    let mut row = describe(&w.target, Some(w), false);
                    if own && w.target.presence.spawn() == Some(SpawnPolicy::Vip) {
                        row.label.clear();
                        row.label
                            .push_str(if rooms::permits_invite(&w.target.access.play) {
                                "Your VIP room"
                            } else {
                                "Your solo room"
                            });
                    }
                    if !play {
                        row.flags |= flags::WATCH_ONLY;
                    }
                    if panel.private_worlds.try_push(row).is_err() {
                        return panel;
                    }
                }
            }
        }
        panel
    }
    pub(super) fn publish(&mut self, now: Instant) {
        self.parties.clean(now, &self.worlds);
        let shared = self.summary();
        if self.last_summary.as_deref() != Some(&shared) {
            let Some(bytes) = shared.encode() else { return };
            self.directory.shared = Some(bytes);
            self.directory.public_encodes += 1;
            self.last_summary = Some(Box::new(shared));
        }
        let Some(bytes) = self.directory.shared.clone() else {
            return;
        };
        self.directory.publication = self.directory.publication.wrapping_add(1);
        for i in 0..self.worlds.len() {
            if self.worlds[i].population() == 0 {
                continue;
            }
            for p in 0..self.worlds[i].game.peers.len() {
                if self.worlds[i].game.peers[p].is_none() {
                    continue;
                }
                let Some(v) = self.viewer_at(i, p) else {
                    continue;
                };
                let panel = self.personal(v);
                let mut party: [SessionId; 4] = Default::default();
                for (out, id) in party.iter_mut().zip(
                    panel
                        .party
                        .iter()
                        .map(|m| m.session)
                        .filter(|id| *id != v.id),
                ) {
                    *out = id;
                }
                let Some(private) = self.directory.audience(panel) else {
                    continue;
                };
                let game = &mut self.worlds[i].game;
                if let Some(s) = game.server.session_mut(p) {
                    s.party = party;
                }
                if let Some(peer) = &mut game.peers[p] {
                    let _ = peer.state.share(Key::Hub, &bytes);
                    let _ = peer.state.share(Key::Personal, &private);
                }
            }
        }
        self.directory
            .audiences
            .retain(|_, (_, seen)| *seen == self.directory.publication);
    }
}
