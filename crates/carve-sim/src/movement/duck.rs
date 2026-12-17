use super::*;

impl<W: TraceWorld> Movement<'_, W> {
    pub(super) fn duck(&mut self) {
        let air = !self.p.grounded();
        let held = self.cmd.held(DUCK);
        let previous = self.p.old_buttons & DUCK != 0;
        let css = self.cfg.body == crate::Body::Css;
        let slow = if css {
            held || self.p.ducking || self.p.ducked
        } else {
            self.p.ducked && !air
        };
        if slow {
            let crop = if css { 0.34 } else { 1.0 / 3.0 };
            self.cmd.forward *= crop;
            self.cmd.side *= crop;
            self.cmd.up *= crop;
        }
        if held {
            if !previous && !self.p.ducked {
                self.p.duck_ms = 1000.;
                self.p.ducking = true;
            }
            if self.p.ducking {
                let t = (1000. - self.p.duck_ms).max(0.) * 0.001;
                if f64::from(t) > 0.4 || self.p.ducked || air {
                    if !self.p.ducked {
                        self.finish_duck(air);
                    }
                } else {
                    self.eye_offset((f64::from(t) / 0.4) as f32);
                }
            }
        } else if self.p.ducked || self.p.ducking {
            if !(self.allow_auto || air || self.p.ducking) {
                return;
            }
            if previous {
                self.p.duck_ms = if self.p.ducked {
                    1000.
                } else {
                    800. + (1000. - self.p.duck_ms) / 400. * 200.
                };
            }
            let target = if air {
                self.p.position - Vec3::Z * self.cfg.body.duck_offset()
            } else {
                self.p.position
            };
            let stand = self.world.trace(
                self.p.position,
                target,
                self.cfg.body.hull(false),
                PLAYER_SOLID,
            );
            if stand.start_solid || stand.fraction != 1. {
                // CS:S only rewinds the timer. A floor that still blocks
                // the downward hull expansion after takeoff must preserve
                // a partially raised view until the player clears it.
                if css && self.cfg.revision == crate::SimRevision::V2 {
                    self.p.duck_ms = 1000.;
                } else if self.p.duck_ms != 1000. {
                    self.p.ducked = true;
                    self.p.ducking = false;
                    self.p.eye_height = self.cfg.body.duck_eye();
                    self.p.duck_ms = 1000.;
                }
                return;
            }
            let t = (1000. - self.p.duck_ms).max(0.) * 0.001;
            if f64::from(t) > 0.2 || air {
                self.p.position = target;
                self.p.ducked = false;
                self.p.ducking = false;
                self.p.duck_ms = 0.;
                self.p.eye_height = 64.;
                self.categorize();
            } else {
                self.eye_offset((1. - f64::from(t) / 0.2) as f32);
                self.p.ducking = true;
            }
        } else if (self.p.eye_height - 64.).abs() > 0.1 {
            self.p.eye_height = 64.;
        }
    }

    fn eye_offset(&mut self, t: f32) {
        let square = t * t;
        let f = 3. * square - 2. * square * t;
        self.p.eye_height = self.cfg.body.duck_eye() * f + 64. * (1. - f);
    }

    fn finish_duck(&mut self, air: bool) {
        self.p.ducked = true;
        self.p.ducking = false;
        self.p.eye_height = self.cfg.body.duck_eye();
        if air {
            self.p.position.z += self.cfg.body.duck_offset();
        }
        let start = self.p.position;
        if self.trace(start, start).start_solid {
            for z in 1..=36 {
                let point = start + Vec3::Z * z as f32;
                if !self.trace(point, point).start_solid {
                    self.p.position = point;
                    break;
                }
            }
        }
        self.categorize();
    }
}
