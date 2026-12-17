//! Dynamic destinations share the same admission, loader and lifecycle as
//! channels. Spawn policies decide only who can request materialization.
use super::*;

/// A caller can narrow a configured gate, never grant new access.
fn narrow(gate: &mut Gate, scope: &str) {
    match gate {
        Gate::Any(gates) => {
            for g in gates.iter_mut() {
                narrow(g, scope);
            }
            gates.retain(|g| !matches!(g,Gate::Any(v) if v.is_empty()));
        }
        Gate::Owner => (),
        Gate::Invited if scope != "solo" => (),
        Gate::Party if scope == "party" => (),
        _ => *gate = Gate::Any(vec![]),
    }
}
pub(super) fn permits_invite(gate: &Gate) -> bool {
    match gate {
        Gate::Invited => true,
        Gate::Any(gates) => gates.iter().any(permits_invite),
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct Rooms {
    next_spawn: HashMap<AccountId, Instant>,
    next_map: HashMap<AccountId, Instant>,
    cold: VecDeque<Instant>,
    pub(super) invitations: HashMap<SessionId, (auth::Invite, Instant)>,
    pledges: HashMap<SessionId, (String, Instant)>,
}
impl Rooms {
    pub fn clean(&mut self, now: Instant) {
        self.next_spawn.retain(|_, t| *t > now);
        self.next_map.retain(|_, t| *t > now);
        self.invitations.retain(|_, (_, t)| *t > now);
        self.pledges.retain(|_, (_, t)| *t > now);
        while self.cold.front().is_some_and(|t| *t <= now) {
            self.cold.pop_front();
        }
    }
}

impl Hub {
    pub(super) fn template(&self, spawn: SpawnPolicy) -> Option<&Target> {
        self.templates
            .iter()
            .find(|t| t.presence.spawn() == Some(spawn))
    }
    fn owned(&self, owner: AccountId) -> Result<usize> {
        self.worlds
            .iter()
            .position(|w| w.reservation.owner == Some(owner) && w.state.active() && !w.quarantined)
            .context("no active room")
    }
    fn enqueue_room(&mut self, mut load: Load, now: Instant) -> Result<()> {
        self.rooms.clean(now);
        if load.warm.is_none() {
            ensure!(
                self.rooms.cold.len() < self.config().cold_loads_per_min,
                "cold map budget reached • try a warm map"
            );
            self.rooms.cold.push_back(now + seconds(60));
        }
        // Never allow more outstanding pledges than admitted players.
        load.pledges.truncate(usize::from(load.target.capacity));
        self.queue_load(load);
        Ok(())
    }
    pub(super) fn room(&mut self, id: SessionId, command: &str, now: Instant) -> Result<()> {
        let v = self.viewer(id)?;
        let account = v.account;
        let (op, rest) = crate::admin::split(command);
        let (target, name, previous) = match op {
            "join" | "accept" => {
                let invite = if op == "join" {
                    auth::Invite::from_hex(rest)
                        .map_err(|_| anyhow::anyhow!("runner unavailable"))?
                } else {
                    self.rooms
                        .invitations
                        .remove(&id)
                        .filter(|(_, end)| *end > now)
                        .context("runner unavailable")?
                        .0
                };
                return self.navigate(id, Navigate::Invite(invite), now);
            }
            "close" => {
                let j = self.owned(account)?;
                ensure!(
                    matches!(
                        self.worlds[j].target.control,
                        Control::Owner | Control::Staff
                    ),
                    "room locked"
                );
                self.detach(j, None, now);
                self.move_idle(j, now);
                return Ok(());
            }
            "invite" => {
                let j = self.owned(account)?;
                ensure!(
                    v.vip() && self.worlds[j].target.presence.spawn() == Some(SpawnPolicy::Vip),
                    "VIP room required"
                );
                ensure!(
                    permits_invite(&self.worlds[j].target.access.play),
                    "room is solo"
                );
                let recipient = SessionId(
                    rest.trim_start_matches('#')
                        .parse()
                        .context("!room invite #session")?,
                );
                let (i, _) = self.locate(recipient).context("runner unavailable")?;
                ensure!(
                    id != recipient
                        && self.visible(v, &self.worlds[i])
                        && self.viewer(recipient)?.account.0 > 0,
                    "runner unavailable"
                );
                let invite =
                    self.key
                        .room_invite(self.worlds[j].epoch(), recipient, auth::now(), 120)?;
                self.rooms
                    .invitations
                    .insert(recipient, (invite, now + GRACE));
                self.note(
                    recipient,
                    format_args!("Room invite from #{id}  •  !room accept"),
                );
                self.note(id, format_args!("!room join {}", invite.hex()));
                return Ok(());
            }
            "map" => {
                let j = self.owned(account)?;
                let w = &self.worlds[j];
                ensure!(
                    w.target.control == Control::Owner
                        || w.target.control == Control::Staff && v.staff(),
                    "room locked"
                );
                ensure!(!w.name().eq_ignore_ascii_case(rest), "already on this map");
                (w.target.clone(), rest, Some(w.epoch()))
            }
            "staff" | "event" => {
                ensure!(v.staff(), "runner unavailable");
                let spawn = if op == "event" {
                    SpawnPolicy::Event
                } else {
                    SpawnPolicy::Staff
                };
                (
                    self.template(spawn).context("runner unavailable")?.clone(),
                    rest,
                    None,
                )
            }
            "" => anyhow::bail!(
                "!room <map> [private] | invite #session | accept | map <map> | close"
            ),
            map => {
                ensure!(v.vip(), "VIP account required");
                ensure!(
                    matches!(
                        rest,
                        "" | "private"
                            | "--private"
                            | "private solo"
                            | "private party"
                            | "private invite"
                    ),
                    "!room <map> [private [solo|party|invite]]"
                );
                let t = self
                    .template(SpawnPolicy::Vip)
                    .context("VIP rooms disabled")?;
                if rest.is_empty()
                    && let Some(w) = self.worlds.iter().find(|w| {
                        w.state.active() && w.target.public() && w.name().eq_ignore_ascii_case(map)
                    })
                {
                    anyhow::bail!(
                        "{map} is live in {} ({}) — use !room {map} private to open a private room",
                        w.target.label,
                        w.population()
                    );
                }
                let mut target = t.clone();
                if let Some(scope) = rest.strip_prefix("private ") {
                    let spec = Arc::make_mut(&mut target.0);
                    narrow(&mut spec.access.play, scope);
                    narrow(&mut spec.access.watch, scope);
                }
                (target, map, None)
            }
        };
        ensure!(
            account.0 > 0
                && self
                    .policy(&target, Some(account))
                    .authorize(v, Action::Play),
            "runner unavailable"
        );
        let index = target
            .index(name)
            .context("map outside certified room catalog")?;
        let name = target.maps()[index].clone();
        ensure!(
            !target.public() || !self.busy(&name, None),
            "map already available or loading"
        );
        let count = self
            .reservations()
            .filter(|r| r.owner == Some(account))
            .count();
        if previous.is_some() {
            ensure!(count == 1, "room change pending");
            ensure!(
                self.rooms.next_map.get(&account).is_none_or(|t| *t <= now),
                "room map cooldown"
            );
        } else {
            ensure!(
                count < self.config().max_per_owner,
                "one room per owner • wait for retirement"
            );
            ensure!(
                self.rooms
                    .next_spawn
                    .get(&account)
                    .is_none_or(|t| *t <= now),
                "room spawn cooldown"
            );
        }
        self.reclaim_if_full(now)?;
        let load = self.reserve(
            target,
            name,
            Purpose::Room {
                caller: id,
                previous,
            },
            Some(account),
        )?;
        self.enqueue_room(load, now)?;
        if previous.is_none() {
            self.rooms
                .next_spawn
                .insert(account, now + seconds(self.config().spawn_cooldown));
        }
        self.rooms
            .next_map
            .insert(account, now + seconds(self.config().map_cooldown));
        self.note(
            id,
            format_args!("Preparing room • keep playing until ready"),
        );
        Ok(())
    }
    fn reclaim_if_full(&mut self, now: Instant) -> Result<()> {
        let limit = self.config().max_worlds - self.channels.len() - self.config().tail_reserve;
        if self
            .reservations()
            .filter(|r| r.slot == Slot::Dynamic)
            .count()
            >= limit
        {
            self.reclaim(Slot::Dynamic, now)?;
        }
        Ok(())
    }
    pub(super) fn room_loaded(
        &mut self,
        mut load: Load,
        result: Result<Server>,
        caller: SessionId,
        previous: Option<u32>,
        now: Instant,
        budget: usize,
    ) -> Result<()> {
        let Presence::Ephemeral { lease, spawn } = load.target.presence else {
            anyhow::bail!("invalid room target")
        };
        let prior = previous
            .and_then(|e| self.find(e))
            .filter(|&j| self.worlds[j].state.active());
        let ballot = previous.is_some() && load.target.control == Control::Vote;
        let authorized = |hub: &Hub, id| {
            hub.viewer(id).is_ok_and(|v| {
                if ballot {
                    return prior.is_some_and(|j| {
                        let w = &hub.worlds[j];
                        w.game.server.lookup(id).is_some() && hub.authorize(v, w, Action::Play)
                    });
                }
                hub.policy(&load.target, load.reservation.owner)
                    .authorize(v, Action::Play)
                    && load
                        .reservation
                        .owner
                        .is_none_or(|owner| v.account == owner)
                    && (!matches!(spawn, SpawnPolicy::Event | SpawnPolicy::Staff) || v.staff())
            })
        };
        load.pledges.retain(|&id| authorized(self, id));
        let present =
            authorized(self, caller) && (ballot || self.attempt(caller) == load.requested);
        let rally = spawn == SpawnPolicy::Rally;
        if !present
            || previous.is_none() && rally && self.rally_count() >= budget
            || previous.is_some() && prior.is_none()
            || previous.is_none()
                && matches!(spawn,SpawnPolicy::Quorum(n) if load.pledges.len()<usize::from(n))
        {
            if let Ok(server) = result {
                self.discard(server, load.reservation)?;
            }
            if present && rally && previous.is_none() {
                self.rallies.defer(caller, load.name);
            }
            return Ok(());
        }
        let name = load.name.clone();
        let pledges = std::mem::take(&mut load.pledges);
        let ready = result.and_then(|server| {
            if rally && !self.config().permits(server.host.map_tier()) {
                self.discard(server, load.reservation)?;
                anyhow::bail!("map outside Rally tier range");
            }
            // Changing the map never buys a fresh room lease.
            let state = prior.map_or(
                Lifecycle::Active {
                    lease: now + seconds(lease),
                },
                |i| self.worlds[i].state,
            );
            self.attach(server, load, state, now)
        });
        let epoch = match ready {
            Ok(e) => e,
            Err(e) => {
                eprintln!("Room load failed  {name}  {e:#}");
                self.note(caller, format_args!("Room load failed"));
                return Ok(());
            }
        };
        let j = self.find(epoch).context("new room missing")?;
        if let Some(old) = prior {
            let admitted: HashSet<_> = self.worlds[old]
                .invited
                .iter()
                .copied()
                .filter(|id| self.worlds[old].game.server.lookup(*id).is_some())
                .collect();
            self.worlds[j].invited = admitted;
            self.detach(old, Some(epoch), now);
            self.move_idle(old, now);
        } else if rally && self.worlds[j].target.listing == Listing::Listed {
            for w in &mut self.worlds {
                if w.target.public() && w.state.active() {
                    w.game
                        .server
                        .broadcast(format_args!("Rally  •  {name}  •  !world {epoch}"));
                }
            }
        }
        if prior.is_none_or(|i| self.worlds[i].game.server.lookup(caller).is_none())
            && let Err(e) = self.navigate(caller, Navigate::World(epoch), now)
        {
            self.note(caller, format_args!("{e}"));
        }
        for id in pledges.into_iter().filter(|id| *id != caller) {
            let _ = self.navigate(id, Navigate::World(epoch), now);
        }
        Ok(())
    }
    pub(super) fn enqueue(&mut self, caller: SessionId, map: &str, now: Instant) -> Result<()> {
        let target = self
            .templates
            .iter()
            .find(|t| t.presence.spawn().is_some_and(SpawnPolicy::rally))
            .context("Rally disabled")?;
        ensure!(
            self.policy(target, None)
                .authorize(self.viewer(caller)?, Action::Play),
            "runner unavailable"
        );
        let n = target.index(map).context("not in this rotation")?;
        let name = &target.maps()[n];
        ensure!(
            !target.public() || !self.busy(name, None),
            "map already available or loading"
        );
        if let Some(SpawnPolicy::Quorum(min)) = target.presence.spawn() {
            let target = target.clone();
            let name = name.clone();
            self.rooms
                .pledges
                .insert(caller, (name.clone(), now + GRACE));
            let mut ids: Vec<_> = self
                .rooms
                .pledges
                .iter()
                .filter_map(|(&id, (m, end))| {
                    (m == &name
                        && *end > now
                        && self
                            .viewer(id)
                            .is_ok_and(|v| self.policy(&target, None).authorize(v, Action::Play)))
                    .then_some(id)
                })
                .collect();
            ids.sort_unstable_by_key(|id| (*id != caller, id.0));
            if ids.len() >= usize::from(min) {
                let mut load = self.reserve(
                    target,
                    name,
                    Purpose::Room {
                        caller,
                        previous: None,
                    },
                    None,
                )?;
                load.pledges = ids;
                self.enqueue_room(load, now)?;
                self.rooms
                    .pledges
                    .retain(|_, (m, _)| !m.eq_ignore_ascii_case(map));
            } else {
                self.note(caller, format_args!("Pledged {}/{min}", ids.len()));
            }
        } else {
            let place = self
                .rallies
                .enqueue(caller, name, now, &self.rotation.config.hub)?;
            self.note(
                caller,
                format_args!("Rally queued  •  #{place}  •  opens at 15 runners"),
            );
        }
        Ok(())
    }
    /// Ephemeral votes use the same dynamic slot, cold-read limits and
    /// successor handoff as an owner change. They cannot consume a tail.
    pub(super) fn room_votes(&mut self, now: Instant) {
        let period = seconds(self.config().rotation_seconds);
        for i in 0..self.worlds.len() {
            let w = &mut self.worlds[i];
            if w.reservation.slot != Slot::Dynamic
                || !w.state.active()
                || w.target.control != Control::Vote
                || w.population() == 0
            {
                continue;
            }
            if let Some(extension) = w.game.server.host.take_extension() {
                w.rotation_at += extension;
            }
            let request = w.game.server.host.take_change();
            if request.is_none() && now < w.rotation_at {
                continue;
            }
            w.rotation_at = now + period;
            let epoch = w.epoch();
            let maps = w.target.maps();
            let Some(name) = request.or_else(|| {
                let next = (w.target.index(w.name())? + 1) % maps.len();
                (maps.len() > 1).then(|| maps[next].clone())
            }) else {
                continue;
            };
            let Some(caller) = w
                .game
                .server
                .slots
                .iter()
                .flatten()
                .find(|s| !s.watch_only)
                .map(|s| s.session)
            else {
                continue;
            };
            let purpose = Purpose::Room {
                caller,
                previous: Some(epoch),
            };
            let w = &self.worlds[i];
            let queued = self.pending_loads().any(
                |l| matches!(l.purpose, Purpose::Room { previous: Some(e), .. } if e == epoch),
            );
            if queued
                || w.target.public() && self.busy(&name, None)
                || self
                    .reserve(w.target.clone(), name, purpose, w.reservation.owner)
                    .and_then(|load| self.enqueue_room(load, now))
                    .is_err()
            {
                self.worlds[i].game.server.broadcast(format_args!(
                    "Room rotation unavailable • keeping current map"
                ));
            }
        }
    }

    pub(super) fn rally_count(&self) -> usize {
        self.worlds
            .iter()
            .filter(|w| w.target.presence.spawn() == Some(SpawnPolicy::Rally) && w.state.active())
            .count()
    }
    pub(super) fn rally(&mut self, now: Instant, budget: usize) {
        let queued = self
            .pending_loads()
            .filter(|l| {
                l.target.presence.spawn() == Some(SpawnPolicy::Rally)
                    && matches!(l.purpose, Purpose::Room { previous: None, .. })
            })
            .count();
        if self.rally_count() + queued >= budget {
            return;
        }
        let Some((id, name)) = self.rallies.next() else {
            return;
        };
        let Some(target) = self.template(SpawnPolicy::Rally) else {
            return;
        };
        if !self
            .viewer(id)
            .is_ok_and(|v| self.policy(target, None).authorize(v, Action::Play))
        {
            return;
        }
        if target.public() && self.busy(&name, None) {
            self.note(id, format_args!("Rally map already active"));
            return;
        }
        if let Ok(load) = self.reserve(
            target.clone(),
            name.clone(),
            Purpose::Room {
                caller: id,
                previous: None,
            },
            None,
        ) && self.enqueue_room(load, now).is_ok()
        {
            return;
        }
        self.rallies.defer(id, name);
    }
}
