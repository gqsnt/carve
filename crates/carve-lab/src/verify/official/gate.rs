//! Two simultaneous comparisons of the same seven fields of every packet.
//! Neither counter can influence the integrator or the finish-time check.
use super::{NetworkPlayer, Player};
use anyhow::{Result, bail, ensure};

const BIN: f32 = 1. / 32.;
const MAX_SPEED_ERROR: f32 = BIN / 8.;

fn ulp(v: f32) -> f32 {
    v.abs().next_up() - v.abs()
}

#[derive(Default)]
struct Counts {
    fields: usize,
    failed: [usize; 3],
    first: Option<(u32, &'static str, f32, f32)>,
}
impl Counts {
    fn sample(&mut self, n: u32, field: &'static str, group: usize, error: f32, limit: f32) {
        self.fields += 1;
        if error > limit {
            self.failed[group] += 1;
            self.first.get_or_insert((n, field, error, limit));
        }
    }

    fn misses(&self) -> usize {
        self.failed.iter().sum()
    }
    fn check(&self) -> Result<()> {
        ensure!(self.fields > 0, "missing trajectory observations");
        if let Some((n, field, error, tol)) = self.first {
            bail!(
                "trajectory mismatch at command {n} field {field}, error {error} > {tol} ({} of {} fields)",
                self.misses(),
                self.fields
            );
        }
        Ok(())
    }
    fn print(&self, name: &str) {
        let [pos, vel, eye] = self.failed;
        println!(
            "{name} fields={} failed={} gate={} misses(pos/vel/eye)={pos}/{vel}/{eye} first={:?}",
            self.fields,
            self.misses(),
            if self.check().is_ok() { "PASS" } else { "FAIL" },
            self.first
        );
    }
}

pub(super) struct PathGate {
    strict: Counts,
    bounded: Counts,
    position: [f32; 3],
    speed: f32,
}
impl PathGate {
    pub(super) fn new(seed: NetworkPlayer) -> Result<Self> {
        ensure!(
            seed.precision.iter().all(|q| (0.0..=1.0).contains(q)),
            "invalid seed precision"
        );
        let q = seed.precision;
        Ok(Self {
            strict: Counts::default(),
            bounded: Counts::default(),
            position: [q[0], q[1], q[2]].map(|x| x.min(BIN)),
            speed: q[3].max(q[4]).max(q[5]).min(MAX_SPEED_ERROR),
        })
    }

    /// Charge at most two binary32 rounding steps per command at the scale
    /// of the vector being rotated, including commands without a packet.
    /// Integrate that uncertainty into origin plus two coordinate roundings.
    /// Hard ceilings, independent of recording length: one Source coordinate
    /// bin, and one eighth of a unit bin per second (one bin in 8 seconds).
    /// The budgets never grow in response to a measured residual.
    pub(super) fn advance(&mut self, before: &Player, p: &Player, dt: f32) {
        let scale = before.velocity.abs().max(p.velocity.abs()).max_element();
        self.speed = (self.speed + 2. * ulp(scale)).min(MAX_SPEED_ERROR);
        for (i, budget) in self.position.iter_mut().enumerate() {
            if before.position[i] != p.position[i] || self.speed > f32::MIN_POSITIVE {
                let x = before.position[i].abs().max(p.position[i].abs());
                *budget = (*budget + dt * self.speed + 2. * ulp(x)).min(BIN);
            }
        }
    }

    pub(super) fn observe(&mut self, n: u32, p: &Player, s: NetworkPlayer) -> Result<()> {
        let fields = ["x", "y", "z", "vx", "vy", "vz", "eye"];
        let a = p
            .position
            .to_array()
            .into_iter()
            .chain(p.velocity.to_array())
            .chain([p.eye_height]);
        let b = s
            .origin
            .to_array()
            .into_iter()
            .chain(s.velocity.to_array())
            .chain([s.eye_height]);
        for (i, ((field, q), (actual, want))) in fields
            .into_iter()
            .zip(s.precision)
            .zip(a.zip(b))
            .enumerate()
        {
            // The original test: one wire bin plus a decoding ULP. Never
            // accumulate duplicate packets or relax view-height precision.
            let wire = q + ulp(want);
            ensure!(
                wire.is_finite() && (0.0..=1.0).contains(&q) && actual.is_finite(),
                "invalid {field} precision at {n}"
            );
            let budget = match i {
                0..=2 => self.position[i],
                3..=5 => self.speed,
                _ => 0.,
            };
            let error = (actual - want).abs();
            self.strict.sample(n, field, i / 3, error, wire);
            self.bounded
                .sample(n, field, i / 3, error, q.max(budget) + ulp(want));
        }
        Ok(())
    }

    pub(super) fn print(&self) {
        self.strict.print("strict-wire");
        self.bounded.print("bounded trajectory");
    }
    pub(super) fn check(&self, strict: bool) -> Result<()> {
        if strict {
            self.strict.check()
        } else {
            self.bounded.check()
        }
    }

    #[cfg(test)]
    pub(super) fn failures(&self) -> (usize, usize) {
        (self.strict.misses(), self.bounded.misses())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_sim::Vec3;

    #[test]
    fn rounding_is_bounded_even_on_long_paths_and_stalls() -> Result<()> {
        let p = Player {
            velocity: Vec3::Y * 250.,
            ..Default::default()
        };
        let s = NetworkPlayer {
            origin: p.position,
            velocity: p.velocity,
            eye_height: p.eye_height,
            ..Default::default()
        };
        let mut path = PathGate::new(s)?;
        assert!(path.check(false).is_err());
        let mut rounded = s;
        rounded.velocity.y = s.velocity.y.next_up().next_up();
        path.advance(&p, &p, 0.01);
        path.observe(1, &p, rounded)?;
        assert_eq!(path.failures(), (1, 0));
        assert!(path.check(true).is_err());
        path.check(false)?;
        for _ in 0..40_000 {
            path.advance(&p, &p, 0.01);
        }
        let mut bad = s;
        bad.origin.x += 1. / 16.;
        bad.velocity.y += 1. / 128.;
        bad.eye_height += 0.0001;
        path.observe(40_001, &p, bad)?;
        assert_eq!(path.failures(), (4, 3));
        assert!(path.check(false).is_err());
        path.observe(40_002, &p, s)?;
        assert!(path.check(false).is_err());
        Ok(())
    }

    #[test]
    fn quantized_seed_is_capped_and_nonfinite_observations_are_rejected() -> Result<()> {
        let mut s = NetworkPlayer {
            precision: [BIN; 7],
            ..Default::default()
        };
        let p = Player {
            position: Vec3::Z * BIN,
            eye_height: s.eye_height,
            ..Default::default()
        };
        let mut path = PathGate::new(s)?;
        s.precision = [0.; 7];
        path.observe(1, &p, s)?;
        assert_eq!(path.failures(), (1, 0));
        path.check(false)?;
        s.origin.z = f32::NAN;
        assert!(path.observe(2, &p, s).is_err());
        s.precision[0] = f32::INFINITY;
        assert!(PathGate::new(s).is_err());
        Ok(())
    }
}
