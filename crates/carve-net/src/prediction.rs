use super::*;
use carve_sim::game::{Map, MapState, Step};
use std::collections::VecDeque;

const FUTURE: usize = 64;
const PREDICTIONS: usize = 128;
const START_QUEUE: u8 = 3;
const HOLD: u32 = 3;

#[derive(Debug, Clone, Copy)]
pub struct TickInput {
    pub tick: u32,
    pub input: Input,
    pub line: Option<Line>,
    pub missing: bool,
}

/// Per-peer authoritative input window. The caller advances it at most once
/// per simulation tick, independent of packet count and client time.
pub struct Inbox {
    next: [Option<(u32, Input)>; FUTURE],
    line: Option<Line>,
    line_ack: u32,
    tick: u32,
    latest: u32,
    ack: Option<u32>,
    last: Input,
    missing: u32,
    started: bool,
}
impl Default for Inbox {
    fn default() -> Self {
        Self::at(0)
    }
}
impl Inbox {
    pub fn at(tick: u32) -> Self {
        Self {
            next: [None; FUTURE],
            line: None,
            line_ack: 0,
            tick,
            latest: tick,
            ack: None,
            last: Input::default(),
            missing: 0,
            started: false,
        }
    }
    pub fn push(&mut self, inputs: &Inputs) {
        if let Some(ack) = inputs.acknowledged
            && !after(ack, self.tick)
            && self.ack.is_none_or(|a| after(ack, a))
            && self.tick.wrapping_sub(ack) < 64
        {
            self.ack = Some(ack);
        }
        if let Some(line) = inputs.line
            && line.id == self.line_ack.wrapping_add(1)
            && self.line.is_none()
        {
            self.line = Some(line);
        }
        for (i, &input) in inputs.commands.iter().enumerate() {
            let seq = inputs.first.wrapping_add(i as u32);
            let d = seq.wrapping_sub(self.tick);
            if !(1..=FUTURE as u32).contains(&d) {
                continue;
            }
            if after(seq, self.latest) {
                self.latest = seq;
            }
            self.next[seq as usize % FUTURE].get_or_insert((seq, input));
        }
    }
    pub fn queued(&self) -> u8 {
        self.latest.wrapping_sub(self.tick).min(FUTURE as u32) as u8
    }
    pub fn tick(&self) -> u32 {
        self.tick
    }
    pub fn line_ack(&self) -> u32 {
        self.line_ack
    }
    pub fn acknowledged(&self) -> Option<u32> {
        self.ack
    }
    pub fn started(&self) -> bool {
        self.started
    }
    pub fn advance(&mut self) -> Option<TickInput> {
        if !self.started && self.queued() < START_QUEUE {
            return None;
        }
        self.started = true;
        self.tick = self.tick.wrapping_add(1);
        if after(self.tick, self.latest) {
            self.latest = self.tick;
        }
        let entry = self.next[self.tick as usize % FUTURE].take();
        let missing = if let Some((seq, input)) = entry
            && seq == self.tick
        {
            self.last = input;
            self.missing = 0;
            false
        } else {
            // Slot changes (especially lastinv) are impulses. Never
            // duplicate them while filling a gap with held movement.
            self.last.cmd.buttons &= !carve_sim::buttons::EQUIP;
            self.missing = self.missing.saturating_add(1);
            if self.missing > HOLD {
                self.last.cmd = UserCmd::look(self.last.cmd.pitch, self.last.cmd.yaw);
            }
            true
        };
        let line = self.line.take();
        if let Some(line) = line {
            self.line_ack = line.id;
        }
        Some(TickInput {
            tick: self.tick,
            input: self.last,
            line,
            missing,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Position {
    pub tick: u32,
    pub player: Player,
    pub io: MapState,
    pub view_epoch: u32,
}
impl Position {
    fn from_state(s: &Authoritative) -> Self {
        Self {
            tick: s.view.tick,
            player: s.view.player,
            io: s.io.clone(),
            view_epoch: s.view.view_epoch,
        }
    }
    fn matches(&self, s: &Authoritative) -> bool {
        self.tick == s.view.tick
            && self.view_epoch == s.view.view_epoch
            && snapshot::player(self.player) == snapshot::player(s.view.player)
            && self.io.bit_eq(&s.io)
    }
    fn step(
        &mut self,
        map: &Map,
        cfg: &Physics,
        course: Option<&ActiveCourse>,
        input: Input,
        watching: bool,
    ) -> Step {
        self.tick = self.tick.wrapping_add(1);
        if watching {
            return Step::default();
        }
        let cmd = input.applied(self.view_epoch, &self.player);
        let rules = course
            .filter(|r| !after(r.tick, self.tick))
            .map(|r| r.rules.as_ref());
        let step = map.step_course(cfg, rules, &mut self.player, &mut self.io, cmd);
        if step.reset_view {
            self.view_epoch = self.view_epoch.wrapping_add(1);
        }
        step
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Adjust {
    pub matched: bool,
    pub replayed: usize,
    /// Difference at the latest locally simulated tick. Never feed this
    /// displacement back into physics.
    pub offset: Vec3,
    pub cut: bool,
}

struct Pending {
    input: Input,
    result: Position,
}

pub struct Client {
    physics: Physics,
    pub authority: View,
    pub current: Position,
    pending: VecDeque<Pending>,
    course: Option<ActiveCourse>,
    anchor: Position,
    lines: VecDeque<Line>,
    pub last_step: Step,
}
impl Client {
    pub fn new(physics: Physics, initial: &Authoritative) -> Self {
        Self {
            physics,
            authority: initial.view,
            current: Position::from_state(initial),
            pending: VecDeque::with_capacity(PREDICTIONS),
            course: None,
            anchor: Position::from_state(initial),
            lines: VecDeque::with_capacity(8),
            last_step: Step::default(),
        }
    }
    /// Rebuild every still-speculative step under the newly activated rules.
    /// The server's authoritative edit snapshot resets the timer and pose.
    pub fn activate(&mut self, map: &Map, course: ActiveCourse) {
        self.course = Some(course);
        self.current.clone_from(&self.anchor);
        self.replay_pending(map);
    }
    pub fn course(&self) -> Option<&ActiveCourse> {
        self.course.as_ref()
    }
    fn replay_pending(&mut self, map: &Map) {
        self.last_step = Step::default();
        for p in &mut self.pending {
            self.last_step = self.current.step(
                map,
                &self.physics,
                self.course.as_ref(),
                p.input,
                self.authority.hud.watching.is_some()
                    || self.authority.frozen(self.current.tick.wrapping_add(1)),
            );
            p.result.clone_from(&self.current);
        }
    }
    pub fn queue(&mut self, text: &str) -> bool {
        if self.lines.len() == 8 || text.trim().is_empty() || text.chars().any(char::is_control) {
            return false;
        }
        let Ok(text) = Text::from(text) else {
            return false;
        };
        let id = self
            .lines
            .back()
            .map_or(self.authority.line_ack, |l| l.id)
            .wrapping_add(1);
        self.lines.push_back(Line { id, text });
        true
    }
    pub fn unacknowledged(&self) -> usize {
        self.pending.len()
    }
    pub fn waiting_lines(&self) -> usize {
        self.lines.len()
    }
    /// Keep a small server-side playout buffer without changing simulation
    /// dt. The presentation scheduler multiplies the wall-clock interval by this.
    pub fn pacing(&self) -> f64 {
        match self.authority.queued {
            0 => 0.975,
            1 => 0.996,
            2..=3 => 1.,
            4 => 1.004,
            _ => 1.025,
        }
    }

    pub fn predict(&mut self, map: &Map, cmd: UserCmd) -> Inputs {
        let cmd = if cmd.valid() {
            cmd
        } else {
            self.current.player.look()
        };
        let input = Input {
            view_epoch: self.current.view_epoch,
            cmd,
        };
        self.last_step = self.current.step(
            map,
            &self.physics,
            self.course.as_ref(),
            input,
            self.authority.hud.watching.is_some()
                || self.authority.frozen(self.current.tick.wrapping_add(1)),
        );
        if self.pending.len() == PREDICTIONS {
            self.pending.pop_front();
        }
        self.pending.push_back(Pending {
            input,
            result: self.current.clone(),
        });
        let n = self.pending.len().min(REDUNDANCY);
        let mut batch = Inputs {
            acknowledged: Some(self.authority.tick),
            first: self.current.tick.wrapping_sub(n as u32 - 1),
            line: self.lines.front().copied(),
            ..Inputs::default()
        };
        for p in self.pending.range(self.pending.len() - n..) {
            batch.commands.push(p.input);
        }
        batch
    }
    pub fn reconcile(&mut self, map: &Map, s: &Authoritative) -> Option<Adjust> {
        let tick = s.view.tick;
        if !after(tick, self.authority.tick) {
            return None;
        }
        let release = |v: &View| {
            v.group
                .filter(|g| g.freeze_ticks > 0)
                .map(|g| v.tick.wrapping_add(u32::from(g.freeze_ticks)))
        };
        // A countdown expiring on schedule does not change any pending input.
        let changed = release(&self.authority).filter(|d| after(*d, tick)) != release(&s.view);
        self.authority = s.view;
        self.anchor.tick = tick;
        self.anchor.player = s.view.player;
        self.anchor.io.clone_from(&s.io);
        self.anchor.view_epoch = s.view.view_epoch;
        if self.lines.front().is_some_and(|l| l.id == s.view.line_ack) {
            self.lines.pop_front();
        }
        let mut matched = false;
        while self
            .pending
            .front()
            .is_some_and(|p| !after(p.result.tick, tick))
        {
            if let Some(p) = self.pending.pop_front()
                && p.result.tick == tick
            {
                matched = p.result.matches(s);
            }
        }
        if matched && !changed {
            return Some(Adjust {
                matched: true,
                ..Adjust::default()
            });
        }
        let before = self.current.player.position;
        let old_epoch = self.current.view_epoch;
        self.current = Position::from_state(s);
        if self
            .pending
            .front()
            .is_some_and(|p| p.result.tick != tick.wrapping_add(1))
        {
            // Our bounded history no longer covers the gap. A new complete
            // server state is a safe resync point.
            self.pending.clear();
        }
        self.replay_pending(map);
        let offset = before - self.current.player.position;
        let cut = old_epoch != self.current.view_epoch || offset.length_squared() > 64. * 64.;
        Some(Adjust {
            matched: false,
            replayed: self.pending.len(),
            offset,
            cut,
        })
    }
}

#[derive(Default)]
pub struct PeerView {
    previous: [Option<Avatar>; VISIBLE_PEERS],
    sampled: [u32; VISIBLE_PEERS],
    span: [u32; VISIBLE_PEERS],
    latest: Option<Peers>,
}

impl PeerView {
    pub fn receive(&mut self, mut poses: Peers) -> bool {
        if self
            .latest
            .as_ref()
            .is_some_and(|p| p.world_epoch == poses.world_epoch && !after(poses.tick, p.tick))
        {
            return false;
        }
        for i in 0..VISIBLE_PEERS {
            let same = self.latest.as_ref().filter(|old| {
                old.world_epoch == poses.world_epoch && old.occupants[i] == poses.occupants[i]
            });
            if poses.held & (1 << i) != 0
                && let Some(old) = same
            {
                poses.poses[i] = old.poses[i];
                continue;
            }
            self.previous[i] = same.and_then(|old| old.poses[i]);
            self.span[i] = poses.tick.wrapping_sub(self.sampled[i]).max(1);
            self.sampled[i] = poses.tick;
        }
        self.latest = Some(poses);
        true
    }
    pub fn occupants(&self) -> [SessionId; VISIBLE_PEERS] {
        self.latest
            .as_ref()
            .map(|p| p.occupants)
            .unwrap_or_default()
    }
    pub fn sample(&self, fraction: f32) -> [Option<Avatar>; VISIBLE_PEERS] {
        self.interpolate(None, fraction, Physics::SURF)
    }
    pub fn at_elapsed(&self, seconds: f32, physics: Physics) -> [Option<Avatar>; VISIBLE_PEERS] {
        self.interpolate(Some(seconds), 0., physics)
    }
    fn interpolate(
        &self,
        elapsed: Option<f32>,
        fraction: f32,
        physics: Physics,
    ) -> [Option<Avatar>; VISIBLE_PEERS] {
        let Some(latest) = &self.latest else {
            return [None; VISIBLE_PEERS];
        };
        let dt = physics.rate.dt();
        std::array::from_fn(|i| {
            let next = latest.poses[i]?;
            let prev = self.previous[i].unwrap_or(next);
            let seconds = self.span[i] as f32 * dt;
            let f = elapsed.map_or(fraction, |wall| {
                (wall + latest.tick.wrapping_sub(self.sampled[i]) as f32 * dt) / seconds
            });
            Some(prev.between_samples(next, f, seconds, physics.max_velocity))
        })
    }
}
