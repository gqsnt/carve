//! Same-frame qualification. Inputs begin before simulation, the matching
//! fence closes each sample, and the query resolve follows the entire run.
use super::*;
use crate::{audio::Audio, render::opaque_scene, volume::Volume};

struct Crowd {
    play: Play,
    ghosts: usize,
    base: u32,
    shuttle: bool,
    owned: u64,
}
impl Crowd {
    fn new(gpu: &Gpu, target: &Target, ghosts: usize) -> Result<Self> {
        let o = outfit("moving", "surf_me", true)?;
        let (initial, scene) = InitialScene::with_soundscape(&o)?;
        let mut play = settle(o, gpu, &mut None, Instant::now(), Some(initial))?;
        let levels = Volume {
            wind: 25,
            ..Default::default()
        };
        play.game.sound = Some(Box::new(
            Audio::with_sink(scene, play.game.physics.rate, levels, true)
                .context("audio worker")?,
        ));
        play.game.bind_audio();
        let start = Instant::now();
        while play.world.pending() || play.game.device_opens() == 0 {
            gpu.wait(play.frame(gpu, &target.color, &target.depth)?)?;
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "stream or audio timeout"
            );
        }
        ensure!(
            play.world.assets.errors == 0 && play.world.resident() > 0,
            "missing texture work"
        );
        let (yaw, base) = grid_size(&mut play, ghosts + 1)?;
        for tick in 1..=base {
            movement(&mut play, yaw, tick)?;
            play.actors.sample(&play.game);
        }
        play.game.controls.aim(15., yaw);
        let mut crowd = Self {
            play,
            ghosts,
            base,
            shuttle: false,
            owned: 0,
        };
        for _ in 0..48 {
            crowd.draw(gpu, target, None)?;
        }
        Ok(crowd)
    }

    fn draw(
        &mut self,
        gpu: &Gpu,
        target: &Target,
        timer: Option<&mut PassTimer>,
    ) -> Result<Instant> {
        let p = &mut self.play;
        let calls = p.actors.ghost_calls.get();
        let hud = p.hud.calls.get();
        gpu.upload_counts();
        let mut prepared = Ok(());
        let alloc = allocation_counter::measure(|| {
            prepared = p.prepare_frame(gpu, None);
        });
        prepared?;
        let (writes, bytes, driver) = gpu.upload_counts();
        ensure!(
            writes >= 3 && bytes > 0 && driver <= alloc.count_total,
            "incomplete frame uploads"
        );
        self.owned += alloc.count_total - driver;
        let id = p.submit_prepared(
            gpu,
            &target.color,
            &target.depth,
            timer.map(|t| t.stamp(gpu)),
        )?;
        let submitted = Instant::now();
        gpu.wait(id)?;
        ensure!(p.hud.calls.get() == hud + 1, "expected one HUD draw");
        ensure!(
            p.actors.ghost_count == self.ghosts && p.actors.ghost_calls.get() == calls + 1,
            "tick {} expected {} ghosts got {} from {} draws",
            p.game.ticks,
            self.ghosts,
            p.actors.ghost_count,
            p.actors.ghost_calls.get() - calls
        );
        ensure!(
            p.hud.visible() && !p.world.plan.draws.is_empty(),
            "incomplete frame"
        );
        Ok(submitted)
    }

    fn input(&mut self, frame: u64, rate: u64, ticks: &mut u32) -> Result<()> {
        let p = &mut self.play;
        let sign = if (frame / (rate / 6)).is_multiple_of(2) {
            1.
        } else {
            -1.
        };
        p.game.controls.motion((sign, 0.));
        let sim = p.game.physics.rate;
        let elapsed = frame * 1_000_000_000 / rate;
        while u64::from(*ticks + 1) * (sim.interval().as_nanos() as u64) <= elapsed {
            *ticks += 1;
            let cmd = p.game.controls.sample_mode(p.game.mode(), false, sim);
            // For a nine-second sample shuttle the entire grid along the
            // platform. A straight run eventually leaves the camera frustum.
            let half = sim.ticks(0.84);
            let back = self.shuttle && !((*ticks + half / 2) / half).is_multiple_of(2);
            travel(
                p,
                cmd.yaw,
                self.base + *ticks,
                if back { -400. } else { 400. },
            )?;
        }
        let [pitch, yaw] = p.game.controls.look();
        let eye = p.eye.as_mut().context("lost crowd camera")?;
        eye[3] = pitch;
        eye[4] = yaw;
        p.ui.update(&p.game, Duration::from_secs_f64(1. / rate as f64));
        Ok(())
    }

    fn counters(&self) -> Result<[u32; 2]> {
        ensure!(self.play.game.device_opens() == 1, "audio device churn");
        Ok(self.play.game.sound.as_ref().context("audio")?.counters())
    }

    // Shift only the view. A stale image, an unrelated fence, and an
    // opaque black pair must not be mistaken for real GPU work.
    fn control(&mut self, gpu: &Gpu, target: &Target) -> Result<()> {
        let before = target.pixels(gpu)?;
        opaque_scene(&before)?;
        let eye = self.play.eye.context("camera")?;
        let mut offset = eye;
        offset[4] += 60.;
        self.play.eye = Some(offset);
        let mut timer = PassTimer::new(gpu)?;
        let t = Instant::now();
        std::thread::sleep(Duration::from_millis(4));
        let id = self.play.draw_with_timestamps(
            gpu,
            &target.color,
            &target.depth,
            None,
            Some(timer.stamp(gpu)),
        )?;
        gpu.wait(id)?;
        let delay = t.elapsed();
        let changed = target.pixels(gpu)?;
        opaque_scene(&changed)?;
        self.play.eye = Some(eye);
        self.draw(gpu, target, Some(&mut timer))?;
        let restore = target.pixels(gpu)?;
        let pixels = changed
            .as_chunks::<4>()
            .0
            .iter()
            .zip(before.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        ensure!(
            pixels > 1920 * 1080 / 100 && before == restore,
            "failed view perturbation or recovery"
        );
        let stamps = timer.nanoseconds(gpu)?;
        ensure!(
            delay >= Duration::from_millis(4) && stamps.len() == 2,
            "negative fence control"
        );
        println!(
            "control changed={pixels} restored=1 passes=2 injected_us=4000 observed_ns={}",
            delay.as_nanos()
        );
        Ok(())
    }
}

fn setup() -> Result<(Gpu, Target)> {
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let target = Target::new(&gpu, 1920, 1080)?;
    let info = gpu.adapter.get_info();
    println!(
        "movement {} {:?} 1920x1080 surf_me",
        info.name, info.backend
    );
    Ok((gpu, target))
}

#[test]
#[ignore = "T0, requires local map and GPU"]
fn steady_render_exact() -> Result<()> {
    let (gpu, target) = setup()?;
    for ghosts in [1, 31] {
        let mut crowd = Crowd::new(&gpu, &target, ghosts)?;
        let mut ticks = 0;
        let mut timer = PassTimer::new(&gpu)?;
        let calls = crowd.play.actors.ghost_calls.get();
        let mut total = 0;
        let mut staging = 0;
        let mut writes = 0;
        let mut uploaded = 0;
        for i in 1..=60 {
            crowd.input(i, 360, &mut ticks)?;
            gpu.upload_counts();
            let alloc = allocation_counter::measure(|| {
                crowd.play.prepare_frame(&gpu, None).unwrap();
            });
            let (n, bytes, driver) = gpu.upload_counts();
            ensure!(
                n >= 3 && bytes > 0 && driver <= alloc.count_total,
                "incomplete upload accounting"
            );
            writes += n;
            uploaded += bytes;
            staging += driver;
            total += alloc.count_total;
            crowd.draw(&gpu, &target, Some(&mut timer))?;
        }
        let draws = crowd.play.actors.ghost_calls.get() - calls;
        let stamps = timer.nanoseconds(&gpu)?;
        ensure!(stamps.len() == 60 && draws == 60, "completion");
        let owned = total - staging;
        println!(
            "steady ghosts={ghosts} frames=60 calls={draws} allocations={owned} all={total} wgpu={staging} writes={writes} bytes={uploaded} passes={} errors={}",
            stamps.len(),
            gpu.errors()
        );
        crowd.control(&gpu, &target)?;
        assert_eq!(owned, 0);
        assert_eq!(gpu.errors(), 0);
    }
    steady_flow_transitions(&gpu, &target)
}

// Exercise the first expansion of a full widget bank and full score page,
// not just a warm, already-open overlay. Count update and preparation.
fn steady_flow_transitions(gpu: &Gpu, target: &Target) -> Result<()> {
    for (name, tag) in [("surf_me", "flow"), ("bhop_lego2", "cvd")] {
        let mut p = stage(outfit("unused", name, true)?, gpu, target)?;
        feel::setup_card(&mut p)?;
        feel::frame(&mut p, tag)?;
        let bhop = p.game.mode() == carve_sim::Mode::Bhop;
        if bhop {
            assert!(p.game.widgets().0.iter().all(Option::is_some));
            assert_eq!(p.game.motion.cadence.widgets, p.game.view.widgets);
            assert!(
                p.game
                    .motion
                    .cadence
                    .widgets
                    .0
                    .into_iter()
                    .flatten()
                    .eq(1..=24)
            );
        }
        let board = p.game.test_scores.as_mut().context("missing score page")?;
        board.total = board.slots.len() as u16;
        for (i, s) in board.slots.iter_mut().enumerate() {
            *s = Some(carve_net::Standing::from_hud(
                carve_net::SessionId(i as u32 + 1),
                "Session runner".try_into()?,
                Default::default(),
                p.game.view.hud,
                Some(12 + i as u16),
            ));
        }
        let mut peak = 0;
        let mut total = 0;
        let mut staging = 0;
        let mut transitions = 0;
        let calls = p.hud.calls.get();
        let mut timer = PassTimer::new(gpu)?;
        const FRAMES: u32 = 360;
        timer.reserve(gpu, FRAMES);
        for i in 0..FRAMES {
            p.game
                .controls
                .preview_scores((20..80).contains(&(i % 120)));
            p.game.view.hud.phase = if (160..230).contains(&i) {
                Phase::Ready
            } else {
                Phase::Running
            };
            gpu.upload_counts();
            let alloc = allocation_counter::measure(|| {
                p.game.motion.authority(&p.game.view);
                p.ui.update(&p.game, Duration::from_secs_f64(1. / 360.));
                p.prepare_frame(gpu, None).unwrap();
            });
            assert_eq!(p.game.motion.cadence.hud.phase, p.game.view.hud.phase);
            let (n, bytes, driver) = gpu.upload_counts();
            ensure!(
                n >= 2 && bytes > 0 && driver <= alloc.count_total,
                "incomplete upload accounting"
            );
            total += alloc.count_total;
            staging += driver;
            if i == 0 || i == FRAMES - 1 {
                p.hud.check_flow(bhop)?;
            }
            if i % 120 == 70 {
                assert_eq!(p.ui.flow.peek(), 1.);
            }
            if i % 120 == 10 {
                assert_eq!(p.ui.flow.peek(), 0.);
            }
            let opacity = p.ui.flow.peek();
            transitions += u32::from(opacity > 0. && opacity < 1.);
            peak = peak.max(p.hud.quads());
            gpu.wait(p.submit_prepared(
                gpu,
                &target.color,
                &target.depth,
                Some(timer.stamp(gpu)),
            )?)?;
        }
        let passes = timer.nanoseconds(gpu)?;
        let calls = p.hud.calls.get() - calls;
        let owned = total - staging;
        println!(
            "steady_flow map={name} frames={FRAMES} widgets={} transitions={transitions} tab=3 peak_quads={peak} calls={calls} passes={} all={total} wgpu={staging} owned={owned} errors={}",
            if bhop { 8 } else { 0 },
            passes.len(),
            gpu.errors()
        );
        assert_eq!(owned, 0);
        assert!(transitions > 150 && peak > 512);
        assert_eq!(calls, u64::from(FRAMES));
        assert_eq!(passes.len(), FRAMES as usize);
        assert_eq!(gpu.errors(), 0);
    }
    Ok(())
}

#[test]
#[ignore = "T1, requires a physical GPU"]
fn same_frame_movement() -> Result<()> {
    let rate = std::env::var("CARVE_PACING")?.parse::<u64>()?;
    ensure!(matches!(rate, 360 | 540), "unsupported rate");
    paced(rate, 3, false, Duration::ZERO)
}

#[test]
#[ignore = "9 s at 360 Hz, requires local map and physical GPU"]
fn feel_paced_360() -> Result<()> {
    paced(360, 9, false, Duration::ZERO)
}

#[test]
#[ignore = "Wave 2.6c, surf_me, 31 live avatars and six decoded comparison tapes"]
fn comparison_pacing_360() -> Result<()> {
    paced(360, 9, true, Duration::ZERO)
}

#[test]
#[ignore = "same surf_me comparison workload with the native spin tail"]
fn comparison_hybrid_360() -> Result<()> {
    let tail = crate::play::frame_spin_tail(Duration::from_secs_f64(1. / 360.));
    paced(360, 9, true, tail)
}

/// Start at six actual simulated positions in the grid, record separate
/// shuttles using the course physics, then play the indexed tapes through
/// the ordinary ghost selectors. This is a private in-memory fixture.
fn add_comparisons(play: &mut Play) -> Result<()> {
    use carve_plugins::ghost::{Frame, Recorder};
    let physics = play.game.physics;
    let rate = physics.rate;
    let local = play.game.fixture_local()?;
    let me = local.id();
    // The short shuttle stays on the start platform. In Run, Ready correctly
    // parks every race ghost at frame zero. Practice exercises all six tape
    // decoders on each step without moving a gate or changing the map.
    local.server.command(me, "!p")?;
    let board = local.server.session(me).context("runner")?.runner.board();
    let half = rate.ticks(0.84);
    let ticks = rate.ticks(12.);
    for (i, slot) in [5, 6, 10, 15, 20, 25].into_iter().enumerate() {
        let r = &local.server.session(slot).context("grid runner")?.runner;
        let course = r.active_course().context("missing grid course")?;
        let mut p = r.player;
        let mut io = r.io.clone();
        let mut tape = Recorder::new(rate);
        ensure!(
            tape.push_view(Frame::from_player(&p, true), p.eye_height),
            "initial frame"
        );
        for t in 1..=ticks {
            let back = !((t + half / 2) / half).is_multiple_of(2);
            let cmd = UserCmd {
                forward: if back { -400. } else { 400. },
                ..p.look()
            };
            let step = local.server.arena.map.step_course(
                &physics,
                Some(&course.rules),
                &mut p,
                &mut io,
                cmd,
            );
            ensure!(
                tape.push_view(Frame::from_player(&p, step.teleported), p.eye_height),
                "capture"
            );
        }
        let db = local.server.host.storage();
        let player = db.player(&format!("Comparison {i}"))?;
        db.submit(
            carve_db::Run {
                player,
                board,
                ticks,
                rate,
                elapsed_ns: u64::from(ticks) * rate.interval().as_nanos() as u64 - i as u64,
                jumps: 0,
                sync: 0,
                strafes: 0,
                finish_speed: None,
            },
            &[],
            Some(tape.seal().context("sealed shuttle")?),
        )?;
    }
    for i in 1..=6 {
        local.server.command(me, &format!("!ghost #{i}"))?;
        let started = Instant::now();
        while local
            .server
            .session(me)
            .context("runner")?
            .runner
            .comparison_count()
            < i
        {
            local.poll_menu()?;
            ensure!(
                started.elapsed() < Duration::from_secs(3),
                "replay {i} timeout"
            );
            std::thread::yield_now();
        }
    }
    play.game.view = local.view()?;
    ensure!(
        play.game.comparisons().iter().all(Option::is_some),
        "comparison bank incomplete"
    );
    Ok(())
}

fn paced(rate: u64, seconds: u64, comparisons: bool, tail: Duration) -> Result<()> {
    println!("spin_tail_ns={}", tail.as_nanos());
    let (gpu, target) = setup()?;
    let mut crowd = Crowd::new(&gpu, &target, 31)?;
    crowd.shuttle = seconds > 3;
    if comparisons {
        add_comparisons(&mut crowd.play)?;
        crowd.ghosts += carve_net::tools::GHOSTS;
        for _ in 0..48 {
            crowd.draw(&gpu, &target, None)?;
        }
        target.save(
            &gpu,
            &capture_dir("wave2_6c/frames").join("comparisons-37.png"),
        )?;
    }
    let start_position = crowd.play.game.view.player.position;
    let before = target.pixels(&gpu)?;
    opaque_scene(&before)?;
    let calls = crowd.play.actors.ghost_calls.get();
    let mut ticks = 0;
    let count = seconds * rate;
    let mut timer = PassTimer::new(&gpu)?;
    timer.reserve(&gpu, count as u32);
    let mut hud = Vec::with_capacity(count as usize);
    let mut path = 0.;
    let mut last_position = start_position;
    let hud_calls = crowd.play.hud.calls.get();
    crowd.owned = 0;
    let mut elapsed = Vec::with_capacity(count as usize);
    // Keep CPU milestones beside the pass and matching fence. The
    // milestones split the same timed interval, never reducing its cost.
    let mut input = Vec::with_capacity(count as usize);
    let mut submit = Vec::with_capacity(count as usize);
    let mut wake = Vec::with_capacity(count as usize);
    let mix = crowd.counters()?;
    let start = Instant::now();
    for frame in 1..=count {
        let due = start + Duration::from_nanos(frame * 1_000_000_000 / rate);
        let remaining = due
            .saturating_duration_since(Instant::now())
            .saturating_sub(tail);
        if !remaining.is_zero() {
            std::thread::sleep(remaining);
        }
        if !tail.is_zero() {
            while Instant::now() < due {
                std::hint::spin_loop();
            }
        }
        let t = Instant::now();
        crowd.input(frame, rate, &mut ticks)?;
        let sampled = Instant::now();
        let submitted = crowd.draw(&gpu, &target, Some(&mut timer))?;
        elapsed.push(t.elapsed().as_nanos());
        input.push((sampled - t).as_nanos());
        submit.push((submitted - t).as_nanos());
        hud.push(crowd.play.hud.prepare_ns);
        let position = crowd.play.game.view.player.position;
        path += last_position.distance(position);
        last_position = position;
        wake.push(t.saturating_duration_since(due).as_nanos());
    }
    let stop = crowd.counters()?;
    let samples = stop[0] - mix[0];
    let sounding = stop[1] - mix[1];
    let stamps = timer.nanoseconds(&gpu)?;
    let after = target.pixels(&gpu)?;
    opaque_scene(&after)?;
    let moved = start_position.distance(crowd.play.game.view.player.position);
    ensure!(
        before != after && moved > 10. && stamps.len() == elapsed.len(),
        "stale frame or no movement"
    );
    let calls = crowd.play.actors.ghost_calls.get() - calls;
    let owned = crowd.owned;
    let hud_calls = crowd.play.hud.calls.get() - hud_calls;
    ensure!(
        calls == count as usize
            && hud_calls == count
            && samples > 2 * 48000 * (seconds as u32 - 1)
            && sounding > 0,
        "missing draws or audio"
    );
    let dropped = crowd.play.hud.dropped();
    ensure!(dropped == 0, "dropped {dropped} primitives");
    crowd.control(&gpu, &target)?;
    println!("hud_dropped_quads={dropped}");
    println!(
        "motion rate={rate} frames={count} steps={ticks} calls={calls} instances={} world={} total={} samples={samples} sounding={sounding} opens={} moved={moved} validation={}",
        crowd.ghosts,
        crowd.play.world.plan.draws.len(),
        crowd.play.ui.draws,
        crowd.play.game.device_opens(),
        gpu.errors()
    );
    println!(
        "work hud_draws={hud_calls} path={path} owned={owned} tickrate={} hz_audio=48000",
        crowd.play.game.physics.rate.label()
    );
    println!("input_ns={input:?}");
    println!("submit_ns={submit:?}");
    println!("hud_ns={hud:?}");
    println!("fence_ns={elapsed:?}");
    println!("pass_ns={stamps:?}");
    println!("wake_ns={wake:?}");
    ensure!(
        owned == 0 && gpu.errors() == 0,
        "steady frame allocation or validation failure"
    );
    if comparisons {
        let work = elapsed
            .iter()
            .filter(|&&e| e * u128::from(rate) > 1_000_000_000)
            .count();
        let misses = elapsed
            .iter()
            .zip(&wake)
            .filter(|(e, w)| (**e + **w) * u128::from(rate) > 1_000_000_000)
            .count();
        let local = crowd.play.game.fixture_local()?;
        let r = &local.server.session(local.id()).context("runner")?.runner;
        let cursor = r.comparison(0).context("missing comparison")?.tick();
        ensure!(
            cursor == ticks,
            "comparison clock stalled at {cursor}/{ticks}"
        );
        println!(
            "comparison_peers=31 tapes=6 mode=practice cursor={cursor} deadline_work_misses={work} deadline_misses={misses}/{count}"
        );
        ensure!(
            (0..6).all(|i| r.comparison(i).is_some_and(|b| b.tick() == cursor)),
            "out of sync"
        );
        ensure!(
            work == 0 && misses == 0,
            "360 Hz deadline including scheduler wake"
        );
    }
    if seconds == 9 {
        let misses = elapsed.iter().filter(|&&n| n > 2_778_000).count();
        hud.sort_unstable();
        elapsed.sort_unstable();
        let p99 = hud[(99 * hud.len()).div_ceil(100) - 1];
        let p999 = elapsed[(999 * elapsed.len()).div_ceil(1000) - 1];
        println!("budget hud_p99_ns={p99} fence_p999_ns={p999} misses={misses}/{count}");
        ensure!(
            p99 <= 150_000 && p999 <= 2_778_000 && misses as u64 * 1000 <= count,
            "360 Hz deadline"
        );
    }
    Ok(())
}

/// Fixed-camera stress test, independent of the movement pacing workload.
#[test]
#[ignore = "requires a local BSP, CARVE_CAMERA and timestamp queries"]
fn fixed_camera_overdraw() -> Result<()> {
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let target = Target::new(&gpu, 1920, 1080)?;
    let name = std::env::var("CARVE_MAP")?;
    let mut play = stage(outfit("stress", &name, true)?, &gpu, &target)?;
    println!(
        "adapter={} map={name} 1920x1080 tickrate={}",
        gpu.adapter.get_info().name,
        play.game.physics.rate.label()
    );
    const FRAMES: u32 = 720;
    for view in std::env::var("CARVE_CAMERA")?.split(';') {
        let coords = view
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<f32>, _>>()?;
        play.eye = Some(coords.try_into().ok().context("expected x y z pitch yaw")?);
        for _ in 0..48 {
            gpu.wait(play.frame(&gpu, &target.color, &target.depth)?)?;
        }
        let mut timer = PassTimer::new(&gpu)?;
        timer.reserve(&gpu, FRAMES);
        let mut elapsed = Vec::with_capacity(FRAMES as usize);
        let mut owned = 0;
        let start = Instant::now();
        for _ in 0..FRAMES {
            let frame = Instant::now();
            gpu.upload_counts();
            let mut prepared = Ok(());
            let alloc = allocation_counter::measure(|| prepared = play.prepare_frame(&gpu, None));
            prepared?;
            owned += alloc.count_total - gpu.upload_counts().2;
            gpu.wait(play.submit_prepared(
                &gpu,
                &target.color,
                &target.depth,
                Some(timer.stamp(&gpu)),
            )?)?;
            elapsed.push(frame.elapsed().as_nanos());
        }
        let fps = f64::from(FRAMES) / start.elapsed().as_secs_f64();
        let stamps = timer.nanoseconds(&gpu)?;
        let plan = &play.world.plan;
        let mut draws = 0;
        let mut tris = 0;
        for d in &plan.draws {
            if d.batch.pass >= crate::scene::Pass::Blend {
                draws += 1;
                tris += d.indices.len() / 3;
            }
        }
        println!(
            "view={view} cluster={} draws={} blend={draws} blend_tris={tris} fps={fps:.2} owned={owned} validation={}",
            plan.cluster(),
            play.ui.draws,
            gpu.errors()
        );
        println!("fence_ns={elapsed:?}");
        println!("pass_ns={stamps:?}");
        ensure!(
            owned == 0 && gpu.errors() == 0 && stamps.len() == FRAMES as usize,
            "invalid stress samples"
        );
    }
    Ok(())
}
