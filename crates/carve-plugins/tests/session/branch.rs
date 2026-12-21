//! Replay branching must keep the actual simulation state, including
//! information that is absent from both displayed poses and snapshots.
use super::*;
use carve_bsp::collision::Plane;
use carve_sim::game::MapState;

struct TrialDir(std::path::PathBuf);
impl TrialDir {
    fn new() -> Result<Self> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-data")
            .join(format!(
                "branch-{}-{:?}-{}",
                std::process::id(),
                std::thread::current().id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            ));
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
    fn open(&self) -> Result<Sqlite> {
        Sqlite::open(self.0.join("trial.sqlite"))
    }
}
impl Drop for TrialDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn course(mut db: Sqlite) -> Result<(Map, Host)> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(300., 2000., 0.)),
        SOLID,
        0,
    )?;
    let normal = Vec3::new(0., 0.8, 0.6);
    let planes = [
        (Vec3::X, 1200.),
        (-Vec3::X, -340.),
        (Vec3::Y, 4000.),
        (-Vec3::Y, 4000.),
        (-Vec3::Z, 4000.),
        (normal, 0.),
    ]
    .map(|(normal, distance)| Plane { normal, distance });
    b.convex(
        Bounds::new(
            Vec3::new(340., -4000., -4000.),
            Vec3::new(1200., 4000., 4000.),
        ),
        &planes,
        SOLID,
        0,
    )?;
    for (id, lo, hi) in [(1, 100., 165.), (2, 225., 250.), (3, 70., 92.)] {
        b.cuboid(
            Bounds::new(Vec3::new(lo, -128., -2.), Vec3::new(hi, 128., 128.)),
            TRIGGER,
            id,
        )?;
    }
    b.cuboid(
        Bounds::new(Vec3::new(-100., 500., 0.), Vec3::new(-68., 532., 16.)),
        SOLID,
        4,
    )?;
    let map = Map::compile(Level {
        collision: b.finish(),
        models: vec![world_model()],
        entities: Entities::parse(
            br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_push" "speed" "180" "pushdir" "0 0 0" "spawnflags" "1" }
        { "classname" "trigger_teleport" "spawnflags" "1" "target" "top" }
        { "classname" "trigger_multiple" "spawnflags" "1"
          "OnStartTouch" "!activator,AddOutput,targetname delayed,0.75,-1"
          "OnStartTouch" "lift,Open,,0,1"
          "OnStartTouch" "slow,ModifySpeed,0.9,0,1" }
        { "classname" "func_movelinear" "targetname" "lift"
          "movedir" "-90 0 0" "movedistance" "192" "speed" "100" }
        { "classname" "player_speedmod" "targetname" "slow" }
        { "classname" "info_teleport_destination" "targetname" "top" "origin" "400 0 110" }
        { "classname" "info_player_terrorist" "origin" "0 0 1" }
    "#
            .to_vec(),
        )?,
    })?;
    assert_eq!(map.stats.linear_movers, 1);
    let id = db.map("surf_branch", 42)?;
    let mut end = zone(0, ZoneKind::Finish, 0, 770.);
    end.bounds = Bounds::new(
        Vec3::new(770., -4000., -4000.),
        Vec3::new(775., 4000., 4000.),
    );
    db.replace_zones(id, &[zone(0, ZoneKind::Start, 0, 0.), end])?;
    let h = Host::new(&map, Physics::SURF, Box::new(db), "surf_branch", 42, 0)?;
    Ok((map, h))
}

fn same(r: &Runner, p: &carve_sim::Player, io: &MapState) {
    assert_eq!(r.player.words(), p.words());
    assert!(r.io.bit_eq(io));
}

#[test]
fn cin_practice_restores_booster_teleport_ramp_and_finish() -> Result<()> {
    let dir = TrialDir::new()?;
    let (m, mut h) = course(dir.open()?)?;
    let mut r = h.join(&m, "branch", false)?;
    let idle = UserCmd::default();
    for _ in 0..245 {
        h.step(&m, &mut r, idle)?;
    }
    let mut history = Vec::new();
    let mut points = std::collections::BTreeMap::new();
    for _ in 0..500 {
        let cmd = UserCmd {
            forward: 400.,
            buttons: buttons::FORWARD,
            ..r.player.look()
        };
        let result = h.step(&m, &mut r, cmd)?;
        if matches!(r.phase(), Phase::Running | Phase::Finished) {
            let frame = history.len();
            if r.player.base_active && r.player.base_velocity.x > 0. && r.player.position.x > 120. {
                assert!(r.io.pending() > 0);
                assert_eq!(r.io.speed_scale(), 0.9);
                points.entry("booster").or_insert(frame);
            }
            if result.teleported {
                assert!(r.player.speed() > 0.);
                points.insert("teleport", frame);
                points.insert("after teleport", frame + 1);
            }
            if result.movement.ramp_touch {
                assert_ne!(r.player.velocity.z, 0.);
                assert_eq!(r.io.targetname(&m), "delayed");
                points.entry("ramp").or_insert(frame);
            }
            history.push((r.player, r.io.clone()));
            if r.phase() == Phase::Finished {
                break;
            }
        }
    }
    assert_eq!(r.phase(), Phase::Finished, "{:?}", r.player);
    assert_eq!(points.len(), 4, "{points:?}");
    let record = h
        .storage()
        .best(r.board(), None)?
        .context("missing record")?;
    assert_eq!(history.len(), record.run.ticks as usize + 1);
    points.insert("launch", 0);
    points.insert("finish", history.len() - 1);
    for (name, tick) in points {
        h.command(&m, &mut r, "!bot")?;
        assert!(r.playback().context("missing playback")?.cin);
        h.command(&m, &mut r, &format!("!seek tick {tick}"))?;
        let (p, io) = &history[tick];
        let count = r.saves().len();
        h.command(&m, &mut r, "!p")?;
        assert_eq!(r.phase(), Phase::Practice);
        assert_eq!(r.capture_bytes(), 0);
        assert_eq!(r.saves().len(), count + 1);
        same(&r, p, io);
        println!("{name} tick={tick} velocity={:?}", p.velocity);
        if let Some((next, state)) = history.get(tick + 1) {
            let cmd = UserCmd {
                forward: 400.,
                buttons: buttons::FORWARD,
                ..r.player.look()
            };
            h.step(&m, &mut r, cmd)?;
            same(&r, next, state);
            assert_eq!(r.capture_bytes(), 0);
        }
        h.command(&m, &mut r, "!tele")?;
        same(&r, p, io);
    }
    assert_eq!(
        h.storage().best(r.board(), None)?.context("record")?.id,
        record.id
    );
    Ok(())
}

#[test]
fn exact_block_end_retains_its_final_state_and_preceding_anchor() -> Result<()> {
    let m = map()?;
    let mut h = host(&m)?;
    let mut r = h.join(&m, "clock", false)?;
    for _ in 0..20 {
        h.step(&m, &mut r, UserCmd::default())?;
    }
    let mut first = 0;
    for _ in 0..256 {
        step(&mut h, &m, &mut r, 1)?;
        first += 1;
        if r.phase() == Phase::Finished {
            break;
        }
    }
    assert!(first < 256 && first > 0);
    // A separate store avoids a tie with the calibration run.
    let dir = TrialDir::new()?;
    let mut db = dir.open()?;
    init(&mut db)?;
    let mut h = Host::new(&m, Physics::BHOP, Box::new(db), "test", 42, 0)?;
    let mut r = h.join(&m, "boundary", false)?;
    for _ in first..512 {
        h.step(&m, &mut r, UserCmd::default())?;
    }
    let mut history = vec![];
    for _ in 0..first {
        step(&mut h, &m, &mut r, 1)?;
        history.push((r.player, r.io.clone()));
        if r.phase() == Phase::Finished {
            break;
        }
    }
    assert_eq!(r.phase(), Phase::Finished);
    let record = h.storage().best(r.board(), None)?.context("missing run")?;
    let media = h
        .storage()
        .read_media(carve_db::archive::MediaId::Record(record.id))?;
    let carve_db::archive::Media::Record {
        inputs: Some(raw), ..
    } = media
    else {
        anyhow::bail!("missing CIN")
    };
    let packed = carve_db::blob::pack_inputs(&raw)?;
    let verified = carve_plugins::cin::verify(&m, &packed)?;
    assert_eq!(verified.applied, 512);
    for offset in [0, 1] {
        h.command(&m, &mut r, "!bot")?;
        h.command(
            &m,
            &mut r,
            &format!("!seek tick {}", record.run.ticks - offset),
        )?;
        h.command(&m, &mut r, "!p")?;
        let (p, io) = &history[history.len() - 1 - offset as usize];
        same(&r, p, io);
    }
    Ok(())
}

#[test]
fn only_explicit_stage_drills_accept_bounded_repeat_delays() -> Result<()> {
    let m = map()?;
    let mut h = with_features(&m, carve_sim::Mode::Surf, carve_plugins::Features::ALL)?;
    let mut r = h.join(&m, "drill", false)?;
    assert!(h.command(&m, &mut r, "!repeat fast").is_err());
    h.command(&m, &mut r, "!s2")?;
    assert!(h.command(&m, &mut r, "!repeat fast").is_err());
    h.command(&m, &mut r, "!s2 p")?;
    let board = r.board();
    for bad in ["!repeat", "!repeat NaN", "!repeat inf", "!repeat 0.3 extra"] {
        assert!(h.command(&m, &mut r, bad).is_err());
    }
    for (arg, seconds) in [
        ("fast", 0.20),
        ("", 0.20),
        ("-1", 0.15),
        ("5", 3.),
        ("0.70", 0.70),
        ("default", 1.5),
    ] {
        if !arg.is_empty() {
            h.command(&m, &mut r, &format!("!repeat {arg}"))?;
        }
        let epoch = r.view_epoch;
        for _ in 0..140 {
            step(&mut h, &m, &mut r, 1)?;
            if r.phase() == Phase::Finished {
                break;
            }
        }
        assert_eq!(r.phase(), Phase::Finished);
        for n in 1..=Physics::SURF.rate.ticks(seconds) {
            h.step(&m, &mut r, UserCmd::default())?;
            assert_eq!(
                r.view_epoch != epoch,
                n == Physics::SURF.rate.ticks(seconds),
                "{arg} {n}"
            );
        }
        assert_eq!(r.phase(), Phase::Ready);
        assert!(h.storage().best(board, None)?.is_none());
    }
    h.command(&m, &mut r, "!m")?;
    assert!(h.command(&m, &mut r, "!repeat fast").is_err());
    Ok(())
}
