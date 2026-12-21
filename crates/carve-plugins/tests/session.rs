use anyhow::{Context, Result};
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, EPSILON, Level, SOLID, TRIGGER},
};
use carve_db::{AdminPort, Board, BoardReader, MediaReader, Sqlite, Zone, ZoneKind};
use carve_plugins::{Effects, Event, Hook, Host, ObserverFacts, Phase, Plugin, Runner, Time};
use carve_sim::{
    Bounds, MoveMode, Physics, Style, UserCmd, Vec3, buttons,
    game::{Map, Pose},
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[path = "session/branch.rs"]
mod branch;
#[path = "session/workload.rs"]
mod workload;

fn map() -> Result<Map> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-20000.), Vec3::new(20000., 20000., 0.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(-8., -10., 0.), Vec3::new(8., 10., 20.)),
        TRIGGER,
        1,
    )?;
    build_fixture(b)
}

// Levels mounted into durable storage must round-trip through CVMAPSIM.
fn world_model() -> carve_bsp::Model {
    carve_bsp::Model {
        bounds: Bounds::new(Vec3::splat(-20000.), Vec3::splat(20000.)),
        entity: Some(0),
        origin: Vec3::ZERO,
        rotation: carve_bsp::Mat3::IDENTITY,
        head: 0,
        faces: 0..0,
    }
}

fn build_fixture(b: CollisionBuilder) -> Result<Map> {
    let source = br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1"
          "OnStartTouch" "!activator,AddOutput,targetname delayed,0.12,-1" }
        { "classname" "info_player_terrorist" "origin" "0 0 1" }
    "#;
    Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.to_vec())?,
        models: vec![world_model()],
    })
}

fn zone(track: u16, kind: ZoneKind, number: u16, x: f32) -> Zone {
    let p = Vec3::new(x, track as f32 * 300., EPSILON);
    let extent = Vec3::new(if kind == ZoneKind::Start { 32. } else { 1. }, 64., 60.);
    Zone {
        meta: Default::default(),
        brush: 0,
        branch: 0,
        kind,
        number,
        track,
        bounds: Bounds::point(p + Vec3::Z * 48.).expand(extent),
        spawn: matches!(kind, ZoneKind::Start | ZoneKind::Stage).then_some(Pose {
            position: p,
            ..Pose::default()
        }),
        speed_limit: 350.,
    }
}

fn init(db: &mut Sqlite) -> Result<()> {
    use ZoneKind::*;
    let id = db.map("test", 42)?;
    db.install_catalog(&["bhop_one".into(), "surf_two".into()])?;
    db.replace_zones(
        id,
        &[
            zone(0, Start, 0, 0.),
            zone(0, Checkpoint, 1, 140.),
            zone(0, Stage, 2, 300.),
            zone(0, Finish, 0, 550.),
            zone(1, Start, 0, 0.),
            zone(1, Finish, 0, 120.),
        ],
    )
}

fn host(map: &Map) -> Result<Host> {
    let mut db = Sqlite::memory()?;
    init(&mut db)?;
    Host::new(map, Physics::BHOP, Box::new(db), "test", 42, 0)
}

fn step(h: &mut Host, map: &Map, r: &mut Runner, n: usize) -> Result<()> {
    for _ in 0..n {
        let cmd = UserCmd {
            forward: 400.,
            buttons: buttons::FORWARD,
            ..r.player.look()
        };
        h.step(map, r, cmd)?;
    }
    Ok(())
}

#[test]
fn ranked_main_stage_bonus_styles_and_bots_across_wal_reopen() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "session-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
    std::fs::create_dir_all(&path)?;
    let file = path.join("trial.db");
    let map = map()?;
    let time = {
        let mut db = Sqlite::open(&file)?;
        assert_eq!(db.journal_mode()?, "wal");
        init(&mut db)?;
        let mut h = Host::new(&map, Physics::BHOP, Box::new(db), "test", 42, 0)?;
        let mut r = h.join(&map, "sam", false)?;
        assert_eq!(r.phase(), Phase::Idle);
        step(&mut h, &map, &mut r, 1)?;
        assert_eq!(r.hud_facts().phase, Phase::Ready);
        step(&mut h, &map, &mut r, 74)?;
        let split = r.hud_facts();
        assert_eq!(split.phase, Phase::Running);
        assert!(split.split_ns > 0 && split.split_ns < split.elapsed_ns);
        step(&mut h, &map, &mut r, 190)?;
        let fin = r.hud_facts();
        assert_eq!(fin.phase, Phase::Finished);
        assert!(fin.elapsed_ns > 1_800_000_000 && fin.elapsed_ns < 2_000_000_000);
        assert_ne!(
            fin.elapsed_ns % 10_000_000,
            0,
            "crossing includes fractional tick"
        );
        assert_eq!((fin.stage, fin.stages), (2, 2));
        assert!(r.latest_notice().text.contains("New WR"));
        let card = r.completion().context("main completion")?;
        assert_eq!(
            card.serial, 1,
            "section finishes do not advance the main serial"
        );
        assert_eq!(card.outcome, Some(carve_plugins::TimerEdge::WorldRecord));
        assert_eq!(card.elapsed_ns, Some(fin.elapsed_ns));
        assert_eq!(card.rank, Some((1, 1)));
        let board = r.board();
        let db = h.storage();
        let rec = db.best(board, None)?.context("missing WR")?;
        assert_eq!(rec.run.elapsed_ns, fin.elapsed_ns);
        let splits = db.splits(rec.id)?;
        assert_eq!(splits.len(), 2);
        let a = db
            .best(Board { stage: 1, ..board }, None)?
            .context("stage one")?;
        let b = db
            .best(Board { stage: 2, ..board }, None)?
            .context("stage two")?;
        assert_eq!(a.run.elapsed_ns + b.run.elapsed_ns, fin.elapsed_ns);
        assert_eq!(a.run.elapsed_ns, splits[1].elapsed_ns);
        h.command(&map, &mut r, "!b")?;
        assert_eq!(r.track(), 1);
        assert_eq!(r.pr_ns(), None);
        step(&mut h, &map, &mut r, 100)?;
        assert_eq!(r.hud_facts().phase, Phase::Finished);
        assert!(r.pr_ns().is_some());
        h.command(&map, &mut r, "!m")?;
        assert_eq!(r.pr_ns(), Some(fin.elapsed_ns));
        h.command(&map, &mut r, "!style scroll")?;
        assert_eq!(r.board().style, Style::Scroll);
        assert_eq!((r.wr_ns(), r.pr_ns()), (None, None));
        h.command(&map, &mut r, "!style auto")?;
        assert_eq!(r.wr_ns(), Some(fin.elapsed_ns));
        fin.elapsed_ns
    };
    {
        let mut h = Host::new(
            &map,
            Physics::BHOP,
            Box::new(Sqlite::open(&file)?),
            "test",
            42,
            0,
        )?;
        let mut r = h.join(&map, "sam", false)?;
        assert_eq!((r.pr_ns(), r.wr_ns()), (Some(time), Some(time)));
        for cmd in ["!wr", "/PR", "sm_pr", "!wr 2"] {
            h.command(&map, &mut r, cmd)?;
            assert!(r.latest_notice().text.contains("sam"));
        }
        h.command(&map, &mut r, "!mapsleft")?;
        assert!(
            r.latest_notice().text.contains("2 / 3") && r.latest_notice().text.contains("surf_two")
        );
        h.command(&map, &mut r, "!ghost both")?;
        for ghost in r.ghosts().iter().flatten() {
            assert_eq!(ghost.pose.position.x, 48.);
        }
        let info = allocation_counter::measure(|| step(&mut h, &map, &mut r, 80).unwrap());
        assert_eq!(info.count_total, 0);
        assert_eq!(r.ghosts().iter().flatten().count(), 2);
        for ghost in r.ghosts().iter().flatten() {
            assert!((ghost.pose.position.x - r.player.position.x).abs() < 0.01);
        }
        step(&mut h, &map, &mut r, 190)?;
        for ghost in r.ghosts().iter().flatten() {
            assert_eq!(ghost.pose.position.x, 533.);
        }
        assert!(r.latest_notice().text.contains("Finish"));
        let epoch = r.ghosts()[1].as_ref().context("missing PR")?.cut;
        h.command(&map, &mut r, "!r")?;
        step(&mut h, &map, &mut r, 1)?;
        assert_eq!(
            r.ghosts()[1]
                .as_ref()
                .context("missing ghost")?
                .pose
                .position
                .x,
            48.
        );
        assert_eq!(
            r.ghosts()[1].as_ref().context("missing PR")?.cut,
            epoch.wrapping_add(1)
        );
        step(&mut h, &map, &mut r, 2)?;
        assert_eq!(
            r.ghosts()[1].as_ref().context("missing PR")?.cut,
            epoch.wrapping_add(1)
        );
        h.command(&map, &mut r, "!bot off")?;
        assert!(r.ghosts().iter().all(Option::is_none));
        let mut other = h.join(&map, "lee", false)?;
        assert_eq!((other.wr_ns(), other.pr_ns()), (Some(time), None));
        h.command(&map, &mut other, "!ghost wr")?;
        assert!(h.command(&map, &mut other, "!ghost pr").is_err());
        assert!(other.ghosts()[0].is_some());
    }
    {
        let db = Sqlite::open(&file)?;
        // Both automatically submitted stage attempts, the full route and
        // the bonus must replay independently from the recorded inputs.
        for n in 1..=4 {
            let (run, splits, data) = db.stored_inputs(carve_db::RecordId(n))?;
            let proof = carve_plugins::cin::verify(&map, &data)?;
            assert_eq!(proof.run, run);
            assert_eq!(proof.splits, splits);
        }
    }
    std::fs::remove_file(file)?;
    std::fs::remove_dir_all(path.join("trial.db.blobs"))?;
    std::fs::remove_dir(path)?;
    assert_eq!(Time(60_007_900_000).to_string(), "1:00.007");
    Ok(())
}

#[test]
fn checkpoints_require_explicit_deletion_at_capacity() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Solo", false)?;
    assert!(h.command(&m, &mut r, "!delsave").is_err());
    let mut saved = Vec::new();
    for _ in 1..=15 {
        step(&mut h, &m, &mut r, 2)?;
        h.command(&m, &mut r, "!save")?;
        saved.push((r.player, r.io.clone()));
    }
    let before = r.saves().collect::<Vec<_>>();
    step(&mut h, &m, &mut r, 1)?;
    let error = h.command(&m, &mut r, "!save").unwrap_err();
    assert!(error.to_string().contains("Checkpoints full (15/15)"));
    for cmd in ["!delsave 0", "!delloc 16", "!deletesave x"] {
        assert!(h.command(&m, &mut r, cmd).is_err());
    }
    assert_eq!(r.hud_facts().selection, 15);
    assert_eq!(r.saves().collect::<Vec<_>>(), before);
    h.command(&m, &mut r, "!tele 1")?;
    assert_eq!((r.player, &r.io), (saved[0].0, &saved[0].1));
    h.command(&m, &mut r, "!delsave 7")?;
    assert_eq!(
        r.latest_notice().text.as_str(),
        "Deleted location 7 (14/15)"
    );
    h.command(&m, &mut r, "!tele 7")?;
    assert_eq!(r.player, saved[7].0);
    h.command(&m, &mut r, "!save")?;
    assert_eq!(r.hud_facts().saved, 15);
    h.command(&m, &mut r, "!tele 3")?;
    h.command(&m, &mut r, "!delloc")?;
    h.command(&m, &mut r, "!tele")?;
    assert_eq!(r.player, saved[3].0);
    h.command(&m, &mut r, "!clearsaves")?;
    h.command(&m, &mut r, "!save")?;
    h.command(&m, &mut r, "!deletesave 1")?;
    assert_eq!((r.hud_facts().selection, r.hud_facts().saved), (0, 0));
    Ok(())
}

#[test]
fn practice_restores_player_and_delayed_contacts_and_never_awards_records() -> Result<()> {
    let map = map()?;
    let mut h = host(&map)?;
    let mut r = h.join(&map, "solo", true)?;
    assert!(h.command(&map, &mut r, "!tele").is_err());
    step(&mut h, &map, &mut r, 4)?;
    h.command(&map, &mut r, "sm_saveloc")?;
    let first = r.player;
    assert_ne!(r.io.targetname(&map), "delayed");
    step(&mut h, &map, &mut r, 20)?;
    assert_eq!(r.io.targetname(&map), "delayed");
    h.command(&map, &mut r, "!save")?;
    let second = r.player;
    h.command(&map, &mut r, "!prev")?;
    assert_eq!(r.player, first);
    assert_eq!(r.hud_facts().selection, 1);
    assert_ne!(r.io.targetname(&map), "delayed");
    step(&mut h, &map, &mut r, 20)?;
    assert_eq!(r.io.targetname(&map), "delayed");
    assert_eq!(r.player, second);
    h.command(&map, &mut r, "sm_telenext")?;
    assert_eq!(r.player, second);
    h.command(&map, &mut r, "!next")?;
    assert_eq!(r.player, first);
    h.command(&map, &mut r, "!tele 2")?;
    assert_eq!(r.player, second);
    assert_eq!(r.hud_facts().phase, Phase::Practice);
    step(&mut h, &map, &mut r, 250)?;
    assert!(h.storage().best(r.board(), None)?.is_none());
    let end = r.hud_facts();
    assert_eq!((end.phase, end.elapsed_ns), (Phase::Practice, 0));
    assert_eq!(
        end.comparison.map(|c| c.gate),
        Some(carve_sim::game::Gate::Finish)
    );
    assert!(r.context().finish.is_none());
    h.command(&map, &mut r, "!noclip")?;
    assert!(r.hud_facts().comparison.is_none());
    assert_eq!(r.player.mode, MoveMode::Noclip);
    h.command(&map, &mut r, "!noclip")?;
    assert_eq!(r.player.mode, MoveMode::Walk);
    h.command(&map, &mut r, "!stage 2")?;
    assert_eq!(r.player.position.x, 300.);
    h.command(&map, &mut r, "!p")?;
    assert_eq!(r.phase(), Phase::Idle);
    h.step(&map, &mut r, UserCmd::default())?;
    assert_eq!(r.hud_facts().phase, Phase::Ready);
    h.command(&map, &mut r, "!r")?;
    assert_eq!(r.hud_facts().saved, 2);
    h.command(&map, &mut r, "!style sw")?;
    assert_eq!(r.hud_facts().saved, 0);
    Ok(())
}

#[test]
fn reject_prespeed_skipped_checkpoints_and_unauthorized_edits() -> Result<()> {
    let map = map()?;
    // Explicit timer-only punishment still rejects a fast exit even on
    // courses whose ordinary Start no longer rejects air acceleration.
    let mut db = Sqlite::memory()?;
    init(&mut db)?;
    let id = db.map("test", 42)?;
    let mut zones = db.zones(id)?;
    let mut punish = zone(0, ZoneKind::AntiPrespeed, 1, 0.);
    punish.speed_limit = 350.;
    zones.push(punish);
    db.replace_zones(id, &zones)?;
    let mut h = Host::new(&map, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    let mut guest = h.join(&map, "guest", false)?;
    h.step(&map, &mut guest, UserCmd::default())?;
    guest.player.position.z = 30.;
    guest.player.ground = None;
    guest.player.velocity = Vec3::X * 2000.;
    step(&mut h, &map, &mut guest, 6)?;
    assert_eq!(guest.hud_facts().phase, Phase::Invalid);
    assert!(guest.context().invalid_prespeed);
    h.command(&map, &mut guest, "!r")?;
    step(&mut h, &map, &mut guest, 50)?;
    guest.player.position.x = 250.;
    step(&mut h, &map, &mut guest, 30)?;
    assert_eq!(guest.hud_facts().phase, Phase::Invalid);
    assert!(!guest.context().invalid_prespeed);
    for cmd in [
        "!zone start",
        "!style unknown",
        "!b 55",
        "!!",
        "!r\n!noclip",
        "quit",
        "!tele 0",
    ] {
        assert!(h.command(&map, &mut guest, cmd).is_err());
    }
    assert!(h.storage().best(guest.board(), None)?.is_none());
    let board = guest.board();
    let mut editor = h.join(&map, "creator", true)?;
    editor.player.position.x = 55.;
    h.command(&map, &mut editor, "!zone start")?;
    assert_eq!(editor.hud_facts().phase, Phase::Practice);
    assert_ne!(editor.board(), board);
    assert_eq!(guest.board(), board);
    step(&mut h, &map, &mut guest, 1)?;
    assert_eq!(guest.board(), editor.board());
    assert_eq!(guest.hud_facts().phase, Phase::Ready);
    Ok(())
}

struct Events(Arc<AtomicUsize>);
impl Plugin for Events {
    fn commands(&self) -> &'static [&'static str] {
        &["example"]
    }
    fn observe(
        &mut self,
        r: ObserverFacts<'_>,
        hook: Hook<'_>,
        effects: &mut Effects,
    ) -> Result<()> {
        match hook {
            Hook::Command(cmd) => {
                effects.notice(format_args!("{} on {} course(s)", cmd.args, r.courses))?
            }
            Hook::Event(Event::Complete(..)) => {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
        Ok(())
    }
}

#[test]
fn typed_extension_hooks_and_unique_registration() -> Result<()> {
    let map = map()?;
    let mut h = host(&map)?;
    let mut r = h.join(&map, "solo", true)?;
    let count = Arc::<AtomicUsize>::default();
    h.register(Events(count.clone()))?;
    assert!(h.register(Events(count.clone())).is_err());
    h.command(&map, &mut r, "!example hello")?;
    assert_eq!(r.latest_notice().text.as_str(), "hello on 2 course(s)");
    step(&mut h, &map, &mut r, 260)?;
    assert_eq!(count.load(Ordering::Relaxed), 3);
    Ok(())
}

#[test]
fn observer_error_panic_and_overflow_cannot_interrupt_same_tick_split_and_finish() -> Result<()> {
    use ZoneKind::*;
    use carve_plugins::{AudioCue, ObserverFailures, TimerEdge};
    enum Fault {
        Error,
        Overflow,
        Panic,
    }
    impl Plugin for Fault {
        fn observe(
            &mut self,
            _: ObserverFacts<'_>,
            hook: Hook<'_>,
            effects: &mut Effects,
        ) -> Result<()> {
            if matches!(hook, Hook::Event(Event::Split(_))) {
                effects.notice(format_args!("partial reply"))?;
                match self {
                    Self::Error => anyhow::bail!("fixture failure"),
                    Self::Overflow => {
                        for _ in 0..8 {
                            let _ = effects.notice(format_args!("extra reply"));
                        }
                    }
                    Self::Panic => panic!("fixture panic"),
                }
            }
            Ok(())
        }
    }
    #[derive(Default)]
    struct Edges {
        split: AtomicUsize,
        finish: AtomicUsize,
        cue: AtomicUsize,
    }
    struct Probe(Arc<Edges>);
    impl Plugin for Probe {
        fn observe(&mut self, r: ObserverFacts<'_>, hook: Hook<'_>, _: &mut Effects) -> Result<()> {
            let at = r.clock as usize;
            match hook {
                Hook::Event(Event::Split(_)) => self.0.split.store(at, Ordering::Relaxed),
                Hook::Event(Event::Complete(..)) => self.0.finish.store(at, Ordering::Relaxed),
                Hook::Audio(AudioCue::WorldRecord) => self.0.cue.store(at, Ordering::Relaxed),
                _ => {}
            }
            Ok(())
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "observer-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
    std::fs::create_dir_all(&path)?;
    let file = path.join("trial.db");
    let map = map()?;
    let mut db = Sqlite::open(&file)?;
    let id = db.map("test", 42)?;
    db.replace_zones(
        id,
        &[
            zone(0, Start, 0, 0.),
            zone(0, Checkpoint, 1, 139.99),
            zone(0, Finish, 0, 140.),
        ],
    )?;
    let mut h = Host::new(&map, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    for fault in [Fault::Error, Fault::Overflow, Fault::Panic] {
        h.register(fault)?;
    }
    let observed = Arc::<Edges>::default();
    h.register(Probe(observed.clone()))?;
    let mut r = h.join(&map, "Edge", false)?;
    step(&mut h, &map, &mut r, 100)?;
    let finish = observed.finish.load(Ordering::Relaxed);
    assert!(finish > 0);
    assert_eq!(finish, observed.split.load(Ordering::Relaxed));
    assert_eq!(finish, observed.cue.load(Ordering::Relaxed));
    assert_eq!(
        r.timer_tone(),
        Some((finish as u64, TimerEdge::WorldRecord))
    );
    assert_eq!(r.phase(), Phase::Finished);
    assert_eq!(
        h.observer_failures(),
        ObserverFailures {
            errors: 1,
            overflows: 1,
            panics: 1
        }
    );
    assert!(r.notices().all(|n| !n.text.contains("reply")));
    let best = h.boards().best(r.board(), None)?.context("WR")?;
    assert_eq!(
        r.completion().context("finish")?.elapsed_ns,
        Some(best.run.elapsed_ns)
    );
    drop(h);
    let (run, splits, inputs) = Sqlite::open(&file)?.stored_inputs(best.id)?;
    let proof = carve_plugins::cin::verify(&map, &inputs)?;
    assert_eq!(proof.run, run);
    assert_eq!(proof.splits, splits);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn thin_gate_is_seen_between_endpoints_but_teleport_does_not_skip_it() -> Result<()> {
    use ZoneKind::*;
    let mut db = Sqlite::memory()?;
    let id = db.map("test", 42)?;
    let zones = [
        Zone {
            speed_limit: 0.,
            ..zone(0, Start, 0, 0.)
        },
        zone(0, Checkpoint, 1, 80.),
        zone(0, Finish, 0, 132.),
    ];
    db.replace_zones(id, &zones)?;
    let m = map()?;
    let mut h = Host::new(&m, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    let mut r = h.join(&m, "fast", false)?;
    h.step(&m, &mut r, UserCmd::default())?;
    assert_eq!(r.phase(), Phase::Ready);
    r.player.ground = None;
    r.player.velocity = Vec3::X * 10_000.;
    r.player.position.z = 30.;
    step(&mut h, &m, &mut r, 1)?;
    assert_eq!(r.hud_facts().phase, Phase::Running);
    assert!(r.hud_facts().split_ns > 0);
    step(&mut h, &m, &mut r, 1)?;
    assert_eq!(r.hud_facts().phase, Phase::Finished);
    let time = r.pr_ns().context("timing")?;
    assert!((6_600_000..6_800_000).contains(&time));

    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::point(Vec3::new(68., 0., 48.)).expand(Vec3::new(1., 60., 60.)),
        TRIGGER,
        1,
    )?;
    let t = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(
            br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_teleport" "spawnflags" "1" "target" "skip" }
        { "classname" "info_teleport_destination" "targetname" "skip" "origin" "130 0 30" }
    "#
            .to_vec(),
        )?,
        models: vec![],
    })?;
    let mut db = Sqlite::memory()?;
    let id = db.map("portal", 7)?;
    db.replace_zones(id, &zones)?;
    let mut h = Host::new(&t, Physics::BHOP, Box::new(db), "portal", 7, 0)?;
    let mut r = h.join(&t, "fast", false)?;
    r.player.velocity = Vec3::X * 6000.;
    r.player.position.z = 30.;
    let result = h.step(&t, &mut r, UserCmd::default())?;
    assert!(result.teleported);
    assert_eq!(r.hud_facts().phase, Phase::Invalid);
    assert_eq!(r.pr_ns(), None);
    Ok(())
}

fn with_features(
    map: &Map,
    mode: carve_sim::Mode,
    features: carve_plugins::Features,
) -> Result<Host> {
    let mut db = Sqlite::memory()?;
    init(&mut db)?;
    let setup = carve_plugins::Setup {
        mode,
        features,
        extensions: Default::default(),
        rotation: Arc::from([
            "test".into(),
            "surf_green".into(),
            "surf_blue".into(),
            "bhop_map".into(),
        ]),
    };
    Host::configured(map, mode.physics(), Box::new(db), "test", 42, 0, setup)
}

#[test]
fn vote_uses_active_unique_voters_catalog_and_cycle_order() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut a = h.join(&m, "Solo", false)?;
    assert!(h.command(&m, &mut a, "!rtv").is_err());
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut a = h.join(&m, "Alex", false)?;
    let mut b = h.join(&m, "Lee", false)?;
    let c = h.join(&m, "Bo", false)?;
    for line in [
        "!nominate surf",
        "!nominate ../not-a-map",
        "!nominate test",
        "!nominate not_here",
    ] {
        assert!(h.command(&m, &mut a, line).is_err());
    }
    h.command(&m, &mut a, "sm_maps surf")?;
    assert!(
        a.latest_notice().text.contains("surf_blue") && !a.latest_notice().text.contains("bhop")
    );
    h.command(&m, &mut b, "!nominate blue")?;
    h.command(&m, &mut a, "!nominate green")?;
    h.command(&m, &mut a, "!nextmap")?;
    assert!(a.latest_notice().text.contains("surf_green"));
    h.command(&m, &mut a, "!nom blue")?;
    h.leave(&m, &c);
    h.command(&m, &mut a, "say !rtv")
        .expect_err("say is routed by the server");
    for line in ["sm_rtv", "!rtv", "/rockthevote"] {
        h.command(&m, &mut a, line)?;
        assert!(a.latest_notice().text.contains("1/2"));
        assert_eq!(h.take_change(), None);
    }
    h.command(&m, &mut b, "!rtv")?;
    let msg = h.take_announcement().context("missing vote broadcast")?;
    assert_eq!(msg.except, Some(b.id));
    assert!(msg.text.contains("RTV passed") && msg.text.contains("surf_blue"));
    assert_eq!(h.take_change().as_deref(), Some("surf_blue"));
    assert!(h.take_change().is_none());
    Ok(())
}

#[test]
fn modules_control_commands_capture_and_mode_hooks() -> Result<()> {
    use carve_plugins::Features;
    use carve_sim::Mode;
    assert!(Features::from_names(["zones", "zones"]).is_err());
    assert!(Features::from_names(["other"]).is_err());
    let m = map()?;
    let mut h = with_features(&m, Mode::Bhop, Features::NONE)?;
    let mut a = h.join(&m, "Ben", false)?;
    assert_eq!(a.phase(), Phase::Idle);
    for cmd in [
        "!save", "!delsave", "!tele", "!noclip", "!wr", "!ghost", "!zones", "!rtv", "!wrs",
    ] {
        assert!(h.command(&m, &mut a, cmd).is_err(), "{cmd}");
    }
    h.command(&m, &mut a, "!r")?;
    h.command(&m, &mut a, "sm_hide")?;
    assert!(a.hud_facts().hidden);
    h.command(&m, &mut a, "!mapinfo")?;
    assert!(a.latest_notice().text.contains("bhop") && a.latest_notice().text.contains("100 Hz"));
    assert!(h.command(&m, &mut a, "!widget ticks 1").is_err());
    for _ in 0..10 {
        h.command(&m, &mut a, "!r")?;
        step(&mut h, &m, &mut a, 100)?;
    }
    assert_eq!(a.extension_dispatch_count(), 0);
    println!(
        "plain-world extension_dispatch_count={}",
        a.extension_dispatch_count()
    );
    let mut h = host(&m)?;
    let mut a = h.join(&m, "Ben", false)?;
    assert!(h.setup().extensions.runner.is_empty() && h.setup().extensions.world.is_empty());
    step(&mut h, &m, &mut a, 10_000)?;
    assert_eq!(a.extension_dispatch_count(), 0);
    assert_eq!(a.widget_epoch(), 0);
    // Only the optional host has a private widget bank. Both builds
    // assert the empty public view for play and watch in server/events.
    #[cfg(feature = "experimental-extensions")]
    {
        assert_eq!(a.widget_values(), Default::default());
        assert!(a.widgets().0.iter().all(Option::is_none));
    }
    let signals = a.signals().context("missing detector")?;
    assert_eq!(signals.samples, 10_000);
    println!(
        "default observer dispatches={} samples={}",
        a.extension_dispatch_count(),
        signals.samples
    );

    let mut h = with_features(&m, Mode::Surf, Features::from_names(["zones"])?)?;
    let mut a = h.join(&m, "Lee", false)?;
    assert!(h.command(&m, &mut a, "!save").is_err());
    assert!(h.command(&m, &mut a, "!ghost").is_err());
    step(&mut h, &m, &mut a, 170)?;
    assert_eq!(a.phase(), Phase::Finished);
    let id = h
        .storage()
        .best(a.board(), None)?
        .context("missing time")?
        .id;
    assert!(h.storage().replay(id).is_err());
    h.command(&m, &mut a, "sm_wrs 1")?;
    assert!(a.latest_notice().text.contains("Lee"));
    h.command(&m, &mut a, "!b")?;
    step(&mut h, &m, &mut a, 90)?;
    h.command(&m, &mut a, "!m")?;
    h.command(&m, &mut a, "!wrb 1")?;
    assert!(a.latest_notice().text.contains("Lee"));
    Ok(())
}

#[test]
fn signed_checkpoint_and_finish_deltas_and_board_commands() -> Result<()> {
    use carve_sim::game::Gate;
    let m = map()?;
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut first = h.join(&m, "Mira", false)?;
    step(&mut h, &m, &mut first, 200)?;
    let record = first.hud_facts().comparison.context("first finish")?;
    assert_eq!(record.gate, Gate::Finish);
    assert_eq!(record.speed, 26000);
    assert_eq!((record.world, record.personal), (None, None));
    let note = h.take_announcement().context("finish announcement")?;
    assert!(note.text.contains("Mira") && note.text.contains("New WR"));
    assert_eq!(note.except, Some(first.id));
    let mut second = h.join(&m, "Jon", false)?;
    h.command(&m, &mut second, "!rank")?;
    assert!(second.latest_notice().text.contains("Unranked"));
    let walk = UserCmd {
        forward: 180.,
        buttons: buttons::FORWARD,
        ..Default::default()
    };
    for _ in 0..80 {
        h.step(&m, &mut second, walk)?;
    }
    let c = second.hud_facts().comparison.context("checkpoint")?;
    assert_eq!(c.gate, Gate::Checkpoint(1));
    assert_eq!(c.personal, None);
    let world = c.world.context("wr comparison")?;
    assert!(world.millis > 0);
    assert_eq!(world.speed, Some(-8000));
    for _ in 0..160 {
        h.step(&m, &mut second, walk)?;
    }
    assert_eq!(second.phase(), Phase::Finished);
    let outcome = second.hud_facts().comparison.context("finish")?;
    assert_eq!(outcome.gate, Gate::Finish);
    assert_eq!(outcome.world.context("wr comparison")?.speed, Some(-8000));
    h.command(&m, &mut second, "sm_rank")?;
    assert!(second.latest_notice().text.contains("#2/2"));
    h.command(&m, &mut second, "!top")?;
    assert!(
        second.latest_notice().text.contains("#1 Mira")
            && second.latest_notice().text.contains("#2 Jon")
    );
    h.command(&m, &mut second, "!r")?;
    assert!(second.hud_facts().comparison.is_none());
    let info = allocation_counter::measure(|| step(&mut h, &m, &mut second, 58).unwrap());
    assert_eq!(info.count_total, 0);
    let pace = second.hud_facts().comparison.context("running")?;
    assert_eq!(pace.gate, Gate::Checkpoint(1));
    let pr = pace.personal.context("PR")?;
    assert!(pr.millis < 0);
    assert_eq!(pr.speed, Some(8000));
    assert_eq!(pace.world.context("tied")?.millis, 0);
    step(&mut h, &m, &mut second, 50)?;
    assert_eq!(
        second.hud_facts().comparison.context("next stage")?.gate,
        Gate::Stage(2)
    );
    step(&mut h, &m, &mut second, 100)?;
    let finish = second.hud_facts().comparison.context("finish")?;
    assert_eq!(finish.world.context("WR")?.millis, 0);
    assert!(finish.personal.context("PR")?.millis < 0);
    assert_eq!(finish.personal.context("PR")?.speed, Some(8000));
    h.command(&m, &mut second, "!b")?;
    assert!(second.hud_facts().comparison.is_none());
    step(&mut h, &m, &mut second, 90)?;
    assert!(
        second
            .hud_facts()
            .comparison
            .context("bonus")?
            .personal
            .is_none()
    );
    h.command(&m, &mut second, "!r")?;
    step(&mut h, &m, &mut second, 90)?;
    assert_eq!(
        second
            .hud_facts()
            .comparison
            .context("bonus")?
            .personal
            .context("pr")?
            .millis,
        0
    );
    Ok(())
}

#[test]
fn spectating_a_bot_holds_player_io_and_restarts_safely() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Fin", true)?;
    assert!(h.command(&m, &mut r, "!spec").is_err());
    step(&mut h, &m, &mut r, 250)?;
    let old = r.pr_ns().context("run")?;
    h.command(&m, &mut r, "!r")?;
    for (command, world) in [("!bot", true), ("sm_spec pr", false), ("!replay", true)] {
        h.command(&m, &mut r, command)?;
        let frozen = r.player;
        let io = r.io.clone();
        let epoch = r.view_epoch;
        step(&mut h, &m, &mut r, 36)?;
        let view = r.hud_facts();
        let watch = view.watching.context("bot")?;
        assert_eq!(watch.world, world);
        assert!(watch.speed.abs_diff(26000) < 160);
        assert_eq!(watch.buttons & buttons::FORWARD, buttons::FORWARD);
        assert_eq!(view.elapsed_ns, 360_000_000);
        assert_eq!((r.player, &r.io), (frozen, &io));
        assert!(h.command(&m, &mut r, "!noclip").is_err());
        assert!(h.command(&m, &mut r, "!save").is_err());
        step(&mut h, &m, &mut r, 300)?;
        assert!(
            r.ghosts()[usize::from(!world)]
                .as_ref()
                .context("missing bot")?
                .cut
                > 0
        );
        h.command(&m, &mut r, "!spec")?;
        assert_ne!(r.view_epoch, epoch);
        h.step(&m, &mut r, UserCmd::default())?;
        assert_eq!(r.phase(), Phase::Ready);
        assert!(!r.watching());
        assert_eq!(r.pr_ns(), Some(old));
    }
    Ok(())
}

#[test]
fn surf_stages_launch_independently_and_reuse_full_run_section_records() -> Result<()> {
    use carve_plugins::Features;
    use carve_sim::{Mode, game::Gate};
    let m = map()?;
    let mut h = with_features(&m, Mode::Surf, Features::from_names(["zones", "replays"])?)?;
    let mut a = h.join(&m, "Mira", false)?;
    let full = a.board();
    step(&mut h, &m, &mut a, 175)?;
    assert_eq!(a.phase(), Phase::Finished);
    let whole = a.pr_ns().context("full record")?;
    h.command(&m, &mut a, "sm_stage 2")?;
    let stage = a.board();
    assert_eq!(stage.stage, 2);
    assert_eq!(a.phase(), Phase::Ready);
    assert!(a.hud_facts().single_stage);
    let best = a.pr_ns().context("in-run stage record")?;
    // The full-speed runner leaves the stage area at x=317 and crosses
    // the finish at x=533. Arrival at x=283 is not the stage start.
    assert!((best as i64 - 830_769_231).abs() < 2000, "{best}");
    let first = h
        .storage()
        .best(Board { stage: 1, ..full }, None)?
        .context("stage 1")?;
    assert!(first.run.elapsed_ns + best + 120_000_000 < whole);
    for cmd in ["!wr", "sm_pr", "!wrs 2", "!top", "!rank"] {
        h.command(&m, &mut a, cmd)?;
        assert!(
            a.latest_notice().text.contains("Mira"),
            "{}: {}",
            cmd,
            a.latest_notice().text
        );
    }
    for cmd in ["!stage 0", "!s3", "!stage 2 p", "!stage 2 garbage"] {
        assert!(h.command(&m, &mut a, cmd).is_err());
        assert_eq!(a.board(), stage);
    }
    h.command(&m, &mut a, "!spec")?;
    assert!(a.watching());
    let bot = a.ghosts()[0].as_ref().context("missing stage replay")?;
    assert_eq!(bot.record.run.board, stage);
    assert!((bot.pose.position.x - 317.).abs() < 0.01);
    h.command(&m, &mut a, "!r")?;
    assert!(!a.watching());
    assert_eq!(a.board(), stage);
    assert_eq!(a.player.position.x, 300.);
    let mut b = h.join(&m, "Dan", false)?;
    h.command(&m, &mut b, "!s2")?;
    assert_eq!(b.wr_ns(), Some(best));
    for _ in 0..50 {
        h.step(&m, &mut b, UserCmd::default())?;
    }
    assert_eq!(b.hud_facts().elapsed_ns, 0);
    step(&mut h, &m, &mut b, 110)?;
    assert_eq!(b.phase(), Phase::Finished);
    let report = b.hud_facts().comparison.context("stage finish")?;
    assert_eq!(report.gate, Gate::Finish);
    assert!(report.world.context("stage WR")?.millis > 0);
    assert!(report.personal.is_none());
    assert!(h.storage().best(full, Some(b.id))?.is_none());
    let msg = h.take_announcement().context("stage announcement")?;
    assert!(msg.text.contains("Stage 2"));
    h.command(&m, &mut b, "sm_s1")?;
    step(&mut h, &m, &mut b, 90)?;
    assert_eq!(b.phase(), Phase::Finished);
    assert_eq!(b.board().stage, 1);
    let s1 = h
        .storage()
        .best(b.board(), Some(b.id))?
        .context("standalone first")?;
    let splits = h.storage().splits(s1.id)?;
    assert_eq!(splits.len(), 1);
    assert_eq!(splits[0].kind, ZoneKind::Checkpoint);
    assert_eq!(splits[0].number, 1);
    h.command(&m, &mut b, "!m")?;
    assert_eq!(b.board(), full);
    assert!(!b.hud_facts().single_stage);
    assert_eq!(b.pr_ns(), None);
    h.command(&m, &mut b, "sm_b1")?;
    assert_eq!(b.board().track, 1);
    assert_eq!(b.board().stage, 0);
    Ok(())
}

#[test]
fn solo_stage_requires_its_own_checkpoints_and_practice_stays_unranked() -> Result<()> {
    let m = map()?;
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut r = h.join(&m, "Eve", false)?;
    h.command(&m, &mut r, "!s 1")?;
    let stage = r.board();
    step(&mut h, &m, &mut r, 25)?;
    assert_eq!(r.phase(), Phase::Running);
    r.player.position.x = 225.;
    step(&mut h, &m, &mut r, 30)?;
    assert_eq!(r.phase(), Phase::Invalid);
    assert!(h.storage().best(stage, None)?.is_none());
    h.command(&m, &mut r, "!stage 1 practice")?;
    assert_eq!(r.phase(), Phase::Practice);
    step(&mut h, &m, &mut r, 180)?;
    assert_eq!(r.phase(), Phase::Practice);
    assert!(h.storage().best(stage, None)?.is_none());
    h.command(&m, &mut r, "!s2")?;
    step(&mut h, &m, &mut r, 20)?;
    assert_eq!(r.phase(), Phase::Running);
    let back = UserCmd {
        forward: -400.,
        buttons: buttons::BACK,
        ..r.player.look()
    };
    for _ in 0..45 {
        h.step(&m, &mut r, back)?;
        if r.phase() == Phase::Ready {
            break;
        }
    }
    assert_eq!(r.phase(), Phase::Ready);
    assert_eq!(r.hud_facts().elapsed_ns, 0);
    h.command(&m, &mut r, "!r")?;
    step(&mut h, &m, &mut r, 110)?;
    assert_eq!(r.phase(), Phase::Finished);
    assert!(r.pr_ns().is_some());
    Ok(())
}

#[test]
fn style_shortcuts_strafe_edges_and_previous_tick_sync() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut a = h.join(&m, "Runner", false)?;
    let normal = a.board();
    for (alias, style) in [
        ("!lg", Style::LowGravity),
        ("!style 3", Style::Scroll),
        ("sm_scr", Style::Scroll),
        ("sm_halfside", Style::HalfSideways),
        ("!style 1", Style::Sideways),
        ("!w", Style::WOnly),
        ("!nm", Style::Normal),
    ] {
        h.command(&m, &mut a, alias)?;
        assert_eq!(a.player.style, style);
        assert_eq!(a.board().style, style);
        assert_eq!(a.phase(), Phase::Idle);
        h.step(&m, &mut a, UserCmd::default())?;
        assert_eq!(a.phase(), Phase::Ready);
    }
    assert_eq!(a.board(), normal);

    for (alias, start_yaw, f, side) in [
        ("!normal", 0., 0., -400.),
        ("!sw", 90., 400., 0.),
        ("!hsw", 45., 400., -400.),
        ("!wonly", 90., 400., 0.),
    ] {
        h.command(&m, &mut a, alias)?;
        step(&mut h, &m, &mut a, 40)?;
        assert_eq!(a.phase(), Phase::Running, "{alias} {:?}", a.player.position);
        // Release the forward key used for the ground runup.
        h.step(&m, &mut a, UserCmd::default())?;
        // Keep a constant velocity and isolate the four input edges in a
        // clear stretch of the test course.
        for (i, active) in [true, true, false, true].into_iter().enumerate() {
            a.player.ground = None;
            a.player.position = Vec3::new(88., 0., 170.);
            a.player.velocity = Vec3::X * 500.;
            if i == 0 {
                a.player.yaw = start_yaw;
            }
            let cmd = UserCmd {
                forward: if active { f } else { 0. },
                side: if active { side } else { 0. },
                yaw: start_yaw + i as f32,
                ..UserCmd::default()
            };
            h.step(&m, &mut a, cmd)?;
            let read = a.hud_facts();
            assert_eq!(read.strafes, [1, 1, 1, 2][i], "{alias} tick {i}");
            assert_eq!(read.sync, [0, 10000, 10000, 6666][i], "{alias} tick {i}");
        }
    }
    Ok(())
}

#[test]
fn paired_stage_and_checkpoint_brushes_are_alternatives_on_one_board() -> Result<()> {
    use ZoneKind::*;
    let m = map()?;
    let mut db = Sqlite::memory()?;
    let id = db.map("surf_test", 42)?;
    let alternate = |kind, number, x| Zone {
        branch: 1,
        ..zone(0, kind, number, x)
    };
    // Offset the primary volumes so the full runner takes the B route.
    let first = |kind, number, x| Zone {
        track: 0,
        ..zone(1, kind, number, x)
    };
    let mut end = zone(0, Finish, 0, 550.);
    end.bounds.max.y += 300.;
    let gates = [
        zone(0, Start, 0, 0.),
        alternate(Checkpoint, 1, 140.),
        first(Checkpoint, 1, 140.),
        alternate(Stage, 2, 300.),
        first(Stage, 2, 300.),
        end,
    ];
    db.replace_zones(id, &gates)?;
    let mut h = Host::new(&m, Physics::SURF, Box::new(db), "surf_test", 42, 0)?;
    let mut a = h.join(&m, "Mira", false)?;
    assert_eq!(a.hud_facts().stages, 2);
    step(&mut h, &m, &mut a, 175)?;
    assert_eq!(a.phase(), Phase::Finished);
    let id = h.storage().best(a.board(), None)?.context("main")?.id;
    let splits = h.storage().splits(id)?;
    assert_eq!(splits.len(), 2);
    assert_eq!(splits[0].kind, Checkpoint);
    assert_eq!(splits[1].kind, Stage);
    h.command(&m, &mut a, "!s2")?;
    let board = a.board();
    let time = a.pr_ns().context("B route recognized in full run")?;
    assert_eq!(a.player.position.y, 300.);
    for command in ["sm_s2b", "!r", "!stage 2.1"] {
        h.command(&m, &mut a, command)?;
        assert_eq!(a.board(), board);
        assert_eq!(a.player.position.y, 0.);
        assert_eq!(a.pr_ns(), Some(time));
        assert_eq!(a.phase(), Phase::Ready);
    }
    assert!(h.command(&m, &mut a, "!s 2.2").is_err());
    step(&mut h, &m, &mut a, 100)?;
    assert_eq!(a.phase(), Phase::Finished);
    h.command(&m, &mut a, "!s1")?;
    step(&mut h, &m, &mut a, 92)?;
    assert_eq!(a.phase(), Phase::Finished);
    h.command(&m, &mut a, "!m")?;
    step(&mut h, &m, &mut a, 31)?;
    a.player.position.x = 225.;
    step(&mut h, &m, &mut a, 125)?;
    assert_eq!(
        a.phase(),
        Phase::Invalid,
        "must pass at least one branch of each gate"
    );
    Ok(())
}

#[test]
fn discovery_uses_a_stable_launch_without_editing_saved_or_airborne_starts() -> Result<()> {
    use carve_plugins::courses::{Courses, Source};
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
        SOLID,
        0,
    )?;
    // Floor is clear, but only a narrow strip at the back is out of the boost.
    b.cuboid(
        Bounds::new(Vec3::new(-72., -300., 0.), Vec3::new(204., 300., 120.)),
        TRIGGER,
        1,
    )?;
    let map = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(
            br#"
            { "classname" "worldspawn" }
            { "classname" "trigger_push" "spawnflags" "1" "speed" "500" "pushdir" "0 0 0" }
        "#
            .to_vec(),
        )?,
        models: vec![],
    })?;
    let mut z = zone(0, ZoneKind::Start, 0, 0.);
    z.bounds = Bounds::new(Vec3::new(-104., -64., 0.), Vec3::new(104., 64., 128.));
    z.spawn = Some(Pose {
        position: z.bounds.center(),
        ..Pose::default()
    });
    let launch = |source, zone| -> Result<_> {
        let c = Courses::compile(
            &map,
            Physics::SURF,
            carve_sim::Mode::Surf,
            0,
            source,
            vec![zone],
        )?;
        Ok(c.track(0).context("track")?.spawn)
    };
    assert_eq!(Some(launch(Source::Saved, z)?), z.spawn);
    let at = launch(Source::Map, z)?;
    assert!((-104. ..-88.).contains(&at.position.x));
    assert_eq!(at.yaw, 0.);
    assert!(at.position.z < 0.1);
    // Whole gate is well above the floor, no stable alternative inside.
    z.bounds = z.bounds.translated(Vec3::Z * 300.);
    z.spawn = Some(Pose {
        position: z.bounds.center(),
        yaw: 80.,
        ..Pose::default()
    });
    assert_eq!(Some(launch(Source::Map, z)?), z.spawn);
    Ok(())
}

#[test]
fn paired_named_bonuses_and_numbered_exits_share_one_board() -> Result<()> {
    use carve_sim::game::{Marker, MarkerKind};
    let mut m = map()?;
    for (i, (name, x)) in [
        ("zone_bjade_end2", 520.),
        ("zone_bjade", 280.),
        ("zone_bjade_end1", 360.),
        ("zone_borphan", 400.),
        ("bonus1_start", -250.),
        ("bonus1_end", -90.),
    ]
    .into_iter()
    .enumerate()
    {
        let p = Vec3::new(x, 0., 20.);
        m.markers.push(Marker {
            name: name.into(),
            kind: MarkerKind::Trigger,
            entity: i as u32 + 10,
            pose: Pose {
                position: p,
                ..Pose::default()
            },
            bounds: Bounds::point(p).expand(Vec3::splat(18.)),
            speed_limit: 0.,
            track: 0,
            number: 0,
        });
    }
    let mut h = Host::new(
        &m,
        Physics::SURF,
        Box::new(Sqlite::memory()?),
        "surf_test",
        0,
        0,
    )?;
    assert_eq!(h.courses().tracks.len(), 3);
    let c = h.courses().track(2).context("named bonus")?;
    assert_eq!(c.zones.len(), 3);
    let mut r = h.join(&m, "bonus", false)?;
    h.command(&m, &mut r, "sm_b Jade")?;
    assert_eq!(r.track(), 2);
    assert_eq!(r.phase(), Phase::Ready);
    h.command(&m, &mut r, "!wrb JADE")?;
    assert!(r.latest_notice().text.contains("Bonus 2"));
    assert!(h.command(&m, &mut r, "!b orphan").is_err());
    h.command(&m, &mut r, "!bonuses")?;
    assert!(r.latest_notice().text.contains("jade"));
    h.command(&m, &mut r, "!b1")?;
    assert_eq!(r.track(), 1);
    Ok(())
}

#[test]
fn spectating_uses_recorded_splits_and_seeks_without_advancing_live_state() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Lune", false)?;
    assert!(h.command(&m, &mut r, "!seek 1").is_err());
    step(&mut h, &m, &mut r, 250)?;
    let best = h
        .storage()
        .best(r.board(), None)?
        .context("missing record")?;
    let splits = h.storage().splits(best.id)?;
    assert_eq!(splits.len(), 2);
    assert_eq!(r.hud_facts().stage, 2);
    h.command(&m, &mut r, "!spec")?;
    let player = r.player;
    let io = r.io.clone();
    assert_eq!((r.hud_facts().stage, r.hud_facts().elapsed_ns), (1, 0));
    let before = r.view_epoch;
    for args in ["NaN", "-inf", "1e200", "bad"] {
        assert!(h.command(&m, &mut r, &format!("!seek {args}")).is_err());
    }
    assert_eq!(before, r.view_epoch);
    h.command(&m, &mut r, "sm_seek 1.15")?;
    assert_eq!(r.hud_facts().stage, 2);
    assert_ne!(before, r.view_epoch);
    assert_eq!(r.hud_facts().split_ns, splits[1].elapsed_ns);
    let cmp = r.hud_facts().comparison.context("stage delta")?;
    assert_eq!(cmp.personal.context("PR")?.millis, 0);
    h.command(&m, &mut r, "!seek -0.5")?;
    assert_eq!(
        (r.hud_facts().stage, r.hud_facts().elapsed_ns),
        (1, 650_000_000)
    );
    assert_eq!(r.hud_facts().split_ns, splits[0].elapsed_ns);
    h.command(&m, &mut r, "!seek +0.5")?;
    assert_eq!(
        (r.hud_facts().stage, r.hud_facts().elapsed_ns),
        (2, 1_150_000_000)
    );
    h.command(&m, &mut r, "!seek end")?;
    assert_eq!(r.hud_facts().elapsed_ns, best.run.elapsed_ns);
    step(&mut h, &m, &mut r, 100)?;
    assert_eq!((r.hud_facts().stage, r.hud_facts().elapsed_ns), (1, 0));
    assert_eq!(r.hud_facts().split_ns, 0);
    assert!(r.hud_facts().comparison.is_none());
    assert_eq!((r.player, &r.io), (player, &io));
    Ok(())
}

#[test]
fn compound_map_gate_times_only_the_brush_union_and_survives_other_edits() -> Result<()> {
    use carve_sim::game::{Marker, MarkerKind};
    let mut b = CollisionBuilder::default();
    let slab = |x, y, u, v| Bounds::new(Vec3::new(x, y, 0.), Vec3::new(u, v, 96.));
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
        SOLID,
        0,
    )?;
    // An L with a seam on the actual path and an empty corner at y = 0.
    for bounds in [
        slab(-32., -24., 8., 96.),
        slab(8., -24., 32., 96.),
        slab(32., 64., 128., 96.),
    ] {
        b.cuboid(bounds, TRIGGER, 10)?;
    }
    let finish = slab(224., -24., 240., 96.);
    b.cuboid(finish, TRIGGER, 11)?;
    let mut m = build_fixture(b)?;
    for (entity, kind, bounds) in [
        (10, MarkerKind::Start, slab(-32., -24., 128., 96.)),
        (11, MarkerKind::Finish, finish),
    ] {
        m.markers.push(Marker {
            name: "".into(),
            entity,
            kind,
            bounds,
            pose: Pose {
                position: Vec3::Z,
                ..Default::default()
            },
            speed_limit: 350.,
            track: 0,
            number: 0,
        });
    }
    let mut h = Host::new(
        &m,
        Physics::BHOP,
        Box::new(Sqlite::memory()?),
        "compound",
        1,
        0,
    )?;
    let mut r = h.join(&m, "one", false)?;
    let course = h.courses().track(0).context("main")?;
    let hull = Physics::BHOP.body.hull(false);
    assert!(course.starting(Vec3::new(72., 64., 1.), hull));
    assert!(!course.starting(Vec3::new(72., 0., 1.), hull));
    assert_eq!(course.zones[0].brush, 10);
    assert_eq!(course.zones[1].brush, 0);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..53 {
            step(&mut h, &m, &mut r, 1).unwrap();
            assert!(r.player.position.x < 144.);
            assert_eq!(
                r.phase(),
                if r.player.position.x <= 48. {
                    Phase::Ready
                } else {
                    Phase::Running
                }
            );
        }
    });
    assert_eq!(allocations.count_total, 0);
    assert!(r.player.position.x > 48.);
    step(&mut h, &m, &mut r, 80)?;
    assert_eq!(r.phase(), Phase::Finished);
    let board = r.board();
    h.command(&m, &mut r, "!ghost both")?;
    for bot in r.ghosts().iter().flatten() {
        assert_eq!(bot.pose.position.x, 48.);
    }
    let mut db = Sqlite::memory()?;
    let id = db.map("compound", 1)?;
    let mut saved = h.courses().zones();
    db.replace_zones(id, &saved)?;
    let mut other = Host::new(&m, Physics::BHOP, Box::new(db), "compound", 1, 0)?;
    assert_eq!(other.join(&m, "two", false)?.board().rules, board.rules);
    let mut editor = other.join(&m, "three", true)?;
    other.command(&m, &mut editor, "!zone end")?;
    assert_eq!(other.storage().zones(id)?[0].brush, 10);
    assert!(
        !other
            .courses()
            .track(0)
            .context("track")?
            .starting(Vec3::new(72., 0., 1.), hull)
    );
    // Imported coordinates have different timing and must never share records.
    let mut db = Sqlite::memory()?;
    let id = db.map("compound", 1)?;
    saved[0].brush = 0;
    db.replace_zones(id, &saved)?;
    let mut boxes = Host::new(&m, Physics::BHOP, Box::new(db), "compound", 1, 0)?;
    assert_ne!(boxes.join(&m, "four", false)?.board().rules, board.rules);
    Ok(())
}

#[test]
fn keep_the_launch_jump_without_counting_unused_hops_or_changing_the_clock() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Kay", false)?;
    h.step(&m, &mut r, UserCmd::default())?;
    let jump = UserCmd {
        buttons: buttons::JUMP,
        ..Default::default()
    };
    assert!(r.io.start_land_lock);
    h.step(&m, &mut r, UserCmd::default())?;
    let unused = h.step(&m, &mut r, jump)?;
    assert!(unused.movement.jumped);
    assert_eq!(r.hud_facts().jumps, 1);
    // Keep this first hop under the top face of the zone.
    for _ in 0..87 {
        h.step(&m, &mut r, UserCmd::default())?;
    }
    assert!(r.player.grounded());
    assert_eq!(r.phase(), Phase::Ready);
    assert_eq!(r.hud_facts().jumps, 0);
    step(&mut h, &m, &mut r, 16)?;
    let takeoff = h.step(
        &m,
        &mut r,
        UserCmd {
            buttons: buttons::FORWARD | buttons::JUMP,
            forward: 400.,
            ..UserCmd::default()
        },
    )?;
    assert!(takeoff.movement.jumped);
    assert_eq!(r.phase(), Phase::Ready);
    assert_eq!(r.hud_facts().jumps, 1);
    assert_eq!(r.hud_facts().elapsed_ns, 0);
    for _ in 0..60 {
        step(&mut h, &m, &mut r, 1)?;
        if r.phase() == Phase::Running {
            assert_eq!(r.hud_facts().jumps, 1);
            assert!(r.hud_facts().elapsed_ns <= 10_000_000);
            break;
        }
    }
    assert_eq!(r.phase(), Phase::Running);
    step(&mut h, &m, &mut r, 300)?;
    assert_eq!(r.phase(), Phase::Finished);
    let read = r.hud_facts();
    assert_eq!(read.jumps, 1);
    h.command(&m, &mut r, "!wr")?;
    assert!(r.latest_notice().text.contains("1 jump"));
    h.command(&m, &mut r, "!r")?;
    assert_eq!(r.hud_facts().jumps, 0);
    Ok(())
}

#[test]
fn practice_and_untimed_maps_have_live_movement_counters() -> Result<()> {
    let m = map()?;
    for tracks in [true, false] {
        let mut h = if tracks {
            host(&m)?
        } else {
            let mut cfg = carve_plugins::Setup::for_map("test");
            cfg.features = carve_plugins::Features::NONE;
            Host::configured(
                &m,
                Physics::BHOP,
                Box::new(Sqlite::memory()?),
                "test",
                42,
                0,
                cfg,
            )?
        };
        let mut r = h.join(&m, "Una", false)?;
        if tracks {
            h.command(&m, &mut r, "!practice")?;
        }
        step(&mut h, &m, &mut r, 20)?;
        let phase = r.phase();
        assert_eq!(phase, if tracks { Phase::Practice } else { Phase::Idle });
        for i in 0..5 {
            let keys = if i == 0 { buttons::JUMP } else { 0 };
            h.step(
                &m,
                &mut r,
                UserCmd {
                    buttons: keys | buttons::LEFT,
                    side: -400.,
                    yaw: i as f32,
                    ..UserCmd::default()
                },
            )?;
        }
        let read = r.hud_facts();
        assert_eq!(read.jumps, 1);
        assert_eq!(read.strafes, 1);
        assert_eq!(read.sync, 10000);
        assert_eq!(read.phase, phase);
        assert_eq!(read.elapsed_ns, 0);
        h.command(&m, &mut r, "!r")?;
        assert_eq!(r.hud_facts().strafes, 0);
    }
    Ok(())
}

#[test]
fn a_launch_boost_cannot_mask_prespeed_or_bypass_an_explicit_gate() -> Result<()> {
    use carve_sim::{
        TickRate,
        game::{Marker, MarkerKind},
    };
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(65., -110., 0.), Vec3::new(90., 110., 20.)),
        TRIGGER,
        1,
    )?;
    let mut map = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(
            br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1"
          "OnStartTouch" "!activator,AddOutput,basevelocity 2000 0 0,0,-1" }
        { "classname" "info_player_terrorist" "origin" "0 0 1" }
        "#
            .to_vec(),
        )?,
        models: vec![],
    })?;
    let mut start = zone(0, ZoneKind::Start, 0, 0.);
    start.bounds.min.x = -64.;
    start.bounds.max.x = 64.;
    let end = zone(0, ZoneKind::Finish, 0, 650.);
    for (name, entity, z) in [("startzone", 10, start), ("endzone", 11, end)] {
        map.markers.push(Marker {
            name: name.into(),
            entity,
            kind: MarkerKind::Trigger,
            pose: Pose {
                position: z.bounds.center(),
                ..Pose::default()
            },
            bounds: z.bounds,
            speed_limit: 0.,
            track: 0,
            number: 0,
        });
    }
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::SURF
        };
        for saved in [false, true] {
            let mut db = Sqlite::memory()?;
            if saved {
                let key = db.map("surf_test", 42)?;
                db.replace_zones(key, &[start, end])?;
            }
            let mut h = Host::new(&map, cfg, Box::new(db), "surf_test", 42, 0)?;
            let mut r = h.join(&map, "runner", false)?;
            for approach in [260., 500.] {
                h.command(&map, &mut r, "!r")?;
                for _ in 0..rate.ticks(1.) {
                    h.step(&map, &mut r, UserCmd::default())?;
                }
                assert!(r.player.grounded());
                assert_eq!(r.phase(), Phase::Ready);
                r.player.position.x = 48.9;
                r.player.velocity = Vec3::X * approach;
                step(&mut h, &map, &mut r, 4)?;
                assert!(
                    r.player.speed() > 1750.,
                    "{rate:?} saved={saved} approach={approach} {:?}",
                    r.player
                );
                let expected = if saved || approach > 350. {
                    Phase::Invalid
                } else {
                    Phase::Running
                };
                assert_eq!(
                    r.phase(),
                    expected,
                    "{rate:?} saved={saved} approach={approach}"
                );
            }
        }
    }
    // A booster well inside a start cannot waive the exit cap.
    map.markers[0].bounds.max.x = 204.;
    let mut h = Host::new(
        &map,
        Physics::SURF,
        Box::new(Sqlite::memory()?),
        "surf_test",
        42,
        0,
    )?;
    let mut r = h.join(&map, "runner", false)?;
    for _ in 0..70 {
        h.step(&map, &mut r, UserCmd::default())?;
    }
    r.player.position.x = 48.;
    r.player.velocity = Vec3::X * 260.;
    step(&mut h, &map, &mut r, 12)?;
    assert_eq!(r.phase(), Phase::Invalid);
    Ok(())
}

#[test]
fn unzoned_failure_return_over_lobby_and_invalid_targets() -> Result<()> {
    use carve_plugins::courses::{Courses, SpawnTier};
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
        SOLID,
        0,
    )?;
    let mut source = String::from(
        r#"{ "classname" "worldspawn" }
        { "classname" "info_player_terrorist" "origin" "0 0 1" }"#,
    );
    let model = carve_bsp::Model {
        bounds: Bounds::new(Vec3::new(-512., -512., -128.), Vec3::new(512., 512., -96.)),
        origin: Vec3::ZERO,
        rotation: carve_bsp::Mat3::IDENTITY,
        entity: None,
        head: 0,
        faces: 0..0,
    };
    for (name, x, attr) in [
        ("s1", 100, r#""StartDisabled" "1""#),
        ("stage1", 200, r#""filtername" "f""#),
        ("tele1", 300, r#""landmark" "!activator""#),
        ("bonus1", 400, ""),
        ("stage2", 500, ""),
        ("progress", 600, ""),
        ("spawn_stage1_target", 3456, ""),
        ("first_stage", 700, ""),
    ] {
        source.push_str(&format!(r#"{{ "classname" "info_teleport_destination" "targetname" "{name}" "origin" "{x} 0 16" }}"#));
        for _ in 0..if x == 700 { 1 } else { 4 } {
            source.push_str(&format!(r#"{{"classname" "trigger_teleport" "spawnflags" "1" "target" "{name}" "model" "*1" {attr} }}"#));
        }
    }
    let map = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.into_bytes())?,
        models: vec![model.clone(), model],
    })?;
    let c = Courses::discover(&map, Physics::SURF, "test", 42, 0, vec![])?;
    let first = c.track(0).context("no track")?;
    assert_eq!(first.spawn_tier, SpawnTier::FailureReturn);
    assert_eq!(first.spawn.position.x, 700.);
    let mut host = Host::new(
        &map,
        Physics::SURF,
        Box::new(Sqlite::memory()?),
        "test",
        42,
        0,
    )?;
    let mut r = host.join(&map, "alice", false)?;
    r.player.position = Vec3::ZERO;
    host.command(&map, &mut r, "!r")?;
    assert_eq!(r.player.position, first.spawn.position);
    Ok(())
}

#[test]
fn movement_timer_exit_is_distinct_from_speed_clamp_and_emits_hooks() -> Result<()> {
    use ZoneKind::*;
    use carve_plugins::AudioCue;
    struct Probe(Arc<AtomicUsize>);
    impl Plugin for Probe {
        fn observe(&mut self, _: ObserverFacts<'_>, hook: Hook<'_>, _: &mut Effects) -> Result<()> {
            let Hook::Audio(cue) = hook else {
                return Ok(());
            };
            let mask = match cue {
                AudioCue::Jump => 1,
                AudioCue::Land => 2,
                AudioCue::Start => 4,
                AudioCue::Zone(AntiPrespeed, 1, false) => 8,
                _ => 0,
            };
            self.0.fetch_or(mask, Ordering::Relaxed);
            Ok(())
        }
    }
    let map = map()?;
    let mut db = Sqlite::memory()?;
    let id = db.map("test", 42)?;
    let anti = Zone {
        speed_limit: 100.,
        bounds: Bounds::new(Vec3::new(-32., -80., -5.), Vec3::new(128., 80., 256.)),
        ..zone(0, AntiPrespeed, 1, 0.)
    };
    db.replace_zones(id, &[zone(0, Start, 0, 0.), anti, zone(0, Finish, 0, 900.)])?;
    let mut h = Host::new(&map, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    let observed = Arc::new(AtomicUsize::new(0));
    h.register(Probe(observed.clone()))?;
    let mut r = h.join(&map, "alice", false)?;
    step(&mut h, &map, &mut r, 45)?;
    assert_eq!(r.phase(), Phase::Running);
    let cmd = UserCmd {
        buttons: buttons::JUMP,
        ..r.player.look()
    };
    h.step(&map, &mut r, cmd)?;
    step(&mut h, &map, &mut r, 95)?;
    assert_eq!(r.phase(), Phase::Invalid);
    assert!(r.player.speed() > 100.);
    assert!(r.context().invalid_prespeed);
    assert_eq!(observed.load(Ordering::Relaxed), 15);
    Ok(())
}

#[test]
fn admin_invalidation_commands_recover_old_times_and_recompute_ranks() -> Result<()> {
    use carve_db::Run;
    let map = map()?;
    let mut h = host(&map)?;
    let mut a = h.join(&map, "runner", true)?;
    let other = h.join(&map, "second", false)?;
    let b = a.board();
    let run = |id, ticks| Run {
        player: id,
        board: b,
        ticks,
        rate: carve_sim::TickRate::Hundred,
        elapsed_ns: u64::from(ticks) * 10_000_000,
        jumps: 3,
        strafes: 5,
        sync: 8500,
        finish_speed: None,
    };
    let d = h.storage();
    d.submit(run(a.id, 180), &[], None)?;
    d.submit(run(other.id, 160), &[], None)?;
    d.submit(run(a.id, 130), &[], None)?;
    let bad = d
        .submit(run(a.id, 60), &[], None)?
        .saved
        .context("new WR")?;
    h.command(&map, &mut a, &format!("!invalidate {} test", bad.0))?;
    assert_eq!(a.pr_ns(), Some(1_300_000_000));
    h.command(&map, &mut a, "!delwr invalid run")?;
    assert_eq!(a.pr_ns(), Some(1_800_000_000));
    assert_eq!(a.wr_ns(), Some(1_600_000_000));
    assert_eq!(h.storage().rank(b, a.id)?.personal.context("rank")?.0, 2);
    Ok(())
}

#[test]
fn channel_electorate_resets_and_extends_once() -> Result<()> {
    let m = map()?;
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut a = h.join(&m, "Alex", false)?;
    let mut b = h.join(&m, "Jo", false)?;
    let now = std::time::Instant::now();
    h.advance_ballot(now);
    h.command(&m, &mut a, "!extend")?;
    h.command(&m, &mut a, "sm_extend")?;
    assert!(h.take_extension().is_none());
    h.set_control(carve_plugins::Control::Locked);
    for cmd in ["!extend", "!rtv", "!nominate blue"] {
        assert!(h.command(&m, &mut b, cmd).is_err());
    }
    h.set_control(carve_plugins::Control::Vote);
    h.command(&m, &mut b, "!extend")?;
    assert!(h.take_extension().is_none());
    h.command(&m, &mut a, "!extend")?;
    assert_eq!(
        h.take_extension(),
        Some(std::time::Duration::from_secs(600))
    );
    assert!(h.take_extension().is_none());
    assert!(h.command(&m, &mut a, "!rtv").is_err());
    h.advance_ballot(now + std::time::Duration::from_secs(599));
    assert!(h.command(&m, &mut a, "!rtv").is_err());
    h.advance_ballot(now + std::time::Duration::from_secs(600));
    h.command(&m, &mut a, "!rtv")?;
    Ok(())
}

#[test]
fn stage_drill_rearms_without_leaking_a_ranked_time() -> Result<()> {
    let m = map()?;
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut a = h.join(&m, "Jo", false)?;
    h.command(&m, &mut a, "!s2 p")?;
    let board = a.board();
    assert_eq!(board.stage, 2);
    step(&mut h, &m, &mut a, 110)?;
    assert_eq!(a.phase(), Phase::Finished);
    let epoch = a.view_epoch;
    for _ in 0..105 {
        h.step(&m, &mut a, UserCmd::default())?;
    }
    assert_ne!(a.view_epoch, epoch);
    assert_eq!(a.phase(), Phase::Ready);
    assert_eq!(a.player.position.x, 300.);
    step(&mut h, &m, &mut a, 110)?;
    assert!(h.storage().best(board, None)?.is_none());
    h.command(&m, &mut a, "!m")?;
    assert_eq!(a.board().stage, 0);
    h.command(&m, &mut a, "!s1")?;
    let selected = a.view_epoch;
    for _ in 0..225 {
        step(&mut h, &m, &mut a, 1)?;
        if a.view_epoch != selected {
            break;
        }
    }
    assert!(a.latest_notice().text.contains("Practice"));
    assert_ne!(selected, a.view_epoch);
    assert_eq!(a.phase(), Phase::Ready);
    assert_eq!(a.board().stage, 1);
    Ok(())
}

fn seed_replay(h: &mut Host, r: &Runner, ticks: u32) -> Result<()> {
    use carve_plugins::ghost::{Frame, Recorder};
    let rate = carve_sim::TickRate::Hundred;
    let mut tape = Recorder::new(rate);
    for tick in 0..=ticks {
        assert!(tape.push(Frame {
            position: Vec3::new(tick as f32 * 2., 4., if tick == 2 { -10. } else { 12. }),
            yaw: 80.,
            pitch: 10.,
            ducked: true,
            teleport: tick == 3,
            ..Default::default()
        }));
    }
    let run = carve_db::Run {
        player: r.id,
        board: r.board(),
        ticks,
        rate,
        elapsed_ns: u64::from(ticks) * 10_000_000,
        jumps: 1,
        strafes: 1,
        sync: 9000,
        finish_speed: None,
    };
    h.storage()
        .submit(run, &[], Some(tape.seal().context("missing tape")?))?;
    Ok(())
}

#[test]
fn live_spectators_get_valid_exit_commands_for_practice() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Runner", true)?;
    r.watch_live();
    for cmd in ["!p", "!save", "!stage 1 practice"] {
        assert_eq!(
            h.command(&m, &mut r, cmd).unwrap_err().to_string(),
            "Leave spectate with !spec or !r"
        );
        assert!(r.live());
    }
    Ok(())
}

#[test]
fn practice_from_replay_is_transactional_and_resumes_the_exact_frame() -> Result<()> {
    use carve_plugins::Stance;
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Runner", true)?;
    seed_replay(&mut h, &r, 100)?;
    h.command(&m, &mut r, "!spec pr")?;
    h.command(&m, &mut r, "!seek tick 2")?;
    let blocked = r.playback();
    let epoch = r.view_epoch;
    for cmd in [
        "!p", "!save", "!tele", "!end", "!noclip", "!p extra", "!delsave",
    ] {
        assert!(h.command(&m, &mut r, cmd).is_err());
        assert_eq!(r.playback(), blocked);
        assert_eq!(r.view_epoch, epoch);
    }
    h.command(&m, &mut r, "!seek step")?;
    let tools = r.tools_revision();
    h.command(&m, &mut r, "!p")?;
    assert_ne!(r.tools_revision(), tools);
    assert_eq!((r.hud_facts().selection, r.hud_facts().saved), (1, 1));
    assert!(r.latest_notice().text.ends_with("(saved CP #1/15)"));
    assert_eq!(r.player.velocity, Vec3::ZERO, "teleport");
    h.command(&m, &mut r, "!spec")?;
    assert_eq!(r.playback().context("resume")?.tick, 3);
    h.command(&m, &mut r, "!seek tick 51")?;
    let prev = r.ghosts()[1].as_ref().context("PR")?.pose;
    h.command(&m, &mut r, "!seek step")?;
    let frame = r.ghosts()[1].as_ref().context("PR")?.pose;
    let replay_elapsed = r.hud_facts().elapsed_ns;
    let io = r.view_io().clone();
    let epoch = r.view_epoch;
    h.command(&m, &mut r, "!practice")?;
    assert_eq!((r.stance(), r.phase()), (Stance::Practice, Phase::Practice));
    assert_ne!(r.view_epoch, epoch);
    assert!(r.ghosts().iter().all(Option::is_none));
    assert_eq!(r.player.position, frame.position);
    assert_eq!(
        (r.player.pitch, r.player.yaw, r.player.ducked),
        (frame.pitch, frame.yaw, frame.ducked)
    );
    assert_eq!(r.player.mode, MoveMode::Walk);
    assert_eq!(
        r.player.velocity,
        (frame.position - prev.position) / Physics::BHOP.rate.dt()
    );
    assert_eq!(r.io, io);
    assert!(r.latest_notice().text.starts_with("Practice from replay"));
    assert!(r.latest_notice().text.ends_with("(saved CP #2/15)"));
    assert_eq!((r.hud_facts().selection, r.hud_facts().saved), (2, 2));
    assert_eq!(r.practice_elapsed(), Some(replay_elapsed));
    let player = r.player;
    let stage = r.hud_facts().stage;
    h.step(&m, &mut r, UserCmd::default())?;
    assert_ne!(r.player, player);
    h.command(&m, &mut r, "!tele")?;
    assert_eq!((r.player, &r.io), (player, &io));
    assert_eq!(r.practice_elapsed(), Some(replay_elapsed));
    assert_eq!(r.hud_facts().stage, stage);
    for exit in ["!spec", "!spec off", "!r"] {
        h.command(&m, &mut r, "!spec")?;
        assert_eq!(r.playback().context("resumed")?.tick, 52);
        assert_eq!(r.ghosts()[1].as_ref().context("PR")?.pose, frame);
        assert!(r.latest_notice().text.starts_with("Resumed replay"));
        h.command(&m, &mut r, exit)?;
        assert!(!r.watching());
    }
    h.command(&m, &mut r, "!spec pr")?;
    assert_eq!(r.playback().context("fresh")?.tick, 0);
    h.command(&m, &mut r, "!p")?;
    assert_eq!(r.player.velocity, Vec3::ZERO);
    h.command(&m, &mut r, "!b")?;
    h.command(&m, &mut r, "!m")?;
    h.command(&m, &mut r, "!spec")?;
    assert!(r.hud_facts().watching.context("fallback")?.world);
    Ok(())
}

#[test]
fn practice_from_replay_with_a_full_bank_preserves_every_slot_and_selection() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Runner", true)?;
    seed_replay(&mut h, &r, 100)?;
    let mut saved = Vec::new();
    for _ in 0..15 {
        step(&mut h, &m, &mut r, 2)?;
        h.command(&m, &mut r, "!save")?;
        saved.push((r.player, r.io.clone()));
    }
    h.command(&m, &mut r, "!tele 4")?;
    let before = r.saves().collect::<Vec<_>>();
    h.command(&m, &mut r, "!spec pr")?;
    h.command(&m, &mut r, "!seek tick 52")?;
    let frame = r.ghosts()[1].as_ref().context("PR")?.pose;
    let elapsed = r.hud_facts().elapsed_ns;
    h.command(&m, &mut r, "!p")?;
    assert_eq!(r.phase(), Phase::Practice);
    assert_eq!(r.player.position, frame.position);
    assert_eq!(r.practice_elapsed(), Some(elapsed));
    assert!(
        r.latest_notice()
            .text
            .ends_with("(checkpoints full 15/15 — delete one to save)")
    );
    assert_eq!(r.saves().collect::<Vec<_>>(), before);
    assert_eq!((r.hud_facts().selection, r.hud_facts().saved), (4, 15));
    for (i, state) in saved.into_iter().enumerate() {
        h.command(&m, &mut r, &format!("!tele {}", i + 1))?;
        assert_eq!((r.player, &r.io), (state.0, &state.1));
    }
    Ok(())
}

#[test]
fn refresh_keeps_superseded_wr_and_pr_bookmarks_until_invalidated() -> Result<()> {
    for selector in ["wr", "pr"] {
        let m = map()?;
        let mut h = host(&m)?;
        let mut r = h.join(&m, "Runner", true)?;
        seed_replay(&mut h, &r, 100)?;
        h.command(&m, &mut r, &format!("!spec {selector}"))?;
        let old = r
            .ghosts()
            .iter()
            .flatten()
            .next()
            .context("record")?
            .record
            .id;
        h.command(&m, &mut r, "!seek tick 47")?;
        h.command(&m, &mut r, "!spec")?;
        let other = h.join(&m, "Faster", false)?;
        seed_replay(&mut h, if selector == "wr" { &other } else { &r }, 85)?;
        h.command(&m, &mut r, "!spec")?;
        assert!(!r.latest_notice().text.contains("Watching WR"));
        for _ in 0..2 {
            h.refresh_ranks(&m, &mut r)?;
            assert_eq!(r.playback().context("resumed")?.tick, 47);
            assert!(!r.hud_facts().watching.context("watching")?.world);
            assert_eq!(
                r.ghosts()[1].as_ref().context("archive slot")?.record.id,
                old
            );
        }
        h.admin().invalidate(old, r.id, "review")?;
        h.refresh_ranks(&m, &mut r)?;
        assert!(!r.watching());
        h.command(&m, &mut r, "!spec")?;
        assert_eq!(r.playback().context("WR fallback")?.tick, 0);
        assert!(r.hud_facts().watching.context("WR")?.world);
    }
    Ok(())
}

#[test]
fn beaten_wr_moves_to_archive_slot_without_interrupting_a_pinned_view() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Runner", true)?;
    seed_replay(&mut h, &r, 100)?;
    h.command(&m, &mut r, "!spec wr")?;
    h.command(&m, &mut r, "!seek tick 47")?;
    h.command(&m, &mut r, "!seek pause")?;
    let playback = r.playback();
    let old = r.ghosts()[0].as_ref().context("WR")?.record.id;
    let mut other = h.join(&m, "Faster", false)?;
    h.command(&m, &mut other, "!ghost wr")?;
    seed_replay(&mut h, &other, 85)?;
    h.refresh_ranks(&m, &mut r)?;
    assert_eq!(r.playback(), playback);
    assert!(!r.hud_facts().watching.context("watching")?.world);
    assert_eq!(r.ghosts()[1].as_ref().context("replay")?.record.id, old);
    assert!(r.ghosts()[0].is_none());
    assert!(r.latest_notice().text.starts_with("Watching replay  •  "));
    h.refresh_ranks(&m, &mut other)?;
    assert!(other.ghosts()[0].is_none());
    Ok(())
}

#[test]
fn bookmark_follows_record_identity_and_falls_back_after_invalidation() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Runner", true)?;
    seed_replay(&mut h, &r, 100)?;
    h.command(&m, &mut r, "!spec #1")?;
    let old = r.ghosts()[1].as_ref().context("old")?.record.id;
    h.command(&m, &mut r, "!seek tick 47")?;
    h.command(&m, &mut r, "!r")?;
    let second = h.join(&m, "Faster", false)?;
    seed_replay(&mut h, &second, 85)?;
    h.command(&m, &mut r, "!spec")?;
    assert_eq!(r.playback().context("resumed")?.tick, 47);
    assert_eq!(r.ghosts()[1].as_ref().context("old")?.record.id, old);
    h.command(&m, &mut r, "!spec off")?;
    h.command(&m, &mut r, &format!("!invalidate {} test", old.0))?;
    h.command(&m, &mut r, "!spec")?;
    assert_eq!(r.playback().context("new")?.tick, 0);
    assert_eq!(
        r.ghosts()[0].as_ref().context("new WR")?.record.run.player,
        second.id
    );
    Ok(())
}

#[test]
fn shared_replay_targets_resolve_the_same_board_and_errors() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut viewer = h.join(&m, "Viewer", false)?;
    for line in ["!pb", "sm_pb", "!rival"] {
        assert!(
            h.command(&m, &mut viewer, line)
                .unwrap_err()
                .to_string()
                .contains("unknown command")
        );
    }
    for verb in ["ghost", "spec"] {
        for (arg, message) in [
            ("pr", "Set a PR first"),
            ("next", "Set a PR first"),
            ("g6", "No runs on this board"),
            ("#42", "No run at rank #42"),
        ] {
            assert_eq!(
                h.command(&m, &mut viewer, &format!("!{verb} {arg}"))
                    .unwrap_err()
                    .to_string(),
                message
            );
        }
        assert!(h.command(&m, &mut viewer, &format!("!{verb} pb")).is_err());
    }
    for rank in 1..=100 {
        let mut r = h.join(&m, &format!("Runner{rank}"), false)?;
        seed_replay(&mut h, &r, 100 + rank)?;
        let cutoffs = match rank {
            1 => [1; 6],
            5 => [1, 1, 1, 2, 3, 5],
            20 => [1, 1, 3, 6, 10, 20],
            100 => [1, 5, 15, 30, 50, 100],
            _ => continue,
        };
        for verb in ["ghost", "spec"] {
            let mut cases = vec![
                ("WR".to_string(), 1),
                ("1".into(), 1),
                ("Pr".into(), rank),
                (format!("#{rank}"), rank),
            ];
            cases.extend((1..=6).zip(cutoffs).map(|(g, n)| (format!("G{g}"), n)));
            if rank > 1 {
                cases.push(("NeXt".into(), rank - 1));
            } else {
                assert_eq!(
                    h.command(&m, &mut r, &format!("!{verb} next"))
                        .unwrap_err()
                        .to_string(),
                    "Already first"
                );
            }
            for (arg, n) in cases {
                h.command(&m, &mut r, &format!("!{verb} {arg}"))?;
                let bot = r.ghosts().iter().flatten().next().context("replay")?;
                assert_eq!(bot.record.name, format!("Runner{n}"), "{verb} {arg}");
                assert!(r.latest_notice().text.contains(&bot.record.name));
                assert_eq!(r.watching(), verb == "spec");
                for off in ["OFF", "none", "Stop"] {
                    h.command(&m, &mut r, &format!("!{verb} {off}"))?;
                    assert!(!r.watching() && r.ghosts().iter().all(Option::is_none));
                }
            }
        }
    }
    Ok(())
}

#[test]
fn next_skips_a_tie_and_a_missing_tape_within_three_places() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let fast = h.join(&m, "Fast", false)?;
    let missing = h.join(&m, "Missing", false)?;
    let tied = h.join(&m, "Tied", false)?;
    let mut runner = h.join(&m, "Runner", false)?;
    seed_replay(&mut h, &fast, 80)?;
    let run = h.storage().best(fast.board(), None)?.context("WR")?.run;
    h.storage().submit(
        carve_db::Run {
            player: missing.id,
            ticks: 90,
            elapsed_ns: 900_000_000,
            ..run
        },
        &[],
        None,
    )?;
    seed_replay(&mut h, &tied, 100)?;
    seed_replay(&mut h, &runner, 100)?;
    for verb in ["ghost", "spec"] {
        h.command(&m, &mut runner, &format!("!{verb} next"))?;
        assert_eq!(
            runner.ghosts()[1]
                .as_ref()
                .context("fallback")?
                .record
                .run
                .player,
            fast.id
        );
        assert_eq!(runner.watching(), verb == "spec");
    }
    Ok(())
}

#[test]
fn next_finds_a_faster_saved_ghost_well_below_top_ten() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    for rank in 1..=15 {
        let mut r = h.join(&m, &format!("Runner{rank}"), false)?;
        for _ in 0..440 {
            h.step(
                &m,
                &mut r,
                UserCmd {
                    forward: 252. - rank as f32 * 6.,
                    buttons: buttons::FORWARD,
                    ..Default::default()
                },
            )?;
        }
        let board = r.board();
        assert_eq!(
            h.storage()
                .rank(board, r.id)?
                .personal
                .context("missing run")?
                .0,
            rank
        );
        if rank == 15 {
            h.command(&m, &mut r, "!spec NEXT")?;
            assert!(r.watching());
            assert_eq!(
                r.ghosts()[1].as_ref().context("next")?.record.name,
                "Runner14"
            );
            h.command(&m, &mut r, "!ghost next")?;
            assert_eq!(
                r.ghosts()[1]
                    .as_ref()
                    .context("missing faster ghost")?
                    .record
                    .name,
                "Runner14"
            );
            h.refresh_ranks(&m, &mut r)?;
            assert!(!r.watching());
            h.command(&m, &mut r, "!r")?;
            step(&mut h, &m, &mut r, 75)?;
            assert!(r.ghosts()[1].as_ref().context("next")?.pose.position.x > 60.);
            h.command(&m, &mut r, "!ghost off")?;
            assert!(r.ghosts().iter().all(Option::is_none));
        }
    }
    Ok(())
}

#[test]
fn anchored_scrubber_holds_steps_and_jumps_across_stage_boundaries() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "scrub-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
    std::fs::create_dir_all(&path)?;
    let mut db = Sqlite::open(path.join("trial.db"))?;
    init(&mut db)?;
    let id = db.map("test", 42)?;
    db.replace_zones(
        id,
        &[
            zone(0, ZoneKind::Start, 0, 0.),
            zone(0, ZoneKind::Stage, 2, 900.),
            zone(0, ZoneKind::Finish, 0, 1800.),
        ],
    )?;
    let m = map()?;
    let mut h = Host::new(&m, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    let mut r = h.join(&m, "Arrow", false)?;
    step(&mut h, &m, &mut r, 850)?;
    h.command(&m, &mut r, "!bot")?;
    h.command(&m, &mut r, "!seek pause")?;
    let cursor = |r: &Runner| r.playback().unwrap();
    assert!(cursor(&r).cin);
    for dest in [562, 18, 330, 640, 258] {
        h.command(&m, &mut r, &format!("!seek tick {dest}"))?;
        step(&mut h, &m, &mut r, 4)?;
        assert_eq!(cursor(&r).tick, dest);
        let frame = r.hud_facts().watching.unwrap();
        assert!(frame.speed > 22000);
        assert_eq!(frame.buttons, buttons::FORWARD);
        h.command(&m, &mut r, "!seek back")?;
        assert_eq!(cursor(&r).tick, dest - 1);
        h.command(&m, &mut r, "!seek step")?;
        assert_eq!(r.hud_facts().watching.unwrap(), frame);
    }
    h.command(&m, &mut r, "!seek stage 2")?;
    assert_eq!(r.hud_facts().stage, 2);
    assert!(h.command(&m, &mut r, "!seek stage 3").is_err());
    h.command(&m, &mut r, "!seek stage 1")?;
    for (rate, per_four) in [("0.25", 1), ("0.5", 2), ("1", 4), ("2", 8)] {
        let t = cursor(&r).tick;
        h.command(&m, &mut r, &format!("!seek speed {rate}"))?;
        step(&mut h, &m, &mut r, 4)?;
        assert_eq!(cursor(&r).tick, t + per_four);
    }
    drop(h);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn live_and_ghost_spectators_hold_no_capture() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Dawn", false)?;
    step(&mut h, &m, &mut r, 250)?;
    assert!(r.capture_bytes() > 0);
    h.command(&m, &mut r, "!spec")?;
    assert_eq!(r.capture_bytes(), 0);
    step(&mut h, &m, &mut r, 12000)?;
    assert!(r.watching());
    assert_eq!(r.capture_bytes(), 0);
    h.command(&m, &mut r, "!r")?;
    step(&mut h, &m, &mut r, 65)?;
    assert!(r.capture_bytes() > 0);
    r.watch_live();
    assert_eq!(r.capture_bytes(), 0);
    step(&mut h, &m, &mut r, 12000)?;
    assert!(r.live());
    assert_eq!(r.capture_bytes(), 0);
    h.command(&m, &mut r, "!r")?;
    step(&mut h, &m, &mut r, 10)?;
    assert!(r.capture_bytes() > 0);
    println!("spectator ticks=24000 live_bytes=0 ghost_bytes=0 resumed=true");
    Ok(())
}

#[test]
fn long_start_wait_keeps_a_verifiable_takeoff() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "long-wait-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
    std::fs::create_dir_all(&path)?;
    let file = path.join("trial.db");
    let map = map()?;
    let (id, elapsed) = {
        let mut db = Sqlite::open(&file)?;
        init(&mut db)?;
        let mut h = Host::new(&map, Physics::BHOP, Box::new(db), "test", 42, 0)?;
        let mut r = h.join(&map, "patient", false)?;
        for tick in 0..12_270 {
            h.step(
                &map,
                &mut r,
                UserCmd {
                    pitch: (tick % 45) as f32,
                    ..Default::default()
                },
            )?;
        }
        step(&mut h, &map, &mut r, 16)?;
        // Launch just before a periodic boundary. Do not lose the takeoff
        // or reset the timer's jump counter in the middle of an air move.
        h.step(
            &map,
            &mut r,
            UserCmd {
                buttons: buttons::FORWARD | buttons::JUMP,
                forward: 400.,
                ..Default::default()
            },
        )?;
        assert!(!r.player.grounded() && r.hud_facts().phase == Phase::Ready);
        step(&mut h, &map, &mut r, 300)?;
        let fin = r.hud_facts();
        assert_eq!(fin.phase, Phase::Finished);
        let rec = h
            .storage()
            .best(r.board(), None)?
            .context("missing finish")?;
        (rec.id, fin.elapsed_ns)
    };
    {
        let db = Sqlite::open(&file)?;
        let (run, splits, data) = db.stored_inputs(id)?;
        let proof = carve_plugins::cin::verify(&map, &data)?;
        assert_eq!((proof.run, proof.splits), (run, splits));
        assert_eq!(run.elapsed_ns, elapsed);
        assert_eq!(run.jumps, 1);
        assert!(proof.applied > run.ticks + 3000 && proof.applied < 3500);
        println!(
            "idle=12270 prelaunch=kept verified={} jumps={} elapsed_ns={elapsed}",
            proof.applied, run.jumps
        );
    }
    std::fs::remove_dir_all(&path)?;
    Ok(())
}

#[test]
fn command_equipped_shot_breaks_glass_and_replays_the_applied_run() -> Result<()> {
    use carve_sim::{Equip, Weapon};
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(500., -72., 0.), Vec3::new(504., 72., 128.)),
        SOLID,
        1,
    )?;
    let map = Map::compile(Level {
        collision: b.finish(),
        models: vec![world_model()],
        entities: Entities::parse(
            br#"
        {"classname" "worldspawn"}
        {"classname" "func_breakable" "material" "0" "health" "1"}
        {"classname" "info_player_terrorist" "origin" "0 0 1"}
    "#
            .to_vec(),
        )?,
    })?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-data");
    std::fs::create_dir_all(&root)?;
    let dir = (0..100)
        .map(|i| root.join(format!("equipment-{}-{i}", std::process::id())))
        .find(|p| std::fs::create_dir(p).is_ok())
        .context("cannot reserve test directory")?;
    let file = dir.join("trial.db");
    let (id, ns) = {
        let mut db = Sqlite::open(&file)?;
        init(&mut db)?;
        let mut host = Host::new(&map, Physics::BHOP, Box::new(db), "test", 42, 0)?;
        let mut r = host.join(&map, "runner", false)?;
        assert_eq!(r.player.equipment.active, Weapon::Empty);
        step(&mut host, &map, &mut r, 45)?;
        assert_eq!(r.hud_facts().phase, Phase::Running);
        host.command(&map, &mut r, "!glock")?;
        let fire = UserCmd {
            forward: 400.,
            buttons: buttons::FORWARD | buttons::ATTACK,
            ..r.player.look()
        };
        let result = host.step(&map, &mut r, fire)?;
        assert_eq!(result.movement.attack, Weapon::Glock);
        assert!(result.glass_broken);
        for (command, expected) in [
            ("!drop", Weapon::Empty),
            ("!scout", Weapon::Scout),
            ("!knife", Weapon::Knife),
            ("sm_usp", Weapon::Usp),
            ("lastinv", Weapon::Knife),
            ("slot2", Weapon::Usp),
            ("slot1", Weapon::Scout),
        ] {
            host.command(&map, &mut r, command)?;
            step(&mut host, &map, &mut r, 5)?;
            assert_eq!(r.player.equipment.active, expected);
        }
        step(&mut host, &map, &mut r, 220)?;
        assert_eq!(r.hud_facts().phase, Phase::Finished);
        let rec = host
            .storage()
            .best(r.board(), None)?
            .context("missing record")?;
        let ns = r.hud_facts().elapsed_ns;
        host.command(&map, &mut r, "!r")?;
        assert_eq!(r.player.equipment.active, Weapon::Empty);
        (rec.id, ns)
    };
    let (run, splits, data) = Sqlite::open(&file)?.stored_inputs(id)?;
    let (proof, inputs) = carve_plugins::cin::applied_commands(&map, &data)?;
    assert_eq!((proof.run, proof.splits), (run, splits));
    assert_eq!(run.elapsed_ns, ns);
    let impulses: Vec<_> = inputs
        .iter()
        .map(|c| c.buttons & (buttons::ATTACK | buttons::EQUIP))
        .filter(|&v| v != 0)
        .collect();
    assert_eq!(
        impulses,
        [
            Equip::Glock.bits() | buttons::ATTACK,
            Equip::Drop.bits(),
            Equip::Scout.bits(),
            Equip::Knife.bits(),
            Equip::Usp.bits(),
            Equip::Last.bits(),
            Equip::Secondary.bits(),
            Equip::Scout.bits()
        ]
    );
    println!(
        "weapon proof commands={} ns={ns} impulses={}",
        proof.applied,
        impulses.len()
    );
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn linear_progress_counts_alternate_volumes_once_and_compares_previous_splits() -> Result<()> {
    use ZoneKind::*;
    let m = map()?;
    let mut db = Sqlite::memory()?;
    let id = db.map("surf_test", 42)?;
    db.replace_zones(
        id,
        &[
            zone(0, Start, 0, 0.),
            zone(0, Checkpoint, 1, 140.),
            Zone {
                branch: 1,
                ..zone(0, Checkpoint, 1, 140.)
            },
            zone(0, Checkpoint, 2, 300.),
            zone(0, Finish, 0, 550.),
        ],
    )?;
    let mut h = Host::new(&m, Physics::SURF, Box::new(db), "surf_test", 42, 0)?;
    let mut r = h.join(&m, "Nova", false)?;
    assert_eq!(
        (r.hud_facts().checkpoint, r.hud_facts().checkpoints),
        (0, 2)
    );
    step(&mut h, &m, &mut r, 175)?;
    assert_eq!(r.phase(), Phase::Finished);
    assert_eq!(r.hud_facts().checkpoint, 2);
    h.command(&m, &mut r, "!r")?;
    assert_eq!(r.hud_facts().checkpoint, 0);
    step(&mut h, &m, &mut r, 75)?;
    let row = r.hud_facts();
    assert_eq!((row.checkpoint, row.checkpoints), (1, 2));
    let split = row.comparison.context("no split")?;
    assert_eq!(split.personal.context("PR")?.millis, 0);
    assert_eq!(split.world.context("WR")?.millis, 0);
    Ok(())
}

#[test]
fn one_race_ghost_supplies_target_splits_without_guessing_between_several() -> Result<()> {
    let m = map()?;
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut r = h.join(&m, "Runner", false)?;
    let mut other = h.join(&m, "Target", false)?;
    for _ in 0..250 {
        h.step(
            &m,
            &mut other,
            UserCmd {
                forward: 180.,
                ..Default::default()
            },
        )?;
    }
    step(&mut h, &m, &mut r, 175)?;
    assert_eq!(other.phase(), Phase::Finished);
    assert_eq!(r.phase(), Phase::Finished);
    h.command(&m, &mut r, "!r")?;
    h.command(&m, &mut r, "!ghost wr")?;
    h.command(&m, &mut r, "!ghost #2")?;
    assert_eq!(r.race_split(), None);
    for _ in 0..150 {
        step(&mut h, &m, &mut r, 1)?;
        if r.hud_facts().comparison.is_some() {
            break;
        }
    }
    let split = r.race_split().context("missing target")?;
    assert!(
        split.millis < 0 && split.speed.is_some_and(|v| v > 0),
        "{split:?}"
    );
    h.command(&m, &mut r, "!ghost #1")?;
    assert_eq!(r.race_split(), None);
    h.command(&m, &mut r, "!ghost #1")?;
    assert_eq!(r.race_split(), Some(split));
    h.command(&m, &mut r, "!ghost off")?;
    assert_eq!(r.race_split(), None);
    Ok(())
}

#[test]
fn authoritative_stage_splits_ranked_and_guest_finishes() -> Result<()> {
    use carve_plugins::TimerEdge::*;
    use carve_sim::game::Gate;
    let m = map()?;
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut r = h.join(&m, "Mira", false)?;
    for (forward, expected_split, expected_finish) in [
        (180., Split, WorldRecord),
        (400., SplitFaster, WorldRecord),
        (180., SplitSlower, Finish),
        (400., Split, Finish),
    ] {
        h.command(&m, &mut r, "!r")?;
        assert!(r.context().finish.is_none());
        let mut tones = Vec::new();
        for _ in 0..250 {
            h.step(
                &m,
                &mut r,
                UserCmd {
                    forward,
                    ..Default::default()
                },
            )?;
            if let Some((tick, tone)) = r.timer_tone()
                && tick == r.clock()
            {
                tones.push(tone);
                if matches!(
                    r.hud_facts().comparison.map(|c| c.gate),
                    Some(Gate::Stage(2))
                ) {
                    assert_eq!(tone, expected_split);
                    assert_eq!(r.context().stage, 2);
                }
            }
        }
        assert_eq!(
            tones,
            [Start, expected_split, expected_split, expected_finish]
        );
        assert_eq!(r.context().finish, Some(expected_finish));
        assert_eq!(r.context().rank, Some((1, 1)));
        assert_eq!(r.context().holder.as_deref(), Some("Mira"));
        assert_eq!(r.context().stage_pb_ns, r.context().stage_wr_ns);
        assert!(r.context().stage_pb_ns.is_some());
    }
    let mut b = h.join(&m, "Brook", false)?;
    h.command(&m, &mut b, "!s2")?;
    step(&mut h, &m, &mut b, 110)?;
    assert_eq!(b.timer_tone().map(|e| e.1), Some(PersonalBest));
    let mut guest = h.join_as(&m, carve_db::AccountId::guest(42), "guest", "Drift", false)?;
    step(&mut h, &m, &mut guest, 175)?;
    assert_eq!(guest.phase(), Phase::Finished);
    assert_eq!(guest.timer_tone().map(|e| e.1), Some(Finish));
    assert_eq!(guest.context().finish, Some(Finish));
    assert!(guest.pr_ns().is_none());
    assert_eq!(guest.latest_notice().tone, carve_plugins::Tone::Finish);
    Ok(())
}

#[test]
fn late_section_receipts_cannot_overwrite_the_split_or_the_finish() -> Result<()> {
    use carve_plugins::TimerEdge;
    use carve_sim::game::Gate;
    let world = map()?;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "stage-receipt-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
    std::fs::create_dir_all(&path)?;
    {
        let mut db = Sqlite::open(path.join("trial.db"))?;
        init(&mut db)?;
        let projection = carve_db::serve(Box::new(db), "test", 42)?;
        let mut host = Host::new(&world, Physics::BHOP, projection, "test", 42, 0)?;
        host.start_writer()?;
        let mut runner = host.join(&world, "Lake", false)?;
        step(&mut host, &world, &mut runner, 155)?;
        let split = runner.timer_tone().context("stage split")?;
        assert_eq!(split.1, TimerEdge::Split);
        assert_eq!(
            runner.hud_facts().comparison.context("stage")?.gate,
            Gate::Stage(2)
        );
        // Deliver all three durable receipts after the full finish. Neither
        // section may reach the timer lane, even when it earned a WR.
        step(&mut host, &world, &mut runner, 120)?;
        assert_eq!(runner.phase(), Phase::Finished);
        host.dispatch_records()?;
        for stage in [1, 2, 0] {
            let item = host.next_receipt(true).context("missing receipt")?;
            let (_, run) = item.durable_wr().context("durable WR")?;
            assert_eq!(run.board.stage, stage);
            host.confirm(&world, &mut runner, &item)?;
            item.publish(&mut runner);
            if stage != 0 {
                assert_eq!(runner.timer_tone(), Some(split));
                assert_eq!(runner.context().finish, None);
            } else {
                assert_eq!(
                    runner.timer_tone().map(|v| v.1),
                    Some(TimerEdge::WorldRecord)
                );
                assert_eq!(runner.context().finish, Some(TimerEdge::WorldRecord));
                assert_eq!(
                    runner.hud_facts().comparison.context("finish")?.gate,
                    Gate::Finish
                );
            }
        }
        assert!(host.next_receipt(false).is_none());
    }
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn private_wr_replays_before_receipt_scratch_survives_restarts() -> Result<()> {
    use carve_db::{AccountId, StorageService, Submission};
    use carve_plugins::{NetworkCompetition, Setup, cin};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "ledger-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&root)?;
    let path = root.join("play.db");
    let name = "bhop_path";
    let mut db = Sqlite::open(&path)?;
    let id = db.map(name, 42)?;
    let zones = [
        zone(0, ZoneKind::Start, 0, 0.),
        zone(0, ZoneKind::Finish, 0, 550.),
    ];
    db.replace_zones(id, &zones)?;
    let map = Arc::new(map()?);
    let service = StorageService::sqlite_configured(
        &path,
        &[name.into()],
        None,
        Default::default(),
        Some(cin::verify_pending),
    )?;
    let make = |store| {
        Host::configured(
            &map,
            Physics::BHOP,
            store,
            name,
            42,
            0,
            Setup::for_map(name),
        )
    };
    let mut scratch = make(service.world_scratch(name, 42)?)?;
    assert!(scratch.scratch() && scratch.storage().writer().is_none());
    assert!(scratch.storage().replace_zones(id, &[]).is_err());
    let mut staff = scratch.join_as(&map, AccountId(101), "suite", "Staff", true)?;
    for _ in 0..3 {
        scratch.command(&map, &mut staff, "!r")?;
        for line in [
            "!zone cp 1",
            "!zone box start 0 0 0 64 64 128",
            "!zone delete end",
        ] {
            assert!(scratch.command(&map, &mut staff, line).is_err());
        }
        step(&mut scratch, &map, &mut staff, 265)?;
        assert_eq!(staff.phase(), Phase::Finished);
        assert_eq!(scratch.eligible_finishes(), 0);
    }
    assert!(db.best(staff.board(), None)?.is_none());
    assert_eq!(db.zones(id)?, zones);

    let checked = Arc::<AtomicUsize>::default();
    struct Pinned(Arc<Map>, Arc<AtomicUsize>);
    impl AsRef<Map> for Pinned {
        fn as_ref(&self) -> &Map {
            assert_eq!(std::thread::current().name(), Some("carve-verifier"));
            self.1.fetch_add(1, Ordering::Relaxed);
            &self.0
        }
    }
    let pinned = Arc::new(Pinned(map.clone(), checked.clone()));
    let mut vip = make(service.world(name, 42)?)?;
    vip.set_playback_map(pinned.clone());
    vip.network(NetworkCompetition::Ranked)?;
    vip.start_writer()?;
    let mut runner = vip.join_as(&map, AccountId(102), "suite", "Pilot", false)?;
    step(&mut vip, &map, &mut runner, 265)?;
    assert_eq!(runner.phase(), Phase::Finished);
    assert!(runner.wr_ns().is_none());
    vip.dispatch_records()?;
    let receipt = vip.next_receipt(true).context("missing receipt")?;
    assert!(receipt.failure().is_none(), "{:?}", receipt.failure());
    let (record, run) = receipt.durable_wr().context("missing official WR")?;
    assert_eq!(checked.load(Ordering::Relaxed), 1);
    vip.confirm(&map, &mut runner, &receipt)?;
    assert_eq!(runner.wr_ns(), Some(run.elapsed_ns));
    let (_, splits, bytes) = db.stored_inputs(record)?;
    let tape = db.replay(record)?;
    assert!(!tape.is_empty());
    assert_eq!(cin::verify(&map, &bytes)?.run, run);
    assert_eq!(db.best(run.board, None)?.context("WR")?.id, record);
    let mut other = vip.join_as(&map, AccountId(103), "suite", "Friend", false)?;
    for tick in 0..460 {
        vip.step(
            &map,
            &mut other,
            UserCmd {
                // A real monitor observation must remain informational.
                yaw: if tick == 100 { 160. } else { 0. },
                forward: 160.,
                buttons: buttons::FORWARD,
                ..Default::default()
            },
        )?;
        if other.phase() == Phase::Finished {
            break;
        }
    }
    assert_eq!(other.phase(), Phase::Finished);
    vip.dispatch_records()?;
    let second = vip.next_receipt(true).context("second")?;
    vip.confirm(&map, &mut other, &second)?;
    assert!(second.durable_wr().is_none() && other.pr_ns().is_some());
    assert_eq!(db.rank(run.board, other.id)?.personal.context("PR")?.0, 2);
    assert_eq!(checked.load(Ordering::Relaxed), 1);
    vip.storage().poll()?;
    assert_eq!(vip.standing(runner.id), Some(1));
    assert_eq!(vip.standing(other.id), Some(2));

    let rules = runner
        .competition()
        .rules()
        .context("missing pinned rules")?
        .clone();
    let expected = rules.expected(run.board)?;
    let mut store = service.world(name, 42)?;
    // This independent writer cannot borrow the VIP world's revision pin.
    store.mount(map.revision(42, 0))?;
    let writer = store.writer().context("writer")?;
    let row = |run| -> Result<_> {
        let rules = rules.clone();
        let pinned = pinned.clone();
        Ok(Submission {
            ticket: Default::default(),
            expected_course: expected.course_sha256,
            retention: rules.proof().retention(),
            verifier: Some(Arc::new(move |attempt| {
                cin::verify_submission(pinned.as_ref().as_ref(), &rules, expected, attempt)
            })),
            run,
            splits: splits.clone().into(),
            inputs: Some(carve_db::blob::unpack_inputs(&bytes)?),
            replay: Some(tape.clone()),
        })
    };
    let mut attempt = row(run)?;
    cin::verify_submission(&map, &rules, expected, &attempt)?;
    let mut bad = expected;
    bad.rules_sha256[0] ^= 1;
    assert!(cin::verify_submission(&map, &rules, bad, &attempt).is_err());
    bad = expected;
    bad.course_sha256[0] ^= 1;
    attempt.expected_course = bad.course_sha256;
    assert!(cin::verify_submission(&map, &rules, bad, &attempt).is_err());
    attempt.expected_course = expected.course_sha256;
    attempt.replay = None;
    assert!(cin::verify_submission(&map, &rules, expected, &attempt).is_err());

    // Recompile from an independent layout. Even a consistent archived
    // proof, envelope and rules hash cannot authorize this different course.
    let mut other_db = Sqlite::memory()?;
    let other_id = other_db.map(name, 42)?;
    other_db.replace_zones(other_id, &[zones[0], zone(0, ZoneKind::Finish, 0, 620.)])?;
    let mut changed = make(Box::new(other_db))?;
    changed.network(NetworkCompetition::Ranked)?;
    let changed_rules = changed.competition().rules().context("new policy")?;
    assert_ne!(changed_rules.layout_digest(), rules.layout_digest());
    assert!(cin::verify_submission(&map, changed_rules, expected, &row(run)?).is_err());
    cin::verify_submission(&map, &rules, expected, &row(run)?)?;

    let mut forged = run;
    forged.elapsed_ns -= 1;
    writer.dispatch(vec![row(forged)?])?;
    assert!(writer.next(true).context("tampered time")?.result.is_err());
    assert_eq!(checked.load(Ordering::Relaxed), 2);
    forged.player = AccountId::guest(7);
    writer.dispatch(vec![row(forged)?])?;
    assert!(writer.next(true).context("unranked")?.result.is_err());
    assert_eq!(checked.load(Ordering::Relaxed), 2);
    assert_eq!(db.best(run.board, None)?.context("still WR")?.id, record);
    assert!(scratch.storage().submit(run, &splits, Some(&tape)).is_err());

    let pb = db.best(run.board, Some(other.id))?.context("rank two")?;
    let (slower, splits, data) = db.stored_inputs(pb.id)?;
    let recording = carve_db::archive::Recording {
        run: slower,
        splits,
        data,
        revision: db.stored_revision(slower.board.content)?,
    };
    let observations = cin::verify_pending(&recording, carve_db::ProofPin::Promoted)?;
    assert_eq!(observations.yaw_snap, 1);
    let mut submission = row(slower)?;
    submission.inputs = Some(carve_db::blob::unpack_inputs(&recording.data)?);
    submission.replay = Some(db.replay(pb.id)?);
    submission.splits = recording.splits.into();
    assert_eq!(
        cin::verify_submission(&map, &rules, expected, &submission)?,
        observations
    );
    db.invalidate(record, AccountId(101), "test review")?;
    let start = std::time::Instant::now();
    while db.best(run.board, None)?.is_none() {
        anyhow::ensure!(
            start.elapsed() < std::time::Duration::from_secs(8),
            "missing promoted proof"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(service.counters().backfill_ns.load(Ordering::Acquire) > 0);
    assert_eq!(db.best(run.board, None)?.context("promotion")?.id, pb.id);
    let mut corrupt = row(run)?;
    let raw = corrupt.inputs.as_mut().context("input")?;
    *raw.last_mut().context("empty")? ^= 8;
    writer.dispatch(vec![corrupt])?;
    assert!(writer.next(true).context("tampered input")?.result.is_err());
    assert_eq!(checked.load(Ordering::Relaxed), 3);
    // A reviewer can still hold a verified result via the audit path.
    // Review is no longer an alternative way to bypass replay.
    writer.dispatch(vec![row(run)?])?;
    let restored = writer
        .next(true)
        .context("valid re-submit")?
        .result
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    assert!(restored.world_record && !restored.pending_review);
    let restored = restored.saved.context("restored WR")?;
    carve_db::authority::manage(
        carve_db::hub::Source::Sqlite(path.clone()),
        carve_db::authority::Operation::Review(
            restored,
            carve_db::authority::Eligibility::PendingReview,
        ),
    )?;
    assert_eq!(writer.charged(), 0);
    assert_eq!(
        db.best(run.board, None)?
            .context("no publication")?
            .run
            .player,
        other.id
    );
    println!(
        "certified rank 1 verified off-tick, rank 2 verified on promotion with informational yaw signal, modified time and input rejected, review held, Scratch writes blocked"
    );
    drop((writer, store, vip, scratch, db, service));
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn spectate_parks_one_body_and_cannot_recover_a_competitive_clock() -> Result<()> {
    use carve_plugins::Stance;
    let map = map()?;
    let mut h = host(&map)?;
    let mut r = h.join(&map, "runner", false)?;
    step(&mut h, &map, &mut r, 45)?;
    assert_eq!(r.phase(), Phase::Running);
    for returning in [Stance::Run, Stance::Practice] {
        if returning == Stance::Practice {
            h.command(&map, &mut r, "!p")?;
        }
        let parked = r.player;
        let prior = r.attempt();
        r.watch_live();
        assert_ne!(prior, r.attempt());
        assert_eq!(r.stance(), Stance::Spectate);
        let focus = r.attempt();
        r.watch_live();
        assert_ne!(focus, r.attempt());
        step(&mut h, &map, &mut r, 10)?;
        r.back();
        assert_eq!(r.stance(), returning);
        assert_eq!(r.player, parked);
        assert_eq!(
            r.phase(),
            if returning == Stance::Run {
                Phase::Invalid
            } else {
                Phase::Practice
            }
        );
        let generation = r.attempt();
        r.back();
        assert_eq!(r.attempt(), generation);
    }
    Ok(())
}

#[test]
fn identical_attempts_only_promote_the_matching_receipt() -> Result<()> {
    use carve_plugins::TimerEdge;
    use carve_sim::game::Gate;
    let world = map()?;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!(
            "same-attempt-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
    std::fs::create_dir_all(&path)?;
    {
        let mut db = Sqlite::open(path.join("trial.db"))?;
        init(&mut db)?;
        let projection = carve_db::serve(Box::new(db), "test", 42)?;
        let mut host = Host::new(&world, Physics::BHOP, projection, "test", 42, 0)?;
        host.start_writer()?;
        let mut r = host.join(&world, "Lake", false)?;
        step(&mut host, &world, &mut r, 275)?;
        let elapsed = r.hud_facts().elapsed_ns;
        let attempt = r.attempt();
        assert_eq!(r.phase(), Phase::Finished);
        host.dispatch_records()?;
        host.command(&world, &mut r, "!r")?;
        step(&mut host, &world, &mut r, 275)?;
        assert_eq!(r.phase(), Phase::Finished);
        assert_ne!(r.attempt(), attempt);
        assert_eq!(r.hud_facts().elapsed_ns, elapsed);
        host.dispatch_records()?;
        let split = r.timer_tone();
        for i in 0..6 {
            let item = host.next_receipt(true).context("receipt")?;
            host.confirm(&world, &mut r, &item)?;
            item.publish(&mut r);
            if i < 5 {
                assert_eq!(r.timer_tone(), split);
                assert_eq!(r.context().finish, None);
                assert_ne!(r.hud_facts().comparison.map(|c| c.gate), Some(Gate::Finish));
            }
        }
        assert_eq!(r.context().finish, Some(TimerEdge::Finish));
        assert_eq!(r.hud_facts().comparison.map(|c| c.gate), Some(Gate::Finish));
    }
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn replay_readout_preserves_whole_run_statistics_across_seeks() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Orbit", false)?;
    step(&mut h, &m, &mut r, 40)?;
    assert_eq!(r.phase(), Phase::Running);
    h.step(
        &m,
        &mut r,
        UserCmd {
            buttons: buttons::JUMP,
            ..Default::default()
        },
    )?;
    for (i, d) in [-1., -1., 1., 1.].into_iter().enumerate() {
        h.step(
            &m,
            &mut r,
            UserCmd {
                buttons: if d < 0. {
                    buttons::LEFT
                } else {
                    buttons::RIGHT
                },
                yaw: [1., 2., 1., 0.][i],
                side: 400. * d,
                ..Default::default()
            },
        )?;
    }
    step(&mut h, &m, &mut r, 240)?;
    let run = h
        .storage()
        .best(r.board(), None)?
        .context("saved replay")?
        .run;
    let stats = (run.jumps, run.strafes, run.sync);
    assert!(stats.0 > 0 && stats.1 > 0 && stats.2 > 0, "{stats:?}");
    let mut viewer = h.join(&m, "Viewer", false)?;
    let read = |r: &Runner| {
        let v = r.hud_facts();
        (v.jumps, v.strafes, v.sync)
    };
    assert_eq!(read(&viewer), (0, 0, 0));
    for command in [
        "!bot",
        "!seek pause",
        "!seek step",
        "!seek end",
        "!seek tick 0",
    ] {
        h.command(&m, &mut viewer, command)?;
        assert_eq!(read(&viewer), stats, "{command}");
    }
    h.command(&m, &mut viewer, "!spec off")?;
    assert_eq!(read(&viewer), (0, 0, 0));
    println!(
        "replay jumps={} strafes={} sync={} parked=0",
        stats.0, stats.1, stats.2
    );
    Ok(())
}

#[test]
fn track_zero_destination_precedes_synthetic_center_and_lobby() -> Result<()> {
    use carve_plugins::courses::{Courses, SpawnTier};
    for (name, floor) in [
        ("starttele", 500.),
        ("tele_start", 200.),
        ("s1_start", 500.),
    ] {
        let mut b = CollisionBuilder::default();
        b.cuboid(
            Bounds::new(Vec3::new(floor, -200., -128.), Vec3::new(900., 200., 0.)),
            SOLID,
            0,
        )?;
        let source = format!(
            r#"{{ "classname" "worldspawn" }}
            {{ "classname" "info_player_terrorist" "origin" "0 0 128" }}
            {{ "classname" "trigger_teleport" "target" "{name}" "origin" "0 0 64" }}
            {{ "classname" "info_teleport_destination" "targetname" "{name}" "origin" "600 0 16" "angles" "0 90 0" }}"#
        );
        let map = Map::compile(Level {
            collision: b.finish(),
            entities: Entities::parse(source.into_bytes())?,
            models: vec![world_model()],
        })?;
        let mut start = zone(0, ZoneKind::Start, 0, 400.);
        start.bounds = start.bounds.expand(Vec3::X * 200.);
        start.spawn = None;
        let courses = Courses::discover(
            &map,
            Physics::SURF,
            "test",
            42,
            0,
            vec![start, zone(0, ZoneKind::Finish, 0, 800.)],
        )?;
        let main = courses.track(0).context("missing main")?;
        assert_eq!(main.spawn_tier, SpawnTier::Authored);
        assert_eq!(main.spawn.position, Vec3::new(600., 0., 16.));
        assert_eq!(main.spawn.yaw, 90.);
    }
    Ok(())
}

#[test]
fn floor_flush_teleport_destination_beats_centered_beam_target() -> Result<()> {
    use carve_plugins::courses::{Courses, SpawnTier};
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-1000.), Vec3::new(1000., 1000., 0.)),
        SOLID,
        0,
    )?;
    let mut map = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(br#"
            { "classname" "worldspawn" }
            { "classname" "info_player_terrorist" "origin" "-200 0 32" }
            { "classname" "info_target" "targetname" "beam" "origin" "400 0 40" "angles" "0 180 0" }
            { "classname" "info_teleport_destination" "targetname" "starttele" "origin" "430 0 0" "angles" "0 90 0" }
        "#.to_vec())?,
        models: vec![world_model()],
    })?;
    let mut start = zone(0, ZoneKind::Start, 0, 400.);
    start.bounds = Bounds::new(Vec3::new(370., -50., 0.), Vec3::new(430., 50., 80.));
    start.spawn = None;
    let resolve = |map: &Map| -> Result<_> {
        let courses = Courses::discover(
            map,
            Physics::SURF,
            "test",
            42,
            0,
            vec![start, zone(0, ZoneKind::Finish, 0, 800.)],
        )?;
        let main = courses.track(0).context("missing main")?;
        assert_eq!(main.spawn_tier, SpawnTier::Authored);
        Ok(main.spawn)
    };
    for _ in 0..2 {
        let spawn = resolve(&map)?;
        assert_eq!(spawn.position, Vec3::new(430., 0., start.bounds.min.z));
        assert_eq!(spawn.yaw, 90.);
        map.markers.reverse();
    }
    map.markers.retain(|m| m.name.as_ref() == "beam");
    assert_eq!(resolve(&map)?.yaw, 180., "generic fallback");
    Ok(())
}

#[test]
fn over_limit_stage_preserves_later_zone_edge_on_same_tick() -> Result<()> {
    use carve_plugins::{NetworkCompetition, ProofPolicy, WrVerification};
    struct Observer(Arc<AtomicUsize>);
    impl Plugin for Observer {
        fn observe(&mut self, r: ObserverFacts<'_>, hook: Hook<'_>, _: &mut Effects) -> Result<()> {
            let Hook::Event(e) = hook else { return Ok(()) };
            if matches!(
                e,
                Event::Zone {
                    kind: ZoneKind::AutoBhop,
                    entered: true,
                    ..
                }
            ) {
                assert!(
                    r.notices().any(|n| n.text.contains("tick limit")),
                    "{:?}",
                    r.latest_notice().text
                );
                self.0.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        }
    }
    let map = map()?;
    let mut db = Sqlite::memory()?;
    let id = db.map("test", 42)?;
    db.replace_zones(
        id,
        &[
            zone(0, ZoneKind::Start, 0, 0.),
            zone(0, ZoneKind::Stage, 2, 300.),
            Zone {
                speed_limit: 0.,
                ..zone(0, ZoneKind::AutoBhop, 1, 300.)
            },
            zone(0, ZoneKind::Finish, 0, 550.),
        ],
    )?;
    let mut h = Host::new(&map, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    h.configure_network(
        NetworkCompetition::Ranked,
        Some(carve_plugins::RankedPolicy {
            styles: [Style::Normal].into(),
            proof: ProofPolicy {
                require_cin: true,
                require_ghost: false,
                wr: WrVerification::Verify,
            },
            max_ticks: 1,
        }),
    )?;
    let count = Arc::<AtomicUsize>::default();
    h.register(Observer(count.clone()))?;
    let mut r = h.join_as(&map, carve_db::AccountId(101), "suite", "Pilot", false)?;
    step(&mut h, &map, &mut r, 250)?;
    assert_eq!(count.load(Ordering::Relaxed), 1);
    assert_eq!(h.eligible_finishes(), 0);
    assert_eq!(r.phase(), Phase::Finished);
    Ok(())
}

#[test]
fn practice_prefers_teleport_destination_to_generic_target() -> Result<()> {
    use carve_plugins::courses::{Courses, SpawnTier};
    let map = Map::compile(Level {
        collision: CollisionBuilder::default().finish(),
        entities: Entities::parse(
            br#"
            { "classname" "worldspawn" }
            { "classname" "info_target" "targetname" "beam" "origin" "20 0 40" }
            { "classname" "info_teleport_destination" "targetname" "arrival" "origin" "50 0 40" }
        "#
            .to_vec(),
        )?,
        models: vec![world_model()],
    })?;
    let courses = Courses::discover(&map, Physics::SURF, "test", 42, 0, vec![])?;
    let main = courses.track(0).context("practice track")?;
    assert_eq!(main.spawn_tier, SpawnTier::Practice);
    assert_eq!(main.spawn.position, Vec3::new(50., 0., 40.));
    Ok(())
}

#[test]
fn authoritative_box_edits_are_atomic_and_clear() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut guest = h.join(&m, "guest", false)?;
    let mut editor = h.join(&m, "editor", true)?;
    let create = "!zone box start 64 64 144 -64 -64 0 spawn 0 0 1 90 limit 300/200 track 1";
    for cmd in [create, "!zone delete end"] {
        assert!(h.command(&m, &mut guest, cmd).is_err());
    }
    h.command(&m, &mut editor, create)?;
    let select = |h: &Host, track, kind, number| {
        h.courses()
            .zones()
            .into_iter()
            .find(|z| z.key() == (track, kind, number))
    };
    let z = select(&h, 1, ZoneKind::Start, 0).context("missing edited start")?;
    assert_eq!(
        z.bounds,
        Bounds::new(Vec3::new(-64., -64., 0.), Vec3::new(64., 64., 144.))
    );
    assert_eq!(
        z.spawn,
        Some(Pose {
            position: Vec3::Z,
            yaw: 90.,
            pitch: 0.
        })
    );
    assert_eq!((z.speed_limit, z.meta.phys_clamp), (300., 200.));
    assert_eq!(editor.phase(), Phase::Practice);
    h.command(&m, &mut editor, "!zone box start -96 -32 0 32 64 144")?;
    let start = select(&h, 0, ZoneKind::Start, 0).context("main")?;
    assert_eq!(start.speed_limit, 350.);
    assert!(
        start
            .spawn
            .is_some_and(|p| start.bounds.contains(p.position) && p.position.z < 1.)
    );
    h.command(&m, &mut editor, "!zone box stage 2 300 0 0 364 64 96")?;
    assert!(
        select(&h, 0, ZoneKind::Stage, 2)
            .context("stage")?
            .spawn
            .is_some_and(|p| p.position.z < 1.)
    );
    h.command(
        &m,
        &mut editor,
        "!zone box antiprespeed 1 0 0 0 16 16 16 limit 250/320",
    )?;
    h.command(&m, &mut editor, "!zone box cp 1 30 -1 0 46 15 16 track 1")?;
    let cp = select(&h, 1, ZoneKind::Checkpoint, 1).context("bonus cp")?;
    let id = editor.board().map;
    assert!(h.storage().zones(id)?.contains(&cp));
    let digest = h.courses().layout_digest();
    let rows = h.storage().zones(id)?;
    for bad in [
        "!zone box end 0 0 0 0 128 128",
        "!zone box end 0 0 0 128 15 128",
        "!zone box end 0 0 0 128 16 32769",
        "!zone box end 0 NaN 0 128 128 128",
        "!zone box end 0 0 0 128 128 inf",
        "!zone box start 0 0 -256 128 128 -32",
        "!zone box start 0 0 -20 128 128 128 spawn 0 0 -8 90",
        "!zone box start 0 0 0 128 128 128 spawn 129 8 8 90",
        "!zone box start 0 0 0 128 128 128 spawn 0 0 1 NaN",
        "!zone box start 0 0 0 128 128 128 limit 300/NaN",
        "!zone box cp 1 0 0 0 128 128 128 limit 300",
        "!zone box end 0 0 0 128 128 128 track 1 track 2",
        "!zone delete stage 8",
        "!zone delete end spawn 1 2 3 4",
    ] {
        assert!(h.command(&m, &mut editor, bad).is_err(), "{bad}");
        assert_eq!(digest, h.courses().layout_digest());
        assert_eq!(rows, h.storage().zones(id)?);
    }
    h.command(&m, &mut editor, "!zone delete cp 1 track 1")?;
    assert!(!h.storage().zones(id)?.contains(&cp));
    assert!(select(&h, 0, ZoneKind::Checkpoint, 1).is_some());
    assert_eq!(
        h.command(&m, &mut editor, "!zone delete cp 1 track 1")
            .unwrap_err()
            .to_string(),
        "zone not found"
    );
    Ok(())
}

fn lobby_class_map() -> Result<Map> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::new(-4000., -4000., -64.), Vec3::new(4000., 4000., 0.)),
        SOLID,
        0,
    )?;
    // Entity 1: lobby trigger_multiple setting classname=beginner
    b.cuboid(
        Bounds::new(Vec3::new(-2128., -128., 16.), Vec3::new(-1872., 128., 32.)),
        TRIGGER,
        1,
    )?;
    // Entity 2: lobby trigger_teleport to spawn
    b.cuboid(
        Bounds::new(Vec3::new(-2128., -128., 0.), Vec3::new(-1872., 128., 12.)),
        TRIGGER,
        2,
    )?;
    // Entity 3: start-room negated class-filtered trigger_teleport
    b.cuboid(
        Bounds::new(Vec3::new(-64., -128., 0.), Vec3::new(128., 128., 144.)),
        TRIGGER,
        3,
    )?;
    let source = br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1" "wait" "0"
          "OnStartTouch" "!activator,AddOutput,classname beginner,0,-1" }
        { "classname" "trigger_teleport" "spawnflags" "1" "target" "spawn" }
        { "classname" "trigger_teleport" "spawnflags" "1" "target" "eject" "filtername" "bfilter" }
        { "classname" "filter_activator_class" "targetname" "bfilter" "filterclass" "beginner" "Negated" "1" }
        { "classname" "info_teleport_destination" "targetname" "spawn" "origin" "0 0 8" "angles" "0 0 0" }
        { "classname" "info_teleport_destination" "targetname" "eject" "origin" "-1000 0 80" "angles" "0 0 0" }
        { "classname" "info_player_counterterrorist" "origin" "-2000 0 80" "angles" "0 0 0" }
        { "classname" "info_player_counterterrorist" "origin" "-1940 32 80" "angles" "0 0 0" }
    "#;
    Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.to_vec())?,
        models: vec![world_model()],
    })
}

#[test]
fn practice_from_replay_keeps_lobby_class_at_the_negated_filter() -> Result<()> {
    let m = lobby_class_map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Runner", false)?;
    seed_replay(&mut h, &r, 100)?;
    h.command(&m, &mut r, "!spec wr")?;
    assert_eq!(r.view_io().classname(&m), "beginner");
    h.command(&m, &mut r, "!p")?;
    assert_eq!(r.io.classname(&m), "beginner");
    assert!(!h.step(&m, &mut r, UserCmd::default())?.teleported);
    Ok(())
}

#[test]
fn lobby_spawn_class_seeds_start_io_and_verifies_lcl1() -> Result<()> {
    let m = lobby_class_map()?;
    let dir = std::env::temp_dir().join(format!("carve-lobby-class-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let db_path = dir.join("realm.sqlite");
    let db = Sqlite::open(&db_path)?;
    let mut h = Host::new(&m, Physics::BHOP, Box::new(db), "bhop_lobby_test", 1, 0)?;
    let mut editor = h.join(&m, "editor", true)?;

    h.command(&m, &mut editor, "!zone box start -64 -64 0 64 64 144")?;
    h.command(&m, &mut editor, "!zone box end 240 -64 0 368 64 144")?;
    let start = h
        .courses()
        .zones()
        .into_iter()
        .find(|z| z.kind == ZoneKind::Start)
        .context("missing start zone")?;
    let spawn = start.spawn.context("missing auto start spawn")?;
    assert!(start.bounds.contains(spawn.position));
    assert!(
        spawn.position.z < 1.,
        "expected grounded auto spawn, got {:?}",
        spawn.position
    );

    h.command(&m, &mut editor, "!r")?;
    assert_eq!(editor.io.classname(&m), "beginner");
    assert!(editor.player.position.z < 1.);
    for _ in 0..10 {
        let look = editor.player.look();
        let step = h.step(&m, &mut editor, look)?;
        assert!(!step.teleported, "runner was ejected from start room");
        assert!(start.bounds.contains(editor.player.position));
    }

    let mut finished = false;
    for _ in 0..400 {
        let cmd = UserCmd {
            forward: 450.,
            yaw: 0.,
            ..UserCmd::default()
        };
        let step = h.step(&m, &mut editor, cmd)?;
        assert!(!step.teleported);
        if editor.phase() == Phase::Finished {
            finished = true;
            break;
        }
    }
    assert!(finished, "runner did not reach finish");
    let best = h
        .boards()
        .best(editor.board(), None)?
        .context("missing stored record")?;
    let (_, _, proof_bytes) = Sqlite::open(&db_path)?.stored_inputs(best.id)?;
    let verified = carve_plugins::cin::verify(&m, &proof_bytes)?;
    assert_eq!(verified.run.elapsed_ns, best.run.elapsed_ns);
    // Also verify seeding works when Start is placed 52u outside the gated
    // teleport volume (matching bhop_japan's `spawn` offset) and across noclip toggles.
    h.command(&m, &mut editor, "!zone box start -192 -64 0 -116 64 144")?;
    h.command(&m, &mut editor, "!r")?;
    assert_eq!(editor.io.classname(&m), "beginner");
    for _ in 0..100 {
        let cmd = UserCmd {
            forward: 450.,
            yaw: 0.,
            ..UserCmd::default()
        };
        let step = h.step(&m, &mut editor, cmd)?;
        assert!(
            !step.teleported,
            "runner walking into gated room was ejected"
        );
    }
    assert!(editor.player.position.x > 0.);
    h.command(&m, &mut editor, "!n")?;
    assert_eq!(editor.io.classname(&m), "beginner");
    h.command(&m, &mut editor, "!n")?;
    assert_eq!(editor.io.classname(&m), "beginner");

    let _ = std::fs::remove_dir_all(&dir);

    // Mid-map AddOutput classname (unreachable by a zero-input drop from spawns[0])
    // must never be seeded on !r.
    let mut b2 = CollisionBuilder::default();
    b2.cuboid(
        Bounds::new(Vec3::new(-4000., -4000., -64.), Vec3::new(4000., 4000., 0.)),
        SOLID,
        0,
    )?;
    b2.cuboid(
        Bounds::new(Vec3::new(500., -64., 0.), Vec3::new(600., 64., 144.)),
        TRIGGER,
        1,
    )?;
    b2.cuboid(
        Bounds::new(Vec3::new(-64., -64., 0.), Vec3::new(64., 64., 144.)),
        TRIGGER,
        2,
    )?;
    let mid_source = br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1" "wait" "0"
          "OnStartTouch" "!activator,AddOutput,classname midstage,0,-1" }
        { "classname" "trigger_teleport" "spawnflags" "1" "target" "eject" "filtername" "mfilter" }
        { "classname" "filter_activator_class" "targetname" "mfilter" "filterclass" "midstage" "Negated" "1" }
        { "classname" "info_teleport_destination" "targetname" "eject" "origin" "-1000 0 80" }
        { "classname" "info_player_counterterrorist" "origin" "0 0 1" }
    "#;
    let m2 = Map::compile(Level {
        collision: b2.finish(),
        entities: Entities::parse(mid_source.to_vec())?,
        models: vec![world_model()],
    })?;
    let seeded = m2.initial_spawn_io(Physics::BHOP);
    assert_eq!(seeded, carve_sim::game::MapState::default());
    assert_eq!(seeded.classname(&m2), "player");

    // Partial lobby where spawns[0] and spawns[2] hit the class trigger while
    // middle spawn spawns[1] does not must never seed a class.
    let mut b3 = CollisionBuilder::default();
    b3.cuboid(
        Bounds::new(Vec3::new(-4000., -4000., -64.), Vec3::new(4000., 4000., 0.)),
        SOLID,
        0,
    )?;
    b3.cuboid(
        Bounds::new(Vec3::new(-2128., -128., 16.), Vec3::new(-1872., 128., 32.)),
        TRIGGER,
        1,
    )?;
    let split_source = br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1" "wait" "0"
          "OnStartTouch" "!activator,AddOutput,classname partial,0,-1" }
        { "classname" "filter_activator_class" "targetname" "pfilter" "filterclass" "partial" "Negated" "1" }
        { "classname" "info_player_counterterrorist" "origin" "-2000 0 80" }
        { "classname" "info_player_counterterrorist" "origin" "0 0 1" }
        { "classname" "info_player_counterterrorist" "origin" "-1980 0 80" }
    "#;
    let m3 = Map::compile(Level {
        collision: b3.finish(),
        entities: Entities::parse(split_source.to_vec())?,
        models: vec![world_model()],
    })?;
    assert_eq!(
        m3.initial_spawn_io(Physics::BHOP),
        carve_sim::game::MapState::default()
    );
    Ok(())
}

#[test]
fn zone_delete_down_to_zero_timing_zones_preserves_hub_and_reload_parity() -> Result<()> {
    let trigger_model = |bounds: Bounds, entity: u32| carve_bsp::Model {
        bounds,
        entity: Some(entity),
        origin: Vec3::ZERO,
        rotation: carve_bsp::Mat3::IDENTITY,
        head: 0,
        faces: 0..0,
    };

    // Mode A: single BSP-inferred timing zone with no saved DB rows.
    let start_bounds = Bounds::new(Vec3::new(0., -64., 0.), Vec3::new(64., 64., 128.));
    let mut b_single = CollisionBuilder::default();
    b_single.cuboid(
        Bounds::new(Vec3::new(-4000., -4000., -64.), Vec3::new(4000., 4000., 0.)),
        SOLID,
        0,
    )?;
    b_single.cuboid(start_bounds, TRIGGER, 1)?;
    let single_map = Map::compile(Level {
        collision: b_single.finish(),
        entities: Entities::parse(
            br#"
            { "classname" "worldspawn" }
            { "classname" "trigger_multiple" "targetname" "map_start" "model" "*1" "spawnflags" "1" }
            { "classname" "info_player_counterterrorist" "origin" "32 0 1" }
            "#
            .to_vec(),
        )?,
        models: vec![world_model(), trigger_model(start_bounds, 1)],
    })?;
    let mut h_single = Host::new(
        &single_map,
        Physics::BHOP,
        Box::new(Sqlite::memory()?),
        "bhop_inferred_single",
        7,
        0,
    )?;
    assert_eq!(
        h_single.courses().source,
        carve_plugins::courses::Source::Practice
    );
    assert_eq!(h_single.courses().zones().len(), 1);
    let mut ed_single = h_single.join(&single_map, "editor", true)?;
    let epoch_before = h_single.layout_epoch();
    let err = h_single
        .command(&single_map, &mut ed_single, "!zone delete start")
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Cannot delete an inferred map zone directly; replace it with !zone box"
    );
    assert_eq!(h_single.layout_epoch(), epoch_before);
    assert_eq!(h_single.courses().zones().len(), 1);
    assert!(h_single.storage().zones(ed_single.board().map)?.is_empty());
    assert!(!ed_single.latest_notice().text.starts_with("Deleted"));

    // Mode B: map with BSP start+end triggers; multi-Hub refresh + reload parity
    // after deleting saved timing zones down to zero (with and without movement zones).
    let end_bounds = Bounds::new(Vec3::new(300., -64., 0.), Vec3::new(364., 64., 128.));
    let mut b_pair = CollisionBuilder::default();
    b_pair.cuboid(
        Bounds::new(Vec3::new(-4000., -4000., -64.), Vec3::new(4000., 4000., 0.)),
        SOLID,
        0,
    )?;
    b_pair.cuboid(start_bounds, TRIGGER, 1)?;
    b_pair.cuboid(end_bounds, TRIGGER, 2)?;
    let pair_map = Map::compile(Level {
        collision: b_pair.finish(),
        entities: Entities::parse(
            br#"
            { "classname" "worldspawn" }
            { "classname" "trigger_multiple" "targetname" "map_start" "model" "*1" "spawnflags" "1" }
            { "classname" "trigger_multiple" "targetname" "map_end" "model" "*2" "spawnflags" "1" }
            { "classname" "info_player_counterterrorist" "origin" "32 0 1" }
            "#
            .to_vec(),
        )?,
        models: vec![
            world_model(),
            trigger_model(start_bounds, 1),
            trigger_model(end_bounds, 2),
        ],
    })?;

    let dir = std::env::temp_dir().join(format!("carve-zone-delete-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let db_path = dir.join("realm.sqlite");

    let mut hub_a = Host::new(
        &pair_map,
        Physics::BHOP,
        Box::new(Sqlite::open(&db_path)?),
        "bhop_pair_test",
        9,
        0,
    )?;
    let mut hub_b = Host::new(
        &pair_map,
        Physics::BHOP,
        Box::new(Sqlite::open(&db_path)?),
        "bhop_pair_test",
        9,
        0,
    )?;
    assert_eq!(hub_a.courses().source, carve_plugins::courses::Source::Map);
    assert_eq!(
        hub_a.courses().layout_digest(),
        hub_b.courses().layout_digest()
    );
    let mut ed = hub_a.join(&pair_map, "editor", true)?;

    // Reject direct deletion of inferred map zones while source != Saved.
    assert!(
        hub_a
            .command(&pair_map, &mut ed, "!zone delete end")
            .is_err()
    );

    // Save a custom start box and a movement zone (now Source::Saved).
    hub_a.command(&pair_map, &mut ed, "!zone box start -64 -64 0 64 64 144")?;
    hub_a.command(
        &pair_map,
        &mut ed,
        "!zone box autobhop 1 128 -64 0 192 64 128",
    )?;
    assert_eq!(
        hub_a.courses().source,
        carve_plugins::courses::Source::Saved
    );
    hub_b.refresh_courses(&pair_map, 9)?;
    assert_eq!(
        hub_a.courses().layout_digest(),
        hub_b.courses().layout_digest()
    );

    // Delete finish (still 1 saved timing zone remaining -> still Source::Saved).
    hub_a.command(&pair_map, &mut ed, "!zone delete end")?;
    assert_eq!(
        hub_a.courses().source,
        carve_plugins::courses::Source::Saved
    );
    assert_eq!(
        ed.latest_notice().text.as_str(),
        "Deleted Finish 0 on track 0. Use !r when finished."
    );
    hub_b.refresh_courses(&pair_map, 9)?;
    assert_eq!(
        hub_a.courses().layout_digest(),
        hub_b.courses().layout_digest()
    );

    // Delete the last saved timing zone -> only the saved AutoBhop remains in DB,
    // so Courses::for_mode reverts timing zones to the BSP default course.
    let epoch_before_last = hub_a.layout_epoch();
    hub_a.command(&pair_map, &mut ed, "!zone delete start")?;
    assert_eq!(hub_a.layout_epoch(), epoch_before_last.wrapping_add(1));
    assert_eq!(hub_a.courses().source, carve_plugins::courses::Source::Map);
    assert!(
        ed.latest_notice()
            .text
            .contains("Deleted Start 0 on track 0 • reverted to map default course"),
        "unexpected notice: {}",
        ed.latest_notice().text
    );
    let persisted = hub_a.storage().zones(ed.board().map)?;
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].kind, ZoneKind::AutoBhop);

    // Peer Hub refresh and fresh restart MUST match hub_a bit-for-bit.
    hub_b.refresh_courses(&pair_map, 9)?;
    let hub_c = Host::new(
        &pair_map,
        Physics::BHOP,
        Box::new(Sqlite::open(&db_path)?),
        "bhop_pair_test",
        9,
        0,
    )?;
    for peer in [&hub_b, &hub_c] {
        assert_eq!(peer.courses().source, hub_a.courses().source);
        assert_eq!(
            peer.courses().layout_digest(),
            hub_a.courses().layout_digest()
        );
        assert_eq!(peer.courses().zones(), hub_a.courses().zones());
        assert_eq!(
            peer.courses().track(0).context("t0")?.digest(),
            hub_a.courses().track(0).context("t0")?.digest()
        );
    }

    // Deleting the remaining saved movement zone while source == Map clears DB to []
    // without freezing inferred timing zones.
    hub_a.command(&pair_map, &mut ed, "!zone delete autobhop 1")?;
    assert_eq!(hub_a.courses().source, carve_plugins::courses::Source::Map);
    assert_eq!(
        ed.latest_notice().text.as_str(),
        "Deleted AutoBhop 1 on track 0. Use !r when finished."
    );
    assert!(hub_a.storage().zones(ed.board().map)?.is_empty());
    hub_b.refresh_courses(&pair_map, 9)?;
    assert_eq!(
        hub_a.courses().layout_digest(),
        hub_b.courses().layout_digest()
    );

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn box_edit_preserves_existing_zone_meta_source_id_and_target() -> Result<()> {
    let m = map()?;
    let mut db = Sqlite::memory()?;
    let id = db.map("surf_meta_test", 42)?;
    db.replace_zones(
        id,
        &[
            zone(0, ZoneKind::Start, 0, 0.),
            zone(0, ZoneKind::Finish, 0, 550.),
        ],
    )?;
    let mut zones = db.zones(id)?;
    let start = zones
        .iter_mut()
        .find(|z| z.volume() == (0, ZoneKind::Start, 0, 0))
        .context("missing start")?;
    start.meta.source_id = 4242;
    start.meta.target = "stage1_target".try_into()?;
    start.meta.phys_clamp = 260.;
    db.replace_zones(id, &zones)?;

    let mut h = Host::new(&m, Physics::SURF, Box::new(db), "surf_meta_test", 42, 0)?;
    let mut editor = h.join(&m, "editor", true)?;

    // Explicit limit replaces phys_clamp while preserving source_id and target.
    h.command(
        &m,
        &mut editor,
        "!zone box start -64 -64 0 64 64 144 limit 320/250",
    )?;
    let edited = h
        .courses()
        .zones()
        .into_iter()
        .find(|z| z.volume() == (0, ZoneKind::Start, 0, 0))
        .context("missing edited start")?;
    assert_eq!(edited.meta.source_id, 4242);
    assert_eq!(edited.meta.target.as_str(), "stage1_target");
    assert_eq!((edited.speed_limit, edited.meta.phys_clamp), (320., 250.));

    // Default limit updates phys_clamp from start_cap while still preserving source_id and target.
    h.command(&m, &mut editor, "!zone box start -64 -64 0 64 64 144")?;
    let default_edited = h
        .courses()
        .zones()
        .into_iter()
        .find(|z| z.volume() == (0, ZoneKind::Start, 0, 0))
        .context("missing default edited start")?;
    assert_eq!(default_edited.meta.source_id, 4242);
    assert_eq!(default_edited.meta.target.as_str(), "stage1_target");
    assert_eq!(
        (default_edited.speed_limit, default_edited.meta.phys_clamp),
        (350., 350.)
    );
    Ok(())
}

fn staged_bsp_map() -> Result<Map> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::new(-512., -512., -64.), Vec3::new(3072., 512., 0.)),
        SOLID,
        0,
    )?;
    let model = |x0: f32, x1: f32| carve_bsp::Model {
        bounds: Bounds::new(Vec3::new(x0, -64., 0.), Vec3::new(x1, 64., 128.)),
        origin: Vec3::ZERO,
        rotation: carve_bsp::Mat3::IDENTITY,
        entity: None,
        head: 0,
        faces: 0..0,
    };
    let models = vec![
        model(-512., 3072.),
        model(-64., 64.),
        model(436., 564.),
        model(936., 1064.),
        model(1436., 1564.),
    ];
    let entities = Entities::parse(
        br#"{ "classname" "worldspawn" }
        { "classname" "info_player_terrorist" "origin" "0 0 16" }
        { "classname" "trigger_multiple" "targetname" "stage1" "model" "*1" }
        { "classname" "trigger_multiple" "targetname" "stage2" "model" "*2" }
        { "classname" "trigger_multiple" "targetname" "stage3" "model" "*3" }
        { "classname" "trigger_multiple" "targetname" "end" "model" "*4" }"#
            .to_vec(),
    )?;
    Map::compile(Level {
        collision: b.finish(),
        entities,
        models,
    })
}

#[test]
fn recovered_course_delete_preserves_saved_timing_zones() -> Result<()> {
    let m = staged_bsp_map()?;
    let native = carve_plugins::courses::Courses::discover(
        &m,
        Physics::SURF,
        "surf_rec_test",
        11,
        0,
        vec![],
    )?;
    assert_eq!(native.source, carve_plugins::courses::Source::Map);
    let mut saved = native.zones();
    // Build a legacy qualifying Source::Recovered track 0 (cp 2 coincides with stage 3,
    // which overlaps stage 2), PLUS a movement zone on track 0 AND a saved bonus track 1.
    let s2 = saved
        .iter()
        .find(|z| z.kind == ZoneKind::Stage && z.number == 2)
        .copied()
        .context("missing stage 2")?;
    let s3 = saved
        .iter_mut()
        .find(|z| z.kind == ZoneKind::Stage && z.number == 3)
        .context("missing stage 3")?;
    s3.brush = 0;
    s3.bounds = Bounds::new(
        Vec3::new(s2.bounds.min.x + 16., -64., 0.),
        Vec3::new(s2.bounds.max.x + 16., 64., 128.),
    );
    s3.spawn = Some(Pose {
        position: Vec3::new(s3.bounds.center().x, 0., 16.),
        pitch: 0.,
        yaw: 0.,
    });
    let mut cp = *s3;
    cp.kind = ZoneKind::Checkpoint;
    cp.number = 2;
    cp.spawn = None;
    saved.push(cp);
    saved.push(Zone {
        kind: ZoneKind::AntiPrespeed,
        number: 1,
        branch: 0,
        track: 0,
        brush: 0,
        meta: Default::default(),
        spawn: None,
        speed_limit: 300.,
        bounds: Bounds::new(Vec3::new(200., -64., 0.), Vec3::new(328., 64., 128.)),
    });
    // Saved bonus track 1 timing zones that MUST survive movement-zone deletion.
    saved.push(Zone {
        kind: ZoneKind::Start,
        number: 0,
        branch: 0,
        track: 1,
        brush: 0,
        meta: Default::default(),
        spawn: Some(Pose {
            position: Vec3::new(2000., 0., 16.),
            pitch: 0.,
            yaw: 0.,
        }),
        speed_limit: 350.,
        bounds: Bounds::new(Vec3::new(1936., -64., 0.), Vec3::new(2064., 64., 128.)),
    });
    saved.push(Zone {
        kind: ZoneKind::Finish,
        number: 0,
        branch: 0,
        track: 1,
        brush: 0,
        meta: Default::default(),
        spawn: None,
        speed_limit: 0.,
        bounds: Bounds::new(Vec3::new(2436., -64., 0.), Vec3::new(2564., 64., 128.)),
    });

    let mut db = Sqlite::memory()?;
    let map_id = db.map("surf_rec_test", 11)?;
    db.replace_zones(map_id, &saved)?;

    let mut h = Host::new(&m, Physics::SURF, Box::new(db), "surf_rec_test", 11, 0)?;
    assert_eq!(
        h.courses().source,
        carve_plugins::courses::Source::Recovered
    );
    assert!(
        h.courses().track(1).is_some(),
        "saved bonus track must load"
    );

    let mut ed = h.join(&m, "editor", true)?;
    // Deleting the movement zone on a Recovered layout MUST NOT strip saved timing zones.
    h.command(&m, &mut ed, "!zone delete antiprespeed 1")?;
    assert_eq!(h.courses().source, carve_plugins::courses::Source::Saved);
    assert!(
        !ed.latest_notice()
            .text
            .contains("reverted to map default course"),
        "unexpected revert notice: {}",
        ed.latest_notice().text
    );
    assert!(
        h.courses().track(1).is_some_and(|t| t.complete),
        "bonus track 1 saved timing zones must survive deleting a movement zone"
    );
    assert!(
        h.storage()
            .zones(map_id)?
            .iter()
            .any(|z| z.track == 1 && z.kind == ZoneKind::Finish),
        "bonus finish must remain persisted in DB"
    );

    // Deleting a saved timing zone directly from a Recovered layout must also succeed (not reject as inferred).
    let mut db2 = Sqlite::memory()?;
    let map_id2 = db2.map("surf_rec_test", 11)?;
    db2.replace_zones(map_id2, &saved)?;
    let mut h2 = Host::new(&m, Physics::SURF, Box::new(db2), "surf_rec_test", 11, 0)?;
    assert_eq!(
        h2.courses().source,
        carve_plugins::courses::Source::Recovered
    );
    let mut ed2 = h2.join(&m, "editor", true)?;
    h2.command(&m, &mut ed2, "!zone delete end track 1")?;
    assert_eq!(h2.courses().source, carve_plugins::courses::Source::Saved);
    assert!(
        !ed2.latest_notice()
            .text
            .contains("reverted to map default course")
    );
    assert!(
        !h2.storage()
            .zones(map_id2)?
            .iter()
            .any(|z| z.track == 1 && z.kind == ZoneKind::Finish)
    );
    Ok(())
}

#[test]
fn new_coincident_checkpoint_and_stage_edit_is_rejected_without_db_write() -> Result<()> {
    let m = staged_bsp_map()?;
    let mut db = Sqlite::memory()?;
    let map_id = db.map("surf_coinc_test", 12)?;
    let mut h = Host::new(&m, Physics::SURF, Box::new(db), "surf_coinc_test", 12, 0)?;
    let mut ed = h.join(&m, "editor", true)?;

    // Place checkpoint 2 overlapping stage 2, then try to place stage 3 at the exact same bounds
    // (which matches the legacy Source::Recovered pattern). New edits MUST reject it and not persist.
    ed.player.position = Vec3::new(516., 0., 16.);
    h.command(&m, &mut ed, "!zone cp 2")?;
    let before_digest = h.courses().layout_digest();
    let before_db = h.storage().zones(map_id)?;
    let err = h
        .command(&m, &mut ed, "!zone stage 3")
        .expect_err("new coincident checkpoint/stage edit must be rejected");
    assert!(
        err.to_string()
            .contains("place checkpoint and stage gates in separate volumes"),
        "unexpected error: {err:#}"
    );
    assert_eq!(h.courses().layout_digest(), before_digest);
    assert_eq!(h.storage().zones(map_id)?, before_db);
    Ok(())
}

#[test]
fn six_racing_ghosts_follow_one_camera_through_steps_seeks_and_loops() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    for tick in 220..228 {
        let r = h.join(&m, &format!("bot{tick}"), false)?;
        seed_replay(&mut h, &r, tick)?;
    }
    let mut r = h.join(&m, "viewer", false)?;
    for selector in ["wr", "#2", "#3", "#4", "#5", "#6"] {
        h.command(&m, &mut r, &format!("!ghost {selector}"))?;
    }
    assert!(h.command(&m, &mut r, "!ghost #7").is_err());
    assert_eq!(r.comparison_count(), 6);
    step(&mut h, &m, &mut r, 35)?;
    // The local stage proof is sealed and committed at tick 123. Check both
    // steady spans and the same six cursors across the cold finish edge.
    for span in [87, 50] {
        let live = allocation_counter::measure(|| step(&mut h, &m, &mut r, span).unwrap());
        assert_eq!(live.count_total, 0);
        if span == 87 {
            step(&mut h, &m, &mut r, 1)?;
            assert_eq!(r.hud_facts().stage, 2);
            assert_eq!(r.comparison_count(), 6);
        }
    }
    assert_eq!(r.phase(), Phase::Running);
    let at = r.comparison(0).context("leader")?.tick();
    assert!(at > 0);
    for i in 0..6 {
        assert_eq!(r.comparison(i).context("race slot")?.tick(), at);
    }
    h.command(&m, &mut r, "!ghost inspect 2")?;
    let p = r.playback().context("paused record")?;
    assert_eq!((p.tick, p.quarters), (0, 0));
    for cmd in [
        "!seek tick 119",
        "!seek step",
        "!seek back",
        "!seek start",
        "!seek end",
        "!seek tick 33",
        "!seek speed 2",
        "!seek speed 0.25",
        "!spec wr",
        "!seek tick 42",
    ] {
        h.command(&m, &mut r, cmd)?;
        for _ in 0..10 {
            let at = r.playback().context("camera")?.tick;
            for i in 0..6 {
                let b = r.comparison(i).context("displaced slot")?;
                assert_eq!(b.tick(), at.min(b.record.run.ticks), "{cmd} [{i}]");
            }
            step(&mut h, &m, &mut r, 1)?;
        }
    }
    let replay = allocation_counter::measure(|| step(&mut h, &m, &mut r, 680).unwrap());
    assert_eq!(replay.count_total, 0);
    h.command(&m, &mut r, "!ghost 1")?;
    assert!(r.comparison(0).is_none());
    assert!(r.watching());
    let camera = r.playback().context("camera")?.tick;
    h.command(&m, &mut r, "!ghost wr")?;
    assert_eq!(r.playback().context("same record camera")?.tick, camera);
    assert_eq!(r.comparison_count(), 6);
    h.command(&m, &mut r, "!ghost wr")?;
    assert_eq!(r.playback().context("camera after toggle")?.tick, camera);
    assert!(r.comparison(0).is_none());
    h.command(&m, &mut r, "!ghost g6")?;
    assert_eq!(r.comparison_count(), 6);
    h.command(&m, &mut r, "!spec off")?;
    assert!(!r.watching());
    assert_eq!(r.comparison_count(), 6);
    h.command(&m, &mut r, "!ghost off")?;
    assert_eq!(r.comparison_count(), 0);
    Ok(())
}

#[test]
fn personal_tapes_are_quiet_bounded_and_never_adopted_by_a_new_runner() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "viewer", false)?;
    assert!(h.command(&m, &mut r, "!ghost save s1").is_err());
    for k in 1..=4 {
        h.command(&m, &mut r, "!r")?;
        step(&mut h, &m, &mut r, 110)?;
        assert!(r.finish_buffer().is_none());
        step(&mut h, &m, &mut r, 155)?;
        let (seconds, elapsed) = r.finish_buffer().context("completed tape")?;
        assert_eq!(seconds, 30);
        assert_eq!(elapsed, r.hud_facts().elapsed_ns);
        let line = r
            .notices()
            .rev()
            .find(|line| line.text.contains("within 30s"))
            .context("save hint")?;
        assert!(line.text.starts_with("Finished test in "));
        assert_eq!(line.span.channel, 0);
        assert_eq!(line.tone, carve_plugins::Tone::Plain);
        if k <= 3 {
            h.command(&m, &mut r, &format!("!ghost save S{k}"))?;
            assert!(r.finish_buffer().is_none());
            assert_eq!(r.saved_ghosts()[k - 1], Some(elapsed));
        }
    }
    let full = r.saved_ghosts();
    for i in 1..=3 {
        assert!(h.command(&m, &mut r, &format!("!ghost save s{i}")).is_err());
        assert_eq!(r.saved_ghosts(), full);
    }
    h.command(&m, &mut r, "!ghost clear s2")?;
    assert!(r.finish_buffer().is_some() && r.saved_ghosts()[1].is_none());
    h.command(&m, &mut r, "!ghost save s2")?;
    for n in 1..=3 {
        h.command(&m, &mut r, &format!("!ghost s{n}"))?;
    }
    h.command(&m, &mut r, "!spec s1")?;
    step(&mut h, &m, &mut r, 2)?;
    assert_eq!(r.playback().context("saved replay")?.quarters, 0);
    h.command(&m, &mut r, "!seek tick 44")?;
    assert_eq!(r.playback().context("camera")?.tick, 44);
    for i in 0..3 {
        assert_eq!(r.comparison(i).context("saved comparison")?.tick(), 44);
    }
    h.command(&m, &mut r, "!ghost clear s1")?;
    assert!(!r.watching());
    assert_eq!(r.comparison_count(), 2);
    h.command(&m, &mut r, "!r")?;
    step(&mut h, &m, &mut r, 265)?;
    assert!(r.finish_buffer().is_some());
    h.command(&m, &mut r, "!spec s2")?;
    step(&mut h, &m, &mut r, 2900)?;
    assert_eq!(r.finish_buffer().context("final second")?.0, 1);
    step(&mut h, &m, &mut r, 100)?;
    assert!(r.finish_buffer().is_none());
    assert!(h.command(&m, &mut r, "!ghost save s1").is_err());
    h.leave(&m, &r);
    drop(r);
    let mut fresh = h.join(&m, "viewer", false)?;
    assert_eq!(fresh.saved_ghosts(), [None; 3]);
    assert!(h.command(&m, &mut fresh, "!spec s2").is_err());
    Ok(())
}

#[test]
fn practice_clock_carries_mid_run_and_restores_both_kinds_of_checkpoint() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Clock", false)?;
    step(&mut h, &m, &mut r, 132)?;
    assert_eq!(r.phase(), Phase::Running);
    let elapsed = r.hud_facts().elapsed_ns;
    assert!(elapsed > 0 && r.stage() == 2);
    h.command(&m, &mut r, "!p")?;
    assert_eq!(r.practice_elapsed(), Some(elapsed));
    assert_eq!(r.hud_facts().elapsed_ns, 0, "competitive time");
    assert_eq!(r.capture_bytes(), 0);
    h.command(&m, &mut r, "!save")?;
    let saved = r.player;
    step(&mut h, &m, &mut r, 3)?;
    assert_eq!(r.practice_elapsed(), Some(elapsed + 30_000_000));
    h.command(&m, &mut r, "!noclip")?;
    assert_eq!(r.practice_elapsed(), None);
    h.command(&m, &mut r, "!save")?;
    h.command(&m, &mut r, "!noclip")?;
    step(&mut h, &m, &mut r, 3)?;
    assert_eq!(r.practice_elapsed(), None);
    h.command(&m, &mut r, "!teleprev")?;
    assert_eq!(r.player, saved);
    assert_eq!((r.stage(), r.practice_elapsed()), (2, Some(elapsed)));
    h.command(&m, &mut r, "!telenext")?;
    assert_eq!(r.practice_elapsed(), None);
    h.command(&m, &mut r, "!tele 1")?;
    assert_eq!(r.practice_elapsed(), Some(elapsed));
    h.command(&m, &mut r, "!s2")?;
    assert_eq!(r.practice_elapsed(), None);
    assert_eq!(r.phase(), Phase::Practice);
    h.command(&m, &mut r, "!tele 1")?;
    assert_eq!(r.practice_elapsed(), Some(elapsed));
    h.command(&m, &mut r, "!end")?;
    assert_eq!(r.practice_elapsed(), None);
    assert!(r.completion().is_none() && r.hud_facts().comparison.is_none());
    assert_eq!(r.practice_crossings(), 0);
    assert!(h.storage().best(r.board(), None)?.is_none());
    Ok(())
}

#[test]
fn practice_swept_clock_rearms_without_rank_capture_or_tone_and_repeats() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Practice", false)?;
    h.command(&m, &mut r, "!p")?;
    assert_eq!(r.practice_elapsed(), Some(0));
    step(&mut h, &m, &mut r, 10)?;
    assert!(r.in_start());
    assert_eq!(r.practice_elapsed(), Some(0));
    step(&mut h, &m, &mut r, 50)?;
    assert!(!r.in_start() && r.practice_elapsed().is_some_and(|ns| ns > 0));
    h.command(&m, &mut r, "!save")?;
    for _ in 0..200 {
        step(&mut h, &m, &mut r, 1)?;
        if r.in_end() {
            break;
        }
    }
    let first = r.completion().context("clocked practice crossing")?;
    assert!(r.in_end() && first.practice);
    let clock = first.elapsed_ns.context("clocked")?;
    assert!((1_800_000_000..2_000_000_000).contains(&clock));
    assert_eq!(r.practice_crossings(), 1);
    assert!(r.timer_tone().is_none() && r.context().finish.is_none());
    assert_eq!(r.capture_bytes(), 0);
    step(&mut h, &m, &mut r, 30)?;
    assert!(!r.in_end());
    assert_eq!(r.completion(), Some(first));
    h.command(&m, &mut r, "!tele")?;
    assert!(r.completion().is_none() && r.hud_facts().comparison.is_none());
    step(&mut h, &m, &mut r, 166)?;
    let second = r.completion().context("repeated crossing")?;
    assert_eq!(second.elapsed_ns, first.elapsed_ns);
    assert!(second.serial > first.serial);
    h.command(&m, &mut r, "!tele")?;
    h.command(&m, &mut r, "!noclip")?;
    h.command(&m, &mut r, "!noclip")?;
    step(&mut h, &m, &mut r, 210)?;
    let third = r.completion().context("unclocked crossing")?;
    assert!(third.serial > second.serial && third.practice);
    assert_eq!(
        (third.elapsed_ns, third.pr_ns, third.wr_ns),
        (None, None, None)
    );
    assert_eq!(r.practice_crossings(), 3);
    assert!(r.timer_tone().is_none());
    assert!(h.storage().best(r.board(), None)?.is_none());
    // Walk back through a real start edge after invalidation.
    r.player.position.x = 50.;
    r.player.velocity.x = -300.;
    for _ in 0..5 {
        h.step(&m, &mut r, UserCmd::default())?;
    }
    assert!(r.in_start() && r.hud_facts().comparison.is_none());
    assert_eq!(r.practice_elapsed(), Some(0));
    assert_eq!(r.completion(), Some(third));
    step(&mut h, &m, &mut r, 40)?;
    assert!(r.completion().is_none());
    Ok(())
}

#[test]
fn flying_through_finish_is_a_single_unclocked_practice_crossing() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "Flying", false)?;
    h.command(&m, &mut r, "!noclip")?;
    for _ in 0..250 {
        step(&mut h, &m, &mut r, 1)?;
        assert_eq!(r.practice_elapsed(), None);
        if r.in_end() {
            break;
        }
    }
    assert!(r.in_end() && r.player.mode == MoveMode::Noclip);
    let finish = r.completion().context("missing unclocked finish")?;
    assert!(finish.practice && finish.elapsed_ns.is_none());
    assert!(finish.wr_ns.is_none() && finish.pr_ns.is_none());
    step(&mut h, &m, &mut r, 30)?;
    assert!(!r.in_end());
    assert_eq!(r.completion(), Some(finish));
    assert_eq!(r.practice_crossings(), 1);
    assert_eq!(r.capture_bytes(), 0);
    assert!(r.timer_tone().is_none() && r.hud_facts().comparison.is_none());
    assert!(h.storage().best(r.board(), None)?.is_none());
    Ok(())
}

#[test]
fn shared_input_timeline_preserves_real_stages_and_the_airborne_launch_before_tick_zero()
-> Result<()> {
    use carve_plugins::detect;
    let path = std::env::temp_dir().join(format!(
        "carve-launch-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&path)?;
    let mut db = Sqlite::open(path.join("trial.db"))?;
    init(&mut db)?;
    let m = map()?;
    let mut h = Host::new(&m, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    let mut r = h.join(&m, "Kay", false)?;
    step(&mut h, &m, &mut r, 16)?;
    let jump = UserCmd {
        forward: 400.,
        buttons: buttons::FORWARD | buttons::JUMP,
        ..Default::default()
    };
    assert!(h.step(&m, &mut r, jump)?.movement.jumped);
    assert_eq!(r.phase(), Phase::Ready);
    let takeoff = r.air_tick().context("takeoff sample")?;
    let mut motion = vec![takeoff];
    let mut start = None;
    for _ in 0..400 {
        step(&mut h, &m, &mut r, 1)?;
        if r.phase() == Phase::Running && start.is_none() {
            start = Some(motion.len());
        }
        motion.push(r.air_tick().context("sample")?);
        if r.phase() == Phase::Finished {
            break;
        }
    }
    assert_eq!(r.phase(), Phase::Finished);
    let start = start.context("running")?;
    let record = h.storage().best(r.board(), None)?.context("record")?;
    let last = record.run.ticks;
    let (_, splits, _) = Sqlite::open(path.join("trial.db"))?.stored_inputs(record.id)?;
    h.command(&m, &mut r, "!bot")?;
    let bot = r.watched_replay().context("watched bot")?;
    assert_eq!(bot.target(), carve_plugins::ReplayTarget::Wr);
    assert!(
        bot.stage_ticks().eq(splits
            .iter()
            .filter(|s| s.kind == ZoneKind::Stage)
            .map(|s| s.tick))
    );
    assert_eq!(bot.stage_ticks().count(), 1);
    assert!(splits.len() > 1 && bot.stage_ticks().all(|t| t <= last));
    let offset = motion.len() - last as usize - 1;
    assert!(offset <= start && start - offset <= 1);
    let launch = bot.launch().context("pre-start launch")?;
    assert_eq!((launch.speed, launch.z), (takeoff.after, takeoff.z));
    assert_eq!(launch.air as usize, offset);
    assert!(takeoff.has(detect::JUMP));
    for (i, t) in motion[offset..].iter().enumerate() {
        assert_eq!(bot.air_tick(i as u32), Some(*t));
    }
    assert!(bot.air_tick(last + 1).is_none());
    drop((r, h));
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn noclip_conserves_velocity_on_exit_and_toggles_map_triggers() -> Result<()> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::new(-4000., -4000., -64.), Vec3::new(4000., 4000., 0.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(160., -64., 0.), Vec3::new(224., 64., 144.)),
        TRIGGER,
        1,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(280., -64., 0.), Vec3::new(344., 64., 144.)),
        TRIGGER,
        2,
    )?;
    let source = br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1" "wait" "0"
          "OnStartTouch" "!activator,AddOutput,targetname mid,0,-1" }
        { "classname" "trigger_teleport" "spawnflags" "1" "target" "portal_dest" }
        { "classname" "info_teleport_destination" "targetname" "portal_dest" "origin" "0 500 80" }
        { "classname" "info_player_counterterrorist" "origin" "0 0 1" }
    "#;
    let m = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.to_vec())?,
        models: vec![world_model()],
    })?;
    let mut db = Sqlite::memory()?;
    let id = db.map("noclip_test", 1)?;
    db.replace_zones(
        id,
        &[
            Zone {
                track: 0,
                kind: ZoneKind::Start,
                number: 0,
                branch: 0,
                brush: 0,
                meta: Default::default(),
                bounds: Bounds::new(Vec3::new(-64., -64., 0.), Vec3::new(64., 64., 128.)),
                spawn: Some(Pose {
                    position: Vec3::new(0., 0., 1.),
                    pitch: 0.,
                    yaw: 0.,
                }),
                speed_limit: 350.,
            },
            Zone {
                track: 0,
                kind: ZoneKind::Finish,
                number: 0,
                branch: 0,
                brush: 0,
                meta: Default::default(),
                bounds: Bounds::new(Vec3::new(900., -64., 0.), Vec3::new(964., 64., 128.)),
                spawn: None,
                speed_limit: 0.,
            },
        ],
    )?;
    let mut h = Host::new(&m, Physics::SURF, Box::new(db), "noclip_test", 1, 0)?;
    let mut r = h.join(&m, "Noclip", false)?;
    assert!(!r.hud_facts().noclip_ignore_triggers);

    // 1. Default noclip reacts to map triggers + teleports and keeps io/velocity on exit.
    h.command(&m, &mut r, "!noclip")?;
    assert_eq!(r.player.mode, MoveMode::Noclip);
    assert!(!r.io.noclip_ignore_triggers);
    let fly = UserCmd {
        forward: 450.,
        ..Default::default()
    };
    let mut teleported = false;
    for _ in 0..30 {
        if h.step(&m, &mut r, fly)?.teleported {
            teleported = true;
            break;
        }
    }
    assert!(teleported);
    assert_eq!(r.io.targetname(&m), "mid");
    assert_eq!(r.player.position, Vec3::new(0., 500., 80.));

    // Build flight speed, then deactivate noclip: velocity is conserved & clamped.
    for _ in 0..10 {
        h.step(&m, &mut r, fly)?;
    }
    let flight_vel = r.player.velocity;
    assert!(flight_vel.x > 500.);
    h.command(&m, &mut r, "!noclip")?;
    assert_eq!(r.player.mode, MoveMode::Walk);
    assert_eq!(r.player.velocity, flight_vel);
    assert_eq!(r.io.targetname(&m), "mid");
    assert!(!r.io.noclip_ignore_triggers);

    // Entering noclip zeroes velocity.
    h.command(&m, &mut r, "!noclip")?;
    assert_eq!(r.player.velocity, Vec3::ZERO);

    // 2. Toggling noclip triggers off works mid-flight and passes straight through the teleport.
    h.command(&m, &mut r, "!r")?;
    // Toggling preference during a live run never invalidates the run or leaks into Walk io.
    for _ in 0..40 {
        h.step(&m, &mut r, fly)?;
        if r.phase() == Phase::Running {
            break;
        }
    }
    assert_eq!(r.phase(), Phase::Running);
    h.command(&m, &mut r, "!noclip triggers off")?;
    assert_eq!(r.phase(), Phase::Running);
    assert!(r.hud_facts().noclip_ignore_triggers);
    assert!(!r.io.noclip_ignore_triggers);

    h.command(&m, &mut r, "!r")?;
    assert!(r.hud_facts().noclip_ignore_triggers);
    h.command(&m, &mut r, "!noclip")?;
    assert!(r.io.noclip_ignore_triggers);
    for _ in 0..40 {
        let step = h.step(&m, &mut r, fly)?;
        assert!(!step.teleported);
    }
    assert!(r.player.position.x > 360.);
    assert_eq!(r.io.targetname(&m), "");

    // Saving in noclip never persists noclip_ignore_triggers into the saved Walk checkpoint.
    h.command(&m, &mut r, "!save")?;
    h.command(&m, &mut r, "!tele")?;
    assert_eq!(r.player.mode, MoveMode::Walk);
    assert!(!r.io.noclip_ignore_triggers);

    // Toggle back on with shorthand alias.
    h.command(&m, &mut r, "!n tp")?;
    assert!(!r.hud_facts().noclip_ignore_triggers);
    Ok(())
}
