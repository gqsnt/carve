use super::*;
use world::Member;

pub(super) enum Action {
    Invite(SessionId),
    Accept,
    Leave,
    Follow,
    List,
}
impl Action {
    pub fn read(s: &str) -> Result<Self> {
        Ok(match s {
            "accept" => Self::Accept,
            "leave" => Self::Leave,
            "follow" => Self::Follow,
            "" | "list" => Self::List,
            other => Self::Invite(SessionId(
                other
                    .strip_prefix("invite ")
                    .unwrap_or(other)
                    .trim_start_matches('#')
                    .parse()
                    .context("!party invite #session | accept | follow | leave")?,
            )),
        })
    }
}
#[derive(Default)]
pub(super) struct Parties {
    /// Invitations alone do not confer membership.
    invites: HashMap<SessionId, (SessionId, Instant)>,
    groups: HashMap<SessionId, ArrayVec<SessionId, 5>>,
    leaders: HashMap<SessionId, SessionId>,
}
impl Parties {
    pub(super) fn members(&self, id: SessionId) -> &[SessionId] {
        self.leaders
            .get(&id)
            .and_then(|leader| self.groups.get(leader))
            .map_or(&[], |g| g.as_slice())
    }
    fn invite(&mut self, caller: SessionId, target: SessionId, now: Instant) -> Result<()> {
        ensure!(
            caller != target && !self.leaders.contains_key(&target),
            "not available for a party"
        );
        ensure!(
            self.leaders.get(&caller).is_none_or(|k| *k == caller),
            "only the leader may invite"
        );
        ensure!(self.members(caller).len() < 5, "party full");
        self.invites.insert(target, (caller, now + seconds(30)));
        Ok(())
    }
    fn accept(&mut self, caller: SessionId, now: Instant) -> Result<SessionId> {
        let (leader, until) = self.invites.remove(&caller).context("no party invite")?;
        ensure!(
            now < until
                && self.leaders.get(&leader).is_none_or(|id| *id == leader)
                && !self.leaders.contains_key(&caller),
            "invite expired"
        );
        let g = self.groups.entry(leader).or_insert_with(|| {
            let mut list = ArrayVec::new();
            list.push(leader);
            list
        });
        g.try_push(caller)
            .map_err(|_| anyhow::anyhow!("party full"))?;
        self.leaders.insert(leader, leader);
        self.leaders.insert(caller, leader);
        Ok(leader)
    }
    fn leave(&mut self, id: SessionId) {
        self.invites.remove(&id);
        self.invites.retain(|_, v| v.0 != id);
        let Some(leader) = self.leaders.remove(&id) else {
            return;
        };
        if let Some(mut group) = self.groups.remove(&leader) {
            group.retain(|i| *i != id);
            if group.len() > 1 {
                let next = group[0];
                for &s in &group {
                    self.leaders.insert(s, next);
                }
                self.groups.insert(next, group);
            } else if let Some(last) = group.first() {
                self.leaders.remove(last);
            }
        }
    }
    pub(super) fn clean(&mut self, now: Instant, worlds: &[Realm]) {
        let active = |id: SessionId| worlds.iter().any(|w| w.game.server.lookup(id).is_some());
        self.invites
            .retain(|s, (leader, end)| now < *end && active(*s) && active(*leader));
        let mut gone = ArrayVec::<_, { carve_net::MAX_RUNNERS }>::new();
        for id in self.leaders.keys() {
            if !active(*id) {
                let _ = gone.try_push(*id);
            }
        }
        for id in gone {
            self.leave(id)
        }
    }
}

impl Hub {
    pub(super) fn party(&mut self, caller: SessionId, op: Action, now: Instant) -> Result<()> {
        match op {
            Action::Invite(target) => {
                ensure!(self.locate(target).is_some(), "session unavailable");
                self.parties.invite(caller, target, now)?;
                self.note(
                    target,
                    format_args!("Party invite from #{caller}  •  !party accept"),
                );
                self.note(caller, format_args!("Invited #{target}"));
            }
            Action::Accept => {
                self.parties.clean(now, &self.worlds);
                let leader = self.parties.accept(caller, now)?;
                self.note(leader, format_args!("#{caller} joined your party"));
                self.note(
                    caller,
                    format_args!("Party joined  •  !party follow or Tab"),
                );
            }
            Action::Leave => {
                self.parties.leave(caller);
                self.note(caller, format_args!("Left party"))
            }
            Action::Follow => {
                let leader = *self.parties.leaders.get(&caller).context("no party")?;
                self.navigate(caller, Navigate::Join(leader), now)?;
            }
            Action::List => self.note(
                caller,
                format_args!("Tab for party  •  !party invite #id | accept | follow | leave"),
            ),
        }
        self.dirty = true;
        Ok(())
    }
    pub(super) fn publish(&mut self, now: Instant) {
        self.parties.clean(now, &self.worlds);
        let mut shared = HubSummary {
            total: self.global.total.max(self.population() as u32),
            recommended: ServerName::from(&self.global.recommended).unwrap_or_default(),
            address: ServerName::from(&self.global.endpoint).unwrap_or_default(),
            ..Default::default()
        };
        for w in &self.worlds {
            if let Some(role) = w.state.role() {
                shared.worlds.push(WorldRow {
                    epoch: w.epoch(),
                    role,
                    map: w.game.info.map,
                    players: w.population() as u16,
                    tier: w.game.server.host.map_tier(),
                })
            }
        }
        shared
            .worlds
            .sort_unstable_by_key(|r| (r.role as u8, r.epoch));
        if !self.dirty && self.last_summary.as_deref() == Some(&shared) {
            return;
        }
        let Some(bytes) = shared.encode() else { return };
        for w in &mut self.worlds {
            for (s, p) in w.game.server.slots.iter_mut().zip(w.game.peers.iter_mut()) {
                let (Some(s), Some(p)) = (s, p) else { continue };
                s.party = Default::default();
                if self.parties.members(s.session).is_empty() {
                    let _ = p.state.publish(Key::Hub, Some(bytes.clone()));
                }
            }
        }
        for group in self.parties.groups.values() {
            shared.party.clear();
            for &id in group {
                if let Some((i, p)) = self.locate(id)
                    && let Some(s) = self.worlds[i].game.server.session(p)
                    && let Ok(name) = carve_net::Name::from(&s.runner.name)
                {
                    shared.party.push(Member {
                        session: id,
                        name,
                        epoch: self.worlds[i].epoch(),
                    });
                }
            }
            let Some(data) = shared.encode() else {
                continue;
            };
            for &id in group {
                if let Some((i, p)) = self.locate(id) {
                    let g = &mut self.worlds[i].game;
                    if let Some(s) = g.server.session_mut(p) {
                        for (dst, other) in
                            s.party.iter_mut().zip(group.iter().filter(|v| **v != id))
                        {
                            *dst = *other
                        }
                    }
                    if let Some(peer) = &mut g.peers[p] {
                        let _ = peer.state.publish(Key::Hub, Some(data.clone()));
                    }
                }
            }
        }
        shared.party.clear();
        self.last_summary = Some(Box::new(shared));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invite_only_two_to_five_and_reassign_leader() {
        let mut p = Parties::default();
        let now = Instant::now();
        let leader = SessionId(1);
        assert!(p.accept(SessionId(2), now).is_err());
        for i in 2..=6 {
            p.invite(leader, SessionId(i), now).unwrap()
        }
        for i in 2..=5 {
            assert_eq!(p.accept(SessionId(i), now).unwrap(), leader)
        }
        assert!(p.accept(SessionId(6), now).is_err());
        assert_eq!(p.members(SessionId(3)).len(), 5);
        p.leave(leader);
        assert_eq!(p.members(SessionId(4))[0], SessionId(2));
        for n in 2..5 {
            p.leave(SessionId(n))
        }
        assert!(p.members(SessionId(5)).is_empty());
    }
}
