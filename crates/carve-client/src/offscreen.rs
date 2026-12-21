mod args;
mod reference;
use crate::render::PassTimer;
use crate::{
    lobby::Lobby,
    options::Options,
    play::{InitialScene, Play, Transfer},
    render::hud::Hud,
    render::{Gpu, Target},
};
use anyhow::{Result, ensure};
pub(crate) use args::{Capture, USAGE};
use std::time::{Duration, Instant};
use wgpu::Instance;

pub fn run(o: &Options) -> Result<()> {
    let start = Instant::now();
    let (gpu, initial) =
        InitialScene::alongside(o, || Gpu::new(&Instance::default(), None, o.native_bc))?;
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
    if o.in_lobby() {
        let mut menu = Lobby::new(o.clone());
        let mut hud = Hud::menu(&gpu, Target::FORMAT, o.size)?;
        if o.capture.panel == crate::interface::ClientModal::Console {
            menu.open_console(true);
        }
        while menu.pending {
            menu.poll();
            if menu.pending {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        for r in &menu.replies {
            println!(
                "favorite  {}  {}  {}  {} {} Hz  {}/{}  {:.3} ms",
                r.address,
                r.info.name,
                r.info.map,
                r.info.mode.label(),
                r.info.physics.rate.label(),
                r.info.players,
                r.info.capacity,
                r.ping.as_secs_f64() * 1000.
            );
        }
        let (_, layout) = hud.menu_frame(&gpu, &menu, &target.color, &target.depth)?;
        menu.submitted(layout, o.size, None);
        gpu.drain()?;
        println!(
            "lobby {:?}  {} maps  {} favorites  {} replies  1 cached background draw + 1 UI draw  validation errors {}",
            menu.page,
            menu.maps.files().len(),
            menu.options.profile.data.favorites.len(),
            menu.replies.len(),
            gpu.errors()
        );
        save(o, &target, &gpu)?;
        return gpu.check();
    }
    let mut wall = o.connect.map(|_| Instant::now());
    let mut play = settle(o.clone(), &gpu, &mut wall, start, initial)?;
    if o.capture.benchmark == 0 {
        play.game.disconnect();
    }
    if o.capture.scores
        && let Some(board) = play.game.scores()
    {
        let n = board.slots.iter().flatten().count();
        let pings = board
            .slots
            .iter()
            .flatten()
            .filter(|s| s.ping_ms.is_some())
            .count();
        println!(
            "scoreboard  {n} players  {pings} pings  tick {}",
            board.tick
        );
    }
    let mut settings = (o.page != crate::options::Page::Home
        || o.capture.panel == crate::interface::ClientModal::Lobby)
        .then(|| {
            let mut menu = Lobby::new(o.clone());
            menu.overlay(&mut play, o.page);
            play.advance_menu(&mut menu);
            menu
        });
    reference::startup(o, &mut play, &gpu, &target, settings.as_mut(), start)?;
    memory("resident");
    if o.capture.benchmark != 0 {
        // Acquire the exact frame fence on every draw, including warmup.
        let mut timer = PassTimer::new(&gpu).ok();
        for _ in 0..48 {
            let id = play.draw(&gpu, &target.color, &target.depth, settings.as_mut())?;
            gpu.wait(id)?;
        }
        gpu.drain()?;
        let mut times = Vec::with_capacity(o.capture.benchmark);
        let mut draws = (usize::MAX, 0);
        let mut tris = (usize::MAX, 0);
        let mut last_delta = Duration::ZERO;
        let hz = if o.fps == 0 { 360 } else { o.fps };
        let now = Instant::now();
        for index in 1..=o.capture.benchmark {
            let before = Instant::now();
            let elapsed = Duration::from_nanos(index as u64 * 1_000_000_000 / u64::from(hz));
            advance(&mut play, &mut wall, elapsed - last_delta)?;
            if let Some(menu) = settings.as_mut() {
                play.advance_menu(menu);
            }
            ensure!(
                play.game.changing_to().is_none() && play.game.transition().is_none(),
                "level changed during benchmark"
            );
            last_delta = elapsed;
            let id = play.draw_with_timestamps(
                &gpu,
                &target.color,
                &target.depth,
                settings.as_mut(),
                timer.as_mut().map(|t| t.stamp(&gpu)),
            )?;
            gpu.wait(id)?;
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
        play.game.disconnect();
        if let Some(timer) = timer {
            let mut passes = timer.nanoseconds(&gpu)?;
            ensure!(times.len() == passes.len(), "missing GPU samples");
            passes.sort_unstable();
            let rank = (times.len() * 999).div_ceil(1000) - 1;
            println!(
                "same-frame TIMESTAMP_QUERY  passes={} p50_ns={} p999_ns={} max_ns={}",
                passes.len(),
                passes[passes.len() / 2],
                passes[rank],
                passes[passes.len() - 1]
            );
        }
        times.sort_unstable();
        let pct = |p: usize| times[(times.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.;
        println!(
            "{} frames  {:.3} s  {:.2} fps  ms p50 {:.3} p95 {:.3} p99 {:.3} max {:.3}  draws {draws:?}  triangles {tris:?}  frame clock {} Hz",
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
    save(o, &target, &gpu)?;
    play.report(&gpu);
    memory("exit");
    gpu.check()
}

fn memory(label: &str) {
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status
            .lines()
            .filter(|s| s.starts_with("VmHWM:") || s.starts_with("VmRSS:"))
        {
            println!("{label} {line}");
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = label;
}

fn advance(play: &mut Play, wall: &mut Option<Instant>, dt: Duration) -> Result<()> {
    let delta = if let Some(last) = wall {
        let wait = (*last + dt).saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        let now = Instant::now();
        now - std::mem::replace(last, now)
    } else {
        dt
    };
    play.advance(delta, false)?;
    Ok(())
}

/// Time spent loading a map does not count towards the requested play time.
/// Sample at the new tick interval after each change and reapply held input.
fn settle(
    mut o: Options,
    gpu: &Gpu,
    wall: &mut Option<Instant>,
    start: Instant,
    mut initial: Option<InitialScene>,
) -> Result<Play> {
    let mut remaining = Duration::from_secs_f32(o.capture.settle);
    let mut transfer = Transfer::default();
    let mut load = |o: &Options, start: Instant| -> Result<Play> {
        let play = Play::initial(o, gpu, Target::FORMAT, o.size, initial.take())?;
        gpu.drain()?;
        println!("ready {:.3} ms", start.elapsed().as_secs_f64() * 1000.);
        Ok(play)
    };
    let mut play = load(&o, start)?;
    'level: loop {
        if let Some(last) = wall {
            *last = Instant::now();
        }
        play.game.controls.preview_scores(o.capture.scores);
        let rate = play.game.physics.rate;
        let step = rate.interval();
        let press = |p: &mut Play, button: u32| {
            if let Some(key) = o.binds.primary(button) {
                p.game.controls.key(key, true);
            }
        };
        if o.capture.drive {
            press(&mut play, carve_sim::buttons::FORWARD);
        }
        let mut running = 0;
        for i in 1..=rate.ticks(remaining.as_secs_f32()) {
            if o.capture.drive && play.game.view.player.grounded() {
                running += 1;
                if running == rate.ticks(o.capture.jump_after).max(1) {
                    press(&mut play, carve_sim::buttons::JUMP);
                }
            }
            advance(&mut play, wall, step)?;
            // A local capture can run hundreds of ticks before its first media
            // read returns. Wait between ticks without changing the replay clock.
            if wall.is_none() && play.game.loading_local_replay() {
                let started = Instant::now();
                while play.game.loading_local_replay() {
                    ensure!(
                        started.elapsed() < Duration::from_secs(10),
                        "replay load timed out"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if let Some(map) = play.game.changing_to() {
                remaining = remaining.saturating_sub(i * step);
                let started = Instant::now();
                o.follow(map)?;
                drop(play);
                play = load(&o, started)?;
                continue 'level;
            }
            if wall.is_some() && transfer.poll(&mut play, &o, gpu, Target::FORMAT)? {
                remaining = remaining.saturating_sub(i * step);
                crate::play::report_level(&play.game, &o);
                println!(
                    "Activated  {}  {} Hz",
                    play.game.arena.name,
                    play.game.physics.rate.label()
                );
                continue 'level;
            }
            play.actors.sample(&play.game);
        }
        play.game.flush_local()?;
        play.ui.update(&play.game, Duration::ZERO);
        return Ok(play);
    }
}

fn save(o: &Options, target: &Target, gpu: &Gpu) -> Result<()> {
    if let Some(file) = &o.capture.render {
        if let Some(dir) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        target.save(gpu, file)?;
        println!("saved {}", file.display());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn capture_dir(fallback: &str) -> std::path::PathBuf {
    std::env::var_os("CARVE_CAPTURE_DIR").map_or_else(
        || {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../artifacts")
                .join(fallback)
        },
        Into::into,
    )
}

#[cfg(test)]
mod fidelity;
#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod wave1;
