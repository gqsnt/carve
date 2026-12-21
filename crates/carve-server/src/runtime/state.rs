use super::*;
use carve_sim::Hash;
use sha2::{Digest, Sha256};

pub const GRACE: Duration = Duration::from_secs(120);
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    pub capacity: usize,
    pub max_worlds: usize,
    #[serde(alias = "featured_seconds")]
    pub rotation_seconds: u32,
    pub ruleset: Option<Ruleset>,
    pub allow_dynamic_channels: bool,
    pub metrics_file: Option<std::path::PathBuf>,
    pub metrics_interval_seconds: u32,
    pub landing: Option<String>,
    pub gravity: Gravity,
    pub channels: Vec<Spec>,
    pub tail_reserve: usize,
    /// Dedicated 1-player rooms, separate from public heads and rotation tails.
    /// Each occupied room can prewarm one replacement during a map switch.
    pub solo_reserve: usize,
    pub arena_cache_mb: usize,
    pub overtime_seconds: u32,
    pub countdown_seconds: u32,
    pub afk_seconds: u32,
    /// Consecutive over-budget ticks before a lazy destination drains.
    pub overrun_limit: u32,
    pub bytes_per_second: u32,
    pub min_version: u8,
    pub key_file: std::path::PathBuf,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            capacity: 500,
            max_worlds: 6,
            rotation_seconds: 1800,
            ruleset: None,
            allow_dynamic_channels: false,
            metrics_file: None,
            metrics_interval_seconds: 5,
            landing: None,
            gravity: Gravity::Landing,
            channels: vec![],
            tail_reserve: 1,
            solo_reserve: 0,
            arena_cache_mb: 256,
            overtime_seconds: 3600,
            countdown_seconds: 15,
            afk_seconds: 300,
            overrun_limit: 30,
            bytes_per_second: 65536,
            min_version: carve_net::VERSION,
            key_file: "carve-hub.seed".into(),
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=3600).contains(&self.metrics_interval_seconds),
            "invalid metrics interval"
        );
        ensure!(
            (1..=carve_net::MAX_RUNNERS).contains(&self.capacity),
            "Hub capacity must be 1..512"
        );
        ensure!(
            (2..=world::WORLDS).contains(&self.max_worlds),
            "max_worlds must be 2..32"
        );
        ensure!(
            (2..=u32::from(u16::MAX)).contains(&self.rotation_seconds)
                && self.countdown_seconds < self.rotation_seconds
                && self.countdown_seconds > 0
                && self.afk_seconds >= 10
                && (1..=3600).contains(&self.overrun_limit),
            "invalid world lifetime"
        );
        ensure!(
            (8192..=1024 * 1024).contains(&self.bytes_per_second),
            "invalid bandwidth"
        );
        ensure!(
            (carve_net::MIN_SUPPORTED..=carve_net::VERSION).contains(&self.min_version),
            "set min_version to CRV20 (20)"
        );
        ensure!(
            (120..=u32::from(u16::MAX)).contains(&self.overtime_seconds)
                && self.arena_cache_mb <= 16384,
            "invalid Hub resource limits"
        );
        ensure!(
            self.solo_reserve <= (world::WORLDS - self.max_worlds) / 2,
            "max_worlds plus two worlds per Solo Room must fit within 32"
        );
        ensure!(
            self.solo_reserve == 0 || self.ruleset.is_some(),
            "Solo Rooms require hub.ruleset"
        );
        self.specs()?;
        Ok(())
    }
    pub fn countdown(&self) -> Duration {
        seconds(self.countdown_seconds)
    }
}
pub(super) fn seconds(n: u32) -> Duration {
    Duration::from_secs(u64::from(n))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct WorldId {
    pub hub: Hash,
    pub map: Hash,
    pub supplement: Hash,
    pub course: Hash,
    pub physics: Hash,
    pub generation: u32,
}
impl WorldId {
    pub fn of(server: &World, hub: Hash) -> Result<Self> {
        let content = server.arena.map.collision.content;
        let profile = server.host.physics();
        let courses = server.host.courses();
        courses.track(0).context("no main track")?;
        let mut h = Sha256::new();
        h.update(profile.sim_version().name());
        h.update(profile.bytes());
        Ok(Self {
            hub,
            map: content.map_sha256,
            supplement: content.supplement_sha256,
            course: courses.layout_digest(),
            physics: h.finalize().into(),
            generation: server.world_epoch,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lifecycle {
    Preparing,
    Active {
        lease: Instant,
    },
    Overtime {
        since: Instant,
    },
    /// The empty-world grace window restarts on a later departure.
    /// The original detachment clock (start lock and safety cap) does not.
    Draining {
        since: Instant,
        empty_since: Instant,
    },
    Despawned,
}
impl Lifecycle {
    pub fn active(self) -> bool {
        matches!(self, Self::Active { .. })
    }
    pub fn is_overtime(self) -> bool {
        matches!(self, Self::Overtime { .. })
    }
    pub fn is_draining(self) -> bool {
        matches!(self, Self::Draining { .. })
    }
    pub fn detached_since(self) -> Option<Instant> {
        match self {
            Self::Overtime { since } | Self::Draining { since, .. } => Some(since),
            _ => None,
        }
    }
    /// An empty lazy head or an already empty world at detachment.
    pub fn draining(now: Instant) -> Self {
        Self::Draining {
            since: now,
            empty_since: now,
        }
    }
    /// An explicit rotation may end a lease early. Resuming, or detaching
    /// again during an evacuation, must preserve the first deadline.
    pub fn enter_overtime(&mut self, now: Instant) -> Result<()> {
        ensure!(
            self.active() || self.detached_since().is_some(),
            "cannot detach an unserved world"
        );
        *self = Self::Overtime {
            since: self.detached_since().unwrap_or(now),
        };
        Ok(())
    }
    pub fn directory(self) -> DirectoryState {
        match self {
            Self::Active { .. } => DirectoryState::Active,
            Self::Overtime { .. } => DirectoryState::Overtime,
            Self::Draining { .. } => DirectoryState::Draining,
            Self::Preparing => DirectoryState::Preparing,
            Self::Despawned => DirectoryState::Dormant,
        }
    }
    pub fn promote(&mut self, now: Instant, config: &Config) -> Result<()> {
        ensure!(
            !matches!(self, Self::Despawned),
            "cannot promote expired world"
        );
        *self = Self::Active {
            lease: now + seconds(config.rotation_seconds),
        };
        Ok(())
    }
    // Only detached worlds and idle lazy heads age here. A loader or a
    // pending transfer can hold an empty reservation past the grace window.
    pub(super) fn advance(&mut self, now: Instant, occupied: bool, protected: bool) -> Result<()> {
        if matches!(*self, Self::Active { lease } if now >= lease)
            || (occupied && self.is_draining())
        {
            self.enter_overtime(now)?;
        }
        match *self {
            Self::Overtime { since } if !occupied => {
                *self = Self::Draining {
                    since,
                    empty_since: now,
                };
            }
            Self::Draining { empty_since, .. }
                if !protected && now.saturating_duration_since(empty_since) >= GRACE =>
            {
                *self = Self::Despawned;
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Slot {
    Head(u16),
    Tail,
    Solo(super::solo::Room),
}

/// Deliberately non-cloneable. Moves from queue to loader to live realm
/// to the retiring task. Ownership is released only after the join.
pub(super) struct WorldReservation {
    pub slot: Slot,
}

#[derive(Clone, Copy)]
pub(crate) struct Travel {
    pub attempt: u64,
    pub target: u32,
    pub automatic: bool,
    pub watch: Option<SessionId>,
    pub started: Instant,
    pub commit: Option<Instant>,
}
impl Travel {
    pub fn abort(self, now: Instant, running: bool, ready: Option<bool>, fastdl: bool) -> bool {
        ready == Some(false)
            || self.automatic && running && self.commit.is_none()
            || now.saturating_duration_since(self.commit.unwrap_or(self.started))
                > if self.commit.is_some() {
                    seconds(12)
                } else if fastdl {
                    // A signed offer can include hundreds of MB. Allow a
                    // slow link without retaining abandoned offers forever.
                    // Transport expiry and destination retirement still win.
                    seconds(30 * 60)
                } else {
                    seconds(90)
                }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn promotion_preserves_grinders_and_resume_grace() -> Result<()> {
        let t = Instant::now();
        let mut phase = Lifecycle::Active { lease: t };
        phase.advance(t, true, false)?;
        assert!(matches!(phase, Lifecycle::Overtime { .. }));
        phase.advance(t + seconds(9000), true, false)?;
        assert!(matches!(phase, Lifecycle::Overtime { .. }));
        phase.advance(t, false, false)?;
        phase.advance(t + seconds(119), false, false)?;
        assert!(matches!(phase, Lifecycle::Draining { .. }));
        phase.advance(t + seconds(119), true, false)?;
        assert!(matches!(phase, Lifecycle::Overtime { .. }));
        phase.promote(t, &Config::default())?;
        assert!(phase.active());
        let mut empty = Lifecycle::draining(t);
        empty.advance(t + GRACE, false, true)?;
        assert_ne!(empty, Lifecycle::Despawned);
        empty.advance(t + GRACE, false, false)?;
        assert_eq!(empty, Lifecycle::Despawned);
        assert!(empty.promote(t, &Config::default()).is_err());
        Ok(())
    }

    #[test]
    fn overtime_never_renews_on_resume_or_a_repeated_detach() -> Result<()> {
        let start = Instant::now();
        for invalid in [Lifecycle::Preparing, Lifecycle::Despawned] {
            let mut state = invalid;
            assert!(state.enter_overtime(start).is_err());
            assert_eq!(state, invalid);
            assert_eq!(state.detached_since(), None);
        }
        let mut state = Lifecycle::Active {
            lease: start + seconds(600),
        };
        state.enter_overtime(start)?;
        state.enter_overtime(start + seconds(10))?;
        for second in [20, 130, 240] {
            let left = start + seconds(second);
            state.advance(left, false, false)?;
            assert!(state.is_draining());
            assert_eq!(state.detached_since(), Some(start));
            state.advance(left + seconds(100), true, false)?;
            assert!(state.is_overtime());
            assert_eq!(state.detached_since(), Some(start));
        }
        let last = start + seconds(350);
        state.advance(last, false, false)?;
        state.advance(last + GRACE - Duration::from_nanos(1), false, false)?;
        assert!(state.is_draining());
        let mut promoted = state;
        promoted.promote(last + GRACE, &Config::default())?;
        assert_eq!(promoted.detached_since(), None);
        state.advance(last + GRACE, false, false)?;
        assert_eq!(state, Lifecycle::Despawned);
        Ok(())
    }
    #[test]
    fn active_fastdl_extends_only_prepare_and_abandonment_stays_bounded() {
        let start = Instant::now();
        let mut travel = Travel {
            attempt: 0,
            target: 1,
            automatic: false,
            watch: None,
            started: start,
            commit: None,
        };
        let late = start + seconds(165);
        assert!(!travel.abort(late, false, None, true));
        assert!(travel.abort(late, false, None, false));
        assert!(travel.abort(late, false, Some(false), true));
        assert!(travel.abort(start + seconds(1801), false, None, true));
        travel.commit = Some(late);
        assert!(!travel.abort(late + seconds(12), false, None, true));
        assert!(travel.abort(late + seconds(13), false, None, true));
    }

    #[test]
    fn static_tier_bounds() {
        let pool = Pool::Tiers([3, 6]);
        assert!(pool.permits(Some(6)) && !pool.permits(Some(7)) && !pool.permits(None));
    }
}
