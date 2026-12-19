//! A catalog spelling is bound on its first certified load. Cache identity
//! uses both content digests. Never alias different names or directory CRCs
//! onto an Arena with a different wire/scoreboard identity.
use super::*;
use carve_sim::ContentIdentity;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Default)]
struct Registry {
    names: HashMap<String, ContentIdentity>,
    live: HashMap<ContentIdentity, Weak<Arena>>,
    recent: VecDeque<(Arc<Arena>, u64)>,
    bytes: u64,
}
impl Registry {
    fn get(&self, name: &str) -> Option<Arc<Arena>> {
        let arena = self.live.get(self.names.get(name)?)?.upgrade()?;
        (arena.name == name).then_some(arena)
    }
    fn retain(&mut self, arena: &Arc<Arena>, max: u64) {
        if let Some(i) = self.recent.iter().position(|(a, _)| Arc::ptr_eq(a, arena))
            && let Some(entry) = self.recent.remove(i)
        {
            self.recent.push_back(entry);
            return;
        }
        let bytes = arena.bytes();
        if bytes > max {
            return;
        }
        while self.bytes + bytes > max {
            let Some((_, n)) = self.recent.pop_front() else {
                break;
            };
            self.bytes -= n;
        }
        self.recent.push_back((arena.clone(), bytes));
        self.bytes += bytes;
    }
}

#[derive(Default)]
pub(super) struct ArenaCache {
    registry: Mutex<Registry>,
    loads: AtomicU64,
}

impl Rotation {
    pub fn arena_loads(&self) -> u64 {
        self.arenas.loads.load(Ordering::Relaxed)
    }
    /// The scheduler may pin a warm hit without blocking. The job carries
    /// that Arc, so eviction cannot turn a free hit into a cold read.
    pub(crate) fn warm(&self, name: &str) -> Option<Arc<Arena>> {
        self.arenas.registry.try_lock().ok()?.get(name)
    }
    // The Hub has exactly one loader. All potentially blocking work and
    // destruction of the LRU's last strong references stays on this path.
    pub(super) fn acquire_arena(&self, name: &str, warm: Option<Arc<Arena>>) -> Result<Arc<Arena>> {
        let budget = (self.config.hub.arena_cache_mb as u64) << 20;
        let lock = || {
            self.arenas
                .registry
                .lock()
                .map_err(|_| anyhow::anyhow!("arena registry unavailable"))
        };
        // The scheduler may have pinned a stale origin. Check the registry
        // again after earlier queued loads, then hash outside its lock.
        let cached = lock()?.get(name).or(warm);
        if let Some(arena) = &cached {
            ensure!(arena.name == name, "warm arena mismatch");
            let current = match arena.map.packed_source() {
                Some(origin) => origin.is_current(),
                None => !self
                    .config
                    .cooked_dir
                    .as_ref()
                    .is_some_and(|dir| dir.join(format!("{name}.cvmap-sim")).is_file()),
            };
            if current {
                lock()?.retain(arena, budget);
                return Ok(arena.clone());
            }
        }
        let arena = self.read_arena(name)?;
        self.arenas.loads.fetch_add(1, Ordering::Relaxed);
        // Measure the immutable level before taking the registry lock. All
        // later scheduler charges are constant-time, even with no strong LRU.
        let _ = arena.bytes();
        let id = arena.map.collision.content;
        let mut r = lock()?;
        ensure!(
            r.names.get(name).is_none_or(|old| *old == id),
            "catalog revision changed during Hub lifetime"
        );
        if let Some(old) = r.live.get(&id).and_then(Weak::upgrade) {
            ensure!(
                old.name == name && old.identity == arena.identity,
                "ambiguous catalog identity"
            );
            // Same content, different packed bytes. Existing sessions retain
            // their original Arc. New mounts must point at the refreshed file.
            if let Some(i) = r.recent.iter().position(|(a, _)| Arc::ptr_eq(a, &old))
                && let Some((_, bytes)) = r.recent.remove(i)
            {
                r.bytes -= bytes;
            }
        }
        r.names.insert(name.to_owned(), id);
        r.live.insert(id, Arc::downgrade(&arena));
        r.retain(&arena, budget);
        Ok(arena)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_bsp::{
        Entities,
        collision::{CollisionBuilder, Level, cooked::Source},
    };

    #[test]
    fn arena_lru_charges_bytes_and_refreshes_hits() -> Result<()> {
        fn build(name: &str) -> Result<Arc<Arena>> {
            Arena::from_level(
                Path::new(name),
                Level {
                    collision: CollisionBuilder::default().finish(),
                    entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
                    models: vec![],
                },
                Source {
                    directory: 1,
                    gameplay: 0,
                    supplement: 0,
                },
                Default::default(),
            )
        }
        let mut r = Registry::default();
        let a = build("aaa")?;
        let b = build("bbb")?;
        let c = build("ccc")?;
        let max = a.bytes() + b.bytes();
        r.retain(&a, a.bytes() - 1);
        assert!(r.recent.is_empty());
        for arena in [&a, &b, &a, &c] {
            r.retain(arena, max);
            assert!(r.bytes <= max);
        }
        assert_eq!(r.bytes, max);
        assert!(Arc::ptr_eq(&r.recent[0].0, &a));
        assert!(Arc::ptr_eq(&r.recent[1].0, &c));
        assert_eq!(Arc::strong_count(&b), 1);
        Ok(())
    }
}
