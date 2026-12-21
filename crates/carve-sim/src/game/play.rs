mod interaction;
use super::*;
use crate::{MoveMode, Physics, SimRevision, UserCmd, buttons, movement::move_in_zone};
use carve_bsp::collision::{Contact, PLAYER_SOLID};

// Scaling by cap/speed can leave a diagonal one ULP over the
// authoritative exit threshold. Keep the vertical component bit-exact.
fn cap_launch(p: &mut Player, limit: f32) {
    let speed = p.speed();
    if speed > limit {
        let unit = p.velocity.truncate() / speed;
        let mut xy = unit * limit;
        if xy.length() > limit {
            xy = unit * (limit * (1. - 2. * f32::EPSILON));
        }
        p.velocity = xy.extend(p.velocity.z);
    }
}

fn due(now: u32, when: u32) -> bool {
    now.wrapping_sub(when) as i32 >= 0
}

impl Map {
    /// Evaluate typed filter nodes with a strict recursion and work limit.
    fn passes(&self, filter: Id, io: &MapState) -> bool {
        if filter == NONE {
            return true;
        }
        let mut budget = 64;
        let result = self.predicate(filter, io, 0, &mut budget);
        result && budget > 0
    }

    fn predicate(&self, id: Id, io: &MapState, depth: u8, budget: &mut usize) -> bool {
        if *budget == 0 || depth >= 8 {
            *budget = 0;
            return false;
        }
        *budget -= 1;
        let Some(filter) = self.filters.get(id as usize) else {
            return false;
        };
        let matches = |expected: Id, actual: Id| {
            if actual == expected {
                return true;
            }
            let Some(name) = self.names.get(actual as usize) else {
                return false;
            };
            self.names
                .get(expected as usize)
                .and_then(|s| s.strip_suffix('*'))
                .is_some_and(|prefix| name.starts_with(prefix))
        };
        let success = match filter.predicate {
            Predicate::Name(n) => matches(n, io.name),
            Predicate::Class(c) => matches(c, io.class),
            Predicate::Team(t) => t == 2, // Time-trial runners share one virtual team.
            Predicate::Literal(v) => v,
            Predicate::Multi { members, any } => {
                let mut tests = members
                    .into_iter()
                    .filter(|&id| id != NONE)
                    .map(|id| self.predicate(id, io, depth + 1, budget));
                if any {
                    tests.any(|v| v)
                } else {
                    tests.all(|v| v)
                }
            }
        };
        success != filter.negated
    }

    pub fn step(&self, cfg: &Physics, p: &mut Player, io: &mut MapState, cmd: UserCmd) -> Step {
        self.step_course(cfg, None, p, io, cmd)
    }

    /// Some maps assign an initial player `classname` in an unavoidable spawn
    /// lobby and guard the course with a negated `filter_activator_class`
    /// filter. Seed that class only when the map defines such a filter and a
    /// zero-input drop from the player spawns unconditionally acquires it.
    pub fn initial_spawn_io(&self, cfg: Physics) -> MapState {
        let mut io = MapState::default();
        if self.spawns.is_empty() || self.stats.filters == 0 {
            return io;
        }
        let has_negated_class = self.filters.iter().enumerate().any(|(i, f)| {
            matches!(
                f,
                Filter {
                    predicate: Predicate::Class(class),
                    negated: true,
                } if *class != PLAYER
            ) && self.passes(i as Id, &io)
        });
        if !has_negated_class {
            return io;
        }
        let matches_negated_class = |state: &MapState| {
            state.class != PLAYER
                && self.filters.iter().enumerate().any(|(i, f)| {
                    matches!(
                        f,
                        Filter {
                            predicate: Predicate::Class(class),
                            negated: true,
                        } if *class != PLAYER
                    ) && self.passes(i as Id, &io)
                        && !self.passes(i as Id, state)
                })
        };
        let drop_class = |spawn: Pose| -> Option<Id> {
            let mut probe = spawn.spawn();
            let mut probe_io = MapState::default();
            for _ in 0..96 {
                let cmd = probe.look();
                let step = self.step(&cfg, &mut probe, &mut probe_io, cmd);
                if step.died || step.overflow {
                    break;
                }
                if matches_negated_class(&probe_io) {
                    return Some(probe_io.class);
                }
            }
            None
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut class = None;
        for &spawn in &self.spawns {
            let key = (
                spawn.position.to_array().map(f32::to_bits),
                spawn.yaw.to_bits(),
                spawn.pitch.to_bits(),
            );
            if !seen.insert(key) {
                continue;
            }
            let Some(found) = drop_class(spawn) else {
                return io;
            };
            if let Some(prev) = class {
                if prev != found {
                    return io;
                }
            } else {
                class = Some(found);
            }
        }
        if let Some(found) = class {
            io.class = found;
        }
        io
    }

    pub fn step_course(
        &self,
        cfg: &Physics,
        rules: Option<&CourseRules>,
        p: &mut Player,
        io: &mut MapState,
        cmd: UserCmd,
    ) -> Step {
        #[cfg(test)]
        crate::torture::allocation_control();
        let mut tick = Tick::new(self, cfg, p, io);
        tick.prepare();
        let before_push = tick.p.position;
        if !tick.io.moving.is_empty() {
            tick.platforms();
        }
        let start = tick.p.position;
        let mut cmd = cmd;
        let mut allow_auto = true;
        if self.stats.movement_zones != 0 {
            for &id in &tick.io.contacts {
                let Some(node) = self.nodes.get(id as usize) else {
                    continue;
                };
                if let Kind::Movement { duck, manual } = node.kind
                    && self.enabled(id, &tick.io.switches)
                    && self.passes(node.filter, tick.io)
                {
                    if duck {
                        cmd.buttons |= buttons::DUCK;
                    }
                    allow_auto &= !manual;
                }
            }
        }
        let blocked_jump = cmd.buttons & tick.io.suppressed & buttons::JUMP;
        cmd.buttons &= !tick.io.suppressed;
        let use_pressed = cmd.held(buttons::USE) && tick.p.old_buttons & buttons::USE == 0;
        // The estimate only chooses which queries can share a tree walk.
        // Query containment is checked again for each actual trace.
        let hull = cfg.body.hull(false);
        let delta =
            (tick.p.velocity + tick.p.base_velocity) * (cfg.rate.dt() * tick.io.speed_scale);
        let region = hull
            .translated(start)
            .union(hull.translated(start + delta))
            .expand(Vec3::new(4., 4., cfg.step_size + 4.));
        let view = View {
            map: self,
            queries: self
                .collision
                .nearby(region)
                .with_brush_contacts(&self.brush_contacts),
            switches: &tick.io.switches,
            moving: &tick.io.moving,
        };
        let contact = rules
            .map(|r| r.contacts(start, cfg.body.hull(tick.p.ducked)))
            .unwrap_or_default();
        let mut local = *cfg;
        if contact.denied {
            local.autobhop = false;
            local.bunnyhop_cap = Some(cfg.bunnyhop_cap.unwrap_or(1.2));
        } else if tick.p.style != crate::Style::Scroll
            && (contact.auto
                || (self.stats.autohop_zones > 0
                    && cmd.held(buttons::JUMP)
                    && tick.p.grounded()
                    && tick.io.contacts.iter().any(|&id| {
                        self.nodes.get(id as usize).is_some_and(|n| {
                            matches!(n.kind, Kind::AutoHop(_))
                                && self.enabled(id, &tick.io.switches)
                                && self.passes(n.filter, tick.io)
                        })
                    })))
        {
            local.autobhop = true;
            local.bunnyhop_cap = None;
        }
        let clamp = |p: &mut Player| {
            if let Some(limit) = contact.clamp {
                let speed = p.speed();
                if speed > limit {
                    let ratio = limit / speed;
                    p.velocity.x *= ratio;
                    p.velocity.y *= ratio;
                }
            }
        };
        let current =
            rules.filter(|_| cfg.revision == SimRevision::V2 && tick.p.mode != MoveMode::Noclip);
        let origin = current
            .map(|r| r.start_contact(start, cfg.body.hull(tick.p.ducked)))
            .unwrap_or_default();
        let ground_cap = |style: crate::Style, weapon: crate::Weapon| {
            let speed = if style == crate::Style::Scroll {
                250.
            } else {
                cfg.run_speed
            };
            let effective = weapon.speed(speed, cfg.equalize_weapon_speed);
            if current.is_some_and(|r| r.allows_prestrafe()) {
                style.ground_start_cap(effective)
            } else {
                effective
            }
        };
        let grounded = tick.p.grounded();
        if origin.single {
            local.autobhop = false;
            if grounded {
                // A wheel pulse on the first grounded command cannot
                // bypass friction. Preserve the raw held edge on release.
                if tick.io.start_land_lock {
                    tick.p.old_buttons |= buttons::JUMP;
                }
                let mut selected = tick.p.equipment;
                selected.update(cmd, cfg.rate);
                cap_launch(tick.p, ground_cap(tick.p.style, selected.active));
            }
        }
        if let Some(limit) = origin.ceiling {
            cap_launch(tick.p, limit);
        }
        clamp(tick.p);
        tick.out.movement =
            move_in_zone(&view, &local, tick.p, cmd, tick.io.speed_scale, allow_auto);
        clamp(tick.p);
        tick.p.old_buttons |= blocked_jump;
        if cfg.body == crate::Body::Css {
            // The observed network view at the end of one user command
            // correlates with the ceiling over its *starting* origin.
            let ducked = tick.p.ducked && !tick.p.ducking;
            let limit = if tick.p.mode == MoveMode::Noclip {
                if ducked { cfg.body.duck_eye() } else { 64. }
            } else {
                cfg.body.view_limit(&view, start, ducked, tick.p.eye_height)
            };
            tick.p.eye_height = if tick.p.ducking {
                tick.p.eye_height.min(limit)
            } else {
                limit
            };
        }
        let queries = view.queries;
        let result = tick.finish(before_push, use_pressed, &queries);
        // Include both endpoints. An exit jump, an arrival by teleport,
        // and a crouch transition must agree in prediction and verification.
        let arrival = current
            .map(|r| r.start_contact(p.position, cfg.body.hull(p.ducked)))
            .unwrap_or_default();
        io.start_land_lock = arrival.single
            && p.grounded()
            && (!grounded || (io.start_land_lock && cmd.held(buttons::JUMP)));
        if arrival.single && p.grounded() {
            cap_launch(p, ground_cap(p.style, p.equipment.active));
        }
        if let Some(limit) = origin
            .ceiling
            .into_iter()
            .chain(arrival.ceiling)
            .reduce(f32::min)
        {
            cap_launch(p, limit);
        }
        result
    }

    /// Reconstruct an unobserved exit after an external discontinuity.
    /// Only a unique, enabled, absolute destination within one command of
    /// the *current* observation supplies evidence. Never look ahead to
    /// the next velocity, and never run this during an actual simulation.
    pub fn observe_arrival(&self, cfg: &Physics, io: &mut MapState, mut observed: Player) -> bool {
        let reach = 1. + observed.velocity.length() * cfg.rate.dt();
        let mut candidates = self.nodes.iter().enumerate().filter_map(|(id, node)| {
            let Kind::Teleport(index) = node.kind else {
                return None;
            };
            let portal = self.portals.get(index as usize)?;
            (node.clients
                && self.enabled(id as Id, &io.switches)
                && self.passes(node.filter, io)
                && !portal.clear_velocity
                && portal.landmark.is_none()
                && portal.target.position.distance_squared(observed.position) <= reach * reach)
                .then_some(id as Id)
        });
        let exit = candidates.next().filter(|_| candidates.next().is_none());
        let position = observed.position;
        let mut tick = Tick::new(self, cfg, &mut observed, io);
        tick.prepare();
        if let Some(id) = exit {
            tick.fire(id, Event::Start);
            tick.fire(id, Event::End);
        }
        let step = tick.finish(position, false, &self.collision.queries());
        exit.is_some() && step.fired != 0
    }

    /// Rebuild non-replicated contact history for an observed path. This is
    /// separate from stepping and never consulted during a closed rollout.
    pub fn observe(&self, cfg: &Physics, io: &mut MapState, from: Vec3, observed: Player) {
        self.observe_contact(cfg, io, from, observed, MoveResult::default(), false);
    }

    /// Movement contacts (including glancing wall touches) are not
    /// represented in networked ground handles. Keep the simulated ones.
    pub fn observe_contact(
        &self,
        cfg: &Physics,
        io: &mut MapState,
        from: Vec3,
        mut observed: Player,
        movement: MoveResult,
        use_pressed: bool,
    ) {
        let mut tick = Tick::new(self, cfg, &mut observed, io);
        tick.prepare();
        tick.out.movement = movement;
        tick.finish(from, use_pressed, &self.collision.queries());
    }
}

struct Tick<'a> {
    map: &'a Map,
    cfg: &'a Physics,
    p: &'a mut Player,
    io: &'a mut MapState,
    out: Step,
    overflows: u32,
    budget: u16,
}

impl<'a> Tick<'a> {
    fn new(map: &'a Map, cfg: &'a Physics, p: &'a mut Player, io: &'a mut MapState) -> Self {
        Self {
            map,
            cfg,
            p,
            overflows: io.overflows,
            io,
            out: Step::default(),
            budget: 512,
        }
    }

    fn apply_impulse(&mut self, velocity: Vec3) {
        let before = self.p.speed();
        self.p.velocity += velocity;
        self.out.impulse_gain += (self.p.speed() - before).max(0.);
    }

    fn prepare(&mut self) {
        self.io.clock = self.io.clock.wrapping_add(1);
        let now = self.io.clock;
        self.io.cooldowns.retain(|&mut (_, when)| !due(now, when));
        self.dispatch();
        // CPlayerMove::CheckMovingGround refreshes a conveyor's base
        // velocity every supported tick, adding any active trigger push.
        // On leaving it, the unrefreshed base becomes momentum once.
        if self.p.mode == MoveMode::Noclip {
            self.p.base_velocity = Vec3::ZERO;
            if self.cfg.revision != SimRevision::V1
                && !self.io.noclip_ignore_triggers
                && self.io.impulse != Vec3::ZERO
            {
                self.apply_impulse(self.io.impulse * (1. + 0.5 * self.cfg.rate.dt()));
            }
        } else if self.map.stats.conveyors != 0
            && let Some(support) = self.p.ground
            && let Some(node) = self.map.nodes.get(usize::from(self.map.node_id(support)))
            && let Kind::Conveyor(belt) = node.kind
        {
            if self.cfg.revision == SimRevision::V2 && !self.p.base_active {
                self.p.base_velocity = belt;
            } else {
                self.p.base_velocity += belt;
            }
        } else {
            // An unrefreshed vector remains visible for the exit tick. It
            // becomes momentum *before* StartGravity clamps the next move.
            let mut impulse = self.io.impulse;
            if self.cfg.revision == SimRevision::V2
                && !self.p.base_active
                && self.p.base_velocity != Vec3::ZERO
            {
                impulse += self.p.base_velocity;
                self.p.base_velocity = Vec3::ZERO;
            }
            if impulse != Vec3::ZERO {
                self.apply_impulse(impulse * (1. + 0.5 * self.cfg.rate.dt()));
            }
        }
        self.p.base_active = false;
        self.io.impulse = Vec3::ZERO;
    }

    fn platforms(&mut self) {
        let mut i = 0;
        while i < self.io.moving.len() {
            let motion = self.io.moving[i];
            let Some(platform) = self.map.platforms.get(motion.index as usize) else {
                self.io.overflow();
                self.io.moving.swap_remove(i);
                continue;
            };
            let target = if motion.opening { platform.length } else { 0. };
            if motion.position != target && self.map.enabled(platform.node, &self.io.switches) {
                let step = platform.speed * self.cfg.rate.dt();
                let next = if motion.opening {
                    (motion.position + step).min(target)
                } else {
                    (motion.position - step).max(target)
                };
                let hull = self.cfg.body.hull(self.p.ducked);
                if self.map.push(self.io, self.p, hull, motion, next) {
                    self.io.moving[i].position = next;
                    if next == target {
                        self.fire(
                            platform.node,
                            if motion.opening {
                                Event::Opened
                            } else {
                                Event::Closed
                            },
                        );
                        if target == platform.initial {
                            self.io.moving.remove(i);
                            continue;
                        }
                    }
                } else if platform.hinge.is_some() && !motion.opening {
                    self.motion(motion.index, true, None);
                }
            }
            i += 1;
        }
        self.dispatch();
    }

    fn motion(&mut self, index: Id, open: bool, activator: Option<Vec3>) {
        if self.map.request_motion(self.io, index, open, activator) {
            let platform = &self.map.platforms[index as usize];
            if platform.hinge.is_some() {
                // A manual close or an obstruction supersedes this door's
                // automatic return. Keep other delayed outputs in order.
                self.io.pending.retain(|pending| {
                    !matches!(
                    self.map.outputs.get(pending.action as usize).map(|o|o.op),
                    Some(Op::Return(i)) if i==index)
                });
                self.fire(
                    platform.node,
                    if open { Event::Press } else { Event::Closing },
                );
            }
        }
    }

    fn opening(&self, index: Id) -> bool {
        self.io.moving.iter().any(|m| m.index == index && m.opening)
    }

    fn switch(&mut self, id: Id, enabled: bool) {
        if let Some(i) = self.io.switches.iter().position(|&(v, _)| v == id) {
            self.io.switches.swap_remove(i);
        }
        if self
            .map
            .nodes
            .get(id as usize)
            .is_some_and(|n| n.enabled != enabled)
            && self.io.switches.try_push((id, enabled)).is_err()
        {
            self.io.overflow();
        }
    }

    fn fire(&mut self, id: Id, event: Event) {
        let Some(node) = self.map.nodes.get(id as usize) else {
            return;
        };
        // CMomentumPlayer::OnZoneExit / LimitSpeed saves the vertical
        // component. Keep the same rounding rule for course starts.
        if event == Event::End
            && let Kind::StartLimit { limit, .. } = node.kind
        {
            cap_launch(self.p, limit);
        }
        let now = self.io.clock;
        for action in node.first..node.end {
            if self.budget == 0 {
                self.io.overflow();
                return;
            }
            self.budget -= 1;
            let output = self.map.outputs[action as usize];
            if output.event != event {
                continue;
            }
            if output.limit >= 0 {
                if output.limit == 0 {
                    continue;
                }
                if let Some((_, count)) = self.io.fired.iter_mut().find(|(i, _)| *i == action) {
                    if *count >= output.limit {
                        continue;
                    }
                    *count += 1;
                } else if self.io.fired.try_push((action, 1)).is_err() {
                    self.io.overflow();
                    continue;
                }
            }
            // Later actions precede earlier ones in the buffer. Pop from
            // the back to preserve Hammer order for actions due together.
            let delay = self.cfg.rate.ticks(output.delay);
            let pending = Pending {
                due: now.wrapping_add(delay),
                action,
            };
            let index = self
                .io
                .pending
                .partition_point(|entry| entry.due.wrapping_sub(now) as i32 > delay as i32);
            if self.io.pending.try_insert(index, pending).is_err() {
                self.io.overflow();
            }
        }
    }

    fn dispatch(&mut self) {
        while let Some(&next) = self.io.pending.last() {
            if !due(self.io.clock, next.due) {
                break;
            }
            self.io.pending.pop();
            if self.budget == 0 {
                self.io.overflow();
                break;
            }
            self.budget -= 1;
            let Some(output) = self.map.outputs.get(next.action as usize) else {
                self.io.overflow();
                continue;
            };
            self.out.fired += 1;
            let ignore_noclip = self.cfg.revision != SimRevision::V1
                && self.p.mode == MoveMode::Noclip
                && self.io.noclip_ignore_triggers;
            match output.op {
                Op::Identity { class: true, value } => self.io.class = value,
                Op::Identity {
                    class: false,
                    value,
                } => self.io.name = value,
                Op::Impulse(v) => {
                    if !ignore_noclip {
                        self.io.impulse = v;
                    }
                }
                Op::Gravity(g) => self.p.gravity = g,
                Op::Speed { scale, mask } => {
                    self.io.speed_scale = scale;
                    if scale == 1. {
                        self.io.suppressed &= !mask;
                    } else {
                        self.io.suppressed |= mask;
                    }
                }
                Op::Move(v) => {
                    if !ignore_noclip {
                        self.out.before_teleport.get_or_insert(self.p.position);
                        self.p.position = v;
                        self.p.ground = None;
                        self.out.teleported = true;
                    }
                }
                Op::Ambient(sound) => {
                    // Drop excess presentation cues, never movement events.
                    if let Some(slot) = self.out.sounds.iter_mut().find(|s| s.is_none()) {
                        *slot = Some(sound);
                    }
                }
                Op::Break(id) => self.break_panel(id),
                Op::Return(index) => self.motion(index, false, None),
                Op::Door(id, open) => {
                    if let Kind::Mover(index) = self.map.nodes[id as usize].kind {
                        self.motion(index, open, None);
                    } else {
                        self.switch(id, !open);
                    }
                }
                Op::Switch(id, None)
                    if let Kind::Mover(index) = self.map.nodes[id as usize].kind
                        && self.map.platforms[index as usize].hinge.is_some() =>
                {
                    self.motion(index, !self.opening(index), None);
                }
                Op::Switch(id, set) => {
                    let enabled = set.unwrap_or_else(|| !self.map.enabled(id, &self.io.switches));
                    self.switch(id, enabled);
                }
                Op::Relay(id) => {
                    if self.map.enabled(id, &self.io.switches) {
                        let event =
                            if matches!(self.map.nodes[id as usize].kind, Kind::Button { .. }) {
                                Event::Press
                            } else {
                                Event::Trigger
                            };
                        self.fire(id, event);
                    }
                }
            }
        }
    }

    fn cooldown(&mut self, id: Id, seconds: f32) -> bool {
        if self.io.cooldowns.iter().any(|&(v, _)| v == id) {
            return false;
        }
        if seconds < 0. {
            self.switch(id, false);
        } else {
            let end = self
                .io
                .clock
                .wrapping_add(self.cfg.rate.ticks(seconds).max(1));
            if self.io.cooldowns.try_push((id, end)).is_err() {
                self.io.overflow();
                return false;
            }
        }
        true
    }

    fn teleport(&mut self, id: Id) {
        let Some(&portal) = self.map.portals.get(id as usize) else {
            return;
        };
        let t = portal.target;
        let relative = portal
            .landmark
            .map_or(Vec3::ZERO, |origin| self.p.position - origin);
        if let Some(v)=self.out.movement.approach
            && (self.out.block_reset || self.io.block.is_some_and(|b|
                b.side && self.block_pit(b.id).is_some_and(|pit|
                    matches!(self.map.nodes[pit as usize].kind,Kind::Teleport(portal) if portal==id)))) {
            self.p.velocity=v;
        }
        self.p.ground = None;
        self.out.before_teleport.get_or_insert(self.p.position);
        self.p.position = t.position + relative;
        if portal.clear_velocity {
            self.p.velocity = Vec3::ZERO;
        }
        if portal.landmark.is_none() && !portal.preserve_angles {
            self.p.pitch = t.pitch;
            self.p.yaw = t.yaw;
            self.out.reset_view = true;
        }
        self.io.block = None;
        self.out.teleported = true;
    }

    fn activate(&mut self, id: Id, kind: Kind, push: &mut Vec3) {
        match kind {
            Kind::Multi(wait) | Kind::AutoHop(wait) | Kind::StartLimit { wait, .. }
                if self.cooldown(id, wait) =>
            {
                self.fire(id, Event::Trigger)
            }
            Kind::Teleport(portal) => self.teleport(portal),
            Kind::Push {
                velocity,
                once: true,
            } => {
                self.apply_impulse(velocity);
                if velocity.z > 0. {
                    self.p.ground = None;
                }
                self.switch(id, false);
            }
            Kind::Push {
                velocity,
                once: false,
            } => *push += velocity,
            Kind::Gravity(factor) => self.p.gravity = factor,
            Kind::Hurt(dps) if self.p.mode != MoveMode::Noclip && self.cooldown(id, 0.5) => {
                self.io.health = (self.io.health - dps * 0.5).clamp(0., 100.);
                self.out.died = self.io.health == 0.;
            }
            _ => {}
        }
    }

    fn break_panel(&mut self, id: Id) {
        if let Kind::Breakable { glass, .. } = self.map.nodes[id as usize].kind
            && self.map.enabled(id, &self.io.switches)
        {
            self.out.glass_broken |= glass;
            self.switch(id, false);
            if self.p.ground.is_some_and(|e| self.map.node_id(e) == id) {
                self.p.ground = None;
            }
            self.fire(id, Event::Press);
        }
    }

    fn panels(&mut self, support: Id) {
        let movement = self.out.movement;
        let hit = self.map.node_id(movement.impact.entity);
        if let Some(Node {
            kind: Kind::Breakable { touch, .. },
            ..
        }) = self.map.nodes.get(hit as usize)
            && *touch > 0.
            && movement.impact.speed_sq >= touch * touch
        {
            self.break_panel(hit);
        }
        if let Some(Node {
            kind: Kind::Breakable {
                touch, pressure, ..
            },
            ..
        }) = self.map.nodes.get(support as usize)
            && self.map.enabled(support, &self.io.switches)
        {
            // The final two-unit support probe can land before a slide.
            let vz = movement.probe_velocity_z;
            let speed_sq = self.p.velocity.length_squared() + vz * vz;
            if *touch > 0. && speed_sq >= touch * touch {
                self.break_panel(support);
            } else if *pressure {
                self.fire(support, Event::Pressure);
            }
        }
    }

    fn block_pit(&self, id: Id) -> Option<Id> {
        if let Kind::Block(pit) = self.map.nodes.get(id as usize)?.kind {
            Some(pit)
        } else {
            None
        }
    }

    fn touch_blocks(&mut self, support: Id, now: u32) {
        let mv = self.out.movement;
        let v2 = self.cfg.revision == SimRevision::V2;
        let impact = self.map.node_id(mv.impact.entity);
        let side = if v2 {
            [impact, self.map.node_id(mv.step_contact)]
                .into_iter()
                .find(|&id| self.block_pit(id).is_some())
        } else {
            None
        };
        let grounded = self.block_pit(support).is_some();
        let id = if grounded {
            support
        } else {
            side.unwrap_or(NONE)
        };
        let Some(pit) = self.block_pit(id) else {
            if let Some(b) = &mut self.io.block {
                b.touching = false;
                if self.p.grounded() {
                    self.io.block = None;
                }
            }
            return;
        };
        // A wall crash arms the shared pit for that flight. Its next
        // contact can be the support probe of an adjacent tilted leaf.
        // Grounded hops still track the specific block, never its siblings.
        let previous = self
            .io
            .block
            .filter(|b| b.id == id || (grounded && b.side && self.block_pit(b.id) == Some(pit)));
        let expired = previous.is_some_and(|b| {
            let elapsed = now.wrapping_sub(b.since);
            elapsed.saturating_add(u32::from(b.side)) >= self.cfg.rate.ticks(0.13)
                && (b.touching || elapsed <= self.cfg.rate.ticks(1.1))
        });
        let side_hit = !grounded
            && !self.p.grounded()
            && (impact != id || mv.impact.normal.z <= std::f32::consts::FRAC_1_SQRT_2);
        let steep_crash = side_hit
            && impact == id
            && mv.impact.normal.z > 0.
            && mv.impact.normal.z <= std::f32::consts::FRAC_1_SQRT_2
            && mv.approach.is_some_and(|v| v.z <= 0.);
        if expired || steep_crash {
            if let Some(Node {
                kind: Kind::Teleport(index),
                ..
            }) = self.map.nodes.get(pit as usize)
                && (!v2
                    || (self.map.enabled(pit, &self.io.switches)
                        && self
                            .map
                            .passes(self.map.nodes[pit as usize].filter, self.io)))
            {
                self.out.block_reset = true;
                // The ground probe has already discarded the descent.
                // A standing timeout, in contrast, starts at rest.
                self.p.velocity.z = mv.probe_velocity_z;
                self.teleport(*index);
            }
        } else {
            let carry = previous.filter(|b| {
                b.touching || b.side && now.wrapping_sub(b.since) <= self.cfg.rate.ticks(1.1)
            });
            self.io.block = Some(Block {
                id,
                since: carry.map_or(now, |b| b.since),
                touching: true,
                side: side_hit,
            });
        }
    }

    fn solid_contact(&mut self, use_pressed: bool) {
        let now = self.io.clock;
        let support = self.p.ground.map(|e| self.map.node_id(e)).unwrap_or(NONE);
        if self.map.stats.contact_panels != 0 {
            self.panels(support);
        }
        if self.map.stats.blocks != 0 {
            self.touch_blocks(support, now);
        }
        let pressed = if use_pressed { self.use_target() } else { NONE };
        self.attack();
        if let Some(Node {
            kind: Kind::Breakable { manual: true, .. },
            ..
        }) = self.map.nodes.get(pressed as usize)
        {
            self.break_panel(pressed);
        }
        if self.map.stats.rotating_doors != 0 {
            let impact = self.map.node_id(self.out.movement.impact.entity);
            let alternate = self.map.node_id(self.out.movement.step_contact);
            let hits = [impact, alternate, support];
            for (i, id) in hits.into_iter().chain([pressed]).enumerate() {
                if id == NONE || hits[..i].contains(&id) {
                    continue;
                }
                if let Some(Node {
                    kind: Kind::Mover(index),
                    ..
                }) = self.map.nodes.get(id as usize)
                    && self.map.enabled(id, &self.io.switches)
                    && let Some(h) = &self.map.platforms[*index as usize].hinge
                    && let Some(open) =
                        h.interact(id == pressed, i < hits.len(), self.opening(*index))
                {
                    self.motion(*index, open, Some(self.p.position));
                }
            }
        }
        self.press(support, interaction::TOUCH);
        if self.cfg.revision == SimRevision::V2 {
            self.press(
                self.map.node_id(self.out.movement.impact.entity),
                interaction::TOUCH,
            );
            self.press(
                self.map.node_id(self.out.movement.step_contact),
                interaction::TOUCH,
            );
        }
        self.press(pressed, interaction::USE);
    }

    fn finish(mut self, from: Vec3, use_pressed: bool, queries: &Queries<'_>) -> Step {
        let noclip = self.p.mode == MoveMode::Noclip;
        if noclip && self.cfg.revision == SimRevision::V1 {
            self.io.contacts.clear();
            self.io.block = None;
            return self.out;
        }
        if noclip && self.io.noclip_ignore_triggers {
            self.io.block = None;
            if !self.io.contacts.is_empty() {
                let old = std::mem::take(&mut self.io.contacts);
                for id in old {
                    self.fire(id, Event::End);
                }
                self.dispatch();
            }
            self.out.overflow = self.io.overflows != self.overflows;
            return self.out;
        }
        if noclip {
            self.io.block = None;
        } else {
            self.solid_contact(use_pressed);
        }
        let mut contacts = ArrayVec::<Contact, 32>::new();
        if !self.out.teleported {
            queries.contacts(
                from,
                self.p.position,
                self.cfg.body.hull(self.p.ducked),
                |hit| {
                    let id = self.map.node_id(hit.entity);
                    let Some(node) = self.map.nodes.get(id as usize) else {
                        return;
                    };
                    if !node.clients
                        || !self.map.enabled(id, &self.io.switches)
                        || !self.map.passes(node.filter, self.io)
                    {
                        return;
                    }
                    if let Some(old) = contacts.iter_mut().find(|c| c.entity == hit.entity) {
                        old.inside |= hit.inside;
                        old.fraction = old.fraction.min(hit.fraction);
                    } else if contacts.try_push(hit).is_err() {
                        self.io.overflow();
                    }
                },
            );
        }
        contacts.sort_unstable_by(|a, b| {
            a.fraction
                .total_cmp(&b.fraction)
                .then(a.entity.cmp(&b.entity))
        });
        let old = std::mem::take(&mut self.io.contacts);
        let mut push = Vec3::ZERO;
        for hit in contacts {
            let id = self.map.node_id(hit.entity);
            let node = self.map.nodes[id as usize];
            if !old.contains(&id) {
                self.fire(id, Event::Start);
            }
            // An exit sweep still crosses the brush. It ends the old
            // contact without renewing a continuous CTriggerPush touch.
            if hit.inside
                || !old.contains(&id)
                || self.cfg.revision == SimRevision::V1
                || !matches!(node.kind, Kind::Push { once: false, .. })
            {
                self.activate(id, node.kind, &mut push);
            }
            if hit.inside && !self.out.teleported {
                if self.io.contacts.try_push(id).is_err() {
                    self.io.overflow();
                }
            } else if !old.contains(&id) {
                self.fire(id, Event::End);
            }
            if self.out.teleported {
                break;
            }
        }
        for id in old {
            if !self.io.contacts.contains(&id) {
                self.fire(id, Event::End);
            }
        }
        self.dispatch();
        if noclip {
            if push != Vec3::ZERO {
                self.p.position += push * self.cfg.rate.dt();
            }
        } else {
            if push.z > 0. && self.p.grounded() {
                self.p.ground = None;
                self.p.position.z += 1.;
            }
            if self.cfg.revision == SimRevision::V1 {
                if push == Vec3::ZERO && self.p.base_velocity != Vec3::ZERO {
                    self.io.impulse += self.p.base_velocity;
                }
                self.p.base_velocity = push;
            } else if push != Vec3::ZERO {
                self.p.base_velocity = push;
                self.p.base_active = true;
            }
        }
        self.out.overflow = self.io.overflows != self.overflows;
        self.out
    }
}
