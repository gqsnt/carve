#![cfg(feature = "test-support")]
//! Isolate one publication turn. Setup, commits, diagnostics and the other
//! simulation phases are deliberately outside the allocation counter.
#[allow(dead_code)]
mod common;
use anyhow::{Context, Result};
use carve_db::{
    AccountId, Action, AdminPort, Board, Decision, RankReads, RecordSink, Run, Split, Sqlite,
    StorageService, ZoneKind,
};
use carve_server::World;
use carve_sim::{Physics, Style, TickRate};
use std::time::Instant;

fn refresh(w: &mut World, change: &str) -> Result<(RankReads, u64)> {
    carve_db::take_rank_reads();
    let mut result = Ok(());
    let now = Instant::now();
    let info = allocation_counter::measure(|| result = w.refresh_storage());
    let ns = now.elapsed().as_nanos();
    result?;
    let reads = carve_db::take_rank_reads();
    println!(
        "change={change} roster={} ranks={} splits={} shared={} allocations={} bytes={} ns={ns}",
        w.online(),
        reads.ranks,
        reads.splits,
        reads.shared,
        info.count_total,
        info.bytes_total
    );
    assert_eq!(reads.splits, 0, "avoid copying split lines on {change}");
    let expected = match change {
        "seed" => (500, 500),
        "burst_32" => (500, 32),
        "pb" | "wr" | "wr_no_splits" | "pb_after_empty" => (500, 1),
        "new_runner" => (500, 0),
        "policy" | "other_board" | "tier" | "idle" => (0, 0),
        _ => anyhow::bail!("unmeasured refresh {change}"),
    };
    assert_eq!((reads.ranks, reads.shared), expected, "{change}");
    if change != "seed" {
        assert_eq!(info.count_total, 0, "{change}");
    }
    Ok((reads, info.count_total))
}

fn submit(w: &mut World, board: Board, player: i64, ticks: u32, line: bool) -> Result<()> {
    let run = Run {
        board,
        player: AccountId(player),
        rate: TickRate::Hundred,
        ticks,
        elapsed_ns: u64::from(ticks) * 10_000_000,
        strafes: 1,
        jumps: 1,
        sync: 9900,
        finish_speed: Some(38100),
    };
    let split = Split {
        kind: ZoneKind::Checkpoint,
        number: 1,
        tick: 100,
        elapsed_ns: 1_000_000_000,
        speed: Some(32900),
    };
    let splits = if line {
        std::slice::from_ref(&split)
    } else {
        &[]
    };
    w.host
        .storage()
        .submit(run, splits, None)?
        .saved
        .context("expected PB")?;
    Ok(())
}

#[test]
fn roster_refresh() -> Result<()> {
    const N: u32 = 500;
    let mut db = Sqlite::memory()?;
    common::add_course(&mut db)?;
    let mut w = World::new(common::arena()?, Physics::BHOP, Box::new(db))?;
    w.set_capacity(N as usize)?;
    for i in 1..=N {
        let slot = w.join_as(
            AccountId(i64::from(i)),
            "issuer",
            &format!("Player{i:03}"),
            false,
        )?;
        assert_eq!(slot + 1, i as usize);
    }
    let board = w.session(0).context("leader")?.runner.board();
    for i in 1..=N {
        submit(&mut w, board, i64::from(i), 998 + i * 2, true)?;
    }
    refresh(&mut w, "seed")?;
    assert_eq!(w.session(1).context("second")?.context().rank, Some((2, N)));
    submit(&mut w, board, 500, 1001, true)?;
    refresh(&mut w, "pb")?;
    assert_eq!(
        w.session(1).context("displaced")?.context().rank,
        Some((3, N))
    );
    assert_eq!(
        w.session(499).context("improved")?.context().rank,
        Some((2, N))
    );
    submit(&mut w, board, 499, 998, true)?;
    refresh(&mut w, "wr")?;
    for i in 0..N as usize {
        let card = w.session(i).context("updated leader")?.context();
        assert_eq!(card.wr_ns, Some(9_980_000_000));
        assert_eq!(card.holder.as_deref(), Some("Player499"));
        assert!(!card.historical);
    }
    w.host.admin().moderate(Decision {
        actor: AccountId(1),
        reason: "policy publication".into(),
        action: Action::Mute {
            target: AccountId(2),
            until: None,
        },
    })?;
    refresh(&mut w, "policy")?;
    assert!(w.command(1, "say hello").is_err());
    let other = Board {
        style: Style::Scroll,
        ..board
    };
    submit(&mut w, other, 17, 990, true)?;
    refresh(&mut w, "other_board")?;
    assert_eq!(
        w.session(16).context("unchanged")?.context().rank,
        Some((19, N))
    );
    for i in 1..=32 {
        submit(&mut w, board, i64::from(i), 800 + i, true)?;
    }
    refresh(&mut w, "burst_32")?;
    assert_eq!(
        w.session(498).context("burst")?.context().rank,
        Some((33, N))
    );
    submit(&mut w, board, 498, 700, false)?;
    refresh(&mut w, "wr_no_splits")?;
    submit(&mut w, board, 497, 777, true)?;
    refresh(&mut w, "pb_after_empty")?;
    assert_eq!(
        w.session(0)
            .context("new leader")?
            .context()
            .holder
            .as_deref(),
        Some("Player498")
    );
    refresh(&mut w, "idle")?;
    w.host.admin().account(AccountId(501), "issuer", "extra")?;
    submit(&mut w, board, 501, 710, true)?;
    refresh(&mut w, "new_runner")?;
    assert_eq!(
        w.session(496).context("new total")?.context().rank,
        Some((3, N + 1))
    );
    w.host.admin().set_tier(
        board.map,
        carve_db::MapTier {
            tier: Some(3),
            provenance: "test".into(),
        },
    )?;
    refresh(&mut w, "tier")?;
    assert_eq!(w.session(10).context("tier")?.context().tier, Some(3));
    Ok(())
}

#[test]
fn committed_ban_survives_an_unrelated_failed_projection_then_scores_retry() -> Result<()> {
    use std::{sync::atomic::Ordering, time::Duration};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "ban-retry-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&root)?;
    let path = root.join("test.sqlite");
    let mut store = Sqlite::open(&path)?;
    common::add_course(&mut store)?;
    let arena = common::arena()?;
    let service = StorageService::sqlite(&path, &[])?;
    let mut world = World::new(arena, Physics::BHOP, service.world("test", 42)?)?;
    let mut other = service.world("unrelated", 7)?;
    let victim = AccountId(70);
    let player = AccountId(71);
    let slot = world.join_as(victim, "issuer", "victim", false)?;
    let peer = world.join_as(player, "issuer", "other", false)?;
    let board = world.session(slot).context("victim")?.runner.board();
    let counters = service.counters();
    service.observe_drained(|| {
        counters.fail_score_reads.store(true, Ordering::Release);
        store.submit(
            Run {
                board,
                player,
                rate: TickRate::Hundred,
                ticks: 110,
                elapsed_ns: 1_100_000_000,
                jumps: 1,
                strafes: 1,
                sync: 9910,
                finish_speed: Some(20000),
            },
            &[],
            None,
        )?;
        store.moderate(Decision {
            actor: player,
            reason: "committed ban".into(),
            action: Action::Ban {
                target: victim,
                network: None,
                until: None,
            },
        })?;
        Ok(())
    })?;
    let start = Instant::now();
    let mut failed = false;
    while !failed || world.session(slot).is_some() {
        if let Err(e) = world.refresh_storage() {
            assert!(e.to_string().contains("injected score read"), "{e:#}");
            failed = true;
        }
        anyhow::ensure!(
            start.elapsed() < Duration::from_secs(5),
            "ban delayed by score outage"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        world
            .session(peer)
            .context("peer")?
            .context()
            .wr_ns
            .is_none()
    );
    assert!(world.join_as(victim, "issuer", "victim", false).is_err());
    counters.fail_score_reads.store(false, Ordering::Release);
    while world
        .session(peer)
        .context("peer")?
        .context()
        .rank
        .is_none()
    {
        if let Err(e) = world.refresh_storage() {
            assert!(e.to_string().contains("injected score read"), "{e:#}");
        }
        anyhow::ensure!(start.elapsed() < Duration::from_secs(5), "lost retry");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        world.session(peer).context("peer")?.context().rank,
        Some((1, 1))
    );
    while let Err(e) = other.poll() {
        assert!(e.to_string().contains("injected score read"), "{e:#}");
    }
    assert!(other.access().is_some_and(|a| a.banned(victim, None, 0)));
    // A name change updates a previously published holder, even when
    // the rename and PB are read through different worker subscriptions.
    store.account(player, "issuer", "newname")?;
    while world
        .session(peer)
        .context("peer")?
        .context()
        .holder
        .as_deref()
        != Some("newname")
    {
        world.refresh_storage()?;
        anyhow::ensure!(start.elapsed() < Duration::from_secs(6), "stale holder");
        std::thread::sleep(Duration::from_millis(2));
    }
    drop((world, other, service, store));
    std::fs::remove_dir_all(root)?;
    Ok(())
}
