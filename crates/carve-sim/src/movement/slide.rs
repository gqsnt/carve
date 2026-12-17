use super::*;

impl<W: TraceWorld> Movement<'_, W> {
    pub(super) fn slide_with_base(&mut self) {
        self.p.velocity += self.p.base_velocity;
        self.slide(None);
        self.p.velocity -= self.p.base_velocity;
    }

    pub(super) fn step_move(&mut self, target: Vec3, first: Trace) {
        let from = self.p.position;
        let velocity = self.p.velocity;
        let initial_impact = self.out.impact;
        let initial_ramp = self.out.ramp_touch;
        self.slide(Some((target, first)));
        if !self.allow_auto {
            return;
        }
        let low = self.p.position;
        let low_vel = self.p.velocity;
        let low_ramp = std::mem::replace(&mut self.out.ramp_touch, initial_ramp);
        let low_impact = std::mem::replace(&mut self.out.impact, initial_impact);
        self.p.position = from;
        self.p.velocity = velocity;
        let lift = Vec3::Z * (self.cfg.step_size + EPSILON);
        let up = self.trace(from, from + lift);
        if !up.start_solid && !up.all_solid {
            self.p.position = up.end;
        }
        self.slide(None);
        let down = self.trace(self.p.position, self.p.position - lift);
        if !down.start_solid && !down.all_solid {
            self.p.position = down.end;
        }
        let distance = |v: Vec3| (v - from).truncate().length_squared();
        if down.normal.z < 0.7 || distance(low) > distance(self.p.position) {
            self.p.position = low;
            self.p.velocity = low_vel;
            self.out.step_contact = self.out.impact.entity;
            self.out.impact = low_impact;
            self.out.ramp_touch = low_ramp;
        } else {
            self.out.step_contact = low_impact.entity;
            self.p.velocity.z = low_vel.z;
        }
        self.out.step_height += (self.p.position.z - from.z).max(0.);
    }

    // The local CS:S clips have exactly 1/32 unit/s outward velocity in
    // the contact normal after clipping, before the final half-gravity.
    fn clip(&self, input: Vec3, normal: Vec3) -> Vec3 {
        if self.response == SlideRule::Shared {
            return clip_velocity(input, normal, 1.);
        }
        input - normal * (input.dot(normal) - EPSILON)
    }

    /// TryPlayerMove. A new plane invalidates the previous direction only
    /// until progress is made. Two conflicting planes leave one crease.
    pub(super) fn slide(&mut self, first: Option<(Vec3, Trace)>) {
        let mut planes = [Vec3::ZERO; 5];
        let mut count = 0;
        let primal = self.p.velocity;
        let mut original = primal;
        let mut remaining = self.dt;
        let mut moved = false;
        let fix = self.cfg.ramp_fix && !self.p.grounded() && self.p.mode == MoveMode::Walk;
        let mut fixed = self.p.position;
        let mut previous = Vec3::ZERO;
        let mut retry: Option<Trace> = None;
        let mut searched = None;
        for bump in 0..if fix { 8 } else { 4 } {
            if self.p.velocity.length_squared() == 0. {
                break;
            }
            let mut forced = None;
            if let Some(bad) = retry.take() {
                let Some(n) = searched.take().or_else(|| {
                    std::iter::once(bad.normal)
                        .chain(planes[..count].iter().rev().copied())
                        .find(|&n| n.abs().max_element() > f32::EPSILON && n != previous)
                }) else {
                    if !(-6.25..=0.).contains(&self.p.velocity.z) {
                        searched = self.probe_ramp(
                            fixed,
                            fixed + self.p.velocity * remaining,
                            previous,
                            bump,
                        );
                        if searched.is_some() {
                            retry = Some(bad);
                        }
                    }
                    continue;
                };
                self.p.velocity = self.clip(self.p.velocity, n);
                original = self.p.velocity;
                previous = n;
                fixed += n * 0.2;
                forced = Some(n);
            }
            let origin = if forced.is_some() {
                fixed
            } else {
                self.p.position
            };
            let target = fixed + self.p.velocity * remaining;
            let mut hit = if let Some((dest, tr)) = first
                && dest == target
            {
                tr
            } else {
                self.trace(origin, target)
            };
            if let Some(n) = forced {
                hit.normal = n;
            } else if self.cfg.ramp_fix
                && hit.fraction < 1.
                && !hit.start_solid
                && (fix || hit.displacement)
            {
                self.refine_normal(origin, target, &mut hit);
            }
            let stuck =
                (hit.fraction == 1. || (fix && bump > 0)) && self.trace(hit.end, hit.end).hit();
            if fix && (stuck || (bump > 0 && (hit.start_solid || hit.fraction <= f32::EPSILON))) {
                retry = Some(hit);
                self.out.ramp_retries += 1;
                continue;
            }
            if hit.all_solid || stuck {
                self.p.velocity = Vec3::ZERO;
                self.out.blocked = true;
                return;
            }
            if hit.fraction > 0. {
                moved = true;
                // Some recordings show two contact margins on airborne
                // brush impacts. Apply the extra one *after* the trace,
                // preserving time left and velocity at a grazing contact.
                if self.cfg.contact_offset
                    && self.cfg.revision == crate::SimRevision::V2
                    && self.response == SlideRule::Css
                    && self.p.mode == MoveMode::Walk
                    && !self.p.grounded()
                    && hit.fraction < 1.
                    && (hit.entity == 0 || !self.world.block(hit.entity))
                    && !hit.displacement
                {
                    let lifted = hit.end + hit.normal * EPSILON;
                    if !self.trace(hit.end, lifted).hit() {
                        hit.end = lifted;
                    }
                }
                fixed = hit.end;
                self.p.position = hit.end;
                original = self.p.velocity;
                count = 0;
            }
            if hit.fraction == 1. {
                break;
            }
            self.out.ramp_touch |= hit.normal.z > 0. && hit.normal.z < 0.7;
            if hit.entity != 0 && self.out.impact.entity == 0 {
                self.out.impact = Impact {
                    entity: hit.entity,
                    speed_sq: self.p.velocity.length_squared(),
                    normal: hit.normal,
                };
            }
            self.out.blocked = true;
            remaining -= remaining * hit.fraction;
            if count == planes.len() {
                self.p.velocity = Vec3::ZERO;
                break;
            }
            planes[count] = hit.normal;
            count += 1;
            if count == 1 && !self.p.grounded() && self.p.mode == MoveMode::Walk {
                let v2 = self.cfg.revision == crate::SimRevision::V2;
                let block = v2 && hit.entity != 0 && self.world.block(hit.entity);
                // RNGFix stops an uphill landing at contact before clipping
                // would convert horizontal speed into an unintended launch.
                // The recorded gap above the contact is 0.1 vertical units
                // on both world inclines and standable slanted doors.
                if v2
                    && self.cfg.jump_align
                    && self.cfg.ramp_fix
                    && hit.normal.z < 1.
                    && hit.normal.z > std::f32::consts::FRAC_1_SQRT_2
                    && original.z <= 140.
                    && self.p.water_level < 2
                    && bump == 0
                    && hit.normal.truncate().dot(original.truncate()) < 0.
                    && clip_velocity(original, hit.normal, 1.)
                        .truncate()
                        .length_squared()
                        <= original.truncate().length_squared()
                {
                    let raised = hit.end + Vec3::Z * 0.1;
                    if !self.trace(hit.end, raised).hit() {
                        self.p.position = raised;
                    }
                    return;
                }
                // VPhysics clips inward velocity without the BSP ramp
                // separation bias on angled and glancing side impacts.
                self.p.velocity = if block && hit.normal.z < 1. {
                    clip_velocity(original, hit.normal, 1.)
                } else {
                    self.clip(original, hit.normal)
                };
                original = self.p.velocity;
                continue;
            }
            let mut found = false;
            for (i, &n) in planes[..count].iter().enumerate() {
                self.p.velocity = self.clip(original, n);
                if planes[..count]
                    .iter()
                    .enumerate()
                    .all(|(j, &p)| i == j || self.p.velocity.dot(p) >= 0.)
                {
                    found = true;
                    break;
                }
            }
            if !found {
                if count != 2 {
                    self.p.velocity = Vec3::ZERO;
                    break;
                }
                if fix && (planes[0] - planes[1]).abs().max_element() <= f32::EPSILON {
                    let free = original + planes[0] * 20.;
                    self.p.velocity.x = free.x;
                    self.p.velocity.y = free.y;
                    break;
                }
                #[cfg(test)]
                {
                    self.out.crease = true;
                }
                let (crease, _) = self.cfg.normalize(planes[0].cross(planes[1]));
                self.p.velocity = crease * crease.dot(self.p.velocity);
            }
            if self.p.velocity.dot(primal) <= 0. {
                self.p.velocity = Vec3::ZERO;
                break;
            }
        }
        if !moved {
            self.p.velocity = Vec3::ZERO;
        }
    }

    // MomSurfFix probes for an actual sloped face just behind an axial
    // bevel or a displacement edge. Keep the original time of impact.
    fn refine_normal(&mut self, origin: Vec3, target: Vec3, hit: &mut Trace) {
        let disp = hit.displacement;
        let suspect = |n: Vec3| {
            if disp {
                n.abs().min_element() == 0.
            } else {
                n.abs().max_element() == 1.
            }
        };
        if !suspect(hit.normal) {
            return;
        }
        let delta = target - origin;
        let len = delta.length();
        if len < f32::EPSILON {
            return;
        }
        let (shrink, extra) = if disp { (0.05, 32.) } else { (0.1, 4.) };
        let end = origin + delta / len * (len + extra);
        let probe = self.world.trace(
            origin,
            end,
            self.cfg
                .body
                .hull(self.p.ducked)
                .expand(Vec3::splat(-shrink)),
            PLAYER_SOLID,
        );
        if probe.fraction >= 1. || probe.start_solid || suspect(probe.normal) {
            return;
        }
        let distance = probe.fraction * (len + extra) - hit.fraction * len;
        let touching = if disp {
            let shift = (hit.end - probe.end).dot(probe.normal) + EPSILON
                - shrink * probe.normal.abs().element_sum();
            probe.displacement && shift.abs() <= 0.1
        } else {
            (0.0..=extra).contains(&distance)
        };
        if touching {
            hit.normal = probe.normal;
            self.out.ramp_retries += 1;
        }
    }

    // Last resort when neither the failed trace nor the current contact
    // planes can supply a new normal. Vary both ends and the hull together.
    fn probe_ramp(&self, from: Vec3, to: Vec3, mut normal: Vec3, bump: usize) -> Option<Vec3> {
        let amount = 0.4 * bump as f32;
        let hull = self.cfg.body.hull(self.p.ducked);
        let mut found = false;
        for x in [-amount, 0., amount] {
            for y in [-amount, 0., amount] {
                for z in [-amount, 0., amount] {
                    let shift = Vec3::new(x, y, z);
                    let half = shift * 0.5;
                    let varied = Bounds::new(
                        hull.min - half.min(half * 0.5),
                        hull.max + half.max(half * 0.5),
                    );
                    let probe = self
                        .world
                        .trace(from + shift, to - shift, varied, PLAYER_SOLID);
                    if !probe.start_solid && probe.fraction > 0. && probe.fraction < 1. {
                        normal += probe.normal;
                        found = true;
                    }
                }
            }
        }
        if found { normal.try_normalize() } else { None }
    }
}
