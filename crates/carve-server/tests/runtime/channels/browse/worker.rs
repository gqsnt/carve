//! Exercise the real inactive-map worker through a signed peer. The seed
//! uses the same content and course identity as a loaded but unmounted map.
use super::*;
use carve_db::Board;

fn fixture(b: Board, viewer: AccountId, pg: bool) -> String {
    let digest = |v: &[u8]| {
        let hex = v.iter().map(|b| format!("{b:02x}")).collect::<String>();
        if pg {
            format!("decode('{hex}','hex')")
        } else {
            format!("X'{hex}'")
        }
    };
    format!("BEGIN;
        CREATE TEMP TABLE ladder AS WITH RECURSIVE seq(i) AS (
            SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<5001
        ) SELECT i, CASE WHEN i=4002 THEN {viewer} ELSE 100000+i END AS player FROM seq;
        INSERT INTO players(id,display_name) SELECT player,'Racer_'||i||'%' FROM ladder WHERE i<>4002;
        INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,sim_version,status,provenance)
        SELECT {map},{content},{supplement},{rules},0,0,0,player,10000000,100+(i/3),CAST(10000000 AS BIGINT)*(100+(i/3)),0,0,0,'{sim}','active','legacy_imported'
        FROM ladder ORDER BY i;
        INSERT INTO personal_bests SELECT id FROM runs WHERE map={map};
        COMMIT;",
        viewer=viewer.0, map=b.map.0, content=digest(&b.content.map_sha256),
        supplement=digest(&b.content.supplement_sha256),rules=digest(&b.rules),sim=b.sim_version.name())
}

fn exercise(mut c: ServerConfig, seed: impl FnOnce(Board, AccountId) -> Result<()>) -> Result<()> {
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let map = Text::from(&c.mapcycle[1]).ok().context("test map")?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let board = {
        let mut world = hub.load(0, &map)?;
        let slot = world.join("probe", false)?;
        world.session(slot).context("probe")?.runner.board()
    };
    let mut r = connect_with(
        &mut hub,
        0,
        "reader",
        None,
        Some(&ticket(&issuer, 510, "reader")?),
    )?;
    let (w, p) = hub.locate(sid(&r)?).context("reader")?;
    let viewer = hub.world(w).session(p).context("reader")?.runner.id;
    assert_ne!(r.info.map, map);
    let query = |jump| Ask::Records {
        map,
        board: Selector::default(),
        jump,
    };
    let Page::Records(zero) = ask(&mut hub, &mut r, 1, query(Jump::Wr))? else {
        anyhow::bail!("missing empty board")
    };
    assert_eq!((zero.total, zero.pr_rank), (0, None));
    seed(board, viewer)?;
    let before = hub.snapshot();
    let clock = hub.world(w).clock();
    let cases = [
        (Jump::Wr, 1),
        (Jump::Pr, 4002),
        (Jump::Next, 4001),
        (Jump::Group(1), 51),
        (Jump::Group(2), 251),
        (Jump::Group(3), 751),
        (Jump::Group(4), 1501),
        (Jump::Group(5), 2501),
        (Jump::Group(6), 5001),
        (Jump::Rank(3001), 3001),
        (Jump::Search(Name::from("rACer_2876%")?), 2876),
    ];
    let mut generation = zero.generation;
    for (i, (jump, rank)) in cases.into_iter().enumerate() {
        let page = ask(&mut hub, &mut r, 2 + i as u32, query(jump))?;
        let Page::Records(b) = page else {
            anyhow::bail!("{jump:?}: {page:?}")
        };
        assert_ne!(generation, b.generation);
        generation = b.generation;
        assert_eq!((b.total, b.pages, b.pr_rank), (5001, 501, Some(4002)));
        assert_eq!(b.group_cutoffs, [51, 251, 751, 1501, 2501, 5001]);
        assert_eq!(b.map.running_channel, None);
        assert!(b.can_nominate && b.map.eligible_in_current_channel);
        assert_eq!(b.highlight_rank, Some(rank));
        assert_eq!(b.page, rank.div_ceil(10));
        assert_eq!(b.rows.len(), if rank == 5001 { 1 } else { 10 });
        let selected = &b.rows[(rank as usize - 1) % 10];
        assert_eq!(selected.rank, rank);
        assert_eq!(selected.is_pr, rank == 4002);
        assert_eq!(selected.diff_ns, 10_000_000 * u64::from(rank / 3));
        if rank == 1 {
            assert_eq!(b.rows[0].elapsed_ns, b.rows[1].elapsed_ns);
            assert_ne!(b.rows[0].record_token, b.rows[1].record_token);
        }
    }
    assert!(matches!(
        ask(
            &mut hub,
            &mut r,
            20,
            Ask::ToggleGhostRecord {
                generation,
                row_index: 0
            }
        )?,
        Page::Notice(_)
    ));
    let catalog = Ask::Catalog {
        channel: Some(1),
        tiers: 0,
        query: Name::from("eazy")?,
        page: 1,
    };
    let Page::Catalog(page) = ask(&mut hub, &mut r, 21, catalog)? else {
        anyhow::bail!("missing catalog")
    };
    assert_eq!(page.rows.len(), 1);
    let row = page.rows[0];
    assert_eq!(row.map, map);
    assert_eq!(row.running_channel, None);
    assert_eq!(row.wr_ns, Some(1_000_000_000));
    assert_eq!(row.pr_ns, Some(14_340_000_000));
    assert_eq!(hub.snapshot().worlds, before.worlds);
    assert_eq!(hub.snapshot().reservations, before.reservations);
    assert!(hub.world(w).clock() > clock);
    Ok(())
}

#[test]
fn sqlite_inactive_ladder() -> Result<()> {
    let (_f, c) = fleet()?;
    let path = c.database.clone();
    exercise(c, |b, v| {
        Ok(rusqlite::Connection::open(path)?.execute_batch(&fixture(b, v, false))?)
    })
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh, disposable PostgreSQL 18 only"]
fn pg_inactive_ladder() -> Result<()> {
    let (_f, c, _primary) = pg_fleet()?;
    exercise(c, |b, v| {
        let sql = format!("SET search_path=carve,pg_catalog; {}", fixture(b, v, true));
        let status = std::process::Command::new("psql")
            .args([
                "-Xq",
                "-v",
                "ON_ERROR_STOP=1",
                "-d",
                &std::env::var("CARVE_TEST_POSTGRES")?,
                "-c",
                &sql,
            ])
            .status()?;
        ensure!(status.success(), "worker test seed failed");
        Ok(())
    })
}

/// Observe the blocked reader in PostgreSQL while the current world's
/// clock and board requests keep advancing. The lock is held until both
/// observations complete.
#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh, disposable PostgreSQL 18 only"]
fn pg_blocked_reader_leaves_active_world_responsive() -> Result<()> {
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
    };
    let (_f, c, _primary) = pg_fleet()?;
    let map = Text::from(&c.mapcycle[1]).ok().context("test map")?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut reader = connect(&mut hub, 0, "reader", None)?;
    let mut runner = connect(&mut hub, 0, "runner", None)?;
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    let sql = || {
        let mut p = Command::new("psql");
        p.args(["-XqAt", "-v", "ON_ERROR_STOP=1", "-d", &dsn]);
        p
    };
    let mut lock = sql().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut handle = lock.stdin.take().context("psql stdin")?;
    writeln!(
        handle,
        "BEGIN; SET LOCAL idle_in_transaction_session_timeout='15s'; LOCK TABLE carve.runs IN ACCESS EXCLUSIVE MODE; SELECT 1;"
    )?;
    let mut line = String::new();
    BufReader::new(lock.stdout.take().context("psql stdout")?).read_line(&mut line)?;
    ensure!(line.trim() == "1", "no lock");
    reader.browse(Request {
        serial: 1,
        ask: records(map),
    })?;
    let blocked = || -> Result<bool> {
        let query = format!(
            "SELECT count(*) FROM pg_stat_activity WHERE application_name='carve-browse-{}' AND wait_event_type='Lock'",
            std::process::id()
        );
        let reply = sql().args(["-c", &query]).output()?;
        ensure!(reply.status.success(), "pg_stat_activity");
        Ok(String::from_utf8(reply.stdout)?.trim() == "1")
    };
    let start = Instant::now();
    loop {
        pump(&mut hub, &mut reader, 2, None)?;
        if blocked()? {
            break;
        }
        ensure!(start.elapsed() < seconds(3), "inactive read did not block");
    }
    // A second visitor queues a read behind that lock, then leaves. Its
    // old result must not overwrite the next Lobby read after unlock.
    let mut departing = connect(&mut hub, 0, "departing", None)?;
    let leaving_id = sid(&departing)?;
    departing.browse(Request {
        serial: 40,
        ask: records(map),
    })?;
    pump(&mut hub, &mut departing, 3, None)?;
    let (world, slot) = hub.locate(leaving_id).context("missing session")?;
    assert!(hub.read_pending(world, slot));
    departing.browse(Request {
        serial: 41,
        ask: Ask::Leave,
    })?;
    while !departing.in_lobby() {
        pump(&mut hub, &mut departing, 1, None)?;
        ensure!(start.elapsed() < seconds(4), "Leave waited on PostgreSQL");
    }
    assert!(blocked()?);
    assert!(hub.locate(leaving_id).is_none());
    let clock = hub.world(0).clock();
    let active = runner.info.map;
    assert!(
        matches!(ask(&mut hub, &mut runner, 2, records(active))?, Page::Records(b) if b.map.map == active)
    );
    pump(&mut hub, &mut runner, 32, None)?;
    assert!(hub.world(0).clock() >= clock + 32);
    assert!(blocked()?);
    assert!(reader.take_browse().is_none());
    drop(handle);
    ensure!(lock.wait()?.success(), "release lock");
    loop {
        pump(&mut hub, &mut reader, 1, None)?;
        if let Some(reply) = reader.take_browse() {
            assert_eq!(reply.serial, 1);
            assert!(matches!(reply.page, Page::Records(b) if b.map.map == map));
            break;
        }
        ensure!(start.elapsed() < seconds(5), "reader failed to recover");
        thread::sleep(Duration::from_millis(1));
    }
    departing.browse(Request {
        serial: 42,
        ask: records(map),
    })?;
    loop {
        departing.poll_lobby()?;
        hub.step(Instant::now())?;
        if let Some(reply) = departing.take_browse() {
            assert_eq!(reply.serial, 42);
            assert!(matches!(reply.page, Page::Records(_)));
            break;
        }
        ensure!(start.elapsed() < seconds(7), "new Lobby read failed");
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh, disposable PostgreSQL 18 only"]
fn pg_browse_misses_retain_the_same_read_connection() -> Result<()> {
    let (_f, c, _primary) = pg_fleet()?;
    let map = Text::from(&c.mapcycle[1]).ok().context("test map")?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut runner = connect(&mut hub, 0, "reader", None)?;
    let pid = || -> Result<u32> {
        let sql = format!(
            "SELECT pid FROM pg_stat_activity WHERE application_name='carve-browse-{}'",
            std::process::id()
        );
        let reply = std::process::Command::new("psql")
            .args(["-XqAt", "-v", "ON_ERROR_STOP=1", "-c", &sql])
            .output()?;
        ensure!(reply.status.success(), "pg_stat_activity");
        Ok(String::from_utf8(reply.stdout)?.trim().parse()?)
    };
    assert!(matches!(
        ask(&mut hub, &mut runner, 1, records(map))?,
        Page::Records(_)
    ));
    let first = pid()?;
    for (i, (track, stage, jump, expected)) in [
        (
            0,
            0,
            Jump::Search(Name::from("unknown")?),
            "No matching player",
        ),
        (0, 0, Jump::Rank(22), "Rank outside this board"),
        (33, 0, Jump::Wr, "Unknown track"),
        (0, 99, Jump::Wr, "Unknown stage"),
    ]
    .into_iter()
    .enumerate()
    {
        let query = Ask::Records {
            map,
            board: Selector {
                track,
                stage,
                ..Default::default()
            },
            jump,
        };
        let response = ask(&mut hub, &mut runner, 2 + i as u32, query)?;
        assert!(
            matches!(response,Page::Notice(n) if n.as_str()==expected),
            "{response:?}"
        );
        assert_eq!(pid()?, first);
    }
    assert!(
        matches!(ask(&mut hub,&mut runner,6,records(Text::from("bhop_other")?))?,Page::Notice(n) if n.as_str()=="Map outside the certified pool")
    );
    assert!(matches!(
        ask(&mut hub, &mut runner, 7, records(map))?,
        Page::Records(_)
    ));
    assert_eq!(pid()?, first);
    Ok(())
}
