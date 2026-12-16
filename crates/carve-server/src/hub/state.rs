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
    pub featured_seconds: u32,
    pub countdown_seconds: u32,
    pub rally_seconds: u32,
    pub rally_cooldown: u32,
    pub afk_seconds: u32,
    pub min_tier: u8,
    pub max_tier: u8,
    pub allow_unrated: bool,
    pub bytes_per_second: u32,
    pub min_version: u8,
    pub key_file: std::path::PathBuf,
    pub public_addr: Option<SocketAddr>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            capacity: 500,
            max_worlds: 6,
            featured_seconds: 1800,
            countdown_seconds: 15,
            rally_seconds: 1200,
            rally_cooldown: 300,
            afk_seconds: 300,
            min_tier: 1,
            max_tier: 8,
            allow_unrated: true,
            bytes_per_second: 65536,
            min_version: carve_net::VERSION,
            key_file: "carve-hub.seed".into(),
            public_addr: None,
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=carve_net::MAX_RUNNERS).contains(&self.capacity),
            "Hub capacity must be 1..512"
        );
        ensure!(
            (2..=world::WORLDS).contains(&self.max_worlds),
            "max_worlds must be 2..12"
        );
        ensure!(
            (2..=86400).contains(&self.featured_seconds)
                && self.countdown_seconds < self.featured_seconds
                && self.countdown_seconds > 0
                && self.rally_seconds > 0
                && self.rally_cooldown > 0
                && self.afk_seconds >= 10,
            "invalid world lifetime"
        );
        ensure!(
            self.min_tier > 0 && self.min_tier <= self.max_tier && self.max_tier <= 8,
            "invalid rally tiers"
        );
        ensure!(
            (8192..=1024 * 1024).contains(&self.bytes_per_second),
            "invalid bandwidth"
        );
        ensure!(self.min_version != 0, "invalid min_version");
        Ok(())
    }
    pub fn permits(&self, tier: Option<u8>) -> bool {
        tier.map_or(self.allow_unrated, |v| {
            (self.min_tier..=self.max_tier).contains(&v)
        })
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
    pub fn of(server: &MapWorld, hub: Hash) -> Result<Self> {
        let content = server.arena.map.collision.content;
        let profile = server.host.physics();
        let mut h = Sha256::new();
        h.update(profile.sim_version().name());
        h.update(profile.bytes());
        Ok(Self {
            hub,
            map: content.map_sha256,
            supplement: content.supplement_sha256,
            course: server
                .host
                .courses()
                .track(0)
                .context("no main track")?
                .digest(),
            physics: h.finalize().into(),
            generation: server.world_epoch,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lifecycle {
    Preparing,
    Featured { until: Instant },
    Rally { until: Instant },
    Overtime,
    Draining { since: Instant },
    Despawned,
}
impl Lifecycle {
    pub fn featured(self) -> bool {
        matches!(self, Self::Featured { .. })
    }
    pub fn role(self) -> Option<Role> {
        match self {
            Self::Featured { .. } => Some(Role::Featured),
            Self::Rally { .. } => Some(Role::Rally),
            Self::Overtime => Some(Role::Overtime),
            Self::Draining { .. } => Some(Role::Draining),
            _ => None,
        }
    }
    pub fn promote(&mut self, now: Instant, config: &Config) -> Result<()> {
        ensure!(
            !matches!(self, Self::Despawned),
            "cannot promote expired world"
        );
        *self = Self::Featured {
            until: now + seconds(config.featured_seconds),
        };
        Ok(())
    }
    pub fn advance(&mut self, now: Instant, occupied: bool, protected: bool) {
        if matches!(*self,Self::Rally{until} if now>=until) {
            *self = Self::Overtime
        }
        *self = match *self {
            Self::Overtime if !occupied => Self::Draining { since: now },
            Self::Draining { .. } if occupied => Self::Overtime,
            Self::Draining { since }
                if !protected && now.saturating_duration_since(since) >= GRACE =>
            {
                Self::Despawned
            }
            v => v,
        };
    }
}

#[derive(Default)]
pub(super) struct RallyQueue {
    queue: VecDeque<(SessionId, String)>,
    cooldown: HashMap<SessionId, Instant>,
    threshold: [Option<Instant>; 2],
}
impl RallyQueue {
    pub fn enqueue(
        &mut self,
        id: SessionId,
        map: &str,
        now: Instant,
        config: &Config,
    ) -> Result<usize> {
        ensure!(self.queue.len() < config.capacity, "Rally queue full");
        ensure!(
            !self
                .queue
                .iter()
                .any(|(s, m)| *s == id || m.eq_ignore_ascii_case(map)),
            "already queued"
        );
        self.cooldown.retain(|_, until| *until > now);
        ensure!(!self.cooldown.contains_key(&id), "Rally cooldown");
        self.cooldown
            .insert(id, now + seconds(config.rally_cooldown));
        self.queue.push_back((id, map.into()));
        Ok(self.queue.len())
    }
    /// Require a continuous rise, close creation immediately on a drop.
    /// No downward transition can end an existing Rally.
    pub fn budget(&mut self, now: Instant, population: usize) -> usize {
        let mut n = 0;
        for (i, min) in [15, 61].into_iter().enumerate() {
            if population < min {
                self.threshold[i] = None;
            } else if now.saturating_duration_since(*self.threshold[i].get_or_insert(now))
                >= Duration::from_secs(2)
            {
                n += 1;
            }
        }
        n
    }
    pub fn next(&mut self) -> Option<(SessionId, String)> {
        self.queue.pop_front()
    }
    pub fn defer(&mut self, id: SessionId, map: String) {
        self.queue.push_front((id, map))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Travel {
    pub target: u32,
    pub automatic: bool,
    pub watch: Option<SessionId>,
    pub started: Instant,
    pub commit: Option<Instant>,
}
impl Travel {
    pub fn abort(self, now: Instant, running: bool, ready: Option<bool>) -> bool {
        ready == Some(false)
            || self.automatic && running && self.commit.is_none()
            || now.saturating_duration_since(self.commit.unwrap_or(self.started))
                > if self.commit.is_some() {
                    seconds(12)
                } else {
                    seconds(90)
                }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn promotion_preserves_grinders_and_resume_grace() {
        let t = Instant::now();
        let mut phase = Lifecycle::Rally { until: t };
        phase.advance(t, true, false);
        assert_eq!(phase, Lifecycle::Overtime);
        phase.advance(t + seconds(9000), true, false);
        assert_eq!(phase, Lifecycle::Overtime);
        phase.advance(t, false, false);
        phase.advance(t + seconds(119), false, false);
        assert!(matches!(phase, Lifecycle::Draining { .. }));
        phase.advance(t + seconds(119), true, false);
        assert_eq!(phase, Lifecycle::Overtime);
        phase.promote(t, &Config::default()).unwrap();
        assert!(phase.featured());
        let mut empty = Lifecycle::Draining { since: t };
        empty.advance(t + GRACE, false, true);
        assert_ne!(empty, Lifecycle::Despawned);
        empty.advance(t + GRACE, false, false);
        assert_eq!(empty, Lifecycle::Despawned);
        assert!(empty.promote(t, &Config::default()).is_err());
    }
    #[test]
    fn population_hysteresis_fifo_and_tier_filter() {
        let cfg = Config {
            min_tier: 3,
            max_tier: 6,
            allow_unrated: false,
            ..Default::default()
        };
        assert!(cfg.permits(Some(6)) && !cfg.permits(Some(7)) && !cfg.permits(None));
        let t = Instant::now();
        let mut q = RallyQueue::default();
        for (i, name) in ["a", "b", "c"].into_iter().enumerate() {
            assert_eq!(
                q.enqueue(SessionId(10 + i as u32), name, t, &cfg).unwrap(),
                i + 1
            )
        }
        assert_eq!(q.budget(t, 61), 0);
        assert_eq!(q.budget(t + seconds(2), 61), 2);
        assert_eq!(q.next().unwrap().1, "a");
        assert_eq!(q.next().unwrap().1, "b");
        assert!(q.enqueue(SessionId(10), "d", t, &cfg).is_err());
        assert_eq!(q.budget(t + seconds(3), 14), 0);
        assert_eq!(q.budget(t + seconds(4), 60), 0);
        assert_eq!(q.budget(t + seconds(6), 15), 1);
        assert_eq!(q.next().unwrap().1, "c");
    }
}
