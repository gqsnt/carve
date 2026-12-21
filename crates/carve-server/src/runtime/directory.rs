//! One shared directory per distinct set of access grants. Hidden channels
//! are omitted before encoding. Per-session identity never enters this lane.
use super::*;
use carve_db::admin::Grants;

#[derive(Default)]
pub(super) struct Cache {
    audiences: Vec<Audience>,
    pub encodes: u64,
}

struct Audience {
    grants: Grants,
    summary: Box<HubSummary>,
    bytes: Arc<[u8]>,
}

fn describe(
    spec: &Spec,
    live: Option<&Realm>,
    channel: bool,
    grants: Grants,
) -> Option<DirectoryRow> {
    let play = spec.permits(grants, Action::Play);
    let watch = spec.permits(grants, Action::Spectate);
    if spec.listing == Listing::Hidden && !play && !watch {
        return None;
    }
    let mut flags = if channel {
        flags::CHANNEL
    } else {
        flags::WATCH_ONLY
    };
    if !spec.public() {
        flags |= flags::RESTRICTED;
    }
    if live.is_some_and(|w| w.evacuating) {
        flags |= flags::LOCKED;
    } else if !play {
        flags |= if watch {
            flags::WATCH_ONLY
        } else {
            flags::LOCKED
        };
    }
    if live.is_some_and(|w| !w.game.server.host.competition().ranked()) {
        flags |= flags::UNRANKED;
    }
    Some(DirectoryRow {
        channel_id: spec.id,
        epoch: live.map_or(0, Realm::epoch),
        state: live.map_or(DirectoryState::Dormant, |w| w.state.directory()),
        flags,
        players: live.map_or(0, |w| w.population() as u16),
        capacity: spec.capacity,
        tier: live.and_then(|w| w.game.server.host.map_tier()),
        label: arrayvec::ArrayString::from(&spec.label).ok()?,
        map: live.map(|w| w.game.info.map),
    })
}

impl ServerRuntime {
    pub(super) fn summary(&self, grants: Grants) -> HubSummary {
        let mut summary = HubSummary {
            landing: self.channels[self.landing].target.id,
            total: self.public_population() as u32,
            ..Default::default()
        };
        for ch in &self.channels {
            let w = ch
                .head()
                .and_then(|e| self.find(e))
                .map(|i| &self.worlds[i]);
            let Some(mut row) = describe(&ch.target, w, true, grants) else {
                continue;
            };
            if w.is_none() {
                if ch.waiters.is_some() {
                    row.state = DirectoryState::Preparing
                }
                row.map = Text::from(&ch.target.maps()[ch.cursor]).ok();
            }
            if ch.plan().is_some() {
                row.flags |= flags::ROTATING;
            }
            summary.worlds.push(row);
        }
        let first = summary.worlds.len();
        for w in &self.worlds {
            if !w.quarantined
                && w.reservation.slot == Slot::Tail
                && w.state.detached_since().is_some()
                && let Some(row) = describe(&w.target, Some(w), false, grants)
            {
                summary.worlds.push(row);
            }
        }
        summary.worlds[first..].sort_unstable_by_key(|r| (r.state as u8, r.epoch));
        summary
    }

    fn directory_for(&mut self, grants: Grants, updated: &mut u16) -> Option<Arc<[u8]>> {
        // Private membership must never partition a shared Hub payload.
        let grants = Grants {
            vip: false,
            ..grants
        };
        let index = self
            .directory
            .audiences
            .iter()
            .position(|a| a.grants == grants)
            .unwrap_or(self.directory.audiences.len());
        if *updated & (1 << index) == 0 {
            let summary = self.summary(grants);
            let entry = self.directory.audiences.get_mut(index);
            if entry.as_ref().is_none_or(|a| *a.summary != summary) {
                let bytes = summary.encode()?;
                self.directory.encodes += 1;
                if let Some(a) = entry {
                    *a.summary = summary;
                    a.bytes = bytes;
                } else {
                    self.directory.audiences.push(Audience {
                        grants,
                        summary: Box::new(summary),
                        bytes,
                    });
                }
            }
            *updated |= 1 << index;
        }

        Some(self.directory.audiences[index].bytes.clone())
    }
    pub(super) fn publish(&mut self, now: Instant) {
        // Four independent grant bits bound the cache to sixteen entries.
        let mut updated = 0u16;
        for i in 0..self.worlds.len() {
            if self.worlds[i].population() == 0 {
                continue;
            }
            for p in 0..self.worlds[i].game.peers.len() {
                let Some(viewer) = self.viewer_at(i, p) else {
                    continue;
                };
                let Some(bytes) = self.directory_for(viewer.grants, &mut updated) else {
                    continue;
                };
                let status = self.worlds[i].status(viewer);
                if let Some(peer) = &mut self.worlds[i].game.peers[p] {
                    if peer.link.status.is_some() {
                        peer.link.set_status(status, now);
                    }
                    let _ = peer.link.state.share(Key::Hub, &bytes);
                }
            }
        }
        let ids = self
            .lobby
            .sessions
            .keys()
            .copied()
            .collect::<ArrayVec<_, { carve_net::MAX_RUNNERS }>>();
        for id in ids {
            let Ok(v) = self.viewer(id) else { continue };
            let Some(bytes) = self.directory_for(v.grants, &mut updated) else {
                continue;
            };
            if let Some(visitor) = self.lobby.sessions.get_mut(&id) {
                visitor.link.set_status(
                    carve_net::browse::Status {
                        is_vip: v.grants.vip,
                        place: carve_net::browse::Place::Lobby,
                    },
                    now,
                );
                let _ = visitor.link.state.share(Key::Hub, &bytes);
            }
        }
    }
}
