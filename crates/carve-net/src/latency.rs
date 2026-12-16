//! High dynamic range latency bins, in ns. 128 subdivisions per power of
//! two, exact through 255 ns. Report the inclusive upper bound, never a
//! midpoint. The last bin is open and returns the recorded maximum.
use std::time::Duration;

pub struct Histogram {
    bins: Box<[u64]>,
    pub count: u64,
    pub max: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            bins: vec![0; 128 * 28].into_boxed_slice(),
            count: 0,
            max: 0,
        }
    }
}
impl Histogram {
    pub fn record(&mut self, time: Duration) {
        let n = time.as_nanos().min(u128::from(u64::MAX)) as u64;
        let shift = n.max(1).ilog2().saturating_sub(7);
        let i = (shift as usize * 128 + (n >> shift) as usize).min(self.bins.len() - 1);
        self.bins[i] += 1;
        self.count += 1;
        self.max = self.max.max(n);
    }
    pub fn merge(&mut self, rhs: &Self) {
        for (a, b) in self.bins.iter_mut().zip(&rhs.bins) {
            *a += b;
        }
        self.count += rhs.count;
        self.max = self.max.max(rhs.max);
    }
    pub fn occupied(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.bins
            .iter()
            .enumerate()
            .filter(|(_, n)| **n != 0)
            .map(|(i, &n)| {
                let shift = (i / 128).saturating_sub(1);
                let ceiling = if i + 1 == self.bins.len() {
                    self.max
                } else {
                    (((i - shift * 128 + 1) as u64) << shift) - 1
                };
                (ceiling.min(self.max), n)
            })
    }
    pub fn permille(&self, rank: u16) -> u64 {
        let mut wanted = (self.count * u64::from(rank.min(1000))).div_ceil(1000);
        for (bound, n) in self.occupied() {
            if n >= wanted {
                return bound;
            }
            wanted -= n;
        }
        self.max
    }
}

#[test]
fn upper_bounds_survive_merge_and_extreme_pauses() {
    let mut h = Histogram::default();
    for n in 0..=1024 {
        h.record(Duration::from_nanos(n));
    }
    let mut g = Histogram::default();
    g.record(Duration::from_secs(99));
    h.merge(&g);
    assert_eq!(h.count, 1026);
    assert!((512..=516).contains(&h.permille(500)));
    assert!((1024..1032).contains(&h.permille(999)));
    assert_eq!(h.permille(1000), 99_000_000_000);
    assert_eq!(h.occupied().map(|(_, n)| n).sum::<u64>(), h.count);
}
