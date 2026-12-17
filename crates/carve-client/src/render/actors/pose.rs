use super::Part;
use crate::game::Game;
use carve_bsp::collision::PLAYER_SOLID;
use carve_net::Avatar;
use carve_sim::Vec3;
use std::f32::consts::TAU;

#[derive(Default, Clone, Copy)]
pub(super) struct Gait {
    pub(super) last: Option<Avatar>,
    time: f64,
    velocity: Vec3,
    air: f32,
    phase: f32,
}

impl Gait {
    pub fn update(&mut self, p: Avatar, t: f64, game: &Game) {
        let dt = (t - self.time) as f32;
        let old = self.last.replace(p);
        self.time = t;
        if let Some(q) = old
            && p.cut == q.cut
            && p.position.distance_squared(q.position) < 512. * 512.
            && dt <= 0.2
        {
            if dt <= 0. {
                return;
            }
            let delta = p.position - q.position;
            self.velocity = self.velocity.lerp(delta / dt, 1. - (-dt * 20.).exp());
            let speed = self.velocity.truncate().length();
            self.phase = (self.phase + dt * TAU * (speed / 94.).min(3.) * (1. - self.air)) % TAU;
        } else {
            self.phase = 0.;
            self.velocity = Vec3::ZERO;
        }
        let trace = game.arena.map.collision.trace(
            p.position,
            p.position - Vec3::Z * 3.,
            game.physics.body.hull(p.ducked),
            PLAYER_SOLID,
        );
        let airborne = if trace.hit() && trace.normal.z >= 0.7 {
            0.
        } else {
            1.
        };
        self.air = if old.is_none() || dt >= 0.2 {
            airborne
        } else {
            self.air + (airborne - self.air) * (dt * 16.).min(1.)
        };
    }

    /// The replay carries the feet, stance and view. Fit a two-bone knee
    /// between the hip and the moving shoe. Derive stride from distance and
    /// keep the opposite arm forward. This pose never changes collision.
    pub fn emit(&self, out: &mut Vec<Part>, p: Avatar, height: f32, tint: Vec3, alpha: f32) {
        let scale = height / if p.ducked { 54. } else { 72. };
        let (sy, cy) = p.yaw.to_radians().sin_cos();
        let f = Vec3::new(cy, sy, 0.);
        let side = Vec3::new(-sy, cy, 0.);
        let z = Vec3::Z;
        let at = |point| p.position + point * scale;
        let mut limb = |a: Vec3, b: Vec3, r: [f32; 2], aspect: f32, c: Vec3| {
            out.push(Part::new(
                at(a),
                at(b),
                [r[0] * scale, r[1] * scale],
                side,
                aspect,
                c,
                alpha,
            ));
        };
        let suit = Vec3::new(0.018, 0.038, 0.068) + tint * 0.085;
        let pale = tint.lerp(Vec3::ONE, 0.63);
        let (s, c) = self.phase.sin_cos();
        let speed = self.velocity.truncate().length();
        let stride = (speed / 205.).clamp(0., 1.);
        let run = stride * (1. - self.air);
        let crouch = if p.ducked { 1. } else { 0. };
        let head = 72. - 18. * crouch;
        let low = 1.6 * run * c * c;
        let lean = 2. + stride * 2.7 + 4. * crouch;
        let hip = z * (35. - 16. * crouch - low) - f * (crouch * 3.0);
        let chest = z * (head - 16. - low) + f * (lean - 2.0 * crouch);
        let waist = hip.lerp(chest, 0.32);
        let neck = chest + z * 4.3;
        let gaze = -p.pitch.to_radians().sin();
        let chin = neck + f * 1.1;
        let skull = chin + z * 10.;
        limb(hip - z * 3.5, waist, [7.0, 6.1], 0.72, suit);
        limb(waist, chest, [6.1, 9.7], 0.59, tint);
        limb(chest, neck, [9.7, 3.8], 0.59, tint);
        limb(waist + z * 1., waist + z * 2.2, [6.7, 6.9], 0.61, pale);
        limb(chin - z * 1., chin + z * 2., [3.0, 4.7], 1., suit);
        limb(chin + z * 2., skull - z * 1., [4.75, 4.95], 1., pale);
        limb(skull - z * 1., skull + z * 1., [5., 3.0], 1., pale);
        let visor = chin + z * (5.2 + gaze * 1.5) + f * 0.9;
        limb(
            visor - z * 1.7,
            visor + z * 1.65,
            [4.96, 5.1],
            0.96,
            suit * 0.47,
        );
        limb(
            visor + f * 3.65 - z * 0.45,
            visor + f * 3.65 + z * 0.5,
            [3.55, 3.55],
            0.36,
            tint,
        );
        let horizontal = self.velocity.with_z(0.).normalize_or_zero();
        let move_dir = if speed < 0.5 { f } else { horizontal };
        for hand in [-1., 1.] {
            let outer = side * hand;
            let swing = hand * s * run;
            let step = hand * c * run;
            let lift = step.max(0.) * 9. + self.air * (6. - hand * 3.);
            let ankle = outer * 4.65
                + z * (3. + lift)
                + move_dir * (swing * 11.)
                + f * (hand * (self.air * 8. + crouch * 2.5));
            let socket = hip + outer * 4.;
            let axis = ankle - socket;
            let bend = axis.cross(f).cross(axis).normalize_or_zero();
            let knee = socket.lerp(ankle, 0.5)
                + bend * ((16.8 * 16.8 - 0.25 * axis.length_squared()).max(0.)).sqrt();
            limb(socket, knee, [4.55, 3.26], 1.02, suit);
            limb(knee + z * 1.3, ankle, [3.32, 2.1], 1.04, tint * 0.83);
            limb(
                ankle - f * 2.3,
                ankle + f * 7. - z * 0.5,
                [2.82, 2.24],
                1.,
                pale,
            );
            let arm = chest + outer * 8.6;
            let elbow = arm + outer * 3.2
                - z * (10. - self.air * 3.)
                - f * (2. + swing * 5. + hand * 2. * self.air);
            let wrist =
                elbow + f * (4. + 4.8 * stride - 4. * swing) - z * (8. - 7. * stride + 5. * swing);
            limb(arm + z, elbow, [3.55, 2.66], 1., tint);
            limb(elbow, wrist, [2.67, 1.96], 1., suit);
            limb(
                wrist + z * 0.9,
                wrist + f * 2.5 - z * 1.4,
                [2.2, 2.55],
                1.,
                pale,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_sim::Body;
    #[test]
    fn segments_remain_finite_during_stride_duck_and_air() {
        let mut parts = Vec::new();
        for body in [Body::Css, Body::Standard] {
            for ducked in [false, true] {
                for step in 0..96 {
                    let p = Avatar {
                        ducked,
                        grounded: false,
                        yaw: step as f32 * 15.,
                        pitch: if step % 2 == 0 { 89. } else { -89. },
                        position: Vec3::new(16000., -15500., 5600.),
                        ..Default::default()
                    };
                    let gait = Gait {
                        velocity: Vec3::new(-312., 0., step as f32 * 10.),
                        air: (step % 3) as f32 * 0.5,
                        phase: step as f32 * TAU / 32.,
                        ..Default::default()
                    };
                    let height = body.hull(ducked).max.z;
                    parts.clear();
                    gait.emit(&mut parts, p, height, Vec3::ONE, 0.9);
                    assert_eq!(parts.len(), 4 + 3 + 2 + 2 * (3 + 3)); // torso, head, visor, paired limbs
                    for part in &parts {
                        let [a, b] = [part.start, part.end].map(|v| Vec3::new(v[0], v[1], v[2]));
                        assert!(a.distance_squared(b) > 0.01);
                        for end in [a, b] {
                            let rel = end - p.position;
                            assert!(rel.is_finite() && rel.z >= 0. && rel.z < height + 0.01);
                        }
                    }
                }
            }
        }
    }
}
