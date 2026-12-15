use super::*;
use anyhow::{Context, bail};
use carve_sim::Vec3;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, limits::Limit, params};
use std::{path::Path, time::Duration};

pub struct Sqlite {
    db: Connection,
}

fn name_ok(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}

fn kind(raw: u8) -> Result<ZoneKind> {
    match raw {
        0 => Ok(ZoneKind::Start),
        1 => Ok(ZoneKind::Finish),
        2 => Ok(ZoneKind::Stage),
        3 => Ok(ZoneKind::Checkpoint),
        _ => bail!("invalid zone kind"),
    }
}

fn point(r: &Row, i: usize) -> Result<Vec3> {
    Ok(Vec3::new(r.get(i)?, r.get(i + 1)?, r.get(i + 2)?))
}

impl Sqlite {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(
            Connection::open(path.as_ref()).with_context(|| path.as_ref().display().to_string())?,
            true,
        )
    }

    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, false)
    }

    fn init(mut db: Connection, file: bool) -> Result<Self> {
        db.busy_timeout(Duration::from_millis(500))?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, (MAX_REPLAY + 65536) as i32)?;
        db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;
            PRAGMA temp_store=MEMORY; PRAGMA cache_size=-512;",
        )?;
        let id: i64 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if id == 0 && version == 0 {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let empty: bool =
                tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })?;
            ensure!(empty, "database already contains unrelated tables");
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.commit()?;
        } else {
            ensure!(
                id == 0x43525645 && version == 1,
                "unsupported database identity or version"
            );
        }
        if file {
            let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
            ensure!(
                mode.eq_ignore_ascii_case("wal"),
                "SQLite WAL is unavailable"
            );
            db.execute_batch("PRAGMA synchronous=FULL;")?;
        }
        Ok(Self { db })
    }

    pub fn journal_mode(&self) -> Result<String> {
        Ok(self.db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    }
}

fn best(db: &Connection, b: Board, player: Option<PlayerId>) -> Result<Option<Record>> {
    let mut statement=db.prepare_cached("SELECT r.id, r.player, p.name, r.tick_ns, r.ticks, r.elapsed_ns, r.jumps, r.strafes, r.sync
        FROM records AS r INNER JOIN players AS p ON r.player=p.id
        WHERE r.map=?1 AND r.rules=?2 AND r.track=?3 AND r.stage=?4 AND r.style=?5
          AND (?6 IS NULL OR r.player=?6)
        ORDER BY r.elapsed_ns, r.id LIMIT 1")?;
    let mut rows = statement.query(params![
        b.map.0,
        b.rules as i64,
        b.track,
        b.stage,
        b.style as u8,
        player.map(|p| p.0)
    ])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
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
    };
    run.validate()?;
    let name: String = r.get(2)?;
    ensure!(name_ok(&name, 48), "invalid stored player");
    Ok(Some(Record {
        id: RecordId(r.get(0)?),
        name,
        run,
    }))
}

impl Storage for Sqlite {
    fn player(&mut self, name: &str) -> Result<PlayerId> {
        ensure!(
            name_ok(name, 48),
            "player name must contain 1 to 48 printable bytes"
        );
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
            spawn_x,spawn_y,spawn_z,pitch,yaw,speed_limit FROM zones WHERE map=? ORDER BY track,kind,number")?;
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
                track: row.get(0)?,
                kind: kind(row.get(1)?)?,
                number: row.get(2)?,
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
                tx.prepare("INSERT INTO zones VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")?;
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
                    z.speed_limit
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn submit(&mut self, run: Run, splits: &[Split], replay: &[u8]) -> Result<Outcome> {
        run.validate()?;
        ensure!(
            !replay.is_empty() && replay.len() <= MAX_REPLAY,
            "invalid replay length"
        );
        ensure!(splits.len() <= MAX_ZONES, "too many splits");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let b = run.board;
        let old = best(&tx, b, Some(run.player))?;
        let world = best(&tx, b, None)?;
        let mut outcome = Outcome {
            saved: None,
            previous_personal_ns: old.as_ref().map(|r| r.run.elapsed_ns),
            previous_world_ns: world.as_ref().map(|r| r.run.elapsed_ns),
            world_record: false,
        };
        if let Some(record) = old {
            if run.elapsed_ns >= record.run.elapsed_ns {
                tx.commit()?;
                return Ok(outcome);
            }
            tx.execute("DELETE FROM records WHERE id=?", [record.id.0])?;
        }
        tx.execute("INSERT INTO records(map,rules,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync)
            VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",params![b.map.0,b.rules as i64,b.track,b.stage,b.style as u8,
            run.player.0,run.rate.interval().as_nanos() as i64, run.ticks, i64::try_from(run.elapsed_ns)?,run.jumps,run.strafes,run.sync])?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO ghosts(record,frames) VALUES (?,?)",
            params![id, replay],
        )?;
        if !splits.is_empty() {
            let mut add = tx.prepare("INSERT INTO splits VALUES (?,?,?,?,?,?)")?;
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
                    i64::try_from(s.elapsed_ns)?
                ])?;
                last = (s.tick, s.elapsed_ns);
            }
        }
        tx.commit()?;
        outcome.saved = Some(RecordId(id));
        outcome.world_record = outcome
            .previous_world_ns
            .is_none_or(|ns| run.elapsed_ns < ns);
        Ok(outcome)
    }

    fn best(&self, b: Board, player: Option<PlayerId>) -> Result<Option<Record>> {
        best(&self.db, b, player)
    }

    fn splits(&self, record: RecordId) -> Result<Vec<Split>> {
        let mut q = self.db.prepare_cached(
            "SELECT kind,number,tick,elapsed_ns FROM splits WHERE record=? ORDER BY ordinal",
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
                db.submit(test_run(extra, a, 51), &[], b"bonus")?
                    .world_record
            );
        }
        assert_eq!(db.maps_left(a, Style::Normal, "bhop_")?.count, 2);
        let slow = test_run(main, a, 140);
        let old = db.submit(slow, &[], b"slow")?.saved.context("record")?;
        let splits = [Split {
            kind: ZoneKind::Stage,
            number: 2,
            tick: 24,
            elapsed_ns: 239_000_000,
        }];
        let fast = test_run(main, a, 120);
        let pr = db.submit(fast, &splits, b"fast")?;
        assert_eq!(pr.previous_personal_ns, Some(slow.elapsed_ns));
        assert!(pr.world_record && db.replay(old).is_err());
        assert_eq!(db.submit(fast, &[], b"tie")?.saved, None);
        assert!(
            db.submit(test_run(main, b, 121), &[], b"second")?
                .saved
                .is_some()
        );
        assert!(
            !db.submit(test_run(main, b, 120), &[], b"tied")?
                .world_record
        );
        assert_eq!(db.best(main, None)?.context("WR")?.run.player, a);
        let wr = test_run(main, b, 108);
        assert!(db.submit(wr, &[], b"first")?.world_record);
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
            .submit(test_run(b, a, 50), &[], b"original")?
            .saved
            .context("record")?;
        // Simulate storage failure AFTER the new record row has been written.
        db.db.execute_batch(
            "CREATE TRIGGER reject BEFORE INSERT ON ghosts BEGIN SELECT RAISE(ABORT,'full'); END;",
        )?;
        assert!(db.submit(test_run(b, a, 40), &[], b"new").is_err());
        assert_eq!(db.best(b, None)?.context("original")?.id, id);
        assert_eq!(db.replay(id)?, b"original");
        db.db.execute_batch("UPDATE records SET elapsed_ns=-1;")?;
        assert!(db.best(b, None).is_err());
        assert!(db.player("bad\nname").is_err());
        Ok(())
    }

    #[test]
    fn zone_sets_are_atomic_and_unknown_schemas_refused() -> Result<()> {
        let mut db = Sqlite::memory()?;
        let m = db.map("map", 2)?;
        let z = Zone {
            track: 1,
            kind: ZoneKind::Start,
            number: 0,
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
        assert!(Sqlite::init(db.db, false).is_err());
        Ok(())
    }
}
