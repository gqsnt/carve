//! Dedicated, read-only catalog lane. One connection, one running read,
//! 32 outstanding requests including undelivered results. A single peer
//! can hold at most one seat. Dropping the runtime cancels queued reads.
use super::*;
use carve_db::{MapId, MapRow, browse::Reader};
use carve_plugins::courses::Courses;
use std::sync::mpsc::{self, SyncSender};

const DEPTH: usize = 32;
pub(super) struct Task {
    pub session: SessionId,
    pub viewer: AccountId,
    pub generation: u32,
    pub request: Request,
    pub catalog: Arc<[MapRow]>,
    pub projected: Vec<wire::Map>,
    pub pool: Arc<[String]>,
    pub current: Option<Target>,
    pub styles: u8,
}
pub(super) struct Reply {
    pub session: SessionId,
    pub generation: u32,
    pub serial: u32,
    pub page: Result<Page>,
}

pub(crate) struct Worker {
    input: Option<SyncSender<Task>>,
    output: Receiver<Reply>,
    thread: Option<JoinHandle<()>>,
    outstanding: usize,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        self.input.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn connect(r: &Rotation) -> Result<Reader> {
    #[cfg(feature = "postgres")]
    if let Some(key) = &r.config.postgres_env {
        return Reader::postgres(&std::env::var(key)?);
    }
    Reader::sqlite(&r.config.database)
}

impl Worker {
    pub(in crate::runtime) fn new(rotation: Arc<Rotation>) -> Result<Self> {
        let (input, inbox) = mpsc::sync_channel::<Task>(DEPTH);
        let (tx, output) = mpsc::sync_channel(DEPTH);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancel.clone();
        let thread = thread::Builder::new()
            .name("carve-browse".into())
            .spawn(move || {
                let mut reader = None;
                let mut layouts = HashMap::new();
                for task in inbox {
                    if stop.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    let page = (|| {
                        if reader.is_none() && rotation.storage.is_some() {
                            reader = Some(connect(&rotation)?);
                        }
                        task.execute(&rotation, reader.as_mut(), &mut layouts, &stop)
                    })();
                    if page.as_ref().is_err_and(|e| !e.is::<Miss>()) {
                        reader = None;
                    }
                    let reply = Reply {
                        session: task.session,
                        generation: task.generation,
                        serial: task.request.serial,
                        page,
                    };
                    if tx.send(reply).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            input: Some(input),
            output,
            thread: Some(thread),
            outstanding: 0,
            cancel,
        })
    }
    pub(super) fn submit(&mut self, task: Task) -> Result<()> {
        ensure!(
            self.outstanding < DEPTH,
            "Browse queue full. Try again shortly"
        );
        self.input
            .as_ref()
            .context("Browse stopped")?
            .try_send(task)
            .map_err(|_| anyhow::anyhow!("Browse unavailable"))?;
        self.outstanding += 1;
        Ok(())
    }
    pub(super) fn poll(&mut self) -> Option<Reply> {
        if self.outstanding == 0 {
            return None;
        }
        let reply = self.output.try_recv().ok()?;
        self.outstanding -= 1;
        Some(reply)
    }
}

// The Hub pins each certified spelling to one content identity. Keep just
// the board key and counts on the read thread, never the level or a time.
// A different map id or saved zone digest forces a fresh resolution.
#[derive(Clone, Copy)]
struct Layout {
    saved: carve_sim::Hash,
    board: carve_db::Board,
    stages: u16,
    bonuses: u16,
}

impl Task {
    fn resolve<T>(
        &self,
        r: &Rotation,
        name: &str,
        saved: Vec<carve_db::Zone>,
        f: impl FnOnce(crate::browse::Course<'_>) -> Result<T>,
    ) -> Result<T> {
        let entry = self.entry(name);
        let arena = r.acquire_arena(name, None)?;
        let cfg = &r.config;
        let physics = cfg
            .maps
            .resolve_map(name, &cfg.physics, arena.map.max_velocity)?;
        let mode = cfg.physics.mode(name)?;
        let courses = Courses::for_mode(
            &arena.map,
            physics,
            mode,
            name,
            arena.identity.directory,
            arena.identity.supplement,
            saved,
        )?;
        f(crate::browse::Course {
            name,
            courses: &courses,
            map: entry.and_then(|e| e.id).unwrap_or(MapId(0)),
            tier: entry.and_then(|e| e.tier),
            content: arena.map.collision.content,
            physics,
            mode,
        })
    }

    fn card(
        &self,
        r: &Rotation,
        db: Option<&mut Reader>,
        layouts: &mut HashMap<String, Layout>,
        name: &str,
    ) -> Result<wire::Map> {
        if let Some(&row) = self.projected.iter().find(|row| row.map.as_str() == name) {
            return Ok(row);
        }
        let entry = self.entry(name);
        let id = entry.and_then(|e| e.id);
        let mut row = wire::Map {
            map: Text::from(name).ok().context("Map name too long")?,
            tier: entry.and_then(|e| e.tier),
            ..Default::default()
        };
        let db = db.context("Offline board unavailable")?;
        if let Some(id) = id
            && !layouts.contains_key(name)
            && let Some((stages, bonuses)) = db.unplayed_layout(id)?
        {
            row.stages = stages;
            row.bonuses = bonuses;
            return Ok(row);
        }
        let mut zones = id.map(|id| db.zones(id)).transpose()?.unwrap_or_default();
        let saved = carve_plugins::courses::CourseRules::saved_digest(&mut zones);
        let layout = match layouts.get(name) {
            Some(m) if m.saved == saved && m.board.map == id.unwrap_or(MapId(0)) => *m,
            _ => {
                let found = self.resolve(r, name, zones, |course| {
                    let header = course.header()?;
                    Ok(Layout {
                        saved,
                        board: course.board(Default::default())?,
                        stages: header.stages,
                        bonuses: header.bonuses,
                    })
                });
                let layout = match found {
                    Ok(m) => m,
                    Err(e) => {
                        // A damaged or missing file must not hide its neighbors.
                        eprintln!("Hub catalog unavailable for {name}: {e:#}");
                        row.unavailable = true;
                        return Ok(row);
                    }
                };
                layouts.insert(name.to_owned(), layout);
                layout
            }
        };
        row.stages = layout.stages;
        row.bonuses = layout.bonuses;
        if id.is_some() {
            let times = db.overview(layout.board, self.viewer)?;
            row.wr_ns = times.wr_ns;
            row.pr_ns = times.pr_ns;
        }
        Ok(row)
    }

    fn entry(&self, name: &str) -> Option<&MapRow> {
        let folded = name.to_ascii_lowercase();
        let i = self
            .catalog
            .binary_search_by(|m| m.folded.cmp(&folded))
            .ok()?;
        self.catalog.get(i)
    }
    fn execute(
        &self,
        r: &Rotation,
        mut db: Option<&mut Reader>,
        layouts: &mut HashMap<String, Layout>,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<Page> {
        use carve_net::{
            Name,
            browse::{Catalog, MAPS},
            menu::fuzzy,
        };
        match self.request.ask {
            Ask::Catalog {
                tiers, query, page, ..
            } => {
                let mut hits = Vec::new();
                for name in self.pool.iter().filter(|n| carve_net::valid_stem(n)) {
                    let entry = self.entry(name);
                    let tier = entry.and_then(|m| m.tier);
                    if (tiers == 0 || tiers & (1 << tier.unwrap_or(0)) != 0)
                        && let Some(score) = fuzzy(&query, name)
                    {
                        hits.push((score, name));
                    }
                }
                hits.sort_unstable();
                let total = u32::try_from(hits.len())?;
                let page = page.clamp(1, total.div_ceil(MAPS as u32).max(1));
                let mut answer = Box::new(Catalog {
                    total,
                    page,
                    board_label: Name::from("Main · Normal")?,
                    ..Default::default()
                });
                for (_, name) in hits.into_iter().skip((page - 1) as usize * MAPS).take(MAPS) {
                    ensure!(
                        !stop.load(std::sync::atomic::Ordering::Acquire),
                        "Browse stopped"
                    );
                    let mut row = self.card(r, db.as_deref_mut(), layouts, name)?;
                    row.eligible_in_current_channel = self
                        .current
                        .as_ref()
                        .is_some_and(|t| t.index(name).is_some());
                    answer.rows.push(row);
                }
                Ok(Page::Catalog(answer))
            }
            Ask::Records { map, board, jump } => {
                let name = self
                    .pool
                    .iter()
                    .find(|n| n.as_str() == map.as_str())
                    .context(Miss("Map outside the certified pool"))?;
                let db = db.context("Offline board unavailable")?;
                let id = self.entry(name).and_then(|e| e.id);
                let saved = id.map(|m| db.zones(m)).transpose()?.unwrap_or_default();
                let mut records = self.resolve(r, name, saved, |course| {
                    course.inactive(
                        db,
                        Selection {
                            selector: board,
                            jump,
                            viewer: self.viewer,
                            generation: self.generation,
                            styles: self.styles,
                        },
                    )
                })?;
                records.map.eligible_in_current_channel = self
                    .current
                    .as_ref()
                    .is_some_and(|t| t.index(name).is_some());
                Ok(Page::Records(records))
            }
            _ => anyhow::bail!("Not a browse query"),
        }
    }
}
