use crate::{
    input::Key,
    options::Options,
    play::Play,
    render::{Gpu, Target},
};
use anyhow::Result;
use std::time::{Duration, Instant};
use wgpu::{Instance, PollType};

pub fn run(o: &Options) -> Result<()> {
    let start = Instant::now();
    let gpu = Gpu::new(&Instance::default(), None, o.native_bc)?;
    let adapter = gpu.adapter.get_info();
    println!(
        "Offscreen  {} {:?}  {}  BC {}  {}x{}",
        adapter.name,
        adapter.backend,
        adapter.driver_info,
        gpu.bc(),
        o.size[0],
        o.size[1]
    );
    let target = Target::new(&gpu, o.size[0], o.size[1])?;
    let mut play = Play::new(o, &gpu, Target::FORMAT, o.size)?;
    gpu.drain()?;
    println!("ready {:.3} ms", start.elapsed().as_secs_f64() * 1000.);
    let online = o.connect.is_some();
    let mut wall = Instant::now();
    let mut advance = |play: &mut Play, dt: Duration| -> Result<()> {
        if online {
            let deadline = wall + dt;
            let wait = deadline.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
            let now = Instant::now();
            play.advance(now - wall, false)?;
            wall = now;
        } else {
            play.advance(dt, false)?;
        }
        Ok(())
    };
    let step = play.game.physics.rate.interval();
    let ticks = play.game.physics.rate.ticks(o.settle);
    let controls = o.binds.labels();
    let press = |p: &mut Play, i: usize| {
        if let Some(key) = Key::parse(&controls[i]) {
            p.game.controls.key(key, true);
        }
    };
    if o.drive {
        press(&mut play, 0);
    }
    let mut running = 0;
    for _ in 0..ticks {
        if o.drive && play.game.view.player.grounded() {
            running += 1;
            if running == play.game.physics.rate.ticks(0.32) {
                press(&mut play, 4);
            }
        }
        advance(&mut play, step)?;
        play.actors.sample(&play.game);
    }
    play.frame(&gpu, &target.color, &target.depth)?;
    gpu.drain()?;
    println!(
        "first complete frame {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    if o.benchmark != 0 {
        // A two-submission window includes CPU preparation, GPU work and
        // final drain. No mapping or PNG encoding in the timed interval.
        for _ in 0..48 {
            play.frame(&gpu, &target.color, &target.depth)?;
        }
        gpu.drain()?;
        let mut times = Vec::with_capacity(o.benchmark);
        let mut prior = None;
        let mut draws = (usize::MAX, 0);
        let mut tris = (usize::MAX, 0);
        let mut last_delta = Duration::ZERO;
        let hz = if o.fps == 0 { 360 } else { o.fps };
        let now = Instant::now();
        for index in 1..=o.benchmark {
            let before = Instant::now();
            let elapsed = Duration::from_nanos(index as u64 * 1_000_000_000 / u64::from(hz));
            advance(&mut play, elapsed - last_delta)?;
            last_delta = elapsed;
            let id = play.frame(&gpu, &target.color, &target.depth)?;
            if let Some(prev) = prior.replace(id) {
                gpu.device.poll(PollType::Wait {
                    submission_index: Some(prev),
                    timeout: None,
                })?;
            }
            let n = play.ui.draws;
            draws = (draws.0.min(n), draws.1.max(n));
            let triangles = play.world.plan.indices.len() / 3;
            tris = (tris.0.min(triangles), tris.1.max(triangles));
            let d = before.elapsed();
            play.presented(d);
            times.push(d);
        }
        gpu.drain()?;
        let dt = now.elapsed().as_secs_f64();
        times.sort_unstable();
        let pct = |p: usize| times[(times.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.;
        println!(
            "{} frames  {:.3} s  {:.2} fps  ms p50 {:.3} p95 {:.3} p99 {:.3} max {:.3}  draws {draws:?}  triangles {tris:?}  simulation {} Hz",
            times.len(),
            dt,
            times.len() as f64 / dt,
            pct(50),
            pct(95),
            pct(99),
            pct(100),
            hz
        );
    }
    if let Some(file) = &o.render {
        if let Some(dir) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        target.save(&gpu, file)?;
        println!("saved {}", file.display());
    }
    play.report(&gpu);
    gpu.check()
}
