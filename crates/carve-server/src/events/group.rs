use super::*;
use carve_net::group::{Membership, Row, Table};
use std::{cell::OnceCell, collections::HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncStart {
    /// World clock of the first simulated movement input, inclusive.
    pub release: u32,
    pub freeze_ticks: u16,
}
impl SyncStart {
    pub fn at(now: u32, freeze_ticks: u16, tick_ns: u32, max_rtt_ms: u16) -> Self {
        // Extend the *same* countdown for everyone by a measured round
        // trip and two input slots. Never subtract ping from finish times.
        let ns = u64::from(max_rtt_ms.min(1000)) * 1_000_000;
        let lead = ns.div_ceil(u64::from(tick_ns.max(1))).min(1000) as u16;
        let freeze_ticks = freeze_ticks.saturating_add(lead).saturating_add(2);
        Self {
            release: now.wrapping_add(u32::from(freeze_ticks)),
            freeze_ticks,
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct Ticket {
    pub plugin: usize,
    id: u32,
    go: Option<u32>,
    pub locked: bool,
    eligible: bool,
    result: Option<u32>,
}
impl Ticket {
    pub fn elapsed(self, now: u32) -> u32 {
        if let Some(t) = self.result {
            return t;
        }
        self.go
            .filter(|t| !after(*t, now))
            .map_or(0, |t| now.wrapping_sub(t).saturating_add(1))
    }
}
impl Seat {
    pub(super) fn belongs(&self, n: usize) -> bool {
        self.group.is_some_and(|t| t.plugin == n)
    }
    pub(crate) fn frozen(&self, now: u32) -> bool {
        self.group
            .is_some_and(|t| t.locked && t.go.is_some_and(|v| after(v, now)))
    }
    pub(crate) fn unranked(&self) -> bool {
        self.group.is_some_and(|t| t.locked && !t.eligible)
    }
    pub(crate) fn membership(&self, now: u32, user: SessionId) -> Option<Membership> {
        let t = self.group?;
        let freeze_ticks = if self.frozen(now) {
            t.go?.wrapping_sub(now).saturating_sub(1) as u16
        } else {
            0
        };
        Some(Membership {
            id: t.id,
            user,
            freeze_ticks,
            elapsed: t.elapsed(now),
        })
    }
}
impl Session {
    pub fn in_event(&self) -> bool {
        self.event.group.is_some_and(|g| g.locked)
    }
    pub fn protected_run(&self) -> bool {
        self.in_event() || self.runner.phase() == Phase::Running
    }
}
pub(super) struct Group {
    table: Table,
    positions: HashMap<SessionId, usize>,
    capacity: usize,
    layout: u32,
    start: Option<u16>,
    when: Option<u32>,
    dirty: bool,
    revision: u32,
    next: u32,
    bytes: OnceCell<Arc<[u8]>>,
}
impl Group {
    fn row(&self, user: SessionId) -> Option<&Row> {
        self.table.rows.get(*self.positions.get(&user)?)
    }
    fn insert(&mut self, row: Row) -> Result<()> {
        ensure!(
            self.table.rows.len() < self.capacity && !self.positions.contains_key(&row.user),
            "grid full or duplicate"
        );
        self.positions.insert(row.user, self.table.rows.len());
        self.table
            .rows
            .try_push(row)
            .map_err(|_| anyhow::anyhow!("group capacity"))?;
        self.dirty = true;
        Ok(())
    }
    fn remove(&mut self, user: SessionId) {
        if let Some(i) = self.positions.remove(&user) {
            self.table.rows.remove(i);
            for (p, r) in self.table.rows.iter().enumerate().skip(i) {
                self.positions.insert(r.user, p);
            }
            self.dirty = true;
        }
    }
    fn rank(&mut self, user: SessionId, rank: u16) -> Result<&mut Row> {
        let src = *self.positions.get(&user).context("not a group member")?;
        let to = usize::from(rank.checked_sub(1).context("rank 0")?);
        let other = self.table.rows.get(to).context("rank past end")?.user;
        if src != to {
            self.table.rows.swap(src, to);
            self.positions.insert(user, to);
            self.positions.insert(other, src);
        }
        self.dirty = true;
        Ok(&mut self.table.rows[to])
    }
    /// At most five ordinary standings refreshes per second. The first
    /// subscriber encodes once, subsequent recipients share the Arc.
    pub fn publish(&mut self, now: u32, period: u32) {
        if self.dirty && (self.revision == 0 || !after(self.next, now)) {
            self.revision = self.revision.wrapping_add(1).max(1);
            self.bytes.take();
            self.dirty = false;
            self.next = now.wrapping_add(period);
        }
    }
}
impl MapWorld {
    fn group_for(&self, slot: usize) -> Option<&Group> {
        let s = self.session(slot)?;
        let t = s.event.group?;
        let g = self.events.plugins.get(t.plugin)?.group.as_deref()?;
        (g.table.id == t.id).then_some(g)
    }
    pub fn standings(&self, slot: usize) -> Option<&Table> {
        Some(&self.group_for(slot)?.table)
    }
    pub(crate) fn table_tag(&self, slot: usize) -> Option<(u32, u32)> {
        let g = self.group_for(slot)?;
        (g.revision != 0).then_some((g.table.id, g.revision))
    }
    pub(crate) fn table_bytes(&self, slot: usize) -> Option<Arc<[u8]>> {
        let g = self.group_for(slot)?;
        if let Some(b) = g.bytes.get() {
            return Some(b.clone());
        }
        let b = g.table.encode()?;
        let _ = g.bytes.set(b.clone());
        Some(b)
    }
    pub(super) fn close_group(&mut self, n: usize) {
        let Some(p) = self.events.plugins.get_mut(n) else {
            return;
        };
        p.timers.fill(None);
        if p.group.take().is_none() {
            return;
        }
        for s in self
            .slots
            .iter_mut()
            .flatten()
            .filter(|s| s.event.belongs(n))
        {
            s.event.group = None;
            s.dismiss();
        }
    }
    pub(super) fn group_action(&mut self, n: usize, action: Effect) -> Result<()> {
        if let Effect::Open {
            owner,
            capacity,
            eligible,
        } = action
        {
            let s = self
                .session(self.lookup(owner).context("owner left")?)
                .context("owner")?;
            ensure!(
                self.can_enter(s, n)
                    && self.events.plugins[n].group.is_none()
                    && (2..=MAX_GROUP).contains(&usize::from(capacity)),
                "group unavailable"
            );
            self.events.serial = self.events.serial.wrapping_add(1).max(1);
            let p = &mut self.events.plugins[n];
            p.group = Some(Box::new(Group {
                table: Table {
                    epoch: self.world_epoch,
                    id: self.events.serial,
                    title: p.title,
                    round: 0,
                    phase: Stage::Forming,
                    eligible,
                    rows: Default::default(),
                },
                positions: HashMap::with_capacity(capacity.into()),
                capacity: capacity.into(),
                layout: self.host.layout_epoch(),
                start: None,
                when: None,
                dirty: true,
                revision: 0,
                next: self.clock,
                bytes: OnceCell::new(),
            }));
            return Ok(());
        }
        if action == (Effect::Close {}) {
            self.close_group(n);
            return Ok(());
        }
        let g = self.events.plugins[n]
            .group
            .as_deref_mut()
            .context("event is closed")?;
        match action {
            Effect::Join { user } => {
                let slot = *self.by_session.get(&user).context("session gone")?;
                let s = self.slots[slot].as_deref_mut().context("no player")?;
                ensure!(
                    s.event.group.is_none() && g.table.phase == Stage::Forming,
                    "already grouped"
                );
                let mut name = arrayvec::ArrayString::new();
                for c in s.runner.name.chars() {
                    if name.try_push(c).is_err() {
                        break;
                    }
                }
                g.insert(Row {
                    user,
                    name,
                    status: Status::Ready,
                    gate: 0,
                    ticks: 0,
                    style: AvatarStyle::Solid,
                })?;
                s.event.group = Some(Ticket {
                    plugin: n,
                    id: g.table.id,
                    go: None,
                    locked: false,
                    eligible: false,
                    result: None,
                });
            }
            Effect::Leave { user } => {
                g.remove(user);
                if let Some(s) = self.event_user(user).filter(|s| s.event.belongs(n)) {
                    s.event.group = None;
                }
            }
            Effect::Stage {
                round,
                phase,
                eligible,
            } => {
                g.table.round = round;
                g.table.phase = phase;
                g.table.eligible = eligible;
                g.dirty = true;
                g.next = self.clock;
                if phase == Stage::Complete {
                    for s in self.slots.iter_mut().flatten() {
                        if let Some(t) = s.event.group.as_mut().filter(|v| v.plugin == n) {
                            t.locked = false;
                        }
                    }
                }
            }
            Effect::SyncStart {
                round,
                freeze_ticks,
            } => {
                ensure!(
                    round == g.table.round
                        && g.table.phase == Stage::Countdown
                        && (1..=4096).contains(&freeze_ticks),
                    "bad release"
                );
                // Commands can arrive inside the player loop. Commit the
                // entire grid before the first runner on the next tick.
                g.start = Some(freeze_ticks);
            }
            Effect::Avatar { user, style } => {
                let i = *g.positions.get(&user).context("not a member")?;
                g.table.rows[i].style = style;
                g.dirty = true;
            }
            Effect::Standing {
                user,
                rank,
                status,
                gate,
                ticks,
            } => {
                let row = g.rank(user, rank)?;
                row.status = status;
                row.gate = gate;
                row.ticks = ticks;
                if let Some(t) = self
                    .event_user(user)
                    .and_then(|s| s.event.group.as_mut())
                    .filter(|v| v.plugin == n)
                {
                    if matches!(status, Status::Out | Status::Dnf | Status::Away) {
                        t.locked = false;
                    }
                    if !status.racing() {
                        t.result = Some(ticks);
                    }
                }
            }
            Effect::Spectate { user, target } => {
                ensure!(
                    g.row(user).is_some() && g.row(target).is_some(),
                    "target outside group"
                );
                if let Some(slot) = self.lookup(user)
                    && self.lookup(target).is_some()
                    && self
                        .session(slot)
                        .is_some_and(|s| s.target().is_none_or(|t| t.session != target))
                {
                    // A departing leader may be absent until the next event.
                    let _ = self.watch(slot, target);
                }
            }
            _ => anyhow::bail!("unknown group effect"),
        }
        Ok(())
    }
    pub(super) fn clock_group(&mut self, n: usize) -> Result<()> {
        let g = self.events.plugins[n]
            .group
            .as_deref_mut()
            .context("no event")?;
        ensure!(
            g.layout == self.host.layout_epoch() && g.table.epoch == self.world_epoch,
            "course changed"
        );
        if let Some(freeze) = g.start.take() {
            let ns = self.host.physics().rate.interval().as_nanos() as u32;
            let rtt = self
                .slots
                .iter()
                .flatten()
                .filter(|s| s.event.belongs(n))
                .map(|s| s.event.rtt_ms)
                .max()
                .unwrap_or_default();
            let start = SyncStart::at(self.clock, freeze, ns, rtt);
            g.when = Some(start.release);
            for row in g.table.rows.iter().filter(|r| r.status.racing()) {
                let Some(&slot) = self.by_session.get(&row.user) else {
                    continue;
                };
                let Some(s) = self.slots[slot].as_deref_mut() else {
                    continue;
                };
                self.host
                    .sync_spawn(&self.arena.map, &mut s.runner, g.table.eligible)?;
                s.focus = None;
                s.epoch = s.epoch.wrapping_add(1);
                s.event.last = s.runner.phase();
                s.event.gate = 0;
                s.event.group = Some(Ticket {
                    plugin: n,
                    id: g.table.id,
                    locked: true,
                    eligible: g.table.eligible,
                    go: g.when,
                    result: None,
                });
                s.dismiss();
            }
        }
        if g.table.phase == Stage::Countdown && g.when == Some(self.clock) {
            let round = g.table.round;
            self.dispatch(n, Signal::Go { round })?;
        }
        Ok(())
    }
    pub(crate) fn event_depart(&mut self, slot: usize) {
        if let Some(s) = self.session(slot)
            && let Some(t) = s.event.group
        {
            let user = s.session;
            self.signal(
                t.plugin,
                Signal::Depart {
                    user,
                    tick: self.clock,
                },
            );
        }
    }
    /// Only invoked after authenticated session continuity is established.
    pub(crate) fn event_resume(&mut self, slot: usize) {
        let Some(s) = self.session(slot) else { return };
        let user = s.session;
        let Some((n, g)) = self.events.plugins.iter().enumerate().find_map(|(n, p)| {
            p.group
                .as_ref()
                .filter(|g| g.row(user).is_some())
                .map(|g| (n, g))
        }) else {
            return;
        };
        let Some(row) = g.row(user) else { return };
        let locked = matches!(
            g.table.phase,
            Stage::Running | Stage::Countdown | Stage::Intermission
        ) && !matches!(row.status, Status::Dnf | Status::Out);
        let ticket = Ticket {
            plugin: n,
            id: g.table.id,
            locked,
            eligible: false,
            go: g.when,
            result: (!row.status.racing() && row.status != Status::Away).then_some(row.ticks),
        };
        if let Some(s) = self.slots[slot].as_deref_mut() {
            s.event.group = Some(ticket);
            if locked {
                s.runner.event_ranking(false);
            }
        }
        self.signal(n, Signal::Resume { user });
    }
}
