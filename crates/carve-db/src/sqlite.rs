use super::*;
use anyhow::Context;
use carve_sim::{Bounds, Vec3, game::Pose};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, limits::Limit, params};
use std::{path::Path, time::Duration};

mod migrate;

pub struct Sqlite {
    pub(super) db: Connection,
    blobs: Option<FileBlobStore>,
    sanction_key: Option<authority::SanctionKey>,
    pub(super) verify_scope: VerifyScope,
    access: Option<Access>,
    epoch: i64,
}

fn name_ok(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}

fn kind(raw: u8) -> Result<ZoneKind> {
    ZoneKind::from_wire_id(raw).context("invalid zone kind")
}

fn point(r: &Row, i: usize) -> Result<Vec3> {
    Ok(Vec3::new(r.get(i)?, r.get(i + 1)?, r.get(i + 2)?))
}

impl Sqlite {
    pub(crate) fn reader(path: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_millis(250))?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 1048576)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
        ensure!(
            db.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))? == 0x43525645
                && db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 11,
            "expected a v11 database"
        );
        Ok(Self {
            db,
            blobs: None,
            sanction_key: None,
            verify_scope: VerifyScope::Wr,
            access: None,
            epoch: 0,
        })
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(
            Connection::open(path.as_ref()).with_context(|| path.as_ref().display().to_string())?,
            Some(path.as_ref().to_owned()),
        )
    }

    /// Only for a stopped, checkpointed database. The URI prevents SQLite
    /// from creating shared memory, opening journals or taking write locks.
    pub(super) fn immutable_db(path: &Path) -> Result<Connection> {
        use rusqlite::OpenFlags;
        let path = std::path::absolute(path)?;
        ensure!(path.is_file(), "missing recording database");
        for suffix in ["-wal", "-journal"] {
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            let sidecar = Path::new(&sidecar);
            ensure!(
                !sidecar.try_exists()? || sidecar.metadata()?.len() == 0,
                "checkpoint and close the database before immutable verification"
            );
        }
        let name = path.to_str().context("expected UTF-8 archive path")?;
        #[cfg(windows)]
        let name = name.trim_start_matches(r"\\?\").replace('\\', "/");
        ensure!(!name.starts_with("//"), "local archives only");
        let escaped = name
            .replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23");
        let db = Connection::open_with_flags(
            format!("file:{escaped}?mode=ro&immutable=1"),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, (MAX_REPLAY + 65536) as i32)?;
        db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; PRAGMA query_only=ON;",
        )?;
        ensure!(
            db.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))? == 0x43525645
                && matches!(
                    db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                    8..=11
                ),
            "unsupported recording archive"
        );
        Ok(db)
    }

    fn immutable(path: &Path) -> Result<Self> {
        let blobs = FileBlobStore::snapshot(FileBlobStore::db_root(path))?;
        Ok(Self {
            db: Self::immutable_db(path)?,
            sanction_key: None,
            verify_scope: VerifyScope::Wr,
            access: None,
            epoch: 0,
            blobs: Some(blobs),
        })
    }

    pub fn immutable_recording(path: &Path, id: RecordId) -> Result<archive::Recording> {
        let db = Self::immutable(path)?;
        let (run, splits, data) = db.stored_inputs(id)?;
        let revision = db.run_revision(id)?;
        Ok(archive::Recording {
            run,
            splits,
            data,
            revision,
        })
    }

    pub fn with_sanction_key(mut self, key: Option<authority::SanctionKey>) -> Self {
        self.sanction_key = key;
        self
    }

    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(mut db: Connection, path: Option<std::path::PathBuf>) -> Result<Self> {
        // The default backoff reaches 100ms. On continuous WAL traffic
        // a second Hub can repeatedly miss the short gaps between groups.
        // Retry at the worker boundary. No busy loop on the game thread.
        db.busy_handler(Some(|tries| {
            if tries >= 5_000 {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
            true
        }))?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, (MAX_REPLAY + 65536) as i32)?;
        db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        db.execute_batch(
            "PRAGMA foreign_keys=OFF; PRAGMA trusted_schema=OFF; PRAGMA recursive_triggers=ON;
            PRAGMA temp_store=MEMORY; PRAGMA cache_size=-512;",
        )?;
        let blobs = migrate::schema(&mut db, path.as_deref())?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        if path.is_some() {
            let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
            ensure!(
                mode.eq_ignore_ascii_case("wal"),
                "SQLite WAL is unavailable"
            );
            db.execute_batch("PRAGMA synchronous=FULL;")?;
        }
        Ok(Self {
            sanction_key: None,
            verify_scope: VerifyScope::Wr,
            access: Some(admin_sql::read(&db)?),
            epoch: db.query_row("SELECT COALESCE(max(epoch),0) FROM publication", [], |r| {
                r.get(0)
            })?,
            db,
            blobs,
        })
    }

    fn resolve_map(&mut self, name: &str, directory: u32, gameplay: Option<Hash>) -> Result<MapId> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let map = authority::Tx::Sqlite(&tx).map(name, directory, gameplay)?;
        tx.commit()?;
        Ok(map)
    }

    pub fn install_catalog(&mut self, names: &[String]) -> Result<()> {
        ensure!(names.len() <= 65_536, "excessive catalog");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changed = false;
        {
            let mut add =
                tx.prepare("INSERT INTO catalog(name) VALUES (?1) ON CONFLICT(name) DO NOTHING")?;
            for name in names {
                ensure!(name_ok(name, 256), "invalid map in catalog");
                changed |= add.execute([name])? > 0;
            }
        }
        if changed {
            authority::Tx::Sqlite(&tx).publish(publication::CATALOG, 0)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn journal_mode(&self) -> Result<String> {
        Ok(self.db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    }
}

const SCORES: &str = "SELECT r.id, r.player, p.display_name, r.tick_ns, r.ticks, r.elapsed_ns,
           r.jumps, r.strafes, r.sync, r.finish_speed, r.provenance
    FROM records AS r INNER JOIN players AS p ON r.player=p.id
    WHERE r.map=?1 AND r.rules_sha256=?2 AND r.track=?3 AND r.stage=?4 AND r.style=?5
      AND r.map_sha256=?9 AND r.supplement_sha256=?10 AND r.sim_version=?11 AND (?6 IS NULL OR r.player=?6)
    ORDER BY r.elapsed_ns, r.id LIMIT ?7 OFFSET ?8";

// Keep the player lookup independent of the board's content hashes.
// With bound parameters SQLite can otherwise choose leaderboard and
// scan every tied time on the board just to establish that no PB exists.
const PERSONAL: &str = "WITH mine AS MATERIALIZED (
    SELECT id,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,finish_speed,
           rules_sha256,map_sha256,supplement_sha256,sim_version,provenance
    FROM records WHERE player=?6 AND map=?1 AND track=?3 AND stage=?4 AND style=?5)
    SELECT r.id,r.player,p.display_name,r.tick_ns,r.ticks,r.elapsed_ns,
           r.jumps,r.strafes,r.sync,r.finish_speed,r.provenance
    FROM mine r JOIN players p ON p.id=r.player
    WHERE r.rules_sha256=?2 AND r.map_sha256=?9 AND r.supplement_sha256=?10 AND r.sim_version=?11
    ORDER BY r.elapsed_ns,r.id LIMIT ?7 OFFSET ?8";

fn best(db: &Connection, b: Board, player: Option<PlayerId>) -> Result<Option<Record>> {
    let mut statement = db.prepare_cached(if player.is_some() { PERSONAL } else { SCORES })?;
    let mut rows = statement.query(params![
        b.map.0,
        b.rules,
        b.track,
        b.stage,
        b.style.wire_id(),
        player.map(|p| p.0),
        1,
        0,
        b.content.map_sha256,
        b.content.supplement_sha256,
        b.sim_version.name()
    ])?;
    rows.next()?.map(|r| read_record(r, b)).transpose()
}

fn read_record(r: &Row, b: Board) -> Result<Record> {
    let tick_ns: u64 = r.get::<_, i64>(3)?.try_into()?;
    let rate = TickRate::ALL
        .into_iter()
        .find(|rate| rate.interval().as_nanos() == tick_ns as u128)
        .context("invalid stored tick interval")?;
    let run = Run {
        board: b,
        player: PlayerId(r.get(1)?),
        rate,
        ticks: r.get(4)?,
        elapsed_ns: r.get::<_, i64>(5)?.try_into()?,
        jumps: r.get(6)?,
        strafes: r.get(7)?,
        sync: r.get(8)?,
        finish_speed: r.get(9)?,
    };
    run.validate()?;
    let name: String = r.get(2)?;
    ensure!(name_ok(&name, 48), "invalid stored player");
    Ok(Record {
        id: RecordId(r.get(0)?),
        provenance: Provenance::parse(r.get_ref("provenance")?.as_str()?)?,
        name,
        run,
    })
}

fn preflight(db: &Connection, run: Run, force: bool) -> Result<(bool, bool)> {
    if force {
        return Ok((true, true));
    }
    let (pb, ahead) = standing(db, run, 10)?;
    Ok((pb, ahead < 10))
}

fn standing(db: &Connection, run: Run, limit: i64) -> Result<(bool, i64)> {
    let b = run.board;
    Ok(db.prepare_cached(blob::PREFLIGHT)?.query_row(
        params![
            b.map.0,
            b.content.map_sha256,
            b.content.supplement_sha256,
            b.rules,
            b.track,
            b.stage,
            b.style.wire_id(),
            i64::try_from(run.elapsed_ns)?,
            b.sim_version.name(),
            run.player.0,
            limit
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}
fn insert(
    tx: &rusqlite::Transaction<'_>,
    media: blob::Prepared,
    run: Run,
    splits: &[Split],
    inline: Option<&[u8]>,
    gate: RecordGate<'_>,
    index: usize,
) -> Result<Outcome> {
    let b = run.board;
    if gate.signed(index) {
        let eligible: bool = tx
            .prepare_cached(
                "SELECT NOT EXISTS(SELECT 1 FROM erased_accounts WHERE account_id=?1)
             AND NOT EXISTS(SELECT 1 FROM bans WHERE account_id=?1 AND revoked IS NULL
             AND (expires IS NULL OR expires>unixepoch()))",
            )?
            .query_row([run.player.0], |r| r.get(0))?;
        RecordGate::eligible(index, eligible)?;
    }
    let old = best(tx, b, Some(run.player))?;
    let world = best(tx, b, None)?;
    let improved = old
        .as_ref()
        .is_none_or(|r| run.elapsed_ns < r.run.elapsed_ns);
    let ahead = (improved && gate.needs_rank(index))
        .then(|| standing(tx, run, gate.count_limit()).map(|v| v.1))
        .transpose()?;
    let mut media = media.select(improved, gate.retention(index), || match ahead {
        Some(n) => Ok(n < 10),
        None => Ok(preflight(tx, run, false)?.1),
    })?;
    gate.pin(run, &mut media)?;
    let mut result = gate.result(
        index,
        outcome(run, RecordId(0), old.as_ref(), world.as_ref()),
        &media,
        ahead,
    )?;
    let blob::Prepared {
        cgh,
        cin,
        cin_inline,
        revision,
        ..
    } = media;
    tx.execute("INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,finish_speed,cgh_sha256,cin_sha256,sim_version,status,cin_inline,revision_sha256,provenance)
            VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![b.map.0,b.content.map_sha256,b.content.supplement_sha256,b.rules,b.track,b.stage,b.style.wire_id(),
            run.player.0,run.rate.interval().as_nanos() as i64, run.ticks, i64::try_from(run.elapsed_ns)?,run.jumps,run.strafes,run.sync,run.finish_speed,cgh,cin,b.sim_version.name(),if result.pending_review {"pending_review"} else {"active"},cin_inline,revision,Provenance::for_attempt(revision).as_str()])?;
    let id = tx.last_insert_rowid();
    gate.mark(&mut authority::Tx::Sqlite(tx), RecordId(id), &result)?;
    if let Some(frames) = inline {
        tx.execute(
            "INSERT INTO ghosts(record,frames) VALUES (?,?)",
            params![id, frames],
        )?;
    }
    if !splits.is_empty() {
        let mut add = tx.prepare("INSERT INTO splits(record,ordinal,kind,number,tick,elapsed_ns,speed) VALUES (?,?,?,?,?,?,?)")?;
        for (i, s) in splits.iter().enumerate() {
            add.execute(params![
                id,
                i as u32,
                s.kind.wire_id(),
                s.number,
                s.tick,
                i64::try_from(s.elapsed_ns)?,
                s.speed
            ])?;
        }
    }
    if result.saved.is_none() {
        return Ok(result);
    }
    result.saved = Some(RecordId(id));
    if let Some(record) = old {
        tx.execute("DELETE FROM personal_bests WHERE id=?", [record.id.0])?;
    }
    tx.execute("INSERT INTO personal_bests VALUES(?)", [id])?;
    authority::Tx::Sqlite(tx).publish(publication::SCORES, b.map.0)?;
    Ok(result)
}

fn write_zones(tx: &Connection, map: MapId, zones: &[Zone]) -> Result<()> {
    tx.execute("DELETE FROM zones WHERE map=?", [map.0])?;
    {
        let mut add =
            tx.prepare("INSERT INTO zones VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")?;
        let mut metadata = tx.prepare("INSERT INTO zone_meta VALUES (?,?,?,?,?,?,?,?)")?;
        for &z in zones {
            z.validate()?;
            let (a, b) = (z.bounds.min, z.bounds.max);
            let p = z.spawn;
            add.execute(params![
                map.0,
                z.track,
                z.kind.wire_id(),
                z.number,
                a.x,
                a.y,
                a.z,
                b.x,
                b.y,
                b.z,
                p.map(|p| p.position.x),
                p.map(|p| p.position.y),
                p.map(|p| p.position.z),
                p.map(|p| p.pitch),
                p.map(|p| p.yaw),
                z.speed_limit,
                z.branch,
                z.brush
            ])?;
            if z.meta != Default::default() {
                metadata.execute(params![
                    map.0,
                    z.track,
                    z.kind.wire_id(),
                    z.number,
                    z.branch,
                    z.meta.source_id,
                    z.meta.target.as_str(),
                    z.meta.phys_clamp
                ])?;
            }
        }
    }
    Ok(())
}
mod admin_sql;

impl BoardReader for Sqlite {
    fn retains_replay(&self, record: &Record) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT 1 FROM runs WHERE id=? AND map=? AND status IN ('active','restored')",
            )?
            .exists([record.id.0, record.run.board.map.0])?)
    }

    fn best(&self, b: Board, player: Option<PlayerId>) -> Result<Option<Record>> {
        best(&self.db, b, player)
    }
    fn top(&self, b: Board, offset: usize, count: usize) -> Result<Vec<Record>> {
        ensure!((1..=100).contains(&count), "invalid page size");
        let mut statement = self.db.prepare_cached(SCORES)?;
        let mut rows = statement.query(params![
            b.map.0,
            b.rules,
            b.track,
            b.stage,
            b.style.wire_id(),
            Option::<i64>::None,
            count as i64,
            i64::try_from(offset)?,
            b.content.map_sha256,
            b.content.supplement_sha256,
            b.sim_version.name()
        ])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(read_record(row, b)?);
        }
        Ok(result)
    }
    fn player_rank(&self, b: Board, query: &str) -> Result<Option<usize>> {
        Ok(
            browse::sqlite_summary(&self.db, b, AccountId::LOCAL, Some(query))?
                .found
                .map(|n| n as usize),
        )
    }
    fn rank(&self, b: Board, player: PlayerId) -> Result<Ranking> {
        let own = best(&self.db, b, Some(player))?;
        let mut query = self.db.prepare_cached(
            "SELECT count(*), count(*) FILTER (WHERE (elapsed_ns,id) < (?6,?7))
             FROM records WHERE map=?1 AND rules_sha256=?2 AND track=?3 AND stage=?4 AND style=?5 AND map_sha256=?8 AND supplement_sha256=?9 AND sim_version=?10",
        )?;
        let (total, faster): (i64, i64) = query.query_row(
            params![
                b.map.0,
                b.rules,
                b.track,
                b.stage,
                b.style.wire_id(),
                own.as_ref().map(|r| r.run.elapsed_ns as i64),
                own.as_ref().map(|r| r.id.0),
                b.content.map_sha256,
                b.content.supplement_sha256,
                b.sim_version.name()
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let position = usize::try_from(faster + 1)?;
        Ok(Ranking {
            personal: own.map(|r| (position, r)),
            total: usize::try_from(total)?,
        })
    }
    fn splits(&self, record: RecordId) -> Result<Vec<Split>> {
        let mut q = self.db.prepare_cached(
            "SELECT kind,number,tick,elapsed_ns,speed FROM splits WHERE record=? ORDER BY ordinal",
        )?;
        let mut rows = q.query([record.0])?;
        let mut result = vec![];
        while let Some(row) = rows.next()? {
            ensure!(result.len() < MAX_ZONES, "excessive split count");
            result.push(Split {
                kind: kind(row.get(0)?)?,
                number: row.get(1)?,
                tick: row.get(2)?,
                elapsed_ns: row.get::<_, i64>(3)?.try_into()?,
                speed: row.get(4)?,
            });
        }
        Ok(result)
    }
    fn tier(&self, map: MapId) -> Result<Option<MapTier>> {
        let v = self
            .db
            .query_row(
                "SELECT tier,provenance FROM map_tiers WHERE map=?",
                [map.0],
                |row| {
                    Ok(MapTier {
                        tier: row.get(0)?,
                        provenance: row.get(1)?,
                    })
                },
            )
            .optional()?;
        if let Some(t) = &v {
            t.validate()?;
        }
        Ok(v)
    }
    fn map_progress(
        &self,
        player: AccountId,
        style: Style,
        visit: &mut dyn FnMut(&str, Option<u8>, bool),
    ) -> Result<()> {
        let mut query=self.db.prepare_cached("SELECT c.name, t.tier, EXISTS (
                SELECT 1 FROM records r WHERE r.status<>'legacy' AND r.map=c.current_id AND r.player=? AND r.style=? AND r.track=0 AND r.stage=0
            ) FROM catalog c LEFT JOIN map_tiers t ON t.map=c.current_id ORDER BY c.name")?;
        let mut rows = query.query(params![player.0, style.wire_id()])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            ensure!(name_ok(&name, 256), "invalid map in catalog");
            visit(
                &name,
                row.get::<_, Option<u8>>(1)?.filter(|t| (1..=8).contains(t)),
                row.get(2)?,
            );
        }
        Ok(())
    }
    fn zones(&self, map: MapId) -> Result<Vec<Zone>> {
        let mut query=self.db.prepare_cached("SELECT track,kind,number,x0,y0,z0,x1,y1,z1,
            spawn_x,spawn_y,spawn_z,pitch,yaw,speed_limit,branch,brush,COALESCE(source_id,0),COALESCE(target,''),COALESCE(phys_clamp,0)
             FROM zones LEFT JOIN zone_meta USING(map,track,kind,number,branch) WHERE map=? ORDER BY track,kind,number,branch")?;
        let mut rows = query.query([map.0])?;
        let mut zones = vec![];
        while let Some(row) = rows.next()? {
            ensure!(zones.len() < MAX_ZONES, "too many zones");
            let spawn = if row.get::<_, Option<f32>>(9)?.is_some() {
                Some(Pose {
                    position: point(row, 9)?,
                    pitch: row.get(12)?,
                    yaw: row.get(13)?,
                })
            } else {
                None
            };
            let z = Zone {
                meta: carve_sim::game::ZoneMeta {
                    source_id: row.get(17)?,
                    target: row
                        .get::<_, String>(18)?
                        .as_str()
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("target too long"))?,
                    phys_clamp: row.get(19)?,
                },
                track: row.get(0)?,
                kind: kind(row.get(1)?)?,
                number: row.get(2)?,
                branch: row.get(15)?,
                brush: row.get(16)?,
                bounds: Bounds::new(point(row, 3)?, point(row, 6)?),
                spawn,
                speed_limit: row.get(14)?,
            };
            z.validate()?;
            zones.push(z);
        }
        Ok(zones)
    }
    fn existing_map(&self, name: &str, directory: u32) -> Result<Option<MapId>> {
        Ok(self
            .db
            .query_row(
                "SELECT map_id FROM map_packages WHERE name=?1 AND directory_revision=?2",
                params![name, directory],
                |r| Ok(MapId(r.get(0)?)),
            )
            .optional()?)
    }

    fn access(&self) -> Option<&Access> {
        self.access.as_ref()
    }
    fn lookup(&self, principal: Principal) -> Result<Lookup> {
        principal.validate()?;
        let tx = self.db.unchecked_transaction()?;
        authority::Tx::Sqlite(&tx).check_blocks(&principal, self.sanction_key.as_ref())?;
        let id = tx
            .query_row(
                "SELECT account_id FROM identities WHERE issuer=? AND provider=? AND subject=?",
                params![principal.issuer, principal.provider, principal.subject],
                |r| r.get(0).map(AccountId),
            )
            .optional()?;
        let access = std::sync::Arc::new(admin_sql::read(&tx)?);
        // Keep expiry cleanup even for a lookup that cannot allocate.
        tx.commit()?;
        let id = id.context("unknown principal")?;
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        let _ = send.try_send(Ok(Admission { id, access }));
        Ok(Lookup(recv))
    }
    fn standing(&self, id: AccountId) -> Option<u32> {
        self.db.query_row("SELECT rank FROM (
            SELECT player, row_number() OVER (ORDER BY COUNT(DISTINCT map) DESC,player) AS rank
            FROM records WHERE player>0 AND style=? AND track=0 AND stage=0 AND status<>'legacy' GROUP BY player
        ) WHERE player=?",params![Style::Normal.wire_id(),id.0],|r|r.get(0)).ok()
    }
    fn completed(&self, map: MapId, player: PlayerId, style: Style) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT 1 FROM records WHERE status<>'legacy' AND map=? AND player=? AND style=? AND track=0 AND stage=0 LIMIT 1")?
            .exists(params![map.0,player.0,style.wire_id()])?)
    }
    fn catalog_index(&self) -> Result<std::sync::Arc<[MapRow]>> {
        let mut query = self.db.prepare(
            "SELECT name,current_id,tier FROM catalog LEFT JOIN map_tiers ON map=current_id",
        )?;
        let mut rows = query.query([])?;
        let mut catalog = Vec::new();
        while let Some(r) = rows.next()? {
            ensure!(catalog.len() < 65_536, "excessive catalog");
            catalog.push(MapRow::new(
                r.get(0)?,
                r.get::<_, Option<i64>>(1)?.map(MapId),
                r.get(2)?,
            )?);
        }
        Ok(MapRow::index(catalog))
    }
}

impl RecordSink for Sqlite {
    fn submit(&mut self, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome> {
        self.submit_capture(run, splits, replay, None)
    }
    fn submit_capture(
        &mut self,
        run: Run,
        splits: &[Split],
        replay: Option<&[u8]>,
        inputs: Option<&[u8]>,
    ) -> Result<Outcome> {
        validate_attempt(&run, splits, replay)?;
        blob::staged(|force| {
            let media = blob::Prepared::stage(
                self.blobs.as_ref(),
                run,
                replay,
                inputs,
                Retention::default(),
                || preflight(&self.db, run, force),
            )?;
            let inline = if self.blobs.is_none() { replay } else { None };
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = insert(&tx, media, run, splits, inline, RecordGate::default(), 0)?;
            tx.commit()?;
            Ok(result)
        })
    }
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>> {
        let first = batch.first().context("empty record batch")?;
        self.commit_checked(batch, RecordGate::candidates(batch, first.run.board.map)?)
    }
    fn commit_checked(
        &mut self,
        batch: &[Submission],
        gate: RecordGate<'_>,
    ) -> Result<Vec<Outcome>> {
        gate.check_batch(batch)?;
        blob::staged(|force| {
            let staged = batch
                .iter()
                .map(|v| {
                    blob::Prepared::stage(
                        self.blobs.as_ref(),
                        v.run,
                        v.replay.as_deref(),
                        v.inputs.as_deref(),
                        v.retention,
                        || preflight(&self.db, v.run, force),
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut results = Vec::with_capacity(batch.len());
            for (index, (v, media)) in batch.iter().zip(staged).enumerate() {
                let inline = if self.blobs.is_none() {
                    v.replay.as_deref()
                } else {
                    None
                };
                results.push(insert(&tx, media, v.run, &v.splits, inline, gate, index)?);
            }
            tx.commit()?;
            Ok(results)
        })
    }

    fn writer(&mut self) -> Option<BatchPort> {
        // Direct connections are synchronous. serve() moves the connection to a writer.
        None
    }
}

impl AdminPort for Sqlite {
    fn account(&mut self, id: AccountId, provider: &str, name: &str) -> Result<()> {
        validate_account(id, provider, name)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: Option<String> = tx
            .query_row(
                "SELECT provider FROM identities WHERE account_id=?",
                [id.0],
                |r| r.get(0),
            )
            .optional()?;
        ensure!(
            current.as_deref().is_none_or(|p| p == provider),
            "account already bound to another provider"
        );
        ensure!(
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM erased_accounts WHERE account_id=?)",
                [id.0],
                |r| r.get::<_, bool>(0)
            )?,
            "account erased"
        );
        if tx.execute("INSERT INTO players(id,display_name) VALUES(?,?) ON CONFLICT(id) DO UPDATE SET display_name=excluded.display_name WHERE display_name<>excluded.display_name",params![id.0,name])?>0 && current.is_some() {
            authority::Tx::Sqlite(&tx).publish(publication::RENAME,id.0)?;
        }
        if current.is_none() {
            tx.execute(
                "INSERT INTO identities VALUES('@device',?,?,?)",
                params![provider, id.0.to_string(), id.0],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = authority::Tx::Sqlite(&tx).resolve(p, self.sanction_key.as_ref())?;
        let access = admin_sql::read(&tx)?;
        tx.commit()?;
        Ok((id, access))
    }
    fn moderate(&mut self, d: Decision) -> Result<()> {
        admin_sql::apply(self, d)
    }
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()> {
        tier.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO map_tiers(map,tier,provenance) VALUES(?,?,?) ON CONFLICT(map) DO UPDATE SET tier=excluded.tier,provenance=excluded.provenance",params![map.0,tier.tier,tier.provenance])?;
        authority::Tx::Sqlite(&tx).publish(publication::RULES, map.0)?;
        authority::Tx::Sqlite(&tx).publish(publication::CATALOG, 0)?;
        tx.commit()?;
        Ok(())
    }
    fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        status: authority::Eligibility,
        reason: &str,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        authority::Tx::Sqlite(&tx).review(id, actor, status, reason, self.verify_scope)?;
        tx.commit()?;
        Ok(())
    }
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        ensure!(zones.len() <= MAX_ZONES, "too many zones");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_zones(&tx, map, zones)?;
        authority::Tx::Sqlite(&tx).publish(publication::RULES, map.0)?;
        tx.commit()?;
        Ok(())
    }
    fn map(&mut self, name: &str, revision: u32) -> Result<MapId> {
        self.resolve_map(name, revision, None)
    }
    fn map_gameplay(&mut self, name: &str, revision: u32, gameplay: Hash) -> Result<MapId> {
        self.resolve_map(name, revision, Some(gameplay))
    }
    fn mount(&mut self, revision: Revision) -> Result<Option<Hash>> {
        let Some(store) = &mut self.blobs else {
            return Ok(None);
        };
        let object = store.install(&revision)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        authority::Tx::Sqlite(&tx).revision(object)?;
        tx.commit()?;
        store.mounted(object);
        Ok(Some(object.packed))
    }
    fn unmount(&mut self, c: ContentIdentity) {
        if let Some(b) = &mut self.blobs {
            b.unmount(c);
        }
    }

    fn provisioned(&self, id: AccountId) -> bool {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM identities WHERE account_id=? AND provider<>'legacy')",
                [id.0],
                |r| r.get(0),
            )
            .unwrap_or(false)
    }
}

impl MediaReader for Sqlite {
    fn read_media(&self, id: archive::MediaId) -> Result<archive::Media> {
        archive::Reader::Sqlite(self).media(id)
    }
    fn replay(&self, record: RecordId) -> Result<Vec<u8>> {
        self.provenance(record)?.check_media()?;
        if let Some(store) = &self.blobs
            && let Some(sha256) = self
                .db
                .query_row(
                    "SELECT cgh_sha256 FROM records WHERE id=? AND cgh_sha256 IS NOT NULL",
                    [record.0],
                    |r| r.get::<_, Hash>(0),
                )
                .optional()?
        {
            return store
                .get(Blob {
                    kind: Kind::Ghost,
                    sha256,
                })?
                .context("missing ghost blob");
        }
        ensure!(
            self.db
                .prepare_cached("SELECT 1 FROM records WHERE id=?")?
                .exists([record.0])?,
            "record unavailable"
        );
        self.inline_replay(record)
    }

    fn request_media(&self, job: archive::Request) -> Result<()> {
        (job.done)(self.read_media(job.id));
        Ok(())
    }
}

impl Backend for Sqlite {
    fn pending_proof(&mut self, cursor: &mut i64) -> Result<Option<archive::PendingProof>> {
        archive::Reader::Sqlite(self).pending(cursor)
    }
    fn finish_verification(
        &mut self,
        id: RecordId,
        proof: Result<ProofReport, &str>,
    ) -> Result<authority::VerificationOutcome> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcome = authority::Tx::Sqlite(&tx).finish_verification(id, proof)?;
        tx.commit()?;
        Ok(outcome)
    }
    fn durability(&self) -> Durability {
        if self.blobs.is_some() {
            Durability::SqliteWal
        } else {
            Durability::Volatile
        }
    }
    fn cursor(&self) -> Result<i64> {
        Ok(self
            .db
            .query_row("SELECT COALESCE(max(epoch),0) FROM publication", [], |r| {
                r.get(0)
            })?)
    }
    fn changes(&mut self, after: i64) -> Result<Vec<(i32, i64, i64)>> {
        let mut q = self.db.prepare_cached(publication::CHANGES)?;
        Ok(
            q.query_map([after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?,
        )
    }
    fn refresh(&mut self, p: &mut Projection, scope: Refresh) -> Result<()> {
        use std::sync::Arc;
        let tx = self.db.unchecked_transaction()?;
        match scope {
            Refresh::Policy => p.access = Arc::new(admin_sql::read(&tx)?),
            Refresh::Rules(map) => {
                if let Some(tier) = self.tier(map)? {
                    p.tier.insert(map, tier);
                } else {
                    p.tier.remove(&map);
                }
                p.zones.insert(map, Arc::new(self.zones(map)?));
            }
            Refresh::Name(id) => {
                let name: String =
                    tx.query_row("SELECT display_name FROM players WHERE id=?", [id.0], |r| {
                        r.get(0)
                    })?;
                ensure!(valid_text(&name, 48), "bad display name");
                Arc::make_mut(&mut p.renamed).insert(id, name);
            }
            Refresh::Directory => {
                let mut query=tx.prepare("SELECT p.id,i.provider,p.display_name FROM players p JOIN identities i ON i.account_id=p.id")?;
                let mut rows = query.query([])?;
                while let Some(r) = rows.next()? {
                    let provider: String = r.get(1)?;
                    let name: String = r.get(2)?;
                    ensure!(
                        valid_text(&provider, 32) && valid_text(&name, 48),
                        "bad identity"
                    );
                    Arc::make_mut(&mut p.identities).insert(AccountId(r.get(0)?), (provider, name));
                }
            }
            Refresh::Catalog => p.catalog = self.catalog_index()?,
            Refresh::Completed(filter) => {
                p.clear_completed(filter);
                let mut query=tx.prepare("SELECT DISTINCT player,style,map FROM records WHERE status<>'legacy' AND track=0 AND stage=0 AND (?1 IS NULL OR map=?1)")?;
                let mut rows = query.query([filter.map(|m| m.0)])?;
                while let Some(r) = rows.next()? {
                    let style = Style::from_wire_id(r.get(1)?).context("invalid style")?;
                    p.complete(MapId(r.get(2)?), AccountId(r.get(0)?), style);
                }
            }
            Refresh::Scores(map, after) => {
                if after == 0 {
                    let mut query = tx.prepare(publication::UNAVAILABLE)?;
                    let ids = query
                        .query_map([map.0], |row| Ok(RecordId(row.get(0)?)))?
                        .collect::<rusqlite::Result<_>>()?;
                    p.unavailable.insert(map, Arc::new(ids));
                }
                let mut query=tx.prepare("SELECT r.id, r.player, p.display_name, r.tick_ns, r.ticks, r.elapsed_ns,
           r.jumps, r.strafes, r.sync, r.finish_speed, r.map_sha256,r.supplement_sha256,r.rules_sha256,r.track,r.stage,r.style,r.sim_version,r.provenance
            FROM records r JOIN players p ON p.id=r.player WHERE r.map=? AND r.id>? AND r.status<>'legacy' ORDER BY r.elapsed_ns,r.id")?;
                let mut rows = query.query([map.0, after])?;
                let mut bytes = 0;
                while let Some(r) = rows.next()? {
                    let b = Board {
                        sim_version: SimVersion::parse(&r.get::<_, String>(16)?)
                            .context("unknown simulation version")?,
                        map,
                        content: ContentIdentity {
                            map_sha256: r.get(10)?,
                            supplement_sha256: r.get(11)?,
                        },
                        rules: r.get(12)?,
                        track: r.get(13)?,
                        stage: r.get(14)?,
                        style: Style::from_wire_id(r.get(15)?).context("invalid style")?,
                    };
                    let rec = read_record(r, b)?;
                    if bytes < 4 * 1024 * 1024
                        && p.ghosts.len() < 32
                        && p.board(b)
                            .first()
                            .is_none_or(|old| rec.run.elapsed_ns < old.run.elapsed_ns)
                        && let Ok(frames) = self.replay(rec.id)
                    {
                        bytes += frames.len();
                        p.remember(rec.id, frames);
                    }
                    let splits = self.splits(rec.id)?;
                    validate_attempt(&rec.run, &splits, None)?;
                    p.add(rec, splits);
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn scratch(&self) -> bool {
        false
    }
    fn live(&self) -> bool {
        false
    }
    fn poll(&mut self) -> Result<bool> {
        let epoch = self.cursor()?;
        if epoch == self.epoch {
            return Ok(false);
        }
        self.access = Some(admin_sql::read(&self.db)?);
        self.epoch = epoch;
        Ok(true)
    }
}

impl Sqlite {
    pub fn blobs(&self) -> Result<&FileBlobStore> {
        self.blobs
            .as_ref()
            .context("volatile database has no blob directory")
    }
    pub fn provenance(&self, id: RecordId) -> Result<Provenance> {
        let label: String =
            self.db
                .query_row("SELECT provenance FROM runs WHERE id=?", [id.0], |r| {
                    r.get(0)
                })?;
        Provenance::parse(&label)
    }
    // Archive reads already checked run eligibility. Inline tapes, like
    // external blobs, survive replacement of the player's leaderboard row.
    pub(super) fn inline_replay(&self, record: RecordId) -> Result<Vec<u8>> {
        self.db
            .query_row(
                "SELECT frames FROM ghosts WHERE record=? AND length(frames) BETWEEN 1 AND ?",
                params![record.0, MAX_REPLAY as u32],
                |r| r.get(0),
            )
            .optional()?
            .context("missing or oversized replay")
    }

    pub(super) fn archived(
        &self,
        id: RecordId,
    ) -> Result<(Record, Option<Hash>, Option<Hash>, String)> {
        let provenance = if self
            .db
            .query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?
            < 10
        {
            "CASE WHEN r.sim_version='legacy' AND r.cin_sha256 IS NULL THEN 'unknown_legacy' ELSE 'verified_carve' END"
        } else {
            "r.provenance"
        };
        let mut q=self.db.prepare(&format!("SELECT r.id,r.player,p.display_name,r.tick_ns,r.ticks,r.elapsed_ns,r.jumps,r.strafes,r.sync,r.finish_speed,
            r.map,r.map_sha256,r.supplement_sha256,r.rules_sha256,r.track,r.stage,r.style,r.cin_sha256,r.sim_version,r.cgh_sha256,r.status,{provenance} AS provenance
            FROM runs r JOIN players p ON p.id=r.player WHERE r.id=?"))?;
        let mut rows = q.query([id.0])?;
        let row = rows.next()?.context("unknown run")?;
        let board = Board {
            sim_version: SimVersion::parse(&row.get::<_, String>(18)?)
                .context("invalid simulation version")?,
            map: MapId(row.get(10)?),
            content: ContentIdentity {
                map_sha256: row.get(11)?,
                supplement_sha256: row.get(12)?,
            },
            rules: row.get(13)?,
            track: row.get(14)?,
            stage: row.get(15)?,
            style: Style::from_wire_id(row.get(16)?).context("invalid style")?,
        };
        Ok((
            read_record(row, board)?,
            row.get(17)?,
            row.get(19)?,
            row.get(20)?,
        ))
    }
    pub(super) fn input_bytes(&self, id: RecordId, sha256: Hash) -> Result<Vec<u8>> {
        // Immutable v8 holdouts predate the optional column.
        let inline = match self
            .db
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?
        {
            8 => None,
            _ => self
                .db
                .query_row("SELECT cin_inline FROM runs WHERE id=?", [id.0], |r| {
                    r.get(0)
                })?,
        };
        blob::retained(self.blobs()?, sha256, inline)
    }
    pub fn stored_inputs(&self, id: RecordId) -> Result<(Run, Vec<Split>, Vec<u8>)> {
        let (record, cin, _, _) = self.archived(id)?;
        record.provenance.check_media()?;
        let run = record.run;
        let sha256 = cin.context("no retained input stream for this run")?;
        let bytes = self.input_bytes(id, sha256)?;
        Ok((run, self.splits(id)?, bytes))
    }
    /// Only immutable pre-v10 archives resolve through the legacy pair.
    /// A v10 NULL pin has no evidence for a later mount.
    pub fn run_revision(&self, id: RecordId) -> Result<Vec<u8>> {
        let version: u32 = self.db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 10 {
            let content = self.db.query_row("SELECT map_sha256,supplement_sha256 FROM runs WHERE id=? AND sim_version<>'legacy'",[id.0],|r|Ok(ContentIdentity{map_sha256:r.get(0)?,supplement_sha256:r.get(1)?}))?;
            return self.stored_revision(content);
        }
        self.provenance(id)?.check_media()?;
        let packed = self.db.query_row("SELECT r.revision_sha256 FROM runs r JOIN sim_revision_objects o
            ON o.packed_sha256=r.revision_sha256 AND o.map_sha256=r.map_sha256 AND o.supplement_sha256=r.supplement_sha256
            WHERE r.id=?", [id.0], |r|r.get(0)).optional()?.context("no pinned simulation revision")?;
        self.blobs()?
            .get(Blob {
                kind: Kind::Simulation,
                sha256: packed,
            })?
            .context("archived revision unavailable")
    }
    /// Current mount only. Historical verification uses run_revision.
    pub fn stored_revision(&self, content: ContentIdentity) -> Result<Vec<u8>> {
        let sha256:Hash=self.db.query_row("SELECT revision_sha256 FROM sim_revisions WHERE map_sha256=? AND supplement_sha256=?",params![content.map_sha256,content.supplement_sha256], |r|r.get(0)).optional()?.context("no archived revision, supply original map")?;
        self.blobs()?
            .get(Blob {
                kind: Kind::Simulation,
                sha256,
            })?
            .context("archived revision unavailable")
    }
    pub fn gc(&mut self, delete: bool) -> Result<(usize, u64)> {
        let store = self.blobs.as_mut().context("no store")?;
        store.with_gc(delete, |store| {
            let tx = self.db.transaction_with_behavior(if delete {
                TransactionBehavior::Immediate
            } else {
                TransactionBehavior::Deferred
            })?;
            let keep = archive::maintenance::references(&mut authority::Tx::Sqlite(&tx), 10)?;
            let result = store.sweep(&keep, delete)?;
            tx.commit()?;
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::SystemTime};

    fn test_run(board: Board, player: PlayerId, ticks: u32) -> Run {
        Run {
            board,
            player,
            rate: TickRate::Hundred,
            ticks,
            elapsed_ns: u64::from(ticks) * 10_000_000,
            jumps: 7,
            strafes: 34,
            sync: 8421,
            finish_speed: Some(65533),
        }
    }

    fn board(map: MapId) -> Board {
        Board {
            sim_version: SimVersion::Legacy,
            map,
            track: 0,
            stage: 0,
            style: Style::Normal,
            content: Default::default(),
            rules: legacy_rules(u64::MAX),
        }
    }

    #[test]
    fn one_transaction_orders_a_tie_and_rolls_back_every_record_on_failure() -> Result<()> {
        let mut db = Sqlite::memory()?;
        assert!(db.writer().is_none());
        let b = board(db.map("course", 1)?);
        let a = db.player("a")?;
        let z = db.player("z")?;
        let make = |player| Submission {
            ticket: Ticket::default(),
            expected_course: [0; 32],
            retention: Retention::default(),
            verifier: None,
            run: test_run(b, player, 130),
            inputs: None,
            splits: vec![].into(),
            replay: Some(vec![9]),
        };
        let mut later = make(z);
        later.replay = Some(Vec::new());
        assert!(db.commit(&[make(a), later]).is_err());
        assert!(db.best(b, None)?.is_none());
        let saved = db.commit(&[make(a), make(z)])?;
        assert!(saved[0].world_record && !saved[1].world_record);
        assert!(saved[1].saved.is_some());
        assert_eq!(saved[1].previous_world_ns, Some(1_300_000_000));
        assert_eq!(db.best(b, None)?.context("WR")?.run.player, a);
        let another = Board {
            sim_version: SimVersion::BhopV1,
            ..b
        };
        assert!(db.best(another, None)?.is_none());
        let mut v = make(z);
        v.run.board = another;
        v.run.ticks += 1;
        v.run.elapsed_ns += 10_000_000;
        assert!(db.commit(&[v])?[0].world_record);
        assert!(
            db.db
                .execute("UPDATE runs SET sim_version='other'", [])
                .is_err()
        );
        assert_eq!(
            db.best(another, None)?.context("versioned WR")?.run.player,
            z
        );
        Ok(())
    }

    #[test]
    fn immutable_archive_leaves_no_sidecars_and_rejects_pending_wal() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
        fs::create_dir_all(&root)?;
        let dir = root.join(format!(
            "snapshot-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
        fs::create_dir(&dir)?;
        let path = dir.join("frozen %23 #.sqlite");
        let mut writer = Sqlite::open(&path)?;
        let id = writer.player("stored")?;
        assert!(Sqlite::immutable(&path).is_err());
        drop(writer);
        let before = fs::read(&path)?;
        let db = Sqlite::immutable(&path)?;
        assert_eq!(
            db.db.query_row(
                "SELECT id FROM players WHERE display_name='stored'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            id.0
        );
        assert!(db.db.execute("DELETE FROM players", []).is_err());
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        assert!(
            FileBlobStore::db_root(&path)
                .join(".carve-realm.lock")
                .is_file()
        );
        drop(db);
        assert_eq!(fs::read(&path)?, before);
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        assert!(
            FileBlobStore::db_root(&path)
                .join(".carve-realm.lock")
                .is_file()
        );
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn volatile_media_follows_review_status_even_while_cached() -> Result<()> {
        use authority::Eligibility::{Active, Invalidated, PendingReview, Restored};
        let mut db = serve(Box::new(Sqlite::memory()?), "trial", 42)?;
        let b = board(db.map("trial", 42)?);
        let player = db.player("runner")?;
        let id = db
            .submit(test_run(b, player, 100), &[], Some(b"tape"))?
            .saved
            .context("record")?;
        let media = archive::MediaId::Record(id);
        db.read_media(media)?;
        for (status, available) in [
            (PendingReview, false),
            (Active, true),
            (Invalidated, false),
            (Restored, true),
        ] {
            db.review(id, player, status, "review")?;
            assert_eq!(db.read_media(media).is_ok(), available);
        }
        Ok(())
    }

    #[test]
    fn file_reopen_record_order_splits_and_style_separation() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
        fs::create_dir_all(&dir)?;
        let id = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos();
        let path = dir.join(format!("records-{}-{id}.sqlite", std::process::id()));
        let mut db = Sqlite::open(&path)?;
        assert_eq!(db.journal_mode()?, "wal");
        db.install_catalog(&["bhop_1".into(), "bhop_2".into(), "surf_3".into()])?;
        let map = db.map("bhop_1", 123)?;
        let a = db.player("a'lice")?;
        let b = db.player("bob")?;
        let main = board(map);
        let stage = Board { stage: 2, ..main };
        let bonus = Board { track: 3, ..main };
        for extra in [bonus, stage] {
            assert!(
                db.submit(test_run(extra, a, 51), &[], Some(b"bonus"))?
                    .world_record
            );
        }
        assert_eq!(db.maps_left(a, Style::Normal, "bhop_")?.count, 2);
        let slow = test_run(main, a, 140);
        let old = db
            .submit(slow, &[], Some(b"slow"))?
            .saved
            .context("record")?;
        let splits = [Split {
            kind: ZoneKind::Stage,
            number: 2,
            tick: 24,
            elapsed_ns: 239_000_000,
            speed: Some(51212),
        }];
        let fast = test_run(main, a, 120);
        let pr = db.submit(fast, &splits, Some(b"fast"))?;
        assert_eq!(pr.previous_personal_ns, Some(slow.elapsed_ns));
        assert!(pr.world_record && db.replay(old).is_err());
        assert_eq!(db.submit(fast, &[], Some(b"tie"))?.saved, None);
        assert!(
            db.submit(test_run(main, b, 121), &[], Some(b"second"))?
                .saved
                .is_some()
        );
        assert!(
            !db.submit(test_run(main, b, 120), &[], Some(b"tied"))?
                .world_record
        );
        assert_eq!(db.best(main, None)?.context("WR")?.run.player, a);
        let wr = test_run(main, b, 108);
        assert!(db.submit(wr, &[], Some(b"first"))?.world_record);
        drop(db);
        let mut db = Sqlite::open(&path)?;
        assert_eq!(db.player("A'LICE")?, a);
        assert_eq!(db.map("BHOP_1", 123)?, map);
        let best = db.best(main, None)?.context("WR")?;
        assert_eq!(best.run, wr);
        assert_eq!(db.replay(best.id)?, b"first");
        let personal = db.best(main, Some(a))?.context("PR")?;
        assert_eq!(personal.run, fast);
        assert_eq!(db.replay(personal.id)?, b"fast");
        assert_eq!(db.splits(personal.id)?, splits);
        assert!(
            db.best(
                Board {
                    rules: [1; 32],
                    ..main
                },
                None
            )?
            .is_none()
        );
        assert!(
            db.best(
                Board {
                    style: Style::Scroll,
                    ..main
                },
                None
            )?
            .is_none()
        );
        assert_eq!(
            db.maps_left(a, Style::Normal, "bhop_")?,
            Remaining {
                count: 1,
                total: 2,
                preview: vec!["bhop_2".into()]
            }
        );
        assert_eq!(db.maps_left(a, Style::Scroll, "")?.count, 3);
        assert_ne!(db.map("bhop_1", 124)?, map);
        assert_eq!(db.maps_left(a, Style::Normal, "")?.count, 3);
        drop(db);
        fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn roll_back_failed_replacement_and_invalid_fields() -> Result<()> {
        let mut db = Sqlite::memory()?;
        let m = db.map("map", 1)?;
        let b = board(m);
        let a = db.player("alpha")?;
        let id = db
            .submit(test_run(b, a, 50), &[], Some(b"original"))?
            .saved
            .context("record")?;
        // Simulate storage failure AFTER the new record row has been written.
        db.db.execute_batch(
            "CREATE TRIGGER reject BEFORE INSERT ON ghosts BEGIN SELECT RAISE(ABORT,'full'); END;",
        )?;
        assert!(db.submit(test_run(b, a, 40), &[], Some(b"new")).is_err());
        assert_eq!(db.best(b, None)?.context("original")?.id, id);
        assert_eq!(db.replay(id)?, b"original");
        assert!(
            db.db
                .execute_batch("UPDATE runs SET elapsed_ns=-1;")
                .is_err()
        );
        // Emulate pre-existing disk corruption bypassing schema enforcement.
        db.db.execute_batch("DROP TRIGGER immutable_run; PRAGMA ignore_check_constraints=ON; UPDATE runs SET elapsed_ns=-1;")?;
        assert!(db.best(b, None).is_err());
        assert!(db.player("bad\nname").is_err());
        Ok(())
    }

    // The v1/v4 conversion is performed by 0.4.11. Keep exercising the
    // resulting rows, including NULL speeds and disjoint legacy identities.
    fn upgraded(name: &str) -> Result<Connection> {
        let c = Connection::open_in_memory()?;
        c.execute_batch(include_str!("sqlite/v9.sql"))?;
        c.execute("INSERT INTO players VALUES(1,?)", [name])?;
        c.execute_batch(
            "INSERT INTO identities VALUES('@pre8','legacy','1',1);
             INSERT INTO maps VALUES(1,'surf_test',123);",
        )?;
        c.execute("INSERT INTO runs(id,map,map_sha256,supplement_sha256,rules_sha256,
                track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,status)
                VALUES(1,1,zeroblob(32),zeroblob(32),?,0,0,0,1,10000000,120,1200000000,6,9,7511,'legacy')",
            [legacy_rules(u64::MAX)])?;
        c.execute_batch("INSERT INTO personal_bests VALUES(1);")?;
        Ok(c)
    }

    #[test]
    fn migrate_v1_with_saved_ghost_and_no_speed_fabrication() -> Result<()> {
        let c = upgraded("Lee")?;
        c.execute_batch(
            "INSERT INTO zones VALUES(1,0,2,2,1,2,3,4,5,6,2,3,4,0,90,350,0,0);
             INSERT INTO ghosts VALUES(1,x'61736369');
             INSERT INTO splits VALUES(1,0,3,1,42,420000000,NULL);",
        )?;
        let mut db = Sqlite::init(c, None)?;
        let b = board(MapId(1));
        let zones = db.zones(MapId(1))?;
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].volume(), (0, ZoneKind::Stage, 2, 0));
        assert_eq!(zones[0].spawn.context("old spawn")?.yaw, 90.);
        assert_eq!(zones[0].brush, 0);
        let branch = Zone {
            brush: 9472,
            branch: 1,
            bounds: Bounds::new(Vec3::splat(1.), Vec3::splat(7.)),
            ..zones[0]
        };
        db.replace_zones(MapId(1), &[branch, zones[0]])?;
        assert_eq!(db.zones(MapId(1))?, [zones[0], branch]);
        let old = db.best(b, None)?.context("original record")?;
        assert_eq!(old.run.finish_speed, None);
        assert_eq!(db.splits(old.id)?[0].speed, None);
        assert_eq!(db.replay(old.id)?, b"asci");
        let run = test_run(b, PlayerId(1), 110);
        assert!(db.submit(run, &[], Some(b"")).is_err());
        let next = db.submit(run, &[], None)?;
        assert_eq!(next.previous_world_speed, None);
        assert_eq!(next.previous_world_ns, Some(1_200_000_000));
        let id = next.saved.context("PR")?;
        assert!(db.replay(id).is_err());
        assert_eq!(db.best(b, None)?.context("new")?.run, run);
        let reopened = Sqlite::init(db.db, None)?;
        assert_eq!(
            reopened.best(b, None)?.context("migration repeated")?.id,
            id
        );
        Ok(())
    }

    #[test]
    fn rank_and_page_across_ties_styles_and_updates() -> Result<()> {
        let mut db = Sqlite::memory()?;
        let b = board(db.map("surf_test", 1)?);
        let mut players = vec![];
        for (i, ticks) in [101, 100, 100, 104, 106, 108, 109].into_iter().enumerate() {
            let id = db.player(&format!("Player {i}"))?;
            db.submit(test_run(b, id, ticks), &[], None)?;
            players.push(id);
        }
        let other = db.player("unranked")?;
        db.submit(
            test_run(
                Board {
                    style: Style::Scroll,
                    ..b
                },
                other,
                70,
            ),
            &[],
            None,
        )?;
        assert_eq!(
            db.rank(b, other)?,
            Ranking {
                personal: None,
                total: 7
            }
        );
        for (j, i) in [1, 2, 0, 3, 4, 5, 6].into_iter().enumerate() {
            let rank = db.rank(b, players[i])?;
            let (place, record) = rank.personal.context("player")?;
            assert_eq!(place, j + 1);
            assert_eq!(db.top(b, j, 1)?, [record]);
        }
        assert_eq!(db.top(b, 4, 4)?.len(), 3);
        assert!(db.top(b, 0, 101).is_err());
        assert!(db.top(b, 7, 5)?.is_empty());
        let result = db.submit(test_run(b, players[4], 99), &[], None)?;
        assert_eq!(result.previous_personal_speed, Some(65533));
        assert_eq!(result.previous_world_speed, Some(65533));
        assert!(result.world_record);
        assert_eq!(db.rank(b, players[4])?.personal.context("updated")?.0, 1);
        Ok(())
    }

    #[test]
    fn zone_sets_are_atomic_and_unknown_schemas_refused() -> Result<()> {
        let mut db = Sqlite::memory()?;
        let m = db.map("map", 2)?;
        let z = Zone {
            meta: Default::default(),
            brush: 1,
            track: 1,
            kind: ZoneKind::Start,
            number: 0,
            branch: 0,
            bounds: Bounds::new(-Vec3::ONE, Vec3::ONE),
            spawn: Some(Pose::default()),
            speed_limit: 350.,
        };
        let end = Zone {
            kind: ZoneKind::Finish,
            spawn: None,
            ..z
        };
        db.replace_zones(m, &[z, end])?;
        assert_eq!(db.zones(m)?, [z, end]);
        assert!(db.replace_zones(m, &[z, z]).is_err());
        assert!(
            db.replace_zones(
                m,
                &[Zone {
                    speed_limit: f32::NAN,
                    ..end
                }]
            )
            .is_err()
        );
        assert_eq!(db.zones(m)?, [z, end]);
        db.db.execute_batch("PRAGMA user_version=12;")?;
        assert!(Sqlite::init(db.db, None).is_err());
        Ok(())
    }
    #[test]
    fn v4_migration_separates_legacy_names_from_stable_signed_accounts() -> Result<()> {
        let c = upgraded("Rider")?;
        let mut db = Sqlite::init(c, None)?;
        assert_eq!(
            db.db
                .query_row("PRAGMA user_version", [], |r| r.get::<_, u8>(0))?,
            11
        );
        let b = board(MapId(1));
        assert_eq!(
            db.best(b, None)?.context("migrated")?.run.player,
            AccountId(1)
        );
        assert!(db.account(AccountId(1), "issuer", "Rider").is_err());
        assert_ne!(db.player("Rider")?, AccountId(1));
        let id = AccountId(42);
        db.account(id, "issuer", "Rider")?;
        assert!(db.best(b, Some(id))?.is_none());
        let mut current = b;
        current.content.map_sha256 = [77; 32];
        current.content.supplement_sha256 = [89; 32];
        db.submit(test_run(current, id, 110), &[], None)?;
        db.account(id, "issuer", "New Name")?;
        assert_eq!(db.best(current, None)?.context("renamed")?.name, "New Name");
        assert!(db.account(id, "other", "New Name").is_err());
        for v in [None, Some(1), Some(8), Some(0), Some(9)] {
            let tier = MapTier {
                tier: v,
                provenance: "test import".to_owned(),
            };
            let ok = v.is_none_or(|t| (1..=8).contains(&t));
            assert_eq!(db.set_tier(current.map, tier.clone()).is_ok(), ok);
            if ok {
                assert_eq!(db.tier(current.map)?, Some(tier));
            }
        }
        current.content.supplement_sha256[0] ^= 1;
        assert!(db.best(current, None)?.is_none());
        current.content.supplement_sha256[0] ^= 1;
        current.content.map_sha256[0] ^= 1;
        assert!(db.best(current, None)?.is_none());
        Ok(())
    }

    #[test]
    fn invalidation_restores_prior_pb_splits_ghost_and_ranks_atomically() -> Result<()> {
        let mut db = Sqlite::memory()?;
        let b = board(db.map("surf_test", 42)?);
        let a = db.player("a")?;
        let other = db.player("other")?;
        let splits = [Split {
            kind: ZoneKind::Stage,
            number: 2,
            tick: 30,
            elapsed_ns: 300_000_000,
            speed: None,
        }];
        let good = db
            .submit(test_run(b, a, 150), &splits, Some(b"valid"))?
            .saved
            .context("first")?;
        let winner = db
            .submit(test_run(b, other, 125), &[], None)?
            .saved
            .context("winner")?;
        assert!(db.submit(test_run(b, a, 165), &[], None)?.saved.is_none());
        let bad = db
            .submit(test_run(b, a, 60), &[], Some(b"cheat"))?
            .saved
            .context("bad")?;
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, u32>(0))?,
            4
        );
        assert_eq!(db.rank(b, a)?.personal.context("rank")?.0, 1);
        db.db.execute_batch("CREATE TRIGGER reject_log BEFORE INSERT ON audit_log BEGIN SELECT RAISE(ABORT,'full'); END;")?;
        assert!(db.invalidate(bad, other, "reject").is_err());
        assert_eq!(db.best(b, None)?.context("before")?.id, bad);
        db.db.execute_batch("DROP TRIGGER reject_log")?;
        db.invalidate(bad, other, "confirmed")?;
        assert!(db.invalidate(bad, other, "repeat").is_err());
        assert_eq!(db.best(b, None)?.context("winner")?.id, winner);
        let (place, pb) = db.rank(b, a)?.personal.context("restored")?;
        assert_eq!((place, pb.id), (2, good));
        assert_eq!(db.splits(good)?, splits);
        assert_eq!(db.replay(good)?, b"valid");
        assert!(db.replay(bad).is_err());
        for sql in [
            "DELETE FROM runs",
            "UPDATE runs SET status='active'",
            "DELETE FROM audit_log",
            "UPDATE audit_log SET actor=0",
        ] {
            assert!(db.db.execute_batch(sql).is_err());
        }
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM audit_log", [], |r| r.get::<_, u32>(0))?,
            1
        );
        Ok(())
    }
    #[test]
    fn certified_top_ten_promotion_restages_and_large_proofs_stay_external() -> Result<()> {
        use sha2::{Digest, Sha256};
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!(
                "promotion-{}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            ));
        let store = FileBlobStore::new(&dir)?;
        let run = test_run(board(MapId(2)), AccountId(17), 100);
        let keep = Retention {
            require_cin: true,
            ..Default::default()
        };
        let stage = |raw: &[u8], top| {
            blob::Prepared::stage(Some(&store), run, None, Some(raw), keep, || Ok((true, top)))
        };
        let mut passes = 0;
        let promoted = blob::staged(|force| {
            passes += 1;
            let data = stage(b"new entry", force)?;
            assert_eq!(data.cin_inline.is_some(), !force);
            // A faster record was invalidated between preflight and the write.
            data.select(true, keep, || Ok(true))
        })?;
        assert_eq!(passes, 2);
        let large: Vec<u8> = (0..256_u32)
            .flat_map(|i| Sha256::digest(i.to_le_bytes()))
            .collect();
        let lower = stage(&large, false)?.select(true, keep, || Ok(false))?;
        for (proof, raw) in [
            (promoted, b"new entry".as_slice()),
            (lower, large.as_slice()),
        ] {
            assert!(proof.cin_inline.is_none());
            let bytes = blob::retained(&store, proof.cin.context("missing proof")?, None)?;
            assert_eq!(blob::unpack_inputs(&bytes)?, raw);
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn newly_eligible_after_staging_retries_without_losing_media() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!(
                "restage-{}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            ));
        fs::create_dir_all(&dir)?;
        let file = dir.join("db.sqlite");
        let mut db = Sqlite::open(&file)?;
        let mut other = Sqlite::open(&file)?;
        let b = board(db.map("competing", 1)?);
        let id = db.player("a")?;
        let old = db
            .submit(test_run(b, id, 80), &[], None)?
            .saved
            .context("first")?;
        let run = test_run(b, id, 100);
        let mut passes = 0;
        let result = blob::staged(|force| {
            passes += 1;
            let media = blob::Prepared::stage(
                db.blobs.as_ref(),
                run,
                Some(b"ghost"),
                Some(b"input"),
                Retention::default(),
                || preflight(&db.db, run, force),
            )?;
            if !force {
                assert!(media.cgh.is_none() && media.cin.is_none());
                other.invalidate(old, id, "review")?;
            }
            let tx = db
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = insert(&tx, media, run, &[], None, RecordGate::default(), 0)?;
            tx.commit()?;
            Ok(result)
        })?;
        let new = result.saved.context("restaged PB")?;
        assert_eq!(passes, 2);
        assert_eq!(other.replay(new)?, b"ghost");
        assert_eq!(blob::unpack_inputs(&other.stored_inputs(new)?.2)?, b"input");
        assert_eq!(
            other
                .db
                .query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))?,
            2
        );
        drop((db, other));
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn file_payloads_precede_commit_and_survive_missing_ghost() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!(
                "payload-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
        fs::create_dir_all(&dir)?;
        let mut db = Sqlite::open(dir.join("db.sqlite"))?;
        let b = board(db.map("test", 1)?);
        let id = db.player("a")?;
        db.db.execute_batch("CREATE TRIGGER reject_run BEFORE INSERT ON runs BEGIN SELECT RAISE(ABORT,'disk full'); END;")?;
        assert!(
            db.submit_capture(test_run(b, id, 100), &[], Some(b"ghost"), Some(b"payload"))
                .is_err()
        );
        assert!(db.best(b, None)?.is_none());
        assert_eq!(db.gc(false)?.0, 2);
        assert_eq!(db.gc(true)?.0, 2);
        db.db.execute_batch("DROP TRIGGER reject_run")?;
        let mut last = None;
        for i in 0..11 {
            let runner = db.player(&format!("user{i}"))?;
            let result = db.submit_capture(
                test_run(b, runner, 100 + i),
                &[],
                Some(b"ghost"),
                Some(b"payload"),
            )?;
            let rec = result.saved.context("saved")?;
            assert_eq!(db.stored_inputs(rec).is_ok(), i < 10);
            last = Some(rec);
        }
        let last = last.context("PB")?;
        assert_eq!(db.gc(false)?.0, 0);
        let store = db.blobs()?;
        let id = store.put(Kind::Ghost, b"ghost")?;
        fs::remove_file(store.path(id))?;
        assert!(db.replay(last).is_err());
        assert_eq!(db.top(b, 0, 20)?.len(), 11);
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM ghosts", [], |row| row
                    .get::<_, u32>(0))?,
            0
        );
        drop(db);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}

/// Metadata available without loading a BSP or activating a simulation.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LocalMap {
    pub tier: Option<u8>,
    /// None means no known course, zero is a known linear course.
    pub stages: Option<u16>,
    pub bonuses: u16,
    pub pr_ns: Option<u64>,
}

pub fn local_library(path: &Path) -> Result<std::collections::BTreeMap<String, LocalMap>> {
    // Never call Sqlite::open here. It can migrate, create tables and open
    // the blob archive. Prefer immutable reads, except for a live WAL.
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let db = if Path::new(&wal).metadata().is_ok_and(|m| m.len() > 0) {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::ZERO)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
        ensure!(
            db.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))? == 0x43525645,
            "unknown database"
        );
        db
    } else {
        Sqlite::immutable_db(path)?
    };
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 1048576)?;
    let mut q = db.prepare(
        "SELECT c.name, t.tier,
         COUNT(DISTINCT CASE WHEN track=0 AND kind IN (0,1) THEN kind END),
         COUNT(DISTINCT CASE WHEN track=0 AND kind=2 THEN number END),
         COUNT(DISTINCT CASE WHEN track>0 AND kind=0 THEN track END),
         (SELECT MIN(elapsed_ns) FROM records r WHERE r.map=c.current_id
          AND r.player=? AND r.track=0 AND r.stage=0 AND r.style=? AND r.status<>'legacy')
         FROM catalog c LEFT JOIN map_tiers t ON t.map=c.current_id
         LEFT JOIN zones z ON z.map=c.current_id
         WHERE c.current_id IS NOT NULL GROUP BY c.name LIMIT 65536",
    )?;
    let mut rows = q.query(params![AccountId::LOCAL.0, Style::Normal.wire_id()])?;
    let mut out = std::collections::BTreeMap::new();
    while let Some(r) = rows.next()? {
        let name: String = r.get(0)?;
        if !name_ok(&name, 256) {
            continue;
        }
        let count: u16 = r.get(3)?;
        let stages = (r.get::<_, u8>(2)? == 2).then_some(if count == 0 {
            0
        } else {
            count.saturating_add(1)
        });
        out.insert(
            name.to_ascii_lowercase(),
            LocalMap {
                tier: r.get::<_, Option<u8>>(1)?.filter(|t| (1..=8).contains(t)),
                stages,
                bonuses: r.get(4)?,
                pr_ns: r
                    .get::<_, Option<i64>>(5)?
                    .and_then(|v| u64::try_from(v).ok()),
            },
        );
    }
    Ok(out)
}
