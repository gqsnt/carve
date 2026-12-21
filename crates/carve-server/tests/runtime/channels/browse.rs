use super::*;
mod worker;
use carve_net::{
    Name,
    browse::{Ask, Jump, Page, Request},
    menu::Selector,
};

fn ask(h: &mut RuntimeHarness, r: &mut Remote, serial: u32, ask: Ask) -> Result<Page> {
    r.browse(Request { serial, ask })?;
    let start = Instant::now();
    loop {
        pump(h, r, 2, None)?;
        if let Some(reply) = r.take_browse() {
            assert_eq!(reply.serial, serial);
            return Ok(reply.page);
        }
        ensure!(start.elapsed() < seconds(4), "No response to {serial}");
        thread::sleep(Duration::from_millis(1));
    }
}
fn records(map: Text) -> Ask {
    Ask::Records {
        map,
        board: Selector::default(),
        jump: Jump::Wr,
    }
}
#[test]
fn scoped_catalog_and_inactive_empty_board_never_start_a_world() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = connect(&mut hub, 0, "reader", None)?;
    let catalog = |id, query| Ask::Catalog {
        channel: Some(id),
        tiers: 1,
        query,
        page: 1,
    };
    let before = hub.snapshot();
    let Page::Catalog(a) = ask(&mut hub, &mut r, 1, catalog(1, Name::new()))? else {
        anyhow::bail!("missing catalog")
    };
    assert_eq!(a.rows.len(), 2);
    assert!(a.rows.iter().all(|m| m.eligible_in_current_channel));
    assert!(a.rows.iter().any(|m| m.running_channel == Some(1)));
    assert_eq!(hub.snapshot().arena_loads, before.arena_loads);
    let Page::Catalog(b) = ask(&mut hub, &mut r, 2, catalog(2, Name::from("LG2")?))? else {
        anyhow::bail!("missing channel filter")
    };
    assert_eq!(b.rows.len(), 1);
    assert!(!b.rows[0].eligible_in_current_channel);
    assert_eq!(b.rows[0].map.as_str(), "bhop_lego2");
    let page = ask(&mut hub, &mut r, 3, records(b.rows[0].map))?;
    let Page::Records(board) = page else {
        anyhow::bail!("inactive board: {page:?}")
    };
    assert_eq!(board.total, 0);
    assert!(!board.can_nominate);
    let other = a
        .rows
        .iter()
        .find(|m| m.running_channel.is_none())
        .context("other map")?;
    let Page::Records(eligible) = ask(&mut hub, &mut r, 4, records(other.map))? else {
        anyhow::bail!("eligible")
    };
    assert!(eligible.can_nominate);
    assert_eq!(r.tools().context("private tools")?.nominated, None);
    pump(&mut hub, &mut r, 12, Some("!nominate bhop_lego2"))?;
    assert_eq!(r.tools().context("ineligible vote")?.nominated, None);
    pump(
        &mut hub,
        &mut r,
        12,
        Some(&format!("!nominate {}", other.map)),
    )?;
    assert_eq!(
        r.tools().context("confirmed vote")?.nominated,
        Some(other.map)
    );
    assert_eq!(hub.snapshot().worlds, before.worlds);
    assert_eq!(hub.snapshot().reservations, before.reservations);
    assert!(matches!(
        ask(&mut hub, &mut r, 5, catalog(4, Name::new()))?,
        Page::Notice(_)
    ));
    Ok(())
}

#[test]
fn cold_catalog_matches_native_wr_and_invalidates_changed_zones() -> Result<()> {
    use carve_bsp::collision::cooked;
    let (f, mut c) = fleet()?;
    c.hub.arena_cache_mb = 0;
    let name = &c.mapcycle[1];
    assert_eq!(name, "bhop_eazy_v2");
    // Match the built-in profile on the disposable flat map, without
    // installing a saved course or ever joining the second map.
    let path = f.0.join(format!("{name}.cvmap-sim"));
    let (level, mut manifest) = cooked::decode(&fs::read(&path)?)?;
    manifest.source.directory = 0xec36e9ce;
    fs::write(
        &path,
        cooked::cook(&level, manifest.source, cooked::Provenance::LocalCache)?,
    )?;
    let mut db = Sqlite::open(&c.database)?;
    let id = db.map(name, manifest.source.directory)?;
    db.replace_zones(id, &[])?;
    let source = db.map(&c.mapcycle[0], 42)?;
    let saved = db.zones(source)?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = connect(&mut hub, 0, "reader", None)?;
    let before = hub.snapshot();
    let catalog = Ask::Catalog {
        channel: Some(1),
        tiers: 0,
        query: Name::from("eazy")?,
        page: 1,
    };
    let Page::Catalog(a) = ask(&mut hub, &mut r, 1, catalog)? else {
        anyhow::bail!("missing cold catalog")
    };
    assert_eq!(a.rows.len(), 1);
    let row = a.rows[0];
    assert_eq!((row.stages, row.bonuses, row.wr_ns), (5, 1, None));
    assert!(!row.unavailable);
    assert_eq!(hub.snapshot().arena_loads, before.arena_loads + 1);
    assert_eq!(ask(&mut hub, &mut r, 2, catalog)?, Page::Catalog(a));
    assert_eq!(hub.snapshot().arena_loads, before.arena_loads + 1);
    let Page::Records(b) = ask(&mut hub, &mut r, 3, records(row.map))? else {
        anyhow::bail!("missing native board")
    };
    assert_eq!(b.map, row);

    db.replace_zones(id, &saved)?;
    let Page::Catalog(c) = ask(&mut hub, &mut r, 4, catalog)? else {
        anyhow::bail!("missing updated catalog")
    };
    assert_eq!((c.rows[0].stages, c.rows[0].bonuses), (0, 0));
    assert!(!c.rows[0].unavailable);
    assert_eq!(hub.snapshot().worlds, before.worlds);
    assert_eq!(hub.snapshot().reservations, before.reservations);
    Ok(())
}

#[test]
fn unavailable_course_keeps_its_catalog_neighbors() -> Result<()> {
    let (f, c) = fleet()?;
    let name = &c.mapcycle[1];
    let path = f.0.join(format!("{name}.cvmap-sim"));
    let mut db = Sqlite::open(&c.database)?;
    let id = db.map(name, 43)?;
    db.replace_zones(id, &[])?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = connect(&mut hub, 0, "reader", None)?;
    fs::remove_file(path)?;
    let catalog = Ask::Catalog {
        channel: Some(1),
        tiers: 0,
        query: Name::new(),
        page: 1,
    };
    let Page::Catalog(a) = ask(&mut hub, &mut r, 1, catalog)? else {
        anyhow::bail!("missing channel")
    };
    assert_eq!(a.rows.len(), 2);
    assert!(
        a.rows
            .iter()
            .any(|m| m.unavailable && m.map.as_str() == "bhop_eazy_v2")
    );
    assert!(
        a.rows
            .iter()
            .any(|m| !m.unavailable && m.running_channel == Some(1))
    );
    Ok(())
}

#[test]
fn pinned_record_rejects_stale_pages_and_opens_paused_at_zero() -> Result<()> {
    let (_f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = connect_with(
        &mut hub,
        0,
        "tester",
        None,
        Some(&ticket(&issuer, 619, "tester")?),
    )?;
    run_to_finish(&mut hub, &mut r, 400.)?;
    pump(&mut hub, &mut r, 12, None)?;
    let current = r.info.map;
    let before = hub.snapshot().arena_loads;
    let Page::Records(first) = ask(&mut hub, &mut r, 1, records(current))? else {
        anyhow::bail!("first page")
    };
    assert_eq!(first.pr_rank, Some(1));
    assert_eq!(first.total, 1);
    assert_eq!(first.rows[0].diff_ns, 0);
    // Both entry points show the same board. Closing a legacy Sheet
    // cannot consume, replace or select a pinned Browse generation.
    pump(&mut hub, &mut r, 12, Some("!wr"))?;
    let sheet = r.sheet().context("legacy records sheet")?;
    assert_eq!(sheet.kind, carve_net::menu::Kind::Records);
    assert_eq!(sheet.board, first.board);
    assert_eq!(sheet.rows[0].label, first.rows[0].player);
    let elapsed = carve_plugins::Time(first.rows[0].elapsed_ns).to_string();
    assert!(sheet.rows[0].detail.starts_with(&elapsed));
    r.ask(sheet.ask(carve_net::menu::Choice::Close))?;
    pump(&mut hub, &mut r, 12, None)?;
    assert!(r.sheet().is_none());
    let Page::Records(second) = ask(&mut hub, &mut r, 2, records(current))? else {
        anyhow::bail!("second page")
    };
    assert_eq!(before, hub.snapshot().arena_loads);
    assert_ne!(first.generation, second.generation);
    let spec = |generation| Ask::SpecRecord {
        generation,
        row_index: 0,
        paused: true,
    };
    assert!(matches!(
        ask(&mut hub, &mut r, 3, spec(first.generation))?,
        Page::Notice(_)
    ));
    assert!(r.view().playback.is_none());
    // An unsuccessful jump leaves the visible snapshot actionable.
    let miss = Ask::Records {
        map: current,
        board: Selector::default(),
        jump: Jump::Search(Name::from("unknown")?),
    };
    assert!(matches!(
        ask(&mut hub, &mut r, 4, miss)?,
        Page::Notice(n) if n.as_str() == "No matching player"
    ));
    r.browse(Request {
        serial: 5,
        ask: spec(second.generation),
    })?;
    // A user can pair a comparison before the next packet is even sent.
    let toggle = Ask::ToggleGhostRecord {
        generation: second.generation,
        row_index: 0,
    };
    r.browse(Request {
        serial: 6,
        ask: toggle,
    })?;
    let start = Instant::now();
    while r.view().playback.is_none() || r.tools().is_none_or(|t| t.count() != 1) {
        pump(&mut hub, &mut r, 1, None)?;
        ensure!(start.elapsed() < seconds(4), "lost Spec or Ghost action");
        thread::sleep(Duration::from_millis(1));
    }
    pump(&mut hub, &mut r, 32, None)?;
    let status = r.view().playback.context("missing playback")?;
    assert_eq!((status.tick, status.quarters), (0, 0));
    for (serial, expected) in [(7, 0), (8, 1), (9, 0)] {
        r.browse(Request {
            serial,
            ask: toggle,
        })?;
        let start = Instant::now();
        while r.tools().is_none_or(|t| t.count() != expected) {
            pump(&mut hub, &mut r, 1, None)?;
            ensure!(start.elapsed() < seconds(3), "comparison toggle {serial}");
            thread::sleep(Duration::from_millis(1));
        }
        let status = r.view().playback.context("missing camera")?;
        assert_eq!((status.tick, status.quarters), (0, 0));
    }
    assert_eq!(hub.world(0).host.replay_counts().0, 1);
    Ok(())
}

#[test]
fn six_private_comparisons_and_saves_follow_the_paused_camera_over_udp() -> Result<()> {
    let (_f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = connect_with(
        &mut hub,
        0,
        "tester",
        None,
        Some(&ticket(&issuer, 618, "tester")?),
    )?;
    run_to_finish(&mut hub, &mut r, 400.)?;
    let current = r.info.map;
    let Page::Records(page) = ask(&mut hub, &mut r, 1, records(current))? else {
        anyhow::bail!("current board")
    };
    pump(&mut hub, &mut r, 10, Some("!ghost save s1"))?;
    let tools = r.tools().context("missing tools")?;
    assert_eq!(tools.saved[0], page.map.pr_ns);
    assert!(tools.finish.is_none());
    pump(&mut hub, &mut r, 12, Some("!saveloc"))?;
    let tools = r.tools().context("missing checkpoint")?;
    assert_eq!(tools.selected, 1);
    assert_eq!(tools.checkpoints.len(), 1);
    r.browse(Request {
        serial: 2,
        ask: Ask::SpecRecord {
            generation: page.generation,
            row_index: 0,
            paused: true,
        },
    })?;
    let start = Instant::now();
    while r.view().playback.is_none() {
        pump(&mut hub, &mut r, 1, None)?;
        ensure!(start.elapsed() < seconds(5), "no playback");
        thread::sleep(Duration::from_millis(1));
    }
    for (n, target) in ["s1", "g1", "g2", "g3", "g4", "g5"].into_iter().enumerate() {
        pump(&mut hub, &mut r, 12, Some(&format!("!ghost {target}")))?;
        let start = Instant::now();
        while r.tools().is_none_or(|t| t.count() != n + 1) {
            pump(&mut hub, &mut r, 1, None)?;
            ensure!(
                start.elapsed() < seconds(3),
                "missing {target}: {:?}",
                r.tools()
            );
            thread::sleep(Duration::from_millis(1));
        }
    }
    assert!(
        r.tools()
            .context("tools")?
            .active
            .iter()
            .flatten()
            .any(|g| g.record_token == page.rows[0].record_token)
    );
    // One public archive shared by the camera and five comparisons,
    // plus one private saved tape.
    assert_eq!(hub.world(0).host.replay_counts().0, 2);
    for cmd in ["!seek tick 34", "!seek back", "!seek tick 7", "!seek start"] {
        pump(&mut hub, &mut r, 15, Some(cmd))?;
        let view = r.view();
        assert_eq!(view.playback.context("camera lost")?.quarters, 0);
        let camera = view.ghosts[1].context("missing camera")?;
        assert_eq!(
            view.ghosts[0].context("first ghost")?.position,
            camera.position
        );
        let extra = r.comparisons(1.);
        assert!(extra[0].is_none());
        for pose in &extra[1..] {
            assert_eq!(
                pose.context("sparse comparison missing")?.position,
                camera.position
            );
        }
        assert!(
            r.peer_ids()
                .iter()
                .all(|id| id.0 < carve_net::tools::FIRST_VIRTUAL)
        );
    }
    pump(&mut hub, &mut r, 12, Some("!ghost off"))?;
    assert_eq!(r.tools().context("tools")?.count(), 0);
    assert!(r.view().playback.is_some());
    assert!(r.comparisons(1.).iter().all(Option::is_none));
    Ok(())
}

#[test]
fn record_links_resolve_pinned_rows_finish_and_watch_over_udp() -> Result<()> {
    let (_f, mut cfg) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    cfg.auth.issuer = issuer.public_key();
    let mut hub = RuntimeHarness::bind(cfg.prepare(None, None)?)?;
    let mut r = connect_with(
        &mut hub,
        0,
        "tester",
        None,
        Some(&ticket(&issuer, 619, "tester")?),
    )?;
    run_to_finish(&mut hub, &mut r, 400.)?;
    pump(&mut hub, &mut r, 12, None)?;
    let serial = r
        .run_status()
        .and_then(|s| s.completion)
        .context("finish")?
        .serial;
    let current = r.info.map;
    let Page::Records(page) = ask(&mut hub, &mut r, 1, records(current))? else {
        anyhow::bail!("current board")
    };
    let resolve = |hub: &mut RuntimeHarness, r: &mut Remote, selection: String| -> Result<i64> {
        let mut seen = r.events().latest().map(|e| e.line.id);
        pump(hub, r, 12, Some(&format!("!top link {selection}")))?;
        while let Some(e) = r.events().after(seen) {
            seen = Some(e.line.id);
            if let Some(id) = e
                .line
                .text
                .strip_prefix(&format!("Record link {selection} #"))
            {
                assert_eq!(e.tone, carve_net::NoticeTone::Reply);
                return Ok(id.parse()?);
            }
        }
        anyhow::bail!("missing record reply for {selection}")
    };
    let id = resolve(&mut hub, &mut r, format!("finish {serial}"))?;
    assert!(id > 0);
    assert_eq!(
        id,
        resolve(&mut hub, &mut r, format!("{} 0", page.generation))?
    );
    assert!(r.view().playback.is_none());
    let Page::Records(next) = ask(&mut hub, &mut r, 2, records(current))? else {
        anyhow::bail!("new board")
    };
    assert_ne!(page.generation, next.generation);
    assert!(resolve(&mut hub, &mut r, format!("{} 0", page.generation)).is_err());
    pump(&mut hub, &mut r, 12, Some(&format!("!spec record {id}")))?;
    let start = Instant::now();
    while r.watch_meta().is_none_or(|m| !m.matches(&r.view())) {
        ensure!(start.elapsed() < seconds(5), "missing archive");
        pump(&mut hub, &mut r, 1, None)?;
        thread::sleep(Duration::from_millis(1));
    }
    let epoch = r.view().view_epoch;
    assert_eq!(id, resolve(&mut hub, &mut r, format!("watch {epoch}"))?);
    assert!(resolve(&mut hub, &mut r, format!("watch {}", epoch.wrapping_add(1))).is_err());
    Ok(())
}
