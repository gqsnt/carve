//! Row 9. One real Hub, no connected runners. Explicit empty tick after each idle poll.
use super::*;

fn pss() -> Result<u64> {
    let s = fs::read_to_string("/proc/self/smaps_rollup")?;
    Ok(s.lines()
        .find(|line| line.starts_with("Pss:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .context("Pss")?
        .parse()?)
}

#[test]
#[ignore = "Row 9 local diagnostic on Linux"]
fn floor_hub() -> Result<()> {
    let fixture = Fixture::new()?;
    let baseline = pss()?;
    let mut hub = fixture.hub()?;
    let interval = hub.worlds[0].game.info.physics.rate.interval();
    let mut release = Instant::now();
    let mut jitter = Vec::with_capacity(64);
    let mut idle = Vec::with_capacity(64);
    let mut forced = Vec::with_capacity(64);
    for _ in 0..64 {
        release += interval;
        thread::sleep(release.saturating_duration_since(Instant::now()));
        let start = Instant::now();
        jitter.push(start.saturating_duration_since(release).as_nanos());
        hub.step(start)?;
        idle.push(start.elapsed().as_nanos());
        let tick = Instant::now();
        let world = &mut hub.worlds[0].game;
        assert_eq!(world.traffic.ticks, forced.len() as u64);
        assert_eq!(world.tick(tick).players, 0);
        forced.push(tick.elapsed().as_nanos());
    }
    assert_eq!(hub.worlds[0].game.traffic.ticks, 64);
    println!(
        "floor_hub diagnostic ticks=64 baseline_kib={baseline} pss_kib={} interval_ns={} wake_ns={jitter:?} idle_ns={idle:?} forced_ns={forced:?}",
        pss()?,
        interval.as_nanos()
    );
    Ok(())
}
