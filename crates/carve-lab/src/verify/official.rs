use super::*;
use crate::wr::Options;
use carve_plugins::{Movement, Observation, courses::Courses};
use carve_sim::Mode;

pub(crate) fn verify(source: &Path, opt: &Options) -> Result<()> {
    let d = Demo::open(source)?;
    let jumps = opt.jumps.unwrap_or_default();
    let cfg = settings(&d, jumps)?;
    println!("movement {cfg:?} jump_policy={jumps:?}");
    let mode = Mode::for_map(&d.map);
    let path = opt
        .maps
        .as_ref()
        .context("missing --maps directory")?
        .join(format!("{}.bsp", d.map));
    let mut bsp = Bsp::open(&path)?;
    let hulls = if let Some(file) = &opt.props {
        carve_bsp::collision::read_hulls(bsp.header(), std::fs::File::open(file)?)?
    } else {
        let install = std::env::var_os("CARVE_GAME");
        crate::import::read(&mut bsp, &path, install.as_deref().map(Path::new))?
    };
    let supplement = carve_bsp::collision::cooked::fingerprint(&hulls);
    let level = Map::compile(bsp.level_with_props(hulls)?)?;
    let saved = if let Some(path) = &opt.zones {
        carve_plugins::courses::parse(std::str::from_utf8(&crate::wr::read(path, 1 << 20)?)?)?
    } else {
        vec![]
    };
    let courses = Courses::discover(
        &level,
        cfg,
        &d.map,
        bsp.header().directory_id(),
        supplement,
        saved,
    )?;
    let game = Playback {
        commands: &d.commands,
        cfg,
        level,
    };
    let report = roll(&game, &d, mode, &courses, opt)?;
    println!(
        "map={} profile={} source={:?} seed={} end={} commands={} observations={} finishes={:?} ns",
        d.map,
        cfg.sim_version().name(),
        courses.source,
        report.seed,
        report.end,
        report.end - report.seed,
        report.samples,
        report.finishes
    );
    report.check(opt.expected)
}

#[derive(Default)]
struct PathGate {
    checked: usize,
    failed: usize,
    first: Option<(u32, &'static str, f32, f32)>,
}
impl PathGate {
    fn observe(&mut self, n: u32, p: &Player, s: NetworkPlayer) -> Result<()> {
        // Allow one wire bin (some encoders truncate rather than round) plus
        // one ULP for converting the decoded value to f32. No accumulated
        // trajectory-error allowance and no exclusion of discontinuities.
        let fields = ["x", "y", "z", "vx", "vy", "vz", "eye"];
        let a = p
            .position
            .to_array()
            .into_iter()
            .chain(p.velocity.to_array())
            .chain([p.eye_height]);
        let b = s
            .origin
            .to_array()
            .into_iter()
            .chain(s.velocity.to_array())
            .chain([s.eye_height]);
        for ((field, q), (actual, want)) in fields.into_iter().zip(s.precision).zip(a.zip(b)) {
            let tol = q + (want.abs().next_up() - want.abs());
            ensure!(
                tol.is_finite() && (0.0..=1.0).contains(&q) && actual.is_finite(),
                "invalid {field} precision at {n}"
            );
            let error = (actual - want).abs();
            self.checked += 1;
            if error > tol {
                self.failed += 1;
                self.first.get_or_insert((n, field, error, tol));
            }
        }
        Ok(())
    }
    fn check(&self) -> Result<()> {
        ensure!(self.checked > 0, "missing trajectory observations");
        if let Some((n, field, error, tol)) = self.first {
            anyhow::bail!(
                "trajectory mismatch at command {n} field {field}, error {error} > {tol} ({} of {} fields)",
                self.failed,
                self.checked
            );
        }
        Ok(())
    }
}

struct Report {
    trajectory: PathGate,
    seed: u32,
    end: u32,
    samples: usize,
    finishes: Vec<(u32, u64)>,
}
impl Report {
    fn check(&self, expected: Option<u64>) -> Result<()> {
        self.trajectory.check()?;
        self.check_finish(expected)
    }
    fn check_finish(&self, expected: Option<u64>) -> Result<()> {
        if let Some(expected) = expected {
            ensure!(
                self.finishes.len() == 1,
                "select exactly one timed finish with --seed and --end"
            );
            let (_, actual) = self.finishes[0];
            ensure!(
                actual == expected,
                "finish mismatch: {actual} vs {expected} ns (delta {} ns)",
                i128::from(actual) - i128::from(expected)
            );
            println!("sub-tick time matches expected {expected} ns");
        }
        Ok(())
    }
}

/// One observed seed. Later server samples only contribute to error statistics.
fn roll(
    game: &Playback<'_>,
    d: &Demo,
    mode: Mode,
    courses: &Courses,
    opt: &Options,
) -> Result<Report> {
    ensure!(
        game.commands
            .windows(2)
            .all(|p| p[0].number.checked_add(1) == Some(p[1].number)),
        "non-consecutive commands"
    );
    let course = courses.track(0).context("missing main course")?;
    let hold_angles = mode == Mode::Bhop;
    let mut fixed = None;
    let seed = d
        .packets
        .iter()
        .find_map(|p| {
            if let Some(v) = p.fixed {
                fixed = hold_angles.then_some(v)
            }
            fixed = fixed.filter(|v| !v.relative && v.through > p.outgoing);
            let s = Sample {
                tick: p.tick,
                ack: p.outgoing,
                state: p.player?,
                fixed,
                lead: p.issued.unwrap_or_default().saturating_sub(p.outgoing),
            };
            (s.active() && opt.seed.is_none_or(|n| s.ack == n) && game.command(s.ack).is_some())
                .then_some(s)
        })
        .context("no active player observation at seed")?;
    let end = opt
        .end
        .unwrap_or(game.commands.last().context("no commands")?.number);
    ensure!(
        end > seed.ack && game.command(end).is_some(),
        "invalid end command"
    );
    let mut io = MapState::default();
    let mut player = game.observed(seed, &io);
    game.level.observe_arrival(&game.cfg, &mut io, player);
    let mut timer = Observation::new(course, mode, game.cfg, &player)?;
    let mut stats = Errors::default();
    let mut report = Report {
        trajectory: PathGate::default(),
        seed: seed.ack,
        end,
        samples: 0,
        finishes: vec![],
    };
    let mut measured = d
        .packets
        .iter()
        .filter(|p| p.outgoing > seed.ack && p.outgoing <= end)
        .peekable();
    let trace = std::env::var("CARVE_TRACE_ACK")
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| s.parse::<u32>().ok())
        .collect::<Vec<_>>();
    let mut through = 0;
    for n in seed.ack + 1..=end {
        let mut input = seed.apply_view(game.command(n).context("missing command")?);
        if n <= through {
            input.pitch = player.pitch;
            input.yaw = player.yaw;
        }
        let before = player;
        let result = game
            .level
            .step_course(&game.cfg, Some(course), &mut player, &mut io, input);
        ensure!(
            !result.died
                && !result.overflow
                && player.position.is_finite()
                && player.velocity.is_finite(),
            "invalid closed loop at {n}"
        );
        if trace.contains(&n) {
            eprintln!(
                "CLOSED {n} pos={} vel={} ground={:?} eye={} bv={} active={} {result:?} {input:?}",
                player.position,
                player.velocity,
                player.ground,
                player.eye_height,
                player.base_velocity,
                player.base_active
            );
        }
        if result.reset_view && hold_angles {
            through = n.saturating_add(seed.lead)
        }
        if let Some(ns) = timer.advance(
            &game.level,
            &player,
            &io,
            &Movement {
                before,
                input,
                result,
            },
        )? {
            report.finishes.push((n, ns));
        }
        while let Some(p) = measured.next_if(|p| p.outgoing <= n) {
            ensure!(p.outgoing == n, "reordered acknowledgements");
            if let Some(target) = p.player {
                report.trajectory.observe(n, &player, target)?;
                stats.record(&player, target)?;
                report.samples += 1;
            }
        }
    }
    stats.distribution("unbroken closed-loop incl. all cuts");
    println!(
        "trajectory fields={} failed={} gate={}",
        report.trajectory.checked,
        report.trajectory.failed,
        if report.trajectory.check().is_ok() {
            "PASS"
        } else {
            "FAIL"
        }
    );
    Ok(report)
}

#[test]
fn command_stream_runs_without_reseeding_to_analytic_subtick_finish() -> Result<()> {
    let r = fixture(999.)?;
    assert_eq!(r.finishes, vec![(30, 202_500_000)]);
    r.check_finish(Some(202_500_000))?;
    assert!(r.check_finish(Some(202_500_001)).is_err());
    Ok(())
}

#[test]
fn planted_999_rejected_despite_exact_time() -> Result<()> {
    let r = fixture(999.)?;
    assert_eq!(r.trajectory.failed, 1);
    let error = r.check(Some(202_500_000)).unwrap_err();
    assert!(error.to_string().contains("command 20 field x"), "{error}");
    println!("NEGATIVE trajectory INVALID {error}");
    Ok(())
}

#[test]
fn quantized_analytic_path_and_subtick_time() -> Result<()> {
    let r = fixture(38.)?;
    r.check(Some(202_500_000))?;
    assert!(r.check(Some(202_500_001)).is_err());
    Ok(())
}

#[cfg(test)]
fn fixture(middle: f32) -> Result<Report> {
    use crate::demo::Packet;
    use carve_bsp::{
        Entities,
        collision::{CollisionBuilder, Level, SOLID},
    };
    use carve_sim::Bounds;
    // Real protocol 3 user command blocks, plus a controlled network seed.
    let mut raw = vec![0; 1072];
    raw[..8].copy_from_slice(b"HL2DEMO\0");
    raw[8] = 3;
    raw[12] = 24;
    raw[536..545].copy_from_slice(b"bhop_test");
    for i in 1u32..=40 {
        raw.push(5);
        for n in [i, i, 6] {
            raw.extend(n.to_le_bytes());
        }
        raw.extend((1 | i << 1).to_le_bytes());
        raw.extend([0, 0]);
    }
    raw.extend([7, 40, 0, 0]);
    let mut d = Demo::parse(&raw)?;
    let packet = |n, x| Packet {
        tick: n as i32,
        incoming: n,
        outgoing: n,
        issued: Some(n),
        fixed: None,
        view: Vec3::ZERO,
        angles: Vec3::ZERO,
        server_tick: None,
        parent_tick: None,
        player: Some(NetworkPlayer {
            // Analytic ballistic fall from rest with g=800 and dt=10 ms.
            origin: Vec3::new(
                x,
                0.,
                ((300. - 0.04 * (n - 1) as f32 * (n - 1) as f32) * 32.).round() / 32.,
            ),
            velocity: Vec3::new(200., 0., -8. * (n - 1) as f32),
            precision: [1. / 32.; 7],
            move_type: 2,
            gravity: 1.,
            eye_height: 64.,
            hull_max: Vec3::new(16., 16., 62.),
            ..Default::default()
        }),
    };
    d.packets = vec![packet(1, 0.), packet(20, middle), packet(40, 78.)];
    d.interval = 0.01;
    let cfg = settings(&d, JumpAlign::Auto)?;
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-1000.), Vec3::new(1000., 1000., 0.)),
        SOLID,
        0,
    )?;
    let level = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
        models: vec![],
    })?;
    let zones = carve_plugins::courses::parse(
        "0 start 0 -1 -48 0 1 48 500 350 0 0 1 0 0\n0 finish 1 73.5 -48 0 80 48 500 0",
    )?;
    let courses = Courses::discover(&level, cfg, &d.map, 0, 0, zones)?;
    let game = Playback {
        commands: &d.commands,
        cfg,
        level,
    };
    let r = roll(&game, &d, Mode::Bhop, &courses, &Options::default())?;
    // The hull leaves at x=17 and enters the finish at x=57.5.
    // 40.5 units at 200 u/s, independent of later observations.
    Ok(r)
}
