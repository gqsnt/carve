use glam::{Mat4, Vec3, Vec4};

/// Angles use game conventions. FOV is horizontal on a 4:3 viewport and
/// widens at fixed vertical FOV on wider screens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    pub pitch: f32,
    pub yaw: f32,
    pub fov: f32,
    pub aspect: f32,
}

impl Camera {
    pub fn axes(self) -> (Vec3, Vec3, Vec3) {
        let (sp, cp) = self.pitch.to_radians().sin_cos();
        let (sy, cy) = self.yaw.to_radians().sin_cos();
        let front = Vec3::new(cp * cy, cp * sy, -sp);
        let right = Vec3::new(sy, -cy, 0.);
        (front, right, right.cross(front))
    }
    pub fn slope(self) -> f32 {
        0.75 * (0.5 * self.fov.clamp(30., 150.).to_radians()).tan()
    }
    pub fn matrix(self) -> Mat4 {
        let (front, right, up) = self.axes();
        // Direct Source-to-clip rows. Reverse depth with near=1 and no far clip.
        let row = |v: Vec3| v.extend(-v.dot(self.eye));
        let v = self.slope();
        Mat4::from_rows(
            row(right / (v * self.aspect)),
            row(up / v),
            Vec4::W,
            row(front),
        )
    }

    /// The two view axes may each rotate up to 0.07 radians and the eye
    /// may move 48 units between visibility rebuilds. Expand the frustum
    /// by that full margin to avoid popping at a frame's edge.
    pub(super) fn planes(self) -> [Vec3; 4] {
        let (front, right, up) = self.axes();
        let v = self.slope();
        let h = v * self.aspect;
        let edge = |s: f32, a: Vec3| {
            let (sin, cos) = (s.atan() + 0.14).sin_cos();
            front * sin + a * cos
        };
        [edge(h, right), edge(h, -right), edge(v, up), edge(v, -up)]
    }
    pub(super) fn similar(self, other: Self) -> bool {
        self.aspect == other.aspect
            && self.fov == other.fov
            && self.eye.distance_squared(other.eye) < 48. * 48.
            && ((self.yaw - other.yaw + 180.).rem_euclid(360.) - 180.).abs() < 4.
            && (self.pitch - other.pitch).abs() < 4.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_vertical_fov_is_independent_of_aspect() {
        for fov in [60., 90., 110.] {
            let half_y = 0.75 * (f64::from(fov).to_radians() / 2.).tan();
            for aspect in [1., 4. / 3., 16. / 10., 16. / 9., 21. / 9., 32. / 9.] {
                let c = Camera {
                    eye: Vec3::ZERO,
                    pitch: 0.,
                    yaw: 0.,
                    fov,
                    aspect,
                };
                let m = c.matrix();
                let edge = m.project_point3(Vec3::new(1., -aspect * half_y as f32, half_y as f32));
                assert!(edge.abs_diff_eq(Vec3::ONE, 0.000001));
                if fov == 90. {
                    assert!((2. * c.slope().atan().to_degrees() - 73.739_79).abs() < 0.00001);
                    if aspect == 16. / 9. {
                        assert!(
                            (2. * (c.slope() * aspect).atan().to_degrees() - 106.260_21).abs()
                                < 0.00001
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn projection_has_correct_axes_and_infinite_depth() {
        let c = Camera {
            eye: Vec3::new(-144., 32., -19.),
            pitch: 0.,
            yaw: 0.,
            fov: 90.,
            aspect: 4. / 3.,
        };
        let m = c.matrix();
        assert_eq!(c.axes(), (Vec3::X, -Vec3::Y, Vec3::Z));
        let p = m.project_point3(c.eye + Vec3::new(4., -4., 3.));
        assert!(p.abs_diff_eq(Vec3::new(1., 1., 0.25), 0.00001));
        let far = m.project_point3(c.eye + 1e6 * Vec3::X);
        assert!(far.z > 0. && far.z < 1e-5);
        let c = Camera {
            yaw: 90.,
            pitch: 90.,
            ..c
        };
        assert!(c.matrix().is_finite());
        assert!(c.axes().0.abs_diff_eq(-Vec3::Z, 0.00001));
    }
}
