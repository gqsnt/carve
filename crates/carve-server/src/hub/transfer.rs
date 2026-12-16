//! Two-phase map activation. Enter is the first packet sent after receiving
//! Commit. No new cookie, key exchange, login, lease redemption or socket.
use super::*;

impl Hub {
    pub(super) fn enter(
        &mut self,
        i: usize,
        p: usize,
        dest: Destination,
        now: Instant,
    ) -> Result<()> {
        let j = self.find(dest.world_epoch).context("destination retired")?;
        ensure!(
            i != j
                && matches!(
                    self.worlds[j].state,
                    Lifecycle::Overtime | Lifecycle::Featured { .. } | Lifecycle::Rally { .. }
                ),
            "destination closed"
        );
        let game = &self.worlds[i].game;
        let peer = game.peers[p].as_ref().context("disconnected")?;
        let travel = peer.travel.context("transfer cancelled")?;
        ensure!(
            peer.offer
                .is_some_and(|o| o.destination == dest && o.phase == Phase::Commit)
                && travel.commit.is_some()
                && travel.target == dest.world_epoch,
            "stale transfer"
        );
        let old = game.server.session(p).context("runner disconnected")?;
        ensure!(
            !travel.automatic || self.worlds[j].state.featured() && !old.protected_run(),
            "active run protected"
        );
        let account = old.runner.id;
        let address = old.address;
        for w in &mut self.worlds {
            w.game.server.check_admission(account, address)?;
        }
        let (left, right) = self.worlds.split_at_mut(i.max(j));
        let (src, dst) = if i < j {
            (&mut left[i], &mut right[0])
        } else {
            (&mut right[0], &mut left[j])
        };
        let (src, dst) = (&mut src.game, &mut dst.game);
        let source = src.peers[p].as_mut().context("peer")?;
        let prev = src.server.session_mut(p).context("runner")?;
        let session = prev.session;
        ensure!(
            dst.server.lookup(session).is_none(),
            "session in destination"
        );
        let provider = prev
            .principal
            .as_ref()
            .map_or("guest", |a| a.provider.as_str());
        // Join runs all fallible admission and spawn work while the original
        // route and runner are still intact. Nothing below needs another slot.
        let slot = dst
            .server
            .join_as(prev.runner.id, provider, &prev.runner.name, false)?;
        let next = dst.server.session_mut(slot).context("new slot")?;
        let temp = std::mem::replace(&mut next.session, session);
        next.principal = prev.principal.take();
        next.party = prev.party;
        next.address = prev.address;
        next.chat.level = prev.chat.level;
        next.chat.follow(&mut prev.chat);
        next.runner.ordered = prev.runner.ordered.take();
        dst.server.by_session.remove(&temp);
        dst.server.by_session.insert(session, slot);
        dst.server.event_resume(slot);

        let route = (source.invite.addr, source.invite.token);
        src.routes.remove(&route);
        let peer = src.peers[p].take().context("source peer")?;
        let mut moved = Peer::new(peer.invite, peer.holder, now, dst.server.clock());
        moved.invite.security.enter_world(dest.serial);
        moved.event_counts = peer.event_counts;
        moved.ping_ms = peer.ping_ms;
        moved.credits = peer.credits;
        dst.peers[slot] = Some(Box::new(moved));
        dst.routes.insert(route, slot);
        src.server.leave(p);
        if let Some(watch) = travel.watch
            && let Err(e) = dst.server.watch(slot, watch)
            && let Some(s) = dst.server.session_mut(slot)
        {
            s.runner.notice(format_args!("{e}"))
        }
        dst.traffic.transfers += 1;
        dst.snapshot(slot, true);
        self.dirty = true;
        Ok(())
    }
}

impl Dedicated {
    pub(super) fn stay(&mut self, p: usize, dest: Destination, err: anyhow::Error) {
        self.traffic.declined += 1;
        let Some(peer) = self.peers[p].as_mut() else {
            return;
        };
        if let Some(reply) = dest.stay(peer.invite.token) {
            protected(
                &self.socket,
                &mut self.traffic,
                peer.invite.addr,
                &mut peer.invite.security,
                &reply,
            );
        }
        if peer.offer.is_some_and(|o| o.destination == dest) {
            peer.travel = None;
            let _ = self.transition(p, None);
            if let Some(s) = self.server.session_mut(p) {
                s.runner.notice(format_args!("Transfer cancelled · {err}"));
            }
        }
    }
}
