#![cfg(feature = "postgres")]
use anyhow::{Context, Result, ensure};
use carve_db::*;
use carve_sim::{Bounds, Style, TickRate, Vec3, game::ZoneMeta};
use std::time::{Duration, Instant};

fn wait(db: &mut dyn Storage, mut ok: impl FnMut(&dyn Storage) -> Result<bool>) -> Result<()> {
    let start = Instant::now();
    loop {
        db.poll()?;
        if ok(db)? {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_millis(1500),
            "worker refresh timeout"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "run inside tools/bench/pg-cluster.sh"]
fn durable_ties_ghosts_zones_and_rollback() -> Result<()> {
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    let host = std::path::PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let scratch = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    ensure!(
        host.parent() == Some(scratch.as_path())
            && host
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.starts_with("pg-test-"))
            && host.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    host.display(),
                    std::env::var("PGUSER")?
                ),
        "requires a disposable cluster"
    );
    let root = host.join("blobs");
    let store = FileBlobStore::new(root);
    let load = || serve_postgres(&dsn, store.clone(), "unit", 123, &["unit".to_string()]);
    let mut a = load()?;
    let mut b = load()?;
    let map = a.map("unit", 123)?;
    let board = Board {
        sim_version: carve_sim::SimVersion::BhopV1,
        map,
        content: ContentIdentity {
            map_sha256: [3; 32],
            supplement_sha256: [4; 32],
        },
        rules: [5; 32],
        track: 0,
        stage: 0,
        style: Style::Normal,
    };
    let (anna, bob) = (AccountId(21), AccountId(22));
    a.account(anna, "suite", "Anna")?;
    b.account(bob, "suite", "Bob")?;
    let tier = MapTier {
        tier: Some(6),
        provenance: "test".into(),
    };
    a.set_tier(map, tier.clone())?;
    let z = Zone {
        kind: ZoneKind::AutoBhop,
        track: 0,
        number: 1,
        branch: 0,
        brush: 0,
        bounds: Bounds::point(Vec3::ZERO).expand(Vec3::splat(21.)),
        speed_limit: 0.,
        spawn: None,
        meta: ZoneMeta {
            source_id: 207,
            target: "a1".try_into()?,
            phys_clamp: 0.,
        },
    };
    a.replace_zones(map, &[z])?;
    wait(&mut *b, |db| {
        Ok(db.tier(map)?.as_ref() == Some(&tier) && db.zones(map)? == [z])
    })?;
    let run = |player: AccountId, ticks: u32, byte: u8| Submission {
        ticket: Ticket::default(),
        expected_course: [0; 32],
        retention: Retention::default(),
        verifier: None,
        run: Run {
            player,
            board,
            rate: TickRate::Hundred,
            ticks,
            elapsed_ns: u64::from(ticks) * 10_000_000,
            strafes: 1,
            jumps: 2,
            sync: 9900,
            finish_speed: Some(12345),
        },
        splits: [Split {
            kind: ZoneKind::Checkpoint,
            number: 1,
            tick: 20,
            elapsed_ns: 199_999_999,
            speed: None,
        }]
        .into(),
        replay: Some(vec![byte; 66]),
        inputs: Some(vec![byte; 88]),
    };
    let wa = a.writer().context("no writer")?;
    let wb = b.writer().context("no writer")?;
    wa.dispatch(vec![run(anna, 100, 1)])?;
    wb.dispatch(vec![run(bob, 100, 2)])?;
    let out = |port: &BatchPort| -> Result<Outcome> {
        port.next(true)
            .context("no reply")?
            .result
            .map_err(|e| anyhow::anyhow!("{e}"))
    };
    let (one, two) = (out(&wa)?, out(&wb)?);
    assert_ne!(one.world_record, two.world_record);
    assert!(one.saved.is_some() && two.saved.is_some());
    let first = one.saved.min(two.saved).context("no tie")?;
    for db in [&mut *a, &mut *b] {
        wait(db, |db| Ok(db.rank(board, anna)?.total == 2))?;
        let winner = db.best(board, None)?.context("no winner")?;
        assert_eq!(winner.id, first);
        assert_eq!(
            db.replay(first)?,
            vec![if one.world_record { 1 } else { 2 }; 66]
        );
        assert_eq!(db.splits(first)?[0].number, 1);
        assert_eq!(db.maps_left(anna, Style::Normal, "")?.count, 0);
    }
    wa.dispatch(vec![run(anna, 84, 3)])?;
    let bad = out(&wa)?.saved.context("new PB")?;
    wait(&mut *b, |db| {
        Ok(db.best(board, None)?.is_some_and(|r| r.id == bad))
    })?;
    b.invalidate(bad, bob, "invalid attempt")?;
    wait(&mut *a, |db| {
        Ok(db.best(board, None)?.is_some_and(|r| r.id == first))
    })?;
    assert_eq!(
        a.best(board, Some(anna))?.context("restored PB")?.run.ticks,
        100
    );
    // Failing the second insert must roll back the entire batch.
    wa.dispatch(vec![run(anna, 71, 4), run(AccountId(999999), 70, 5)])?;
    assert!(out(&wa).is_err() && out(&wa).is_err());
    let mut c = load()?;
    assert_eq!(c.best(board, None)?.context("after reopen")?.id, first);
    assert!(c.account(anna, "different", "Anna").is_err());
    let mut sql = postgres::Client::connect(&dsn, postgres::NoTls)?;
    assert!(
        sql.execute("UPDATE carve.audit_log SET detail='no'", &[])
            .is_err()
    );
    assert!(sql.execute("DELETE FROM carve.runs", &[]).is_err());
    use carve_sim::game::{CourseRules, Map, Pose};
    let mut hull = carve_bsp::collision::CollisionBuilder::default();
    let bounds = Bounds::new(Vec3::splat(-200.), Vec3::new(200., 200., 0.));
    hull.cuboid(bounds, carve_bsp::collision::SOLID, 0)?;
    let mock = Map::compile(carve_bsp::collision::Level {
        entities: carve_bsp::Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
        collision: hull.finish(),
        models: vec![carve_bsp::Model {
            bounds,
            entity: Some(0),
            origin: Vec3::ZERO,
            rotation: carve_bsp::Mat3::IDENTITY,
            head: 0,
            faces: 0..0,
        }],
    })?;
    a.mount(mock.revision(123, 0))?;
    let mut history = incident::History::default();
    history.select(
        1,
        &std::sync::Arc::new(CourseRules::compile(
            &mock,
            0,
            Pose::default(),
            false,
            vec![],
        )?),
    );
    let chat = "1\t1\t12\tAnna\tGood run!\n";
    a.moderate(Decision {
        actor: bob,
        reason: "chat review".into(),
        action: Action::Report {
            target: anna,
            chat_context: chat.into(),
            evidence: history
                .clip(
                    admin::EvidenceSlice {
                        prefix: 0,
                        visible: 1,
                        stream: admin::Fragmented {
                            blocks: &[],
                            tail: &[0],
                            skip: 0,
                        },
                    },
                    1,
                    mock.collision.content,
                    carve_sim::Physics::BHOP,
                )
                .capture(),
        },
    })?;
    wait(&mut *a, |_| {
        Ok(sql
            .query_opt(
                "SELECT chat_context FROM carve.reports WHERE reporter=$1 AND account_id=$2",
                &[&bob.0, &anna.0],
            )?
            .is_some_and(|r| r.try_get::<_, &str>(0).ok() == Some(chat)))
    })?;
    let row=sql.query_one("SELECT count(*),count(cin_sha256),count(*) FILTER(WHERE status='invalidated') FROM carve.runs WHERE map=$1",&[&map.0])?;
    assert_eq!(
        (
            row.try_get::<_, i64>(0)?,
            row.try_get::<_, i64>(1)?,
            row.try_get::<_, i64>(2)?
        ),
        (3, 3, 1)
    );
    Ok(())
}
