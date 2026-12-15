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
        self.slide(Some((target, first)));
        let low = self.p.position;
        let low_vel = self.p.velocity;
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
        } else {
            self.p.velocity.z = low_vel.z;
        }
        self.out.step_height += (self.p.position.z - from.z).max(0.);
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
        for bump in 0..if fix { 8 } else { 4 } {
            if self.p.velocity.length_squared() == 0. {
                break;
            }
            let origin = self.p.position;
            let target = origin + self.p.velocity * remaining;
            let mut hit = if let Some((dest, tr)) = first
                && dest == target
            {
                tr
            } else {
                self.trace(origin, target)
            };
            if self.cfg.ramp_fix
                && hit.fraction < 1.
                && !hit.start_solid
                && (fix || hit.displacement)
            {
                self.refine_normal(origin, target, &mut hit);
            }
            let stuck = hit.fraction == 1. && self.trace(hit.end, hit.end).hit();
            if fix
                && (stuck || (bump > 0 && (hit.start_solid || hit.fraction <= f32::EPSILON)))
                && let Some((pos, n)) = self.recover_plane(origin, target, &planes[..count], bump)
            {
                self.p.position = pos;
                self.p.velocity = clip_velocity(self.p.velocity, n, 1.);
                original = self.p.velocity;
                self.out.ramp_retries += 1;
                count = 0;
                continue;
            }
            if hit.all_solid || stuck {
                self.p.velocity = Vec3::ZERO;
                self.out.blocked = true;
                return;
            }
            if hit.fraction > 0. {
                moved = true;
                self.p.position = hit.end;
                original = self.p.velocity;
                count = 0;
            }
            if hit.fraction == 1. {
                break;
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
                self.p.velocity = clip_velocity(original, hit.normal, 1.);
                original = self.p.velocity;
                continue;
            }
            let mut found = false;
            for (i, &n) in planes[..count].iter().enumerate() {
                self.p.velocity = clip_velocity(original, n, 1.);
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
                let (crease, _) = normalize(planes[0].cross(planes[1]));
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

    fn recover_plane(
        &self,
        from: Vec3,
        to: Vec3,
        prior: &[Vec3],
        bump: usize,
    ) -> Option<(Vec3, Vec3)> {
        let amount = 0.2 * (bump + 1) as f32;
        let mut plane = prior.last().copied().unwrap_or_default();
        if plane == Vec3::ZERO {
            for x in [-1., 0., 1.] {
                for y in [-1., 0., 1.] {
                    for z in [-1., 0., 1.] {
                        let shift = Vec3::new(x, y, z) * amount;
                        let probe = self.trace(from + shift, to + shift);
                        if !probe.start_solid && probe.fraction > 0. && probe.fraction < 1. {
                            plane += probe.normal;
                        }
                    }
                }
            }
        }
        let n = plane.try_normalize()?;
        let pos = from + n * amount;
        (!self.trace(pos, pos).hit()).then_some((pos, n))
    }
}
