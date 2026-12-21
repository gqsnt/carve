use super::*;
use authority::{Eligibility, Operation};
use std::sync::atomic::Ordering::Acquire;

// The actual CIN decoder and monitor are exercised by the plugin session tests.
// Here each successful verifier returns distinct, observable audit data.
fn observed(commands: u32) -> ProofReport {
    ProofReport {
        commands,
        cadence: 1,
        reversals: 2,
        yaw_snap: 3,
    }
}

fn promoted(r: &archive::Recording, pin: ProofPin) -> Result<ProofReport> {
    ensure!(
        pin == ProofPin::Promoted
            && !r.revision.is_empty()
            && blob::unpack_inputs(&r.data)? == b"LCL1 fixture",
        "wrong promoted recording"
    );
    Ok(observed(r.run.ticks))
}

fn scalar(source: &hub::Source, sql: &str) -> Result<i64> {
    Ok(match source {
        hub::Source::Sqlite(path) => {
            rusqlite::Connection::open(path)?.query_row(sql, [], |r| r.get(0))?
        }
        #[cfg(feature = "postgres")]
        hub::Source::Postgres(dsn) => {
            let mut c = postgres::Client::connect(dsn, postgres::NoTls)?;
            c.batch_execute("SET search_path=carve,pg_catalog")?;
            c.query_one(sql, &[])?.try_get(0)?
        }
    })
}

fn exercise(pg: bool, stage: u16, scope: VerifyScope) -> Result<()> {
    let mut f = Fixture::new()?;
    let limits = VerifierLimits {
        scope,
        ..Default::default()
    };
    f.use_queue(pg, limits, None)?;
    f.board.stage = stage;
    let source = hub::Source::Sqlite(f.dir.0.join("queue.db"));
    #[cfg(feature = "postgres")]
    let source = if pg {
        hub::Source::Postgres(postgres_dsn()?)
    } else {
        source
    };
    let top = match scope {
        VerifyScope::Wr => 1,
        VerifyScope::TopN(n) => u32::from(n),
        VerifyScope::AllPbs => 11,
    };
    for player in 5..=top + 1 {
        f.world
            .account(AccountId(player.into()), "test", &format!("Player{player}"))?;
    }
    let mut first = None;
    let mut last = None;
    let mut commands = 0u64;
    let reported: Verifier = Arc::new(|r| Ok(observed(r.run.ticks)));
    for place in 1..=top + 1 {
        // The extra player ties the cutoff but has a later record ID.
        let ticks = 100 + place.min(top);
        f.send(f.row(place.into(), ticks, reported.clone()))?;
        let result = saved(f.next()?)?;
        assert_eq!(result.world_record, place == 1);
        let id = result.saved.context("PB not saved")?;
        first.get_or_insert(id);
        last = Some(id);
        if place <= top || scope == VerifyScope::AllPbs {
            commands += u64::from(ticks);
        }
    }
    f.send(f.row(1, 200, Arc::new(|_| bail!("non-PB was verified"))))?;
    assert!(saved(f.next()?)?.saved.is_none());
    let counters = f.service.counters();
    assert_eq!(counters.commands.load(Acquire), commands);
    assert!(counters.live_ns.load(Acquire) > 0);
    assert_eq!(counters.candidates_wr.load(Acquire), 1);
    assert_eq!(
        counters.candidates_top_n.load(Acquire),
        match scope {
            VerifyScope::TopN(n) => u64::from(n - 1),
            _ => 0,
        }
    );
    assert_eq!(
        counters.candidates_pb.load(Acquire),
        if scope == VerifyScope::AllPbs {
            top.into()
        } else {
            0
        }
    );
    assert_eq!(counters.rejected.load(Acquire), 0);
    assert_eq!(counters.deferred.load(Acquire), 0);
    let first = first.context("no WR")?;
    let last = last.context("no last PB")?;
    let audits = |id: RecordId, ticks| {
        scalar(
            &source,
            &format!(
                "SELECT count(*) FROM audit_log a JOIN audit_detail d ON d.event=a.id
        WHERE a.actor=0 AND a.action='verified_run' AND a.detail='run {}'
        AND d.body='commands={ticks} cadence=1 reversals=2 yaw_snap=3'",
                id.0
            ),
        )
    };
    assert_eq!(audits(first, 101)?, 1);
    assert_eq!(
        audits(last, 100 + top)?,
        i64::from(scope == VerifyScope::AllPbs)
    );
    let pending = || {
        scalar(
            &source,
            &format!("SELECT count(*) FROM runs WHERE stage={stage} AND status='pending_review'"),
        )
    };
    // Exercise both staff and offline review paths.
    if scope == VerifyScope::TopN(10) {
        f.world
            .review(first, AccountId(1), Eligibility::Invalidated, "withdraw")?;
        let start = Instant::now();
        while pending()? == 0 {
            f.world.poll()?;
            ensure!(start.elapsed() < LIMIT, "missing staff promotion");
            std::thread::sleep(Duration::from_millis(5));
        }
    } else {
        authority::manage_scoped(
            source.clone(),
            Operation::Review(first, Eligibility::Invalidated),
            None,
            None,
            scope,
        )?;
    }
    if scope == VerifyScope::AllPbs {
        assert_eq!(pending()?, 0, "verified PB was held again");
        return Ok(());
    }
    assert_eq!(pending()?, 1);
    assert_eq!(
        scalar(
            &source,
            &format!("SELECT count(*) FROM records WHERE id={}", last.0)
        )?,
        0
    );
    assert_eq!(
        scalar(
            &source,
            &format!(
                "SELECT count(*) FROM audit_log WHERE action='verify_run' AND detail='run {}'",
                last.0
            )
        )?,
        1
    );
    drop((f.port, f.world, f.service));
    let resumed = queue(&f.dir.0, pg, limits, Some(promoted))?;
    let counters = resumed.counters();
    let start = Instant::now();
    while counters.verified.load(Acquire) != 1 || counters.pending_backfill.load(Acquire) != 0 {
        ensure!(start.elapsed() < LIMIT, "missing backfill");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(audits(last, 100 + top)?, 1);
    assert_eq!(counters.commands.load(Acquire), u64::from(100 + top));
    assert!(counters.backfill_ns.load(Acquire) > 0);
    assert_eq!(
        scalar(
            &source,
            &format!("SELECT count(*) FROM records WHERE id={}", last.0)
        )?,
        1
    );
    Ok(())
}

fn legacy(pg: bool) -> Result<()> {
    let mut f = Fixture::new()?;
    f.use_queue(pg, VerifierLimits::default(), None)?;
    f.board.stage = 5;
    let source = hub::Source::Sqlite(f.dir.0.join("queue.db"));
    #[cfg(feature = "postgres")]
    let source = if pg {
        hub::Source::Postgres(postgres_dsn()?)
    } else {
        source
    };
    let manage = |op| authority::manage(source.clone(), op);
    f.send(f.row(1, 100, pass()))?;
    let wr = saved(f.next()?)?.saved.context("missing WR")?;
    manage(Operation::ImportLegacyRun(f.row(2, 110, pass()).run))?;
    manage(Operation::Review(wr, Eligibility::Invalidated))?;
    assert_eq!(
        scalar(
            &source,
            "SELECT count(*) FROM records WHERE stage=5 AND provenance='legacy_imported' AND status='active'"
        )?,
        1
    );
    // Also cover an old row with an untrusted input digest. Provenance is
    // authoritative even if a legacy row happens to reference input data.
    let insert = "INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,
            ticks,elapsed_ns,jumps,strafes,sync,finish_speed,sim_version,cin_sha256,provenance)
        SELECT map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,3,tick_ns,
            120,1200000000,jumps,strafes,sync,finish_speed,sim_version,cin_sha256,'unknown_legacy'
        FROM runs WHERE stage=5 AND player=1;
        INSERT INTO personal_bests SELECT id FROM runs WHERE stage=5 AND player=3;";
    match &source {
        hub::Source::Sqlite(path) => rusqlite::Connection::open(path)?.execute_batch(insert)?,
        #[cfg(feature = "postgres")]
        hub::Source::Postgres(dsn) => postgres::Client::connect(dsn, postgres::NoTls)?
            .batch_execute(&format!("SET search_path=carve,pg_catalog;{insert}"))?,
    }
    let second = RecordId(scalar(
        &source,
        "SELECT id FROM records WHERE stage=5 AND player=2",
    )?);
    manage(Operation::Review(second, Eligibility::Invalidated))?;
    assert_eq!(
        scalar(
            &source,
            "SELECT count(*) FROM records WHERE stage=5 AND provenance='unknown_legacy' AND status='active'"
        )?,
        1
    );
    assert_eq!(
        scalar(
            &source,
            "SELECT count(*) FROM runs WHERE stage=5 AND status='pending_review'"
        )?,
        0
    );
    Ok(())
}

// This board predates all-PB verification. Withdrawing the fastest attempt
// exposes two older PBs of the same player in turn. An unrelated PB stays put.
fn previous_personal(pg: bool) -> Result<()> {
    let mut f = Fixture::new()?;
    f.use_queue(pg, VerifierLimits::default(), None)?;
    f.board.stage = 6;
    let source = hub::Source::Sqlite(f.dir.0.join("queue.db"));
    #[cfg(feature = "postgres")]
    let source = if pg {
        hub::Source::Postgres(postgres_dsn()?)
    } else {
        source
    };
    let submit = |player, ticks| -> Result<_> {
        f.send(f.row(player, ticks, pass()))?;
        saved(f.next()?)?.saved.context("missing personal best")
    };
    let fastest = submit(1, 100)?;
    let old = submit(2, 300)?;
    let previous = submit(2, 150)?;
    let unaffected = submit(3, 200)?;
    let withdrawn = submit(2, 90)?;
    authority::manage_scoped(
        source.clone(),
        Operation::Review(withdrawn, Eligibility::Invalidated),
        None,
        None,
        VerifyScope::AllPbs,
    )?;
    for id in [old, previous] {
        assert_eq!(
            scalar(
                &source,
                &format!(
                    "SELECT count(*) FROM runs WHERE status='pending_review' AND id={}",
                    id.0
                )
            )?,
            1
        );
    }
    for id in [fastest, unaffected] {
        assert_eq!(
            scalar(
                &source,
                &format!("SELECT count(*) FROM records WHERE id={}", id.0)
            )?,
            1
        );
    }
    // A later manual hold supersedes the earlier automatic work item.
    authority::manage(source.clone(), Operation::Review(old, Eligibility::Active))?;
    authority::manage(
        source.clone(),
        Operation::Review(old, Eligibility::PendingReview),
    )?;
    drop((f.port, f.world, f.service));
    let resumed = queue(
        &f.dir.0,
        pg,
        VerifierLimits {
            scope: VerifyScope::AllPbs,
            ..Default::default()
        },
        Some(promoted),
    )?;
    let counters = resumed.counters();
    let start = Instant::now();
    while counters.verified.load(Acquire) != 1 || counters.pending_backfill.load(Acquire) != 0 {
        ensure!(start.elapsed() < LIMIT, "missing previous PB");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        scalar(&source, "SELECT id FROM records WHERE stage=6 AND player=2")?,
        previous.0
    );
    assert_eq!(
        scalar(
            &source,
            "SELECT id FROM runs WHERE stage=6 AND status='pending_review'"
        )?,
        old.0
    );
    assert_eq!(counters.commands.load(Acquire), 150);
    Ok(())
}

fn scopes(pg: bool) -> Result<()> {
    exercise(pg, 1, VerifyScope::Wr)?;
    exercise(pg, 2, VerifyScope::TopN(10))?;
    exercise(pg, 3, VerifyScope::TopN(2))?;
    exercise(pg, 4, VerifyScope::AllPbs)?;
    legacy(pg)?;
    previous_personal(pg)
}

#[test]
fn sqlite_scopes_signals_and_promotions() -> Result<()> {
    scopes(false)
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn postgres_scopes_signals_and_promotions() -> Result<()> {
    scopes(true)
}
