//! One publisher per worker. Only the UI owns timing and formatting.
//! Retiring a worker drops the corresponding view of these counters.
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::Instant;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Connecting,
    Downloading,
    Verifying,
    Building,
    Uploading,
    Joining,
}

#[derive(Default, Debug)]
pub struct LoadProgress {
    phase: AtomicU8,
    done_bytes: AtomicU64,
    total_bytes: AtomicU64,
    network_bytes: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub network_bytes: u64,
}

impl LoadProgress {
    pub(crate) fn begin(&self, total: u64) {
        self.done_bytes.store(0, Ordering::Relaxed);
        self.network_bytes.store(0, Ordering::Relaxed);
        self.total_bytes.store(total, Ordering::Release);
    }

    pub(crate) fn phase(&self, phase: Phase) {
        self.phase.store(phase as u8, Ordering::Release);
    }

    pub(crate) fn advance(&self, bytes: u64) {
        if self.phase.load(Ordering::Relaxed) == Phase::Downloading as u8 {
            self.network_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        self.done_bytes.fetch_add(bytes, Ordering::Release);
    }

    pub fn snapshot(&self) -> Progress {
        let phase = match self.phase.load(Ordering::Acquire) {
            1 => Phase::Downloading,
            2 => Phase::Verifying,
            3 => Phase::Building,
            4 => Phase::Uploading,
            5 => Phase::Joining,
            _ => Phase::Connecting,
        };
        let total_bytes = self.total_bytes.load(Ordering::Acquire);
        Progress {
            phase,
            total_bytes,
            done_bytes: self.done_bytes.load(Ordering::Acquire).min(total_bytes),
            network_bytes: self.network_bytes.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Default)]
pub struct Meter {
    pub value: Progress,
    pub mb_per_second: Option<f32>,
    sampled: Option<(Instant, u64)>,
}

impl Meter {
    pub fn update(&mut self, value: Progress, now: Instant) -> bool {
        let before = self.mb_per_second;
        if value.phase != Phase::Downloading {
            self.sampled = None;
            self.mb_per_second = None;
        } else {
            let (at, bytes) = *self.sampled.get_or_insert((now, value.network_bytes));
            let elapsed = now.saturating_duration_since(at).as_secs_f32();
            if elapsed >= 0.25 {
                let delta = value.network_bytes.saturating_sub(bytes);
                self.mb_per_second = Some(delta as f32 / 1e6 / elapsed);
                self.sampled = Some((now, value.network_bytes));
            }
        }
        let changed = self.value != value || before != self.mb_per_second;
        self.value = value;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn mixed_cache_and_network_use_distinct_counters_and_rate_windows() {
        let p = LoadProgress::default();
        p.begin(180_000_000);
        let mut m = Meter::default();
        let now = Instant::now();
        p.phase(Phase::Verifying);
        p.advance(50_000_000);
        assert!(m.update(p.snapshot(), now));
        assert_eq!(m.mb_per_second, None);
        p.phase(Phase::Downloading);
        m.update(p.snapshot(), now);
        for n in 1..=125 {
            p.advance(1_000_000);
            assert!(m.update(p.snapshot(), now + Duration::from_secs(n)));
            assert_eq!(m.mb_per_second, Some(1.));
        }
        p.phase(Phase::Verifying);
        p.advance(5_000_000);
        assert!(m.update(p.snapshot(), now + Duration::from_secs(126)));
        assert_eq!(m.mb_per_second, None);
        assert_eq!(m.value.done_bytes, m.value.total_bytes);
        assert_eq!(m.value.network_bytes, 125_000_000);
        assert!(!m.update(p.snapshot(), now + Duration::from_secs(130)));
    }
}
