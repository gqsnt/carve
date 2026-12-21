//! Stress the actual scheduler and command dispatcher after admission.
//! Deliver a line to every viewer every tick, independently of wire rate
//! limits. This case is about clock isolation, not UDP capacity.
use super::*;
use carve_net::{Input, Line};
use std::fmt::Write;

fn input(s: &Session, tick: u32, cmd: UserCmd, line: Option<Line>) -> Option<TickInput> {
    Some(TickInput {
        tick,
        input: Input {
            view_epoch: s.runner.view_epoch,
            cmd,
        },
        line,
        missing: false,
    })
}
fn drive(w: &mut World, n: usize, forward: f32) {
    let v: Vec<_> = (0..n)
        .map(|i| {
            input(
                w.session(i).unwrap(),
                w.clock() + 1,
                UserCmd {
                    forward,
                    ..Default::default()
                },
                None,
            )
        })
        .collect();
    let t = w.tick(&v);
    assert_eq!(
        (t.players as usize, t.errors + t.gaps + t.overflows),
        (n, 0)
    )
}
fn target(tick: u32, i: usize, last: u32) -> u32 {
    (tick.wrapping_mul(0x9e3779b9) ^ (i as u32).wrapping_mul(0x59d376d5)).rotate_left(5)
        % (last + 1)
}

fn seeks(w: &World, dst: &mut [Option<TickInput>]) {
    let tick = w.clock() + 1;
    for (i, p) in dst[..w.online()].iter_mut().enumerate() {
        let s = w.session(i).unwrap();
        let wanted = target(tick, i, s.runner.playback().unwrap().last);
        let mut text = Text::new();
        write!(text, "!seek tick {wanted}").unwrap();
        *p = input(
            s,
            tick,
            UserCmd::default(),
            Some(Line {
                id: s.next_line(),
                text,
            }),
        );
    }
}
fn sibling(w: &World, dst: &mut [Option<TickInput>]) {
    for (i, p) in dst[..w.online()].iter_mut().enumerate() {
        let cmd = UserCmd {
            yaw: (w.clock() + i as u32) as f32 % 180.,
            side: if w.clock() % 60 < 30 { 250. } else { -250. },
            ..Default::default()
        };
        *p = input(w.session(i).unwrap(), w.clock() + 1, cmd, None)
    }
}
fn mount(n: usize, hz: f64) -> Result<(Fixture, RuntimeHarness)> {
    let f = Fixture::new()?;
    let mut c = f.config();
    c.tickrate = Some(hz);
    c.hub.capacity = 500;
    c.auth.issuer = auth::Issuer::generate()?.public_key();
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    add(
        &mut h,
        1,
        Lifecycle::Overtime {
            since: Instant::now(),
        },
    )?;
    let w = h.world_mut(0);
    w.join_as(AccountId(1), "issuer", "Runner", false)?;
    for _ in 0..1100 {
        drive(w, 1, 400.);
    }
    assert_eq!(
        w.session(0).unwrap().runner.phase(),
        carve_sim::game::Phase::Finished
    );
    w.flush_records()?;
    w.leave(0);
    for i in 0..n {
        assert_eq!(w.join(&format!("Watch{i}"), false)?, i);
        w.command(i, "!spec")?;
    }
    let start = Instant::now();
    while !(0..n).all(|i| w.session(i).unwrap().runner.watching()) {
        drive(w, n, 0.);
        ensure!(start.elapsed() < seconds(10), "replay failed to prepare");
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(w.host.replay_counts(), (1, 0));
    for i in 0..n {
        w.command(i, "!seek pause")?;
        let r = &w.session(i).unwrap().runner;
        let p = r.playback().unwrap();
        assert!(p.cin && p.quarters == 0 && p.last > 256 && r.capture_bytes() == 0);
    }
    let other = h.world_mut(1);
    for i in 0..32 {
        other.join_as(
            AccountId(i as i64 + 2),
            "issuer",
            &format!("Play{i}"),
            false,
        )?;
    }
    h.inject_inputs(0, seeks);
    h.inject_inputs(1, sibling);
    Ok((f, h))
}

fn cell(n: usize, rate: f64, ticks: u32) -> Result<()> {
    let (_dir, mut h) = mount(n, rate)?;
    let interval = h.status(0).info.physics.rate.interval();
    let before = [h.world(0).clock(), h.world(1).clock()];
    let paused = h.world(0).host.replay_counts().1;
    assert_eq!(paused, n as u64);
    let start = Instant::now() + Duration::from_millis(20);
    assert!(h.worlds().all(|(id, _, _, _)| {
        h.status(h.find(id.generation).unwrap())
            .info
            .physics
            .rate
            .interval()
            == interval
    }));
    h.release_all(start);
    while h.status(1).timings.count < u64::from(ticks) {
        let due = h.status(1).next;
        thread::sleep(due.saturating_duration_since(Instant::now()));
        h.step(Instant::now())?;
        ensure!(
            (0..h.snapshot().worlds).all(|i| !h.status(i).quarantined),
            "quarantine"
        );
        let viewers = h.world(0);
        let i = viewers.clock() as usize % n;
        let p = viewers.session(i).unwrap().runner.playback().unwrap();
        assert_eq!(p.tick, target(viewers.clock(), i, p.last));
    }
    let (built, jumps) = h.world(0).host.replay_counts();
    let jumps = jumps - paused;
    let rounds = h.status(0).timings.count;
    ensure!(
        built == 1 && jumps == rounds * n as u64,
        "missing seeks {jumps} for {n} x {rounds}"
    );
    assert_eq!(h.world(0).online(), n);
    assert_eq!(h.world(1).online(), 32);
    for (i, &before) in before.iter().enumerate() {
        let w = h.status(i);
        let t = w.traffic;
        let hist = w.timings;
        assert_eq!(hist.count, rounds);
        assert_eq!(u64::from(h.world(i).clock() - before), rounds);
        assert_eq!(w.next, start + interval * rounds as u32);
        assert_eq!(t.plugin_errors + t.io_overflows + t.gaps + t.send_errors, 0);
        println!(
            "deadline map={} viewers={n} world={i} ticks={rounds} p50_ns={} p95_ns={} p99_ns={} p999_ns={} max_ns={} gaps={} send_errors={} late_resets={} over_budget={}",
            h.world(i).arena.name,
            hist.permille(500),
            hist.permille(950),
            hist.permille(990),
            hist.permille(999),
            hist.max,
            t.gaps,
            t.send_errors,
            t.late_resets,
            t.over_budget
        );
        println!(
            "seek viewers={n} interval={} world={i} ticks={rounds} seeks={jumps} preparations={built} p999={} max={} misses={} late={} streak={} hist={:?}",
            interval.as_nanos(),
            hist.permille(999),
            hist.max,
            t.over_budget,
            t.late_resets,
            t.max_streak,
            hist.occupied().collect::<Vec<_>>()
        );
    }
    assert!((0..n).all(|i| { h.world(0).session(i).unwrap().runner.capture_bytes() == 0 }));
    let rss = std::fs::read_to_string("/proc/self/smaps_rollup")?;
    let pss = rss
        .lines()
        .find(|s| s.starts_with("Pss:"))
        .and_then(|s| s.split_ascii_whitespace().nth(1))
        .context("PSS")?
        .parse::<u64>()?;
    ensure!(pss > 0, "PSS");
    println!("seek resident_kib={pss}");
    // Keep this outside the measured histograms, but on the same releases.
    let delay = Duration::from_millis(2);
    h.inject_tick_delay(0, delay);
    let due = Instant::now();
    h.release_all(due);
    h.reset_timings();
    h.step(due)?;
    ensure!(
        h.status(1).timings.max >= delay.as_nanos() as u64,
        "sibling wait unobserved"
    );
    println!(
        "seek control delay_ns={} sibling_ns={}",
        delay.as_nanos(),
        h.status(1).timings.max
    );
    Ok(())
}

#[test]
#[ignore = "tools/qualify/run.py seek"]
fn paced_concurrent_seek() -> Result<()> {
    let n = std::env::var("CARVE_SEEK_VIEWERS")?.parse()?;
    ensure!(matches!(n, 50 | 500), "population");
    let hz = std::env::var("CARVE_SEEK_RATE")?.parse()?;
    cell(n, hz, 1000)
}
