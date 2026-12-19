//! Linux qualification only. Exercise a real server, independent sessions,
//! signed grants, two preloaded maps, mixer devices and Wayland swapchains.
//! Share a Vulkan device, never a renderer, scene, cursor or connection.
use super::*;
use crate::render::PassTimer;
use crate::{audio::Audio, volume::Volume};
use anyhow::bail;
use carve_net::{
    SessionId,
    world::{Phase, Prepared},
};
use carve_server::{ServerConfig, ServerRuntime};
use std::{
    collections::{HashSet, VecDeque},
    io::ErrorKind,
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use wgpu::{CurrentSurfaceTexture, Instance, PresentMode, Surface, TextureView};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    platform::wayland::EventLoopBuilderExtWayland,
    window::{Window, WindowId},
};

const SIZE: [u32; 2] = [720, 405];
const DELAY: Duration = Duration::from_millis(25);
const TIMEOUT: Duration = Duration::from_secs(85);
const SRC: &str = "bhop_eazy_v2";
const DST: &str = "bhop_strvfe02";

/// One private two-way pipe per runner. Both login and every gameplay
/// exchange use the same path. Slotless content preflight stays separate.
fn relay(hub: SocketAddr, sockets: &[UdpSocket], stop: &AtomicBool) -> Result<()> {
    let mut pending = VecDeque::new();
    let mut addresses = vec![None; sockets.len()];
    let mut data = [0; 2048];
    let mut min = [Duration::MAX; 2];
    let mut counts = [0u64; 2];
    while !stop.load(Ordering::Acquire) {
        for (i, s) in sockets.iter().enumerate() {
            loop {
                let (n, from) = match s.recv_from(&mut data) {
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    r => r?,
                };
                let (to, dir) = if from == hub {
                    (addresses[i].context("missing client")?, 1usize)
                } else {
                    ensure!(
                        from.ip().is_loopback() && *addresses[i].get_or_insert(from) == from,
                        "transport changed during rotation"
                    );
                    (hub, 0)
                };
                pending.push_back((Instant::now(), i, dir, to, Box::<[u8]>::from(&data[..n])));
                ensure!(pending.len() < 65_536, "delay queue saturated");
            }
        }
        while pending
            .front()
            .is_some_and(|(start, ..)| start.elapsed() >= DELAY)
        {
            let (time, i, dir, to, packet) = pending.pop_front().context("missing packet")?;
            min[dir] = min[dir].min(time.elapsed());
            counts[dir] += 1;
            ensure!(
                sockets[i].send_to(&packet, to)? == packet.len(),
                "short relay send"
            );
        }
        thread::sleep(Duration::from_micros(100));
    }
    ensure!(
        addresses.iter().all(Option::is_some)
            && min.iter().all(|d| *d >= DELAY && *d != Duration::MAX),
        "missing link"
    );
    println!(
        "relay links={} up={} down={} min_up_us={} min_down_us={}",
        sockets.len(),
        counts[0],
        counts[1],
        min[0].as_micros(),
        min[1].as_micros()
    );
    Ok(())
}

struct Screen {
    _window: Arc<Window>,
    surface: Surface<'static>,
    depth: TextureView,
}
impl Screen {
    fn new(el: &ActiveEventLoop, instance: &Instance, gpu: &Gpu) -> Result<Self> {
        let [w, h] = SIZE;
        let window = Arc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title("Carve handoff")
                    .with_inner_size(PhysicalSize::new(w, h)),
            )?,
        );
        let surface = instance.create_surface(Arc::clone(&window))?;
        let mut cfg = surface
            .get_default_config(&gpu.adapter, w, h)
            .context("Wayland surface")?;
        let caps = surface.get_capabilities(&gpu.adapter);
        cfg.format = TextureFormat::Bgra8UnormSrgb;
        ensure!(caps.formats.contains(&cfg.format), "sRGB required");
        cfg.desired_maximum_frame_latency = 1;
        cfg.present_mode = if caps.present_modes.contains(&PresentMode::Mailbox) {
            PresentMode::Mailbox
        } else {
            PresentMode::Fifo
        };
        surface.configure(&gpu.device, &cfg);
        gpu.check()?;
        Ok(Self {
            _window: window,
            surface,
            depth: gpu.depth(w, h),
        })
    }
    fn present(
        &self,
        gpu: &Gpu,
        p: &mut Play,
        timer: Option<&mut PassTimer>,
        hold: Duration,
    ) -> Result<Duration> {
        let frame = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) | CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => bail!("no presentable surface"),
        };
        let view = frame.texture.create_view(&Default::default());
        let id =
            p.draw_with_timestamps(gpu, &view, &self.depth, None, timer.map(|t| t.stamp(gpu)))?;
        let fence = Instant::now();
        if !hold.is_zero() {
            thread::sleep(hold);
        }
        gpu.present(frame)?;
        gpu.wait(id)?;
        p.presented(Duration::ZERO);
        ensure!(
            p.committed.is_none() && p.hud.visible() && !p.world.plan.draws.is_empty(),
            "no destination"
        );
        Ok(fence.elapsed())
    }
}

struct Runner {
    id: SessionId,
    audio: thread::ThreadId,
    play: Box<Play>,
    scene: Option<Box<PreparedScene>>,
    updated: Instant,
    commit: Option<Instant>,
    presented: Option<Instant>,
}
impl Runner {
    fn poll(&mut self) -> Result<()> {
        let now = Instant::now();
        if self.commit.is_none() {
            self.play.advance(now - self.updated, false)?;
        }
        self.updated = now;
        Ok(())
    }
}

fn options(root: &Path, hub: SocketAddr, name: &str) -> Result<Options> {
    let mut o = Options::parse(vec![
        "--no-config".into(),
        "--no-cfg".into(),
        "--no-cache".into(),
        "--no-game".into(),
        "--no-props".into(),
        "--connect".into(),
        hub.to_string().into(),
    ])?
    .context("options")?;
    let map = root.join("maps").join(name);
    o.path = Some(map.with_extension("bsp"));
    o.simulation = Some(map.with_extension("cvmap-sim"));
    o.visual = Some(map.with_extension("cvmap-vis"));
    o.size = SIZE;
    Ok(o)
}

// All clients share one loopback address. Space preflights and joins within
// the Hub's 8/s admission budget, servicing earlier sessions meanwhile.
// The measured Commit-to-present batch still starts with every scene ready.
fn load<T: Send>(
    n: usize,
    idle: Duration,
    mut task: impl FnMut(usize) -> Result<T> + Send,
    mut service: impl FnMut(&mut [T]) -> Result<()>,
) -> Result<Vec<T>> {
    let start = Instant::now();
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        scope.spawn(move || {
            for i in 0..n {
                let started = Instant::now();
                if tx.send(task(i)).is_err() {
                    break;
                }
                if i + 1 < n {
                    thread::sleep(Duration::from_millis(130).saturating_sub(started.elapsed()));
                }
            }
        });
        let mut rows = Vec::with_capacity(n);
        while rows.len() < n {
            match rx.recv_timeout(idle) {
                Ok(row) => rows.push(row?),
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("load worker stopped"),
                _ => (),
            }
            service(&mut rows)?;
            ensure!(start.elapsed() < TIMEOUT, "preload timed out");
        }
        Ok(rows)
    })
}

fn rotate(
    gpu: &Gpu,
    screens: &[Screen],
    root: &Path,
    hub: SocketAddr,
    links: &[SocketAddr],
    command: &mpsc::Sender<String>,
    hold: Duration,
) -> Result<Vec<Runner>> {
    let n = links.len();
    let format = TextureFormat::Bgra8UnormSrgb;
    let mut source = options(root, hub, SRC)?;
    source.capture.benchmark = 1; // redirect only audio output to the real null device
    let staged = load(
        n,
        Duration::from_millis(1),
        |i| {
            let mut o = source.clone();
            o.name = format!("Pilot{i:03}");
            let (initial, sound) = InitialScene::with_soundscape(&o)?;
            let scene = PreparedScene::upload(&o, gpu, format, SIZE, initial, || true)?;
            Ok((o, scene, sound))
        },
        |_| Ok(()),
    )?;
    gpu.drain()?;
    println!("source scenes={n}");
    let mut jobs = staged.into_iter();
    let mut runners = load(
        n,
        Duration::from_millis(1),
        |i| {
            let (mut o, scene, sound) = jobs.next().context("missing source")?;
            o.connect = Some(links[i]);
            let mut play = Box::new(scene.join(&o, || true)?);
            play.game.sound = Some(Box::new(
                Audio::with_sink(sound, play.game.physics.rate, Volume::default(), true)
                    .context("audio worker")?,
            ));
            play.game.bind_audio();
            let id = play
                .game
                .resume()
                .and_then(|r| r.session_id())
                .context("unsigned session")?;
            Ok(Runner {
                id,
                audio: play
                    .game
                    .sound
                    .as_ref()
                    .and_then(|a| a.device_thread())
                    .context("audio thread")?,
                play,
                scene: None,
                updated: Instant::now(),
                commit: None,
                presented: None,
            })
        },
        |connected| connected.iter_mut().try_for_each(Runner::poll),
    )?;
    ensure!(
        runners.iter().map(|r| r.id.0).collect::<HashSet<_>>().len() == n,
        "duplicate session"
    );
    for (r, screen) in runners.iter_mut().zip(screens) {
        r.poll()?;
        screen.present(gpu, &mut r.play, None, Duration::ZERO)?;
    }
    println!("source presented={n}");
    command.send(format!("changelevel {DST}"))?;
    let start = Instant::now();
    loop {
        for r in &mut runners {
            r.poll()?;
        }
        if runners.iter().all(|r| {
            r.play
                .game
                .transition()
                .is_some_and(|o| o.phase == Phase::Prepare && o.info.map.as_str() == DST)
        }) {
            break;
        }
        ensure!(start.elapsed() < TIMEOUT, "missing Prepare");
        thread::sleep(Duration::from_millis(1));
    }
    let routes: Vec<_> = runners
        .iter()
        .map(|r| {
            let g = &r.play.game;
            Some(g.resume()?.preflight(g.transition()?))
        })
        .collect();
    let dest = options(root, hub, DST)?;
    let mut during_prepare = 0;
    let scenes = load(
        n,
        Duration::ZERO, // present waits for each GPU fence
        |i| {
            let mut o = dest.clone();
            o.name = format!("Pilot{i:03}");
            Ok(Box::new(PreparedScene::load(
                &o,
                gpu,
                format,
                SIZE,
                routes[i].as_ref(),
                || true,
            )?))
        },
        |_| {
            runners.iter_mut().try_for_each(Runner::poll)?;
            // The window continues presenting the source while its loader
            // works. Exercise each surface in turn on the shared device.
            let i = during_prepare % n;
            screens[i].present(gpu, &mut runners[i].play, None, Duration::ZERO)?;
            during_prepare += 1;
            Ok(())
        },
    )?;
    ensure!(during_prepare >= n, "source presentation stalled");
    println!("source frames during Prepare={during_prepare}");
    gpu.drain()?;
    for (r, scene) in runners.iter_mut().zip(scenes) {
        ensure!(r.play.game.device_opens() == 1, "missing device");
        let o = r.play.game.transition().context("Prepare withdrawn")?;
        ensure!(
            o.phase == Phase::Prepare && o.info.map.as_str() == DST,
            "wrong preparation"
        );
        r.scene = Some(scene);
        r.play.game.prepared(Prepared {
            destination: o.destination,
            ready: true,
        })?;
    }
    let mem = std::fs::read_to_string("/proc/self/smaps_rollup")?;
    let status = std::fs::read_to_string("/proc/self/status")?;
    for line in mem.lines().chain(status.lines()).filter(|s| {
        ["Pss:", "VmHWM:", "Threads:"]
            .iter()
            .any(|k| s.starts_with(k))
    }) {
        println!("preloaded {line}");
    }
    println!("prepared={n} elapsed_ms={}", start.elapsed().as_millis());
    let mut timer = PassTimer::new(gpu)?;
    let mut first = None;
    let mut committed = 0usize;
    let mut presented = 0usize;
    let mut at_present = Duration::ZERO;
    while presented < n {
        for r in &mut runners {
            r.poll()?;
            if r.commit.is_none()
                && r.play
                    .game
                    .transition()
                    .is_some_and(|o| o.phase == Phase::Commit)
            {
                let now = Instant::now();
                first.get_or_insert(now);
                r.commit = Some(now);
                committed += 1;
            }
        }
        for r in &mut runners {
            if let Some(t) = r.commit
                && let Some(scene) = r.scene.as_ref()
            {
                let offer = r.play.game.transition().context("lost Commit")?;
                if scene.poll_commit(&mut r.play.game, offer)? {
                    let scene = r.scene.take().context("duplicate transfer")?;
                    scene.activate(&mut r.play, &dest, t)?;
                }
            }
        }
        for (r, screen) in runners.iter_mut().zip(screens) {
            if r.scene.is_some() || r.presented.is_some() {
                continue;
            }
            let delay = if presented == 0 { hold } else { Duration::ZERO };
            let spent = screen.present(gpu, &mut r.play, Some(&mut timer), delay)?;
            if presented == 0 {
                at_present = spent;
            }
            r.presented = Some(Instant::now());
            presented += 1;
        }
        ensure!(start.elapsed() < TIMEOUT, "presentation timeout");
        if presented < n {
            thread::sleep(Duration::from_micros(250));
        }
    }
    let first = first.context("no commits")?;
    let mut latencies = vec![];
    let mut batch = vec![];
    let mut skew = Duration::ZERO;
    for r in &runners {
        let commit = r.commit.context("Commit missing")?;
        let shown = r.presented.context("presentation missing")?;
        ensure!(
            r.play.game.resume().and_then(|g| g.session_id()) == Some(r.id)
                && r.play.game.device_opens() == 1
                && r.play.game.sound.as_ref().and_then(|a| a.device_thread()) == Some(r.audio)
                && r.play.game.arena.name == DST,
            "session, audio or scene changed"
        );
        latencies.push((shown - commit).as_micros());
        batch.push((shown - first).as_micros());
        skew = skew.max(commit - first);
    }
    let stamps = timer.nanoseconds(gpu)?;
    ensure!(
        stamps.len() == n && committed == n && at_present >= hold,
        "timing incomplete"
    );
    println!(
        "hop prepared={n} committed={committed} presented={presented} devices={n} sessions={n} skew_us={} injected_us={} before_present_us={} errors={}",
        skew.as_micros(),
        hold.as_micros(),
        at_present.as_micros(),
        gpu.errors()
    );
    println!("elapsed_us={latencies:?}");
    println!("batch_us={batch:?}");
    println!("pass_ns={stamps:?}");
    Ok(runners)
}

fn trial(el: &ActiveEventLoop) -> Result<()> {
    let count = std::env::var("CARVE_PLAYERS")?.parse::<usize>()?;
    ensure!((1..=150).contains(&count), "bad test size");
    let hold = Duration::from_millis(std::env::var("CARVE_PRESENT_DELAY_MS")?.parse()?);
    let root = PathBuf::from(std::env::var("CARVE_TRIAL")?);
    let instance = Instance::default();
    let gpu = Gpu::new(&instance, None, true)?;
    let screens = (0..count)
        .map(|_| Screen::new(el, &instance, &gpu))
        .collect::<Result<Vec<_>>>()?;
    let adapter = gpu.adapter.get_info();
    println!(
        "windows={count} {} {:?} 720x405",
        adapter.name, adapter.backend
    );
    let rotation = ServerConfig::read(&root.join("server.toml"))?.prepare(Some(SRC), None)?;
    let mut hub = ServerRuntime::bind(rotation)?;
    let addr = hub.local_addr()?;
    ensure!(addr.ip().is_loopback(), "local only");
    let sockets = (0..count)
        .map(|_| {
            let sock = UdpSocket::bind("127.0.0.1:0")?;
            sock.set_nonblocking(true)?;
            Ok(sock)
        })
        .collect::<Result<Vec<_>>>()?;
    let links = sockets
        .iter()
        .map(|s| s.local_addr())
        .collect::<std::io::Result<Vec<_>>>()?;
    let (tx, rx) = mpsc::channel();
    let stop = AtomicBool::new(false);
    let population = thread::scope(|s| -> Result<usize> {
        let server = &mut hub;
        let worker = s.spawn(move || server.serve(Some(Duration::from_secs(170)), Some(rx)));
        let bridge = s.spawn(|| relay(addr, &sockets, &stop));
        // Check the live Hub after presentation, while the sessions are
        // still connected. Always stop both threads, even if the query fails.
        let result = rotate(&gpu, &screens, &root, addr, &links, &tx, hold).and_then(|runners| {
            let reply = carve_net::query(addr, Duration::from_secs(2))?;
            Ok((runners, usize::from(reply.info.players)))
        });
        stop.store(true, Ordering::Release);
        let _ = tx.send("quit".into());
        worker.join().map_err(|_| anyhow::anyhow!("Hub failed"))??;
        let stats = bridge.join().map_err(|_| anyhow::anyhow!("relay failed"))?;
        let (_active, population) = result?;
        stats?;
        Ok(population)
    })?;
    let t = hub.traffic();
    println!(
        "transfer traffic={t:?} population={population} after_quit={}",
        hub.population()
    );
    ensure!(
        t.joined == count as u64
            && t.transfers == t.joined
            && t.declined == 0
            && population == count
            && hub.population() == 0
            && t.send_errors == 0
            && t.plugin_errors == 0
            && t.io_overflows == 0,
        "reconnect, incomplete transfer or server error"
    );
    Ok(())
}

#[derive(Default)]
struct App(Option<Result<()>>);
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.0 = Some(trial(el));
        el.exit();
    }
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

#[test]
#[ignore = "T1, run via the private Wayland monitor in tools/qualify"]
fn prepared_hub_present() -> Result<()> {
    ensure!(
        std::env::var("WAYLAND_DISPLAY")? == "carve-test",
        "requires private monitor"
    );
    let mut app = App::default();
    let mut builder = EventLoop::builder();
    builder.with_wayland().with_any_thread(true);
    builder.build()?.run_app(&mut app)?;
    app.0.context("private display unavailable")?
}
