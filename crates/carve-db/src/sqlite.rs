use super::*;
use anyhow::Context;
use carve_sim::{Bounds, Vec3, game::Pose};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, limits::Limit, params};
use std::{path::Path, time::Duration};

pub struct Sqlite {
    db: Connection,
    path: Option<std::path::PathBuf>,
}

fn name_ok(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}

fn kind(raw: u8) -> Result<ZoneKind> {
    ZoneKind::from_code(raw).context("invalid zone kind")
}

fn point(r: &Row, i: usize) -> Result<Vec3> {
    Ok(Vec3::new(r.get(i)?, r.get(i + 1)?, r.get(i + 2)?))
}

impl Sqlite {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(
            Connection::open(path.as_ref()).with_context(|| path.as_ref().display().to_string())?,
            Some(path.as_ref().to_owned()),
        )
    }

    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(mut db: Connection, path: Option<std::path::PathBuf>) -> Result<Self> {
        db.busy_timeout(Duration::from_millis(500))?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, (MAX_REPLAY + 65536) as i32)?;
        db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;
            PRAGMA temp_store=MEMORY; PRAGMA cache_size=-512;",
        )?;
        {
            // Serialize the version check with the updates. An interrupted
            // migration leaves both the previous tables and version intact.
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let id: i64 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
            let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if id == 0 && version == 0 {
                let empty: bool =
                    tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                        r.get(0)
                    })?;
                ensure!(empty, "database already contains unrelated tables");
                tx.execute_batch(include_str!("migrations/001.sql"))?;
            } else {
                ensure!(
                    id == 0x43525645 && (1..=4).contains(&version),
                    "unsupported database identity or version"
                );
            }
            if version < 2 {
                tx.execute_batch(include_str!("migrations/002.sql"))?;
            }
            if version < 3 {
                tx.execute_batch(include_str!("migrations/003.sql"))?;
            }
            if version < 4 {
                tx.execute_batch(include_str!("migrations/004.sql"))?;
            }
            tx.execute_batch("CREATE TABLE IF NOT EXISTS zone_meta (
                map INTEGER NOT NULL,track INTEGER NOT NULL,kind INTEGER NOT NULL,number INTEGER NOT NULL,branch INTEGER NOT NULL,
                source_id INTEGER NOT NULL,target TEXT NOT NULL,phys_clamp REAL NOT NULL,
                PRIMARY KEY(map,track,kind,number,branch),
                FOREIGN KEY(map,track,kind,number,branch) REFERENCES zones ON DELETE CASCADE
            ) STRICT, WITHOUT ROWID;")?;
            tx.commit()?;
        }
        if path.is_some() {
            let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
            ensure!(
                mode.eq_ignore_ascii_case("wal"),
                "SQLite WAL is unavailable"
            );
            db.execute_batch("PRAGMA synchronous=FULL;")?;
        }
        Ok(Self { db, path })
    }

    pub fn journal_mode(&self) -> Result<String> {
        Ok(self.db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    }
}

const SCORES: &str = "SELECT r.id, r.player, p.name, r.tick_ns, r.ticks, r.elapsed_ns,
           r.jumps, r.strafes, r.sync, r.finish_speed
    FROM records AS r INNER JOIN players AS p ON r.player=p.id
    WHERE r.map=?1 AND r.rules=?2 AND r.track=?3 AND r.stage=?4 AND r.style=?5
      AND (?6 IS NULL OR r.player=?6)
    ORDER BY r.elapsed_ns, r.id LIMIT ?7 OFFSET ?8";

fn best(db: &Connection, b: Board, player: Option<PlayerId>) -> Result<Option<Record>> {
    let mut statement = db.prepare_cached(SCORES)?;
    let mut rows = statement.query(params![
        b.map.0,
        b.rules as i64,
        b.track,
        b.stage,
        b.style as u8,
        player.map(|p| p.0),
        1,
        0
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
        name,
        run,
    })
}

impl BatchWriter for Sqlite {
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>> {
        ensure!(!batch.is_empty(), "empty record batch");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut results = Vec::with_capacity(batch.len());
        for v in batch {
            results.push(insert(&tx, v.run, &v.splits, v.replay.as_deref())?);
        }
        tx.commit()?;
        Ok(results)
    }
}

fn insert(tx: &Connection, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome> {
    run.validate()?;
    ensure!(
        replay.is_none_or(|v| !v.is_empty() && v.len() <= MAX_REPLAY),
        "invalid replay length"
    );
    ensure!(splits.len() <= MAX_ZONES, "too many splits");
    let b = run.board;
    let old = best(tx, b, Some(run.player))?;
    let world = best(tx, b, None)?;
    let mut outcome = Outcome {
        saved: None,
        previous_personal_ns: old.as_ref().map(|r| r.run.elapsed_ns),
        previous_world_ns: world.as_ref().map(|r| r.run.elapsed_ns),
        previous_personal_speed: old.as_ref().and_then(|r| r.run.finish_speed),
        previous_world_speed: world.as_ref().and_then(|r| r.run.finish_speed),
        world_record: false,
    };
    if let Some(record) = old {
        if run.elapsed_ns >= record.run.elapsed_ns {
            return Ok(outcome);
        }
        tx.execute("DELETE FROM records WHERE id=?", [record.id.0])?;
    }
    tx.execute("INSERT INTO records(map,rules,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,finish_speed)
            VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",params![b.map.0,b.rules as i64,b.track,b.stage,b.style as u8,
            run.player.0,run.rate.interval().as_nanos() as i64, run.ticks, i64::try_from(run.elapsed_ns)?,run.jumps,run.strafes,run.sync,run.finish_speed])?;
    let id = tx.last_insert_rowid();
    if let Some(frames) = replay {
        tx.execute(
            "INSERT INTO ghosts(record,frames) VALUES (?,?)",
            params![id, frames],
        )?;
    }
    if !splits.is_empty() {
        let mut add = tx.prepare("INSERT INTO splits(record,ordinal,kind,number,tick,elapsed_ns,speed) VALUES (?,?,?,?,?,?,?)")?;
        let mut last = (0, 0);
        for (i, s) in splits.iter().enumerate() {
            ensure!(
                s.tick >= last.0
                    && s.tick <= run.ticks
                    && s.elapsed_ns >= last.1
                    && s.elapsed_ns <= run.elapsed_ns,
                "unordered splits"
            );
            add.execute(params![
                id,
                i as u32,
                s.kind as u8,
                s.number,
                s.tick,
                i64::try_from(s.elapsed_ns)?,
                s.speed
            ])?;
            last = (s.tick, s.elapsed_ns);
        }
    }
    outcome.saved = Some(RecordId(id));
    outcome.world_record = outcome
        .previous_world_ns
        .is_none_or(|ns| run.elapsed_ns < ns);
    Ok(outcome)
}

impl Storage for Sqlite {
    fn player(&mut self, name: &str) -> Result<PlayerId> {
        ensure!(
            name_ok(name, 48),
            "player name must contain 1 to 48 printable bytes"
        );
        // A returning player can join while the writer is committing records.
        if let Some(id) = self
            .db
            .query_row("SELECT id FROM players WHERE name=?1", [name], |r| r.get(0))
            .optional()?
        {
            return Ok(PlayerId(id));
        }
        self.db.execute(
            "INSERT INTO players(name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
            [name],
        )?;
        Ok(PlayerId(self.db.query_row(
            "SELECT id FROM players WHERE name=?1",
            [name],
            |r| r.get(0),
        )?))
    }

    fn map(&mut self, name: &str, revision: u32) -> Result<MapId> {
        ensure!(name_ok(name, 256), "invalid map name");
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO maps(name,revision) VALUES (?1,?2) ON CONFLICT(name,revision) DO NOTHING",
            params![name, revision],
        )?;
        let id = MapId(tx.query_row(
            "SELECT id FROM maps WHERE name=?1 AND revision=?2",
            params![name, revision],
            |r| r.get(0),
        )?);
        tx.execute("INSERT INTO catalog(name,current_id) VALUES (?1,?2)
            ON CONFLICT(name) DO UPDATE SET current_id=excluded.current_id WHERE current_id IS NOT excluded.current_id",params![name,id.0])?;
        tx.commit()?;
        Ok(id)
    }

    fn catalog(&mut self, names: &[String]) -> Result<()> {
        ensure!(names.len() <= 65_536, "excessive catalog");
        let tx = self.db.transaction()?;
        {
            let mut add =
                tx.prepare("INSERT INTO catalog(name) VALUES (?1) ON CONFLICT(name) DO NOTHING")?;
            for name in names {
                ensure!(name_ok(name, 256), "invalid map in catalog");
                add.execute([name])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn maps_left(&self, player: PlayerId, style: Style, prefix: &str) -> Result<Remaining> {
        ensure!(
            prefix.len() <= 128 && !prefix.chars().any(char::is_control),
            "bad prefix"
        );
        let mut query=self.db.prepare_cached("SELECT c.name, EXISTS (
                SELECT 1 FROM records r WHERE r.map=c.current_id AND r.player=? AND r.style=? AND r.track=0 AND r.stage=0
            ) FROM catalog c WHERE instr(lower(c.name),lower(?))=1 ORDER BY c.name")?;
        let mut rows = query.query(params![player.0, style as u8, prefix])?;
        let mut remaining = Remaining {
            count: 0,
            total: 0,
            preview: vec![],
        };
        while let Some(row) = rows.next()? {
            remaining.total += 1;
            if !row.get::<_, bool>(1)? {
                remaining.count += 1;
                if remaining.preview.len() < 5 {
                    let name: String = row.get(0)?;
                    ensure!(name_ok(&name, 256), "invalid map in catalog");
                    remaining.preview.push(name);
                }
            }
        }
        Ok(remaining)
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

    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        ensure!(zones.len() <= MAX_ZONES, "too many zones");
        let tx = self.db.transaction()?;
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
                    z.kind as u8,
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
                        z.kind as u8,
                        z.number,
                        z.branch,
                        z.meta.source_id,
                        z.meta.target.as_str(),
                        z.meta.phys_clamp
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn writer(&self) -> Result<Option<Box<dyn BatchWriter>>> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        Ok(Some(Box::new(Self::open(path)?)))
    }

    fn submit(&mut self, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = insert(&tx, run, splits, replay)?;
        tx.commit()?;
        Ok(result)
    }

    fn best(&self, b: Board, player: Option<PlayerId>) -> Result<Option<Record>> {
        best(&self.db, b, player)
    }

    fn top(&self, b: Board, offset: usize, count: usize) -> Result<Vec<Record>> {
        ensure!((1..=100).contains(&count), "invalid page size");
        let mut statement = self.db.prepare_cached(SCORES)?;
        let mut rows = statement.query(params![
            b.map.0,
            b.rules as i64,
            b.track,
            b.stage,
            b.style as u8,
            Option::<i64>::None,
            count as i64,
            i64::try_from(offset)?
        ])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(read_record(row, b)?);
        }
        Ok(result)
    }

    fn rank(&self, b: Board, player: PlayerId) -> Result<Ranking> {
        let own = best(&self.db, b, Some(player))?;
        let mut query = self.db.prepare_cached(
            "SELECT count(*), count(*) FILTER (WHERE (elapsed_ns,id) < (?6,?7))
             FROM records WHERE map=?1 AND rules=?2 AND track=?3 AND stage=?4 AND style=?5",
        )?;
        let (total, faster): (i64, i64) = query.query_row(
            params![
                b.map.0,
                b.rules as i64,
                b.track,
                b.stage,
                b.style as u8,
                own.as_ref().map(|r| r.run.elapsed_ns as i64),
                own.as_ref().map(|r| r.id.0)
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

    fn replay(&self, record: RecordId) -> Result<Vec<u8>> {
        self.db
            .query_row(
                "SELECT frames FROM ghosts WHERE record=? AND length(frames) BETWEEN 1 AND ?",
                params![record.0, MAX_REPLAY as u32],
                |r| r.get(0),
            )
            .optional()?
            .context("missing or oversized replay")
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
            map,
            track: 0,
            stage: 0,
            style: Style::Normal,
            rules: u64::MAX,
        }
    }

    #[test]
    fn one_transaction_orders_a_tie_and_rolls_back_every_record_on_failure() -> Result<()> {
        let mut db = Sqlite::memory()?;
        assert!(db.writer()?.is_none());
        let b = board(db.map("course", 1)?);
        let a = db.player("a")?;
        let z = db.player("z")?;
        let make = |player| Submission {
            run: test_run(b, player, 130),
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
        db.catalog(&["bhop_1".into(), "bhop_2".into(), "surf_3".into()])?;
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
        assert!(db.best(Board { rules: 1, ..main }, None)?.is_none());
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
        db.db.execute_batch("UPDATE records SET elapsed_ns=-1;")?;
        assert!(db.best(b, None).is_err());
        assert!(db.player("bad\nname").is_err());
        Ok(())
    }

    #[test]
    fn migrate_v1_with_saved_ghost_and_no_speed_fabrication() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch(include_str!("migrations/001.sql"))?;
        c.execute_batch(
            "INSERT INTO players VALUES(1,'Lee');
             INSERT INTO maps VALUES(1,'surf_test',123);
             INSERT INTO zones VALUES(1,0,2,2,1,2,3,4,5,6,2,3,4,0,90,350);
             INSERT INTO records VALUES (1,1,-1,0,0,0,1,10000000,120,1200000000,6,9,7511,0);
             INSERT INTO ghosts VALUES(1,x'61736369');
             INSERT INTO splits VALUES(1,0,3,1,42,420000000);",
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
        db.db.execute_batch("PRAGMA user_version=9;")?;
        assert!(Sqlite::init(db.db, None).is_err());
        Ok(())
    }
}
