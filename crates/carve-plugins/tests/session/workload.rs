//! Same finish distribution under each scope. The verifier uses the live
//! runner's pinned map and CIN, including delayed entity I/O and a split.
use super::*;
use carve_db::{AccountId, StorageService, VerifierLimits, VerifyScope};
use carve_plugins::{NetworkCompetition, Setup, cin};
use carve_sim::Mode;
use std::time::{Instant, UNIX_EPOCH};

#[test]
#[ignore = "explicit verifier workload, use --release --ignored --nocapture"]
fn verifier_scope_throughput() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "verifier-{}-{}",
            std::process::id(),
            UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&root)?;
    let result = (|| {
        for name in ["bhop_fixture", "surf_fixture"] {
            for scope in [VerifyScope::TopN(10), VerifyScope::AllPbs] {
                measure(&root.join(format!("{name}-{scope:?}.db")), name, scope)?;
            }
        }
        Ok(())
    })();
    std::fs::remove_dir_all(&root)?;
    result
}

fn measure(path: &Path, name: &str, scope: VerifyScope) -> Result<()> {
    let mode = Mode::for_map(name);
    let physics = mode.physics();
    let mut start = zone(0, ZoneKind::Start, 0, 0.);
    if mode == Mode::Surf {
        start.meta.phys_clamp = 350.;
    }
    let mut db = Sqlite::open(path)?;
    let id = db.map(name, 42)?;
    db.replace_zones(
        id,
        &[
            start,
            zone(0, ZoneKind::Checkpoint, 1, 2000.),
            zone(0, ZoneKind::Finish, 0, 4500.),
        ],
    )?;
    drop(db);
    let map = Arc::new(map()?);
    let service = StorageService::sqlite_configured(
        path,
        &[name.into()],
        None,
        VerifierLimits {
            scope,
            ..Default::default()
        },
        Some(cin::verify_pending),
    )?;
    let mut host = Host::configured(
        &map,
        physics,
        service.world(name, 42)?,
        name,
        42,
        0,
        Setup::for_map(name),
    )?;
    host.set_playback_map(Arc::new(map.clone()));
    host.network(NetworkCompetition::Ranked)?;
    host.start_writer()?;
    // Serial receipts fix tie order. Each group has a new WR and 15 ties.
    let begin = Instant::now();
    for index in 0..128 {
        let mut runner = host.join_as(&map, AccountId(101 + index), "suite", "Pilot", false)?;
        let cmd = UserCmd {
            forward: 100. + 10. * (index / 16) as f32,
            buttons: buttons::FORWARD,
            ..runner.player.look()
        };
        for _ in 0..8000 {
            host.step(&map, &mut runner, cmd)?;
            if runner.phase() == Phase::Finished {
                break;
            }
        }
        assert_eq!(runner.phase(), Phase::Finished);
        host.dispatch_records()?;
        let receipt = host.next_receipt(true).context("missing receipt")?;
        assert!(receipt.failure().is_none(), "{:?}", receipt.failure());
        host.confirm(&map, &mut runner, &receipt)?;
        assert!(runner.pr_ns().is_some());
        host.leave(&map, &runner);
    }
    let wall_ns = begin.elapsed().as_nanos();
    let c = service.counters();
    for count in [
        &c.errors,
        &c.rejected,
        &c.deferred,
        &c.pending_backfill,
        &c.backfill_ns,
    ] {
        assert_eq!(count.load(Ordering::Acquire), 0);
    }
    let [wr, top, pb, checked, commands, ns] = [
        &c.candidates_wr,
        &c.candidates_top_n,
        &c.candidates_pb,
        &c.verified,
        &c.commands,
        &c.live_ns,
    ]
    .map(|v| v.load(Ordering::Acquire));
    let expected = if scope == VerifyScope::AllPbs {
        [8, 0, 120]
    } else {
        [8, 72, 0]
    };
    assert_eq!([wr, top, pb], expected);
    assert_eq!(checked, wr + top + pb);
    assert!(ns > 0 && commands >= 1000 * checked);
    println!(
        "verifier map={name} hz={} scope={scope:?} finishes=128 wr={wr} top_n={top} pb={pb} verified={checked} rejected=0 deferred=0 commands={commands} live_ns={ns} commands_per_second={:.0} wall_ns={wall_ns}",
        physics.rate.label(),
        commands as f64 * 1e9 / ns as f64
    );
    Ok(())
}
