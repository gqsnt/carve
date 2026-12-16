//! Same-frame qualification. Inputs begin before simulation, the matching
//! fence closes each sample, and the query resolve follows the entire run.
use super::*;
use crate::{audio::Audio, render::opaque_scene, volume::Volume};

struct Race {
    play: Play,
    ghosts: usize,
    base: u32,
}
impl Race {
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
        let mut race = Self { play, ghosts, base };
        for _ in 0..48 {
            race.draw(gpu, target, None)?;
        }
        Ok(race)
    }

    fn draw(&mut self, gpu: &Gpu, target: &Target, timer: Option<&mut PassTimer>) -> Result<()> {
        let p = &mut self.play;
        let calls = p.actors.ghost_calls.get();
        let id = p.draw_with_timer(gpu, &target.color, &target.depth, None, timer)?;
        gpu.wait(id)?;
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
        Ok(())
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
            let cmd = p.game.controls.sample(false, sim);
            movement(p, cmd.yaw, self.base + *ticks)?;
        }
        let [pitch, yaw] = p.game.controls.look();
        let eye = p.eye.as_mut().context("lost race camera")?;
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
        let id =
            self.play
                .draw_with_timer(gpu, &target.color, &target.depth, None, Some(&mut timer))?;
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
        let mut race = Race::new(&gpu, &target, ghosts)?;
        let mut ticks = 0;
        let mut timer = PassTimer::new(&gpu)?;
        let calls = race.play.actors.ghost_calls.get();
        let mut total = 0;
        let mut staging = 0;
        let mut writes = 0;
        let mut uploaded = 0;
        for i in 1..=60 {
            race.input(i, 360, &mut ticks)?;
            gpu.upload_counts();
            let alloc = allocation_counter::measure(|| {
                race.play.prepare_frame(&gpu, None).unwrap();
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
            race.draw(&gpu, &target, Some(&mut timer))?;
        }
        let draws = race.play.actors.ghost_calls.get() - calls;
        let stamps = timer.nanoseconds(&gpu)?;
        ensure!(stamps.len() == 60 && draws == 60, "completion");
        let owned = total - staging;
        println!(
            "steady ghosts={ghosts} frames=60 calls={draws} allocations={owned} all={total} wgpu={staging} writes={writes} bytes={uploaded} passes={} errors={}",
            stamps.len(),
            gpu.errors()
        );
        race.control(&gpu, &target)?;
        assert_eq!(owned, 0);
    }
    Ok(())
}

#[test]
#[ignore = "T1, requires a physical GPU"]
fn same_frame_movement() -> Result<()> {
    let (gpu, target) = setup()?;
    let rate = std::env::var("CARVE_PACING")?.parse::<u64>()?;
    ensure!(matches!(rate, 360 | 540), "unsupported rate");
    let mut race = Race::new(&gpu, &target, 31)?;
    let start_position = race.play.game.view.player.position;
    let before = target.pixels(&gpu)?;
    opaque_scene(&before)?;
    let calls = race.play.actors.ghost_calls.get();
    let mut ticks = 0;
    // Three seconds of continuous, fully populated race grid. Farther
    // down the course a runner turns behind the camera and gets culled.
    let count = 3 * rate;
    let mut timer = PassTimer::new(&gpu)?;
    let mut elapsed = Vec::with_capacity(count as usize);
    let mut wake = Vec::with_capacity(count as usize);
    let mix = race.counters()?;
    let start = Instant::now();
    for frame in 1..=count {
        let due = start + Duration::from_nanos(frame * 1_000_000_000 / rate);
        let remaining = due.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            std::thread::sleep(remaining);
        }
        let t = Instant::now();
        race.input(frame, rate, &mut ticks)?;
        race.draw(&gpu, &target, Some(&mut timer))?;
        elapsed.push(t.elapsed().as_nanos());
        wake.push(t.saturating_duration_since(due).as_nanos());
    }
    let stop = race.counters()?;
    let samples = stop[0] - mix[0];
    let sounding = stop[1] - mix[1];
    let stamps = timer.nanoseconds(&gpu)?;
    let after = target.pixels(&gpu)?;
    opaque_scene(&after)?;
    let moved = start_position.distance(race.play.game.view.player.position);
    ensure!(
        before != after && moved > 10. && stamps.len() == elapsed.len(),
        "stale frame or no movement"
    );
    let calls = race.play.actors.ghost_calls.get() - calls;
    race.control(&gpu, &target)?;
    println!(
        "motion rate={rate} frames={count} steps={ticks} calls={calls} instances=31 world={} total={} samples={samples} sounding={sounding} opens={} moved={moved} validation={}",
        race.play.world.plan.draws.len(),
        race.play.ui.draws,
        race.play.game.device_opens(),
        gpu.errors()
    );
    println!("fence_ns={elapsed:?}");
    println!("pass_ns={stamps:?}");
    println!("wake_ns={wake:?}");
    Ok(())
}
