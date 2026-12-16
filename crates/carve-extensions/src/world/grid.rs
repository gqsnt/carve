use super::*;
use arrayvec::ArrayVec;
use core::cmp::Reverse;

const ALL: SessionId = SessionId(0);
const RESULTS: u8 = 0;
const TIMEOUT: u8 = 1;
const NEXT: u8 = 2;
const DISCONNECT: u8 = 3;
const ARCHIVE: u8 = 4;
const NORMAL: [u8; 3] = [60, 203, 255];
const PODIUM: [[u8; 3]; 3] = [[255, 186, 46], [194, 213, 245], [255, 109, 56]];
#[derive(Clone, Copy)]
struct Entry {
    user: SessionId,
    status: Status,
    gate: u16,
    ticks: u32,
    seed: u16,
    last_round: u8,
    return_by: Option<u32>,
    previous: Option<Effect>,
    style: Option<AvatarStyle>,
}
impl Entry {
    fn new(user: SessionId) -> Self {
        Self {
            user,
            status: Status::Ready,
            gate: 0,
            ticks: 0,
            seed: 0,
            last_round: 0,
            return_by: None,
            previous: None,
            style: None,
        }
    }
    fn order(&self) -> (u8, Reverse<u8>, Reverse<u16>, u32, u16, SessionId) {
        let class = match self.status {
            Status::Winner | Status::Finished => 0,
            Status::Running => 1,
            Status::Ready => 2,
            Status::Away => 3,
            Status::Dnf => 4,
            Status::Out => 5,
        };
        // Finish time is authoritative. Otherwise compare the furthest
        // checkpoint and earliest passage. Seeding and identity break ties.
        let gate = if class == 0 { 0 } else { self.gate };
        (
            class,
            Reverse(self.last_round),
            Reverse(gate),
            if class == 1 && self.ticks == 0 {
                u32::MAX
            } else {
                self.ticks
            },
            self.seed,
            self.user,
        )
    }
}

/// Each instance controls a single open grid in one world. The server
/// provides a common gun clock, and knows nothing about elimination rules.
pub(super) struct Grid<const CUT: bool> {
    entries: ArrayVec<Entry, MAX_GROUP>,
    owner: SessionId,
    phase: Stage,
    round: u8,
    eligible: bool,
    tick_ns: u32,
    leader: SessionId,
    pending: bool,
}
impl<const CUT: bool> Default for Grid<CUT> {
    fn default() -> Self {
        Self {
            entries: ArrayVec::new(),
            owner: ALL,
            phase: Stage::Forming,
            round: 0,
            eligible: false,
            tick_ns: 10_000_000,
            leader: ALL,
            pending: false,
        }
    }
}
impl<const CUT: bool> Grid<CUT> {
    fn ticks(&self, seconds: u32) -> u32 {
        ((u64::from(seconds) * 1_000_000_000).div_ceil(u64::from(self.tick_ns))) as u32
    }
    fn position(&self, user: SessionId) -> Option<usize> {
        self.entries.iter().position(|v| v.user == user)
    }
    fn stage(&mut self, phase: Stage, out: Emit<'_>) {
        self.phase = phase;
        out(Effect::Stage {
            phase,
            eligible: self.eligible,
            round: self.round,
        });
    }
    fn close(&mut self, out: Emit<'_>) {
        out(Effect::Close {});
        let ns = self.tick_ns;
        *self = Self::default();
        self.tick_ns = ns;
    }
    fn schedule(&mut self, out: Emit<'_>) {
        if !self.pending {
            self.pending = true;
            out(Effect::Timer {
                key: RESULTS,
                after_ticks: 1,
            });
        }
    }
    fn standings(&mut self, out: Emit<'_>) {
        self.entries.sort_unstable_by_key(Entry::order);
        let mut leader = ALL;
        for (i, p) in self.entries.iter_mut().enumerate() {
            let user = p.user;
            let row = Effect::Standing {
                user,
                rank: i as u16 + 1,
                status: p.status,
                gate: p.gate,
                ticks: p.ticks,
            };
            if p.previous != Some(row) {
                out(row);
                p.previous = Some(row);
            }
            let style = if matches!(p.status, Status::Out | Status::Dnf | Status::Away) {
                AvatarStyle::Hidden
            } else {
                let tint = if self.phase == Stage::Forming {
                    NORMAL
                } else {
                    PODIUM.get(i).copied().unwrap_or(NORMAL)
                };
                AvatarStyle::Ghost {
                    alpha: 94,
                    fade_near: 118,
                    tint,
                }
            };
            if p.style != Some(style) {
                out(Effect::Avatar { user, style });
                p.style = Some(style);
            }
            if leader == ALL && p.status.racing() {
                leader = user
            }
        }
        if leader == ALL {
            leader = self
                .entries
                .iter()
                .find(|p| matches!(p.status, Status::Finished | Status::Winner))
                .map_or(ALL, |p| p.user);
        }
        if leader != ALL && leader != self.leader {
            self.leader = leader;
            for p in &self.entries {
                if matches!(p.status, Status::Out | Status::Dnf) {
                    out(Effect::Spectate {
                        user: p.user,
                        target: leader,
                    });
                }
            }
        }
    }
    fn start(&mut self, out: Emit<'_>) {
        // Keep the seeding order through the next release.
        for (i, p) in self.entries.iter_mut().enumerate() {
            if !matches!(p.status, Status::Out | Status::Away | Status::Dnf) {
                if self.phase == Stage::Intermission {
                    p.seed = i as u16;
                }
                p.status = Status::Ready;
                p.last_round = self.round;
                p.gate = 0;
                p.ticks = 0;
            }
        }
        self.leader = ALL;
        self.stage(Stage::Countdown, out);
        self.standings(out);
        out(Effect::SyncStart {
            round: self.round,
            freeze_ticks: self.ticks(3) as u16,
        });
    }
    fn settle(&mut self, out: Emit<'_>) {
        self.pending = false;
        if self.phase != Stage::Running
            || self
                .entries
                .iter()
                .any(|e| e.status.racing() || e.status == Status::Away)
        {
            self.standings(out);
            return;
        }
        // Only publish the final order, even on a simultaneous cutoff.
        self.entries.sort_unstable_by_key(Entry::order);
        let n = self
            .entries
            .iter()
            .take_while(|p| p.status == Status::Finished)
            .count();
        let entrants = self
            .entries
            .iter()
            .filter(|p| p.status != Status::Out)
            .count();
        let keep = if !CUT || self.round == 0 {
            n
        } else {
            n.min(entrants - entrants.div_ceil(4))
        };
        if CUT {
            for p in self.entries.iter_mut().skip(keep) {
                if p.status != Status::Out {
                    p.status = Status::Out;
                    note(
                        out,
                        p.user,
                        format_args!("Eliminated  •  following the lead runner"),
                    );
                }
            }
        }
        self.leader = ALL;
        if !CUT || keep < 2 {
            if n > 0 {
                let winner = &mut self.entries[0];
                winner.status = Status::Winner;
                let ms = u64::from(winner.ticks) * u64::from(self.tick_ns) / 1_000_000;
                note(
                    out,
                    ALL,
                    format_args!(
                        "Winner  •  #{}  •  {}.{:03} s",
                        winner.user,
                        ms / 1000,
                        ms % 1000
                    ),
                );
            } else {
                note(out, ALL, format_args!("No finishers"));
            }
            self.stage(Stage::Complete, out);
            out(Effect::Timer {
                key: ARCHIVE,
                after_ticks: self.ticks(30),
            });
        } else {
            self.stage(Stage::Intermission, out);
            note(
                out,
                ALL,
                format_args!("{} through  •  next grid in 5 s", keep),
            );
            out(Effect::Timer {
                key: NEXT,
                after_ticks: self.ticks(5),
            });
        }
        self.standings(out);
    }
    fn join(&mut self, user: SessionId, may_join: bool, out: Emit<'_>) {
        if self.position(user).is_some() {
            note(
                out,
                user,
                format_args!(
                    "Already joined  •  {} entered  •  host #{}",
                    self.entries.len(),
                    self.owner
                ),
            );
            return;
        }
        if !may_join || self.phase != Stage::Forming || self.entries.is_full() {
            note(
                out,
                user,
                format_args!("Grid unavailable  •  use a timed map and leave any other event"),
            );
            return;
        }
        if self.entries.is_empty() {
            self.owner = user;
            self.round = u8::from(!CUT);
            out(Effect::Open {
                owner: user,
                capacity: MAX_GROUP as u16,
                eligible: self.eligible,
            });
            self.stage(Stage::Forming, out);
        }
        self.entries.push(Entry::new(user));
        out(Effect::Join { user });
        self.standings(out);
        note(
            out,
            ALL,
            format_args!(
                "#{user} joined  •  {} entered  •  host #{}",
                self.entries.len(),
                self.owner
            ),
        );
    }
    /// One host alarm services all individual grace periods, including
    /// deadlines across the u32 world clock wrap.
    fn offline(&mut self, tick: u32, out: Emit<'_>) {
        let mut next = None;
        for p in &mut self.entries {
            if let Some(deadline) = p.return_by
                && p.status == Status::Away
            {
                let left = deadline.wrapping_sub(tick);
                if (1..=0x7fff_ffff).contains(&left) {
                    next = Some(left.min(next.unwrap_or(left)));
                } else {
                    p.status = Status::Dnf;
                    self.leader = ALL;
                }
            }
        }
        if let Some(after_ticks) = next {
            out(Effect::Timer {
                key: DISCONNECT,
                after_ticks,
            });
        }
    }
    fn leave(&mut self, user: SessionId, departure: Option<u32>, out: Emit<'_>) {
        let Some(i) = self.position(user) else { return };
        if matches!(self.phase, Stage::Forming | Stage::Complete) {
            self.entries.remove(i);
            out(Effect::Leave { user });
            if self.entries.is_empty() {
                self.close(out);
                return;
            }
            if user == self.owner {
                self.owner = self.entries[0].user;
            }
            self.standings(out);
        } else if !matches!(self.entries[i].status, Status::Dnf | Status::Out) {
            if let Some(tick) = departure {
                self.entries[i].return_by = Some(tick.wrapping_add(self.ticks(15)));
                // A recorded finish survives losing the transport. Check
                // presence again if this runner qualifies for another round.
                if self.entries[i].status == Status::Finished {
                    return;
                }
                self.entries[i].status = Status::Away;
                self.offline(tick, out);
            } else {
                self.entries[i].status = Status::Dnf;
            }
            self.leader = ALL;
            self.schedule(out);
        }
    }
    fn command(&mut self, user: SessionId, op: &str, may_join: bool, out: Emit<'_>) {
        match op {
            "" | "open" | "join" => self.join(user, may_join, out),
            "menu" => out(Effect::Menu {
                user,
                labels: ["Join grid", "Start", "DNF", "Leave", "Toggle ranking"].map(caption),
            }),
            "leave" | "dnf" => self.leave(user, None, out),
            "end"
                if user == self.owner && matches!(self.phase, Stage::Complete | Stage::Forming) =>
            {
                self.close(out)
            }
            "start"
                if self.phase == Stage::Forming
                    && user == self.owner
                    && self.entries.len() >= 2 =>
            {
                self.start(out)
            }
            "start" => note(
                out,
                user,
                format_args!("Host starts an open grid with at least two players"),
            ),
            "ranked" | "ranked on" | "ranked off"
                if user == self.owner && self.phase == Stage::Forming =>
            {
                self.eligible = match op {
                    "ranked on" => true,
                    "ranked off" => false,
                    _ => !self.eligible,
                };
                self.stage(Stage::Forming, out);
                note(
                    out,
                    ALL,
                    format_args!(
                        "Leaderboard eligibility  •  {}",
                        if self.eligible { "on" } else { "off" }
                    ),
                );
            }
            _ => note(
                out,
                user,
                format_args!("Use join | start | ranked on/off | dnf | leave | end | menu"),
            ),
        }
    }
}
impl<const CUT: bool> WorldExtension for Grid<CUT> {
    fn capabilities(&self) -> u16 {
        GROUP | COUNTDOWN | STANDINGS | PRESENTATION | TIME
    }
    fn dispatch(&mut self, signal: Signal, out: Emit<'_>) {
        match signal {
            Signal::World { tick_ns, .. } => self.tick_ns = tick_ns.clamp(1_000_000, 1_000_000_000),
            Signal::Cancel {} if !self.entries.is_empty() => self.close(out),
            Signal::Command {
                user,
                args,
                may_join,
            } => self.command(user, args.trim(), may_join, out),
            Signal::Select {
                user,
                item,
                may_join,
            } => {
                if let Some(op) = ["join", "start", "dnf", "leave", "ranked"].get(usize::from(item))
                {
                    self.command(user, op, may_join, out)
                }
            }
            Signal::Go { round } if self.phase == Stage::Countdown && round == self.round => {
                self.stage(Stage::Running, out);
                for e in &mut self.entries {
                    if e.status == Status::Ready {
                        e.status = Status::Running;
                    }
                }
                self.standings(out);
                out(Effect::Timer {
                    key: TIMEOUT,
                    after_ticks: self.ticks(30 * 60),
                });
                self.schedule(out);
            }
            Signal::Run {
                user,
                edge,
                gate,
                ticks,
                ..
            } if self.phase == Stage::Running => {
                let Some(i) = self.position(user) else { return };
                let entry = &mut self.entries[i];
                if entry.status != Status::Running {
                    return;
                }
                entry.status = match edge {
                    Edge::Start | Edge::Split => Status::Running,
                    Edge::Finish => Status::Finished,
                    Edge::Invalid => {
                        self.leader = ALL;
                        Status::Dnf
                    }
                };
                entry.ticks = ticks;
                entry.gate = gate;
                self.schedule(out);
            }
            Signal::Depart { user, tick } => self.leave(user, Some(tick), out),
            Signal::Resume { user } => {
                if let Some(i) = self.position(user) {
                    self.entries[i].return_by = None;
                    if self.entries[i].status == Status::Away {
                        // A new connection restarts at spawn on the same
                        // gun clock. Discard its former checkpoint standing.
                        self.entries[i].gate = 0;
                        self.entries[i].ticks = 0;
                        self.entries[i].status = if self.phase == Stage::Running {
                            Status::Running
                        } else {
                            Status::Ready
                        };
                    }
                    self.leader = ALL;
                    self.standings(out);
                }
            }
            Signal::Timer { key: RESULTS, .. } => self.settle(out),
            Signal::Timer { key: NEXT, tick } if self.phase == Stage::Intermission => {
                for p in &mut self.entries {
                    if p.status == Status::Finished && p.return_by.is_some() {
                        p.status = Status::Away;
                    }
                }
                self.offline(tick, out);
                self.round = self.round.saturating_add(1);
                self.start(out);
            }
            Signal::Timer { key: ARCHIVE, .. } if self.phase == Stage::Complete => self.close(out),
            Signal::Timer { key: TIMEOUT, .. } if self.phase == Stage::Running => {
                for p in &mut self.entries {
                    if p.status.racing() || p.status == Status::Away {
                        p.status = Status::Dnf;
                    }
                }
                self.settle(out);
            }
            Signal::Timer {
                key: DISCONNECT,
                tick,
            } => {
                self.offline(tick, out);
                self.settle(out);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};
    #[test]
    fn individual_reconnect_deadlines_survive_wrap_and_preceding_finish() {
        let mut g = Grid::<true>::default();
        let nop = &mut |_: Effect| ();
        for n in 1..=5 {
            g.join(SessionId(n), true, nop);
        }
        g.start(nop);
        g.dispatch(Signal::Go { round: 0 }, nop);
        let stamp = u32::MAX - 1000;
        for n in 1..=3 {
            g.dispatch(
                Signal::Run {
                    user: SessionId(n),
                    edge: Edge::Finish,
                    gate: 3,
                    ticks: 567,
                    elapsed_ns: 0,
                    delta_ms: 0,
                },
                nop,
            );
        }
        let first = stamp.wrapping_add(g.ticks(15));
        for n in 3..=5 {
            g.dispatch(
                Signal::Depart {
                    user: SessionId(n),
                    tick: stamp.wrapping_add(n.saturating_sub(4) * 100),
                },
                nop,
            );
        }
        let status =
            |grid: &Grid<true>, n| grid.entries[grid.position(SessionId(n)).unwrap()].status;
        g.dispatch(
            Signal::Timer {
                key: DISCONNECT,
                tick: first,
            },
            nop,
        );
        assert_eq!(status(&g, 3), Status::Finished);
        assert_eq!(status(&g, 4), Status::Dnf);
        assert_eq!(status(&g, 5), Status::Away);
        g.dispatch(Signal::Resume { user: SessionId(5) }, nop);
        g.dispatch(
            Signal::Timer {
                key: DISCONNECT,
                tick: first + 100,
            },
            nop,
        );
        assert_eq!(status(&g, 5), Status::Running);
        g.leave(SessionId(5), None, nop);
        g.settle(nop);
        assert_eq!(g.phase, Stage::Intermission);
        g.dispatch(
            Signal::Timer {
                key: NEXT,
                tick: first + 600,
            },
            nop,
        );
        assert_eq!(status(&g, 3), Status::Dnf);
        assert_eq!(status(&g, 4), Status::Out);
        assert_eq!(status(&g, 5), Status::Out);
    }

    #[test]
    fn both_plugins_run_at_capacity_through_byte_contract_without_allocation() {
        for d in &PLUGINS[..2] {
            let mut native = (d.build)();
            let mut loopback = (d.build)();
            let mut outputs = ArrayVec::<Effect, 512>::new();
            let frames = AtomicUsize::new(0);
            let mut feed = |input: Signal| {
                outputs.clear();
                native.dispatch(input, &mut |e| outputs.push(e));
                let mut expected = outputs.iter();
                let input = Signal::decode(&input.encode().unwrap()).unwrap();
                loopback.dispatch(input, &mut |out| {
                    let copy = Effect::decode(&out.encode().unwrap()).unwrap();
                    assert_eq!(expected.next(), Some(&copy));
                    frames.fetch_add(1, Ordering::Relaxed);
                });
                assert!(expected.next().is_none());
            };
            let allocations = allocation_counter::measure(|| {
                feed(Signal::World {
                    epoch: 1,
                    tick_ns: 10_000_000,
                });
                for user in 1..=200 {
                    feed(Signal::Command {
                        user: SessionId(user),
                        args: Message::new(),
                        may_join: true,
                    });
                }
                feed(Signal::Select {
                    user: SessionId(1),
                    item: 1,
                    may_join: true,
                });
                feed(Signal::Go {
                    round: u8::from(d.name == "race"),
                });
                for n in (1..=200).rev() {
                    feed(Signal::Run {
                        user: SessionId(n),
                        edge: Edge::Finish,
                        gate: 3,
                        ticks: 567,
                        elapsed_ns: 0,
                        delta_ms: 0,
                    });
                }
                feed(Signal::Timer {
                    key: RESULTS,
                    tick: 568,
                });
            });
            assert_eq!(allocations.count_total, 0);
            assert!(frames.load(Ordering::Relaxed) > 1000);
        }
    }
}
