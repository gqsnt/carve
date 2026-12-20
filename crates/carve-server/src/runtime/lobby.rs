//! Mapless Hub membership. A visitor owns a signed transport and one
//! bounded control queue, with no World, Runner or snapshot history.
use super::*;
use crate::{browse::Authority, endpoint::Link};
use carve_net::{
    Packet, RejectReason,
    browse::{Place, Status},
};

pub(crate) struct Visitor {
    pub account: AccountId,
    pub key: String,
    pub principal: Option<carve_db::Principal>,
    pub claim: Option<auth::ClaimScope>,
    pub link: Link,
    pub draining_inputs: bool,
    pub browse: Authority,
}
pub(super) struct Lobby {
    pub sessions: HashMap<SessionId, Box<Visitor>>,
    routes: HashMap<(SocketAddr, u64), SessionId>,
    started: Instant,
    check: Instant,
    #[cfg(feature = "test-support")]
    pub(super) fail_leave_poll: bool,
}
impl Lobby {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            sessions: HashMap::new(),
            routes: HashMap::new(),
            started: now,
            check: now,
            #[cfg(feature = "test-support")]
            fail_leave_poll: false,
        }
    }
    fn clock(&self, now: Instant) -> u32 {
        (now.saturating_duration_since(self.started).as_millis() / 10) as u32
    }
    pub(super) fn remove(&mut self, id: SessionId) -> Option<Box<Visitor>> {
        let v = self.sessions.remove(&id)?;
        self.routes.remove(&v.link.route());
        Some(v)
    }
    pub(super) fn close(&mut self, net: &Network, traffic: &mut Traffic) {
        for (_, mut v) in self.sessions.drain() {
            let invite = &mut v.link.invite;
            if let Some(p) = encode::bye(invite.token) {
                protected(&net.socket, traffic, invite.addr, &mut invite.security, &p);
            }
        }
        self.routes.clear();
    }
}

impl Link {
    fn route(&self) -> (SocketAddr, u64) {
        (self.invite.addr, self.invite.token)
    }
    pub(super) fn preview(&self, serial: u32) -> Option<Travel> {
        let offer = self.offer?;
        let travel = self.travel?;
        (offer.phase == Phase::Prepare
            && offer.destination.serial == serial
            && offer.destination.world_epoch == travel.target)
            .then_some(travel)
    }
    pub(super) fn set_status(&mut self, status: Status, now: Instant) {
        if self.status != Some(status) {
            self.status = Some(status);
            self.refresh = now;
        }
    }
}
impl Realm {
    pub(super) fn status(&self, v: Viewer) -> Status {
        Status {
            is_vip: v.grants.vip,
            place: if matches!(self.reservation.slot, Slot::Solo(_)) {
                Place::Solo
            } else {
                Place::Channel(self.target.id)
            },
        }
    }
}
impl ServerRuntime {
    pub(super) fn receive_lobby(
        &mut self,
        route: (SocketAddr, u64),
        bytes: &[u8],
        now: Instant,
    ) -> Option<()> {
        let tick = self.lobby.clock(now);
        let id = *self.lobby.routes.get(&route)?;
        let visitor = self.lobby.sessions.get_mut(&id)?;
        let link = &mut visitor.link;
        let mut plain = Packet::new();
        let p = link.invite.security.open_into(bytes, &mut plain)?;
        match p.kind {
            PacketKind::Bye if p.payload.is_empty() => {
                self.lobby.remove(id);
                self.grants.remove(&id);
                return Some(());
            }
            PacketKind::Reliable | PacketKind::Ack | PacketKind::Recover => {
                link.control(&self.net, &mut self.traffic, &p, tick)?;
                if p.kind == PacketKind::Ack && !link.state.awaiting_ack(Key::Session) {
                    visitor.draining_inputs = false;
                }
            }
            // Leave retires the seat before the client learns it has left.
            // Decode, but never execute commands or refresh the idle timeout.
            PacketKind::Input if visitor.draining_inputs => {
                p.inputs()?;
                self.traffic.retired_inputs += 1;
                return Some(());
            }
            PacketKind::Enter => link.enter = Some(Destination::read_packet(&p)?),
            PacketKind::Join => {} // the signed reply may still be in flight
            _ => return None,
        }
        link.last = now;
        Some(())
    }

    pub(super) fn admit_visitor(&mut self, id: SessionId, mut v: Box<Visitor>, now: Instant) {
        let Some(holder) = v.link.holder else { return };
        let Some(server) = self.landing() else { return };
        let viewer = Viewer::new(id, v.account, server);
        v.link.set_status(
            Status {
                is_vip: viewer.grants.vip,
                place: Place::Lobby,
            },
            now,
        );
        use carve_net::reliable::Extension;
        for lane in [
            Extension::WatchSamples,
            Extension::WatchMeta,
            Extension::RunStatus,
        ] {
            v.link.state.retire_extension(lane);
        }
        v.link.state.rebase(self.lobby.clock(now));
        v.link.last = now;
        let route = v.link.route();
        self.routes.remove(&route);
        self.lobby.routes.insert(route, id);
        self.grants.insert(
            id,
            Grant {
                claim: v.claim,
                account: v.account,
                epoch: 0,
                holder,
                expires: Grant::deadline(now, v.claim, now, auth::now()),
                watch: None,
            },
        );
        self.lobby.sessions.insert(id, v);
        self.dirty = true;
    }

    pub(super) fn leave_channel(&mut self, i: usize, p: usize, now: Instant) -> Result<()> {
        // The landing world may have been idle when the source observed
        // a revocation. Consume its pending policy projection before
        // issuing a new private status to this visitor.
        let result = self
            .landing_mut()
            .context("Hub unavailable")?
            .poll_storage();
        #[cfg(feature = "test-support")]
        let result = if std::mem::take(&mut self.lobby.fail_leave_poll) {
            Err(anyhow::anyhow!(
                "injected storage failure, internal DB details"
            ))
        } else {
            result
        };
        if let Err(e) = result {
            eprintln!("Storage update failed during channel leave  {e:#}");
            anyhow::bail!("Hub temporarily unavailable. Try leaving again");
        }
        let game = &mut self.worlds[i].game;
        let s = game.server.session_mut(p).context("Not connected")?;
        let peer = game.peers[p].as_mut().context("Not connected")?;
        ensure!(peer.link.holder.is_some(), "Unsigned Hub");
        ensure!(
            peer.link.travel.is_none_or(|t| t.commit.is_none()),
            "Transfer in progress"
        );
        if peer.link.offer.is_some() {
            peer.link.transition(None)?;
        }
        let mut link = game.peers[p].take().context("Not connected")?.link;
        link.travel = None;
        link.enter = None;
        link.navigation = None;
        link.browse = Default::default();
        let id = s.session;
        let visitor = Box::new(Visitor {
            account: s.runner.id,
            key: s.chat.key.clone(),
            principal: s.principal.take(),
            claim: s.claim,
            link,
            draining_inputs: true,
            browse: Authority::default(),
        });
        game.routes.remove(&visitor.link.route());
        game.server.leave(p);
        self.admit_visitor(id, visitor, now);
        Ok(())
    }

    pub(super) fn lobby_requests(&mut self, now: Instant) {
        if self.lobby.sessions.is_empty() {
            return;
        }
        let mut reads = ArrayVec::<_, 8>::new();
        let mut moves = ArrayVec::<_, { carve_net::MAX_RUNNERS }>::new();
        for (&id, v) in &mut self.lobby.sessions {
            let l = &mut v.link;
            if !reads.is_full()
                && !v.browse.waiting
                && !l.state.sending(carve_net::reliable::Extension::Browse)
                && now >= l.browse_at
                && let Some(request) = l.browse.take(false)
            {
                l.browse_at = now + Duration::from_millis(80);
                reads.push((id, request));
            }
            if l.navigation.is_some() || l.enter.is_some() || l.travel.is_some() {
                moves.push((id, l.navigation.take(), l.enter.take()));
            }
        }
        for (id, request) in reads {
            self.browse_request(id, request, now);
        }
        for (id, nav, enter) in moves {
            if let Some(nav) = nav
                && let Err(e) = self.navigate(id, nav, now)
            {
                self.note(id, format_args!("{e}"));
            }
            if let Err(e) = self.progress_visitor(id, enter, now)
                && let Some(v) = self.lobby.sessions.get_mut(&id)
            {
                let link = &mut v.link;
                if let Some(dest) = enter
                    && let Some(p) = dest.stay(link.invite.token)
                {
                    let invite = &mut link.invite;
                    protected(
                        &self.net.socket,
                        &mut self.traffic,
                        invite.addr,
                        &mut invite.security,
                        &p,
                    );
                }
                if enter.is_none() || link.offer.is_some_and(|o| Some(o.destination) == enter) {
                    let declined = link.ready.is_some_and(|r| !r.ready);
                    link.travel = None;
                    let _ = link.transition(None);
                    if !declined {
                        link.notice(0, format_args!("Transfer cancelled · {e}"));
                    }
                }
            }
        }
    }
    pub(super) fn flush_lobby(&mut self, now: Instant) {
        if self.lobby.sessions.is_empty() {
            return;
        }
        let tick = self.lobby.clock(now);
        let wall = auth::now();
        let check = now >= self.lobby.check;
        let Some(i) = self.head(self.landing) else {
            return;
        };
        let policy = &self.worlds[i].game.server;
        if check {
            self.lobby.check = now + seconds(1)
        }
        self.lobby.sessions.retain(|id, v| {
            let link = &mut v.link;
            let invite = &mut link.invite;
            let reason = if check {
                policy.check_claim(v.claim, wall).err().or_else(|| {
                    policy
                        .check_admission(v.account, Some(invite.addr.ip()))
                        .err()
                        .map(|_| RejectReason::Banned)
                })
            } else {
                None
            };
            if let Some(reason) = reason {
                Endpoint::refuse(&self.net, &mut self.traffic, invite, reason);
            }
            if reason.is_some() || now.saturating_duration_since(link.last) >= EXPIRY {
                self.lobby.routes.remove(&link.route());
                self.grants.remove(id);
                return false;
            }
            if check && let Some(g) = self.grants.get_mut(id) {
                g.expires = Grant::deadline(link.last, v.claim, now, wall);
            }
            if now >= link.refresh
                && let Some(holder) = link.holder
            {
                if self
                    .net
                    .key
                    .issue(*id, v.account.0, holder, v.claim, wall)
                    .and_then(|lease| link.session(lease))
                    .is_err()
                {
                    Endpoint::refuse(
                        &self.net,
                        &mut self.traffic,
                        &mut link.invite,
                        RejectReason::InvalidSession,
                    );
                    self.lobby.routes.remove(&link.route());
                    self.grants.remove(id);
                    return false;
                }
                link.refresh = now + seconds(30 + id.0 % 15);
            }
            if !link.state.settled() {
                let invite = &mut link.invite;
                link.state.emit(invite.token, tick, false, |p| {
                    protected(
                        &self.net.socket,
                        &mut self.traffic,
                        invite.addr,
                        &mut invite.security,
                        p,
                    );
                });
            }
            true
        });
    }
}

impl ServerRuntime {
    fn check_visitor(&self, viewer: Viewer, j: usize, watch: Option<SessionId>) -> Result<()> {
        let visitor = self
            .lobby
            .sessions
            .get(&viewer.id)
            .context("Not connected")?;
        let dst = &self.worlds[j];
        ensure!(self.can_enter(viewer, j, watch), "Destination unavailable");
        ensure!(
            dst.population() < usize::from(dst.target.capacity),
            "Destination full"
        );
        let time = auth::now();
        for w in self.worlds.iter().filter(|w| !w.quarantined) {
            w.game.server.check_claim(visitor.claim, time)?;
            w.game
                .server
                .check_admission(viewer.account, Some(visitor.link.invite.addr.ip()))?;
        }
        Ok(())
    }
    pub(super) fn prepare_visitor(
        &mut self,
        v: Viewer,
        j: usize,
        watch: Option<SessionId>,
        now: Instant,
    ) -> Result<()> {
        self.check_visitor(v, j, watch)?;
        let link = &mut self
            .lobby
            .sessions
            .get_mut(&v.id)
            .context("Not connected")?
            .link;
        ensure!(
            link.travel.is_none_or(|t| t.commit.is_none()),
            "Transfer in progress"
        );
        self.serial = self.serial.wrapping_add(1).max(1);
        let target = self.worlds[j].epoch();
        link.transition(Some(WorldTransition {
            destination: Destination {
                serial: self.serial,
                world_epoch: target,
            },
            phase: Phase::Prepare,
            info: self.worlds[j].game.info(),
        }))?;
        link.travel = Some(Travel {
            target,
            watch,
            attempt: 0,
            automatic: false,
            started: now,
            commit: None,
        });
        Ok(())
    }
    fn progress_visitor(
        &mut self,
        id: SessionId,
        enter: Option<Destination>,
        now: Instant,
    ) -> Result<()> {
        let visitor = self.lobby.sessions.get(&id).context("Not connected")?;
        let link = &visitor.link;
        let (Some(mut offer), Some(travel)) = (link.offer, link.travel) else {
            ensure!(enter.is_none(), "Stale transfer");
            return Ok(());
        };
        let ready = link.ready.map(|r| r.ready);
        let j = self
            .find(travel.target)
            .context("Destination unavailable")?;
        ensure!(
            !travel.abort(
                now,
                false,
                ready,
                offer.info.has(carve_net::ServerInfo::FASTDL)
            ),
            "Preparation failed or timed out"
        );
        if enter.is_none() && (travel.commit.is_some() || ready != Some(true)) {
            return Ok(());
        }
        let viewer = self.viewer(id)?;
        self.check_visitor(viewer, j, travel.watch)?;
        let Some(dest) = enter else {
            let l = &mut self
                .lobby
                .sessions
                .get_mut(&id)
                .context("Not connected")?
                .link;
            offer.phase = Phase::Commit;
            l.transition(Some(offer))?;
            l.travel = Some(Travel {
                commit: Some(now),
                ..travel
            });
            return Ok(());
        };
        ensure!(
            offer.destination == dest
                && offer.phase == Phase::Commit
                && travel.commit.is_some()
                && dest.world_epoch == travel.target,
            "Stale transfer"
        );
        let watch_only = !self.worlds[j].state.active()
            || !self.authorize(viewer, &self.worlds[j], Action::Play);
        let dst = &mut self.worlds[j];
        let provider = visitor
            .principal
            .as_ref()
            .map_or("guest", |p| p.provider.as_str());
        // Until join succeeds the signed Lobby session and route remain usable.
        let slot = dst
            .guarded(|w| {
                w.game.server.join_as(
                    visitor.account,
                    provider,
                    &visitor.link.invite.verified.hello.name,
                    false,
                )
            })
            .context("Destination unavailable")??;
        let v = self.lobby.remove(id).context("Not connected")?;
        let route = v.link.route();
        let server = &mut dst.game.server;
        let s = server.session_mut(slot).context("Missing runner")?;
        let temp = std::mem::replace(&mut s.session, id);
        s.claim = v.claim;
        s.address = Some(route.0.ip());
        s.chat.level = u8::from(v.principal.is_some());
        s.principal = v.principal;
        s.watch_only = watch_only;
        s.begin_delivery();
        server.by_session.remove(&temp);
        server.by_session.insert(id, slot);
        if let Some(target) = travel.watch {
            let _ = server.start_watch(slot, target);
        }
        let mut peer = Peer::new(v.link.invite, v.link.holder, now, server.clock());
        peer.link.invite.security.enter_world(dest.serial);
        peer.link.status = Some(dst.status(viewer));
        dst.game.peers[slot] = Some(Box::new(peer));
        dst.game.routes.insert(route, slot);
        self.routes.insert(route, j);
        dst.game.traffic.transfers += 1;
        dst.guard(|w| w.game.snapshot(&self.net, slot, true, now));
        self.remember(j, slot);
        self.dirty = true;
        Ok(())
    }
}
