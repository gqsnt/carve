//! Single-window runner. CPU wakeups follow the earlier of the next fixed
//! tick or presentation deadline. Device input can wake either one early.
mod display;
mod input;
mod instance;
mod loads;

use anyhow::{Context, Result};
use carve_client::{
    interface::{ClientModal, Intent, ModalInput},
    loading::{LoadFailure, LoadProgress, LoadScope},
    lobby::{Confirm, Lobby, SystemDialog},
    options::{Options, Page},
    play::{InitialScene, Play, Transfer},
    render::{Gpu, hud::Hud},
};
use display::Display;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop},
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::WindowId,
};

fn map_mismatch(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<carve_net::NetError>(),
        Some(carve_net::NetError::Rejected {
            reason: carve_net::RejectReason::MapMismatch,
            ..
        })
    )
}

fn interrupted(error: &anyhow::Error) -> bool {
    use carve_net::NetError;
    use std::io::ErrorKind;
    let io = match error.downcast_ref::<NetError>() {
        Some(NetError::TimedOut) => return true,
        Some(NetError::Io(e)) => Some(e),
        Some(_) => None,
        None => error.downcast_ref::<std::io::Error>(),
    };
    io.is_some_and(|e| {
        matches!(
            e.kind(),
            ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused | ErrorKind::TimedOut
        )
    })
}

// Both the live game and a destination Commit use these two non-exit
// routes. A refusal is final even when the previous session has a lease.
#[derive(Debug, PartialEq, Eq)]
enum Recovery {
    Resume,
    Menu(LoadFailure),
}

fn recovery(error: &anyhow::Error, has_lease: bool) -> Recovery {
    if has_lease && interrupted(error) {
        Recovery::Resume
    } else {
        Recovery::Menu(LoadFailure::classify(error))
    }
}

pub fn run(options: Options) -> Result<()> {
    let instance = if let Some(path) = options.profile.path.as_deref() {
        let Some(primary) = instance::Instance::open(path, options.link)? else {
            println!("Sent to existing Carve window");
            return Ok(());
        };
        Some(primary)
    } else {
        None
    };
    let events = EventLoop::new()?;
    let mut app = App {
        instance,
        options,
        session: None,
        error: None,
    };
    events.run_app(&mut app)?;
    if let Some(e) = app.error {
        return Err(e);
    }
    Ok(())
}

struct App {
    instance: Option<instance::Instance>,
    options: Options,
    session: Option<Session>,
    error: Option<anyhow::Error>,
}
// On Wayland a keyboard focus can precede pointer focus. The same
// dispatch that first enters the surface contains the desktop movement
// which caused entry, before the compositor acknowledges the lock.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pointer {
    Native,
    Outside,
    Entering,
    Inside,
}

enum Screen {
    Menu(Box<Hud>),
    Game(Box<Play>),
}
impl Screen {
    /// The screen carries GPU resources. Move input ownership exactly once
    /// when the surface changes, including Game → Game and a Hub Leave.
    fn replace(&mut self, mut next: Self, lobby: &mut Lobby) -> Self {
        lobby.release();
        lobby.invalidate_geometry();
        if let Self::Game(previous) = self {
            lobby.detach_console(&mut previous.ui);
        }
        next.attach(lobby);
        std::mem::replace(self, next)
    }
    fn attach(&mut self, lobby: &mut Lobby) {
        if let Self::Game(play) = self {
            lobby.attach_console(&mut play.ui);
        }
    }

    fn modal(&self) -> ClientModal {
        match self {
            Self::Menu(_) => ClientModal::Lobby,
            Self::Game(play) => play.game.controls.modal(),
        }
    }
    fn resize(&mut self, gpu: &Gpu, size: [u32; 2]) -> Result<()> {
        match self {
            Self::Menu(hud) => hud.resize(gpu, size),
            Self::Game(play) => play.resize(gpu, size),
        }
    }
    fn menu(d: &Display) -> Result<Self> {
        Ok(Self::Menu(Box::new(Hud::menu(
            &d.gpu,
            d.format(),
            d.size(),
        )?)))
    }
}
#[derive(Clone)]
enum Entry {
    Lobby,
    World(Option<Box<carve_net::auth::Resume>>),
}
enum Loaded {
    Visitor(std::net::SocketAddr, Box<carve_net::Remote>),
    World(Box<Play>),
}
enum RetryIntent {
    Cold {
        label: String,
        entry: Entry,
        address: Option<std::net::SocketAddr>,
        link: Option<carve_client::link::Link>,
        commands: Vec<carve_net::Text>,
    },
    Transfer(loads::Retry),
}

struct Loading {
    progress: Arc<LoadProgress>,
    thread: JoinHandle<Result<Loaded>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

struct Session {
    poll_instance: Instant,
    display: Display,
    screen: Screen,
    lobby: Lobby,
    worker: Option<Loading>,
    retry: Option<RetryIntent>,
    requested_room: Option<loads::RoomRequest>,
    requested_watch: Option<loads::WatchRequest>,
    cancel_until: Option<Instant>,
    queued_load: Option<Box<(Options, Entry)>>,
    visitor: Option<Box<carve_net::Remote>>,
    transfer: Transfer,
    dirty: bool,
    ctrl: bool,
    cursor_pos: Option<winit::dpi::PhysicalPosition<f64>>,
    focused: bool,
    input_mode: ModalInput,
    cursor_hidden: bool,
    pointer: Pointer,
    link_attempt: Option<carve_client::interface::ActionEpoch>,
    occluded: bool,
    last_tick: Instant,
    last_frame: Instant,
    next_frame: Instant,
    frame_period: Duration,
    requested: bool,
    rendered: usize,
    first_present: Option<Instant>,
}

// Carry a late wakeup to the next deadline, without trying to replay
// missed frames after OS stalls or while a monitor is asleep.
fn next_frame(prev: Instant, started: Instant, period: Duration) -> Instant {
    if period.is_zero() {
        return started;
    }
    let next = prev + period;
    if started >= next || started < prev {
        started + period
    } else {
        next
    }
}

fn frame_period(fps: u32) -> Duration {
    if fps == 0 {
        Duration::ZERO
    } else {
        Duration::from_secs_f64(1. / fps as f64)
    }
}

/// Software Vulkan drivers may compile specializations only on first draw.
/// Do that work on a small target while still loading, before capturing the
/// pointer or advancing input. Account for the entire wait in "ready".
fn prepare_cpu_renderer(play: &mut Play, gpu: &Gpu, format: wgpu::TextureFormat) -> Result<()> {
    if gpu.adapter.get_info().device_type != wgpu::DeviceType::Cpu {
        return Ok(());
    }
    let start = Instant::now();
    let size = wgpu::Extent3d {
        width: 64,
        height: 36,
        depth_or_array_layers: 1,
    };
    let color = gpu
        .texture(
            "Initial pipeline draw",
            size,
            1,
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
    let depth = gpu.depth(size.width, size.height);
    play.warm_frame(gpu, &color, &depth)?;
    gpu.drain()?;
    println!(
        "Software renderer first draw  {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    Ok(())
}

impl Session {
    fn transfer(&mut self) -> Result<()> {
        if self.visitor.is_some() {
            if let Some(mut play) = self.transfer.poll_lobby(
                &mut self.visitor,
                &mut self.lobby,
                &self.display.gpu,
                self.display.format(),
                self.display.size(),
            )? {
                prepare_cpu_renderer(&mut play, &self.display.gpu, self.display.format())?;
                self.activate(play)?;
            }
            return Ok(());
        }
        let Screen::Game(old) = &mut self.screen else {
            return Ok(());
        };
        if !self.transfer.poll(
            old,
            &self.lobby.options,
            &self.display.gpu,
            self.display.format(),
        )? {
            return Ok(());
        }
        // PreparedScene::activate already reconciled the destination
        // stance, modal and physical score keys against the new baseline.
        self.lobby.set_dialog(None);
        self.retry = None;
        self.requested_room = None;
        self.requested_watch = None;
        self.cancel_until = None;
        self.lobby.browse = Default::default();
        if old.size != self.display.size() {
            old.resize(&self.display.gpu, self.display.size())?;
        }
        self.display
            .window
            .set_title(&format!("Carve  ·  {}", old.game.arena.name));
        if let Some(address) = self.lobby.options.connect {
            self.lobby.options.select_remote(address);
        }
        self.last_tick = Instant::now();
        self.last_frame = self.last_tick;
        self.next_frame = self.last_tick;
        self.dirty = true;
        Ok(())
    }

    fn new(el: &ActiveEventLoop, o: &Options) -> Result<Self> {
        let start = Instant::now();
        let (display, initial) = InitialScene::alongside(o, || Display::new(el, o))?;
        el.listen_device_events(DeviceEvents::WhenFocused);
        let mut lobby = Lobby::new(o.clone());
        lobby.options.profile.background()?;
        let mut screen = if o.path.is_some() && o.connect.is_none() {
            let mut play = Box::new(Play::initial(
                o,
                &display.gpu,
                display.format(),
                display.size(),
                initial,
            )?);
            prepare_cpu_renderer(&mut play, &display.gpu, display.format())?;
            display
                .window
                .set_title(&format!("Carve  ·  {}", play.game.arena.name));
            lobby.options.commands.clear();
            Screen::Game(play)
        } else {
            Screen::menu(&display)?
        };
        screen.attach(&mut lobby);
        let now = Instant::now();
        let pointer = if display
            .window
            .window_handle()
            .is_ok_and(|handle| matches!(handle.as_raw(), RawWindowHandle::Wayland(_)))
        {
            Pointer::Outside
        } else {
            Pointer::Native
        };
        let mut s = Self {
            poll_instance: now,
            display,
            screen,
            lobby,
            worker: None,
            retry: None,
            requested_room: None,
            requested_watch: None,
            cancel_until: None,
            transfer: Transfer::default(),
            queued_load: None,
            visitor: None,
            dirty: true,
            ctrl: false,
            cursor_pos: None,
            pointer,
            focused: false,
            input_mode: ModalInput::Pointer,
            cursor_hidden: false,
            link_attempt: None,
            occluded: false,
            last_tick: now,
            last_frame: now,
            next_frame: now,
            requested: false,
            rendered: 0,
            first_present: None,
            frame_period: frame_period(o.fps),
        };
        s.focus(s.display.window.has_focus());
        if let Some(link) = s.lobby.options.link.take() {
            s.invitation(link)?;
        } else if let Some(addr) = o.connect {
            s.load(addr.to_string())?;
        } else {
            println!("ready  {:.3} ms", (now - start).as_secs_f64() * 1000.);
        }
        Ok(s)
    }

    fn invitation(&mut self, link: carve_client::link::Link) -> Result<()> {
        let resume = self.screen.modal() != ClientModal::Lobby;
        if let Screen::Game(p) = &mut self.screen {
            p.game.controls.cancel_confirmation();
            if resume {
                self.lobby.overlay(p, Page::Home);
            }
            self.link_attempt = Some(p.game.action_epoch());
        }
        let intent = self.lobby.invitation(link, resume);
        self.dirty = true;
        self.intent(intent)?;
        Ok(())
    }
    fn park(&mut self, mut visitor: Box<carve_net::Remote>) -> Result<()> {
        self.transfer.cancel();
        self.clear_load();
        self.lobby.live = Default::default();
        self.lobby.browse.leave();
        self.lobby.sync_visitor(&mut visitor);
        self.lobby.open(Page::Home);
        self.display
            .window
            .set_title(&format!("Carve  ·  {}", visitor.info.name));
        self.visitor = Some(visitor);
        self.dirty = true;
        self.grab();
        Ok(())
    }
    fn leave_world(&mut self) -> Result<()> {
        if let Screen::Game(play) = &mut self.screen {
            // Release the Hub seat before building the offline atlas. Waiting
            // for Drop here can leave the old runner active for several ticks.
            play.game.disconnect();
            play.report(&self.display.gpu);
            let menu = Screen::menu(&self.display)?;
            self.screen.replace(menu, &mut self.lobby);
        }
        Ok(())
    }

    fn home(&mut self) -> Result<()> {
        self.visitor = None;
        self.lobby.browse = Default::default();
        self.queued_load = None;
        self.transfer.cancel();
        self.clear_load();
        if let Some(loading) = &self.worker {
            loading.cancel.store(true, Ordering::Release);
        }
        self.leave_world()?;
        self.display.window.set_title("Carve");
        self.lobby.live = Default::default();
        self.lobby.open(Page::Home);
        self.lobby.options.connect = None;
        self.lobby.options.path = None;
        self.lobby.options.props = None;
        self.lobby.options.commands.clear();
        self.link_attempt = None;
        self.dirty = true;
        self.grab();
        println!("Menu  {} local maps", self.lobby.maps.files().len());
        Ok(())
    }

    fn clear_load(&mut self) {
        self.retry = None;
        self.requested_room = None;
        self.requested_watch = None;
        self.cancel_until = None;
        self.lobby.set_dialog(None);
    }

    fn loading(&self) -> bool {
        self.worker.is_some() || self.queued_load.is_some()
    }
    fn load(&mut self, label: String) -> Result<()> {
        self.load_with(label, Entry::World(None))
    }
    fn load_with(&mut self, label: String, entry: Entry) -> Result<()> {
        if self.queued_load.is_some()
            || self
                .worker
                .as_ref()
                .is_some_and(|w| !w.cancel.load(Ordering::Acquire))
        {
            return Ok(());
        }
        self.clear_load();
        self.transfer.cancel();
        self.leave_world()?;
        self.visitor = None;
        self.lobby.browse = Default::default();
        if self.lobby.has_session() || self.lobby.live.current_hub {
            self.lobby.live = Default::default();
            self.lobby.open(Page::Home);
        }
        let mut options = self.lobby.options.clone();
        options.progress = Arc::default();
        self.retry = Some(RetryIntent::Cold {
            entry: entry.clone(),
            label: label.clone(),
            address: options.connect,
            link: self.lobby.options.link.take(),
            commands: std::mem::take(&mut self.lobby.options.commands),
        });
        self.lobby.loading(LoadScope::ColdConnect, label.clone());
        self.link_attempt = None;
        self.dirty = true;
        self.grab();
        println!("Loading  {label}");
        self.queued_load = Some(Box::new((options, entry)));
        self.start_queued()
    }
    fn start_queued(&mut self) -> Result<()> {
        if self.worker.is_some() {
            return Ok(());
        }
        let Some(request) = self.transfer.take_when_idle(&mut self.queued_load) else {
            return Ok(());
        };
        let (mut options, entry) = *request;
        let progress = options.progress.clone();
        let gpu = self.display.gpu.clone();
        let size = self.display.size();
        let format = self.display.format();
        let started = Instant::now();
        let cancel = Arc::new(AtomicBool::new(false));
        let aborted = cancel.clone();
        let thread = std::thread::Builder::new()
            .name("carve-level".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let running = || !aborted.load(Ordering::Relaxed);
                if let Some(mut link) = options.link {
                    let address = options.profile.resolve_hub(link.address)?;
                    anyhow::ensure!(running(), "Connection cancelled");
                    options.select_remote(address);
                    link.address = carve_client::link::Endpoint::Ip(address);
                    options.link = Some(link);
                }
                let Entry::World(lease) = entry else {
                    let addr = options.connect.context("missing Hub address")?;
                    return Ok(Loaded::Visitor(
                        addr,
                        Box::new(options.enter_lobby(running)?),
                    ));
                };
                let mut play = if let Some(lease) = lease {
                    // A planned restart may leave the port unavailable briefly.
                    // Retry discovery only, and pin the original Hub on Join.
                    let mut attempts = 0;
                    while running()
                        && attempts < 24
                        && let Some(addr) = options.connect
                    {
                        if carve_net::query_while(addr, Duration::from_secs(1), running).is_ok() {
                            break;
                        }
                        attempts += 1;
                        std::thread::sleep(Duration::from_millis(250));
                    }
                    // Discovery always names a public channel. Try the
                    // authenticated previous scene first. If it retired,
                    // resolve landing again with the same pinned Hub key.
                    let join = |scene| {
                        carve_client::play::PreparedScene::load(
                            &options, &gpu, format, size, scene, running,
                        )?
                        .resume(&options, Some(&lease), running)
                    };
                    match join(Some(lease.as_ref())) {
                        Err(e) if lease.scene().is_some() && running() && map_mismatch(&e) => {
                            let landing = lease.landing();
                            join(Some(&landing))?
                        }
                        result => result?,
                    }
                } else {
                    Play::load_while(&options, &gpu, format, size, running)?
                };
                prepare_cpu_renderer(&mut play, &gpu, format)?;
                Ok(Loaded::World(Box::new(play)))
            })?;
        self.worker = Some(Loading {
            progress,
            thread,
            cancel,
            started,
        });
        Ok(())
    }
    fn check_worker(&mut self) -> Result<()> {
        self.start_queued()?;
        if let Some(w) = &self.worker
            && !w.cancel.load(Ordering::Acquire)
        {
            self.dirty |= self
                .lobby
                .progress(w.progress.snapshot(), false, Instant::now());
        }
        let Some(load) = self.worker.take_if(|w| w.thread.is_finished()) else {
            return Ok(());
        };
        self.dirty = true;
        let result = load
            .thread
            .join()
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Level worker stopped")));
        if load.cancel.load(Ordering::Acquire) {
            drop(result);
            return self.start_queued();
        }
        self.lobby.set_dialog(None);
        let play = match result {
            Ok(Loaded::Visitor(addr, remote)) => {
                self.lobby.options.select_remote(addr);
                self.lobby.joined(addr, &remote.info.name);
                return self.park(remote);
            }
            Ok(Loaded::World(play)) => play,
            Err(e) => {
                self.lobby.load_error(e);
                self.grab();
                return self.display.gpu.check();
            }
        };
        if let Some(addr) = play.address()
            && let Some(server) = play.game.server_info()
        {
            self.lobby.options.select_remote(addr);
            self.lobby.joined(addr, &server.name);
        }
        println!(
            "ready  {:.3} ms  {}  {} Hz",
            load.started.elapsed().as_secs_f64() * 1000.,
            play.game.arena.name,
            play.game.physics.rate.label()
        );
        self.activate(play)
    }
    fn activate(&mut self, mut play: Box<Play>) -> Result<()> {
        self.clear_load();
        self.lobby.live = Default::default();
        self.lobby.browse = Default::default();
        let d = &self.display;
        if play.size != d.size() {
            play.resize(&d.gpu, d.size())?;
        }
        d.window
            .set_title(&format!("Carve  ·  {}", play.game.arena.name));
        if !self.focused {
            self.lobby.overlay(&mut play, Page::Home);
        }
        self.screen.replace(Screen::Game(play), &mut self.lobby);
        self.frame_period = frame_period(self.lobby.options.fps);
        self.last_tick = Instant::now();
        self.next_frame = self.last_tick;
        self.last_frame = self.last_tick;
        self.grab();
        Ok(())
    }

    fn recover(&mut self, e: anyhow::Error) -> Result<()> {
        self.transfer.cancel();
        let lease = match &self.screen {
            Screen::Game(play) => play.game.resume(),
            Screen::Menu(_) => None,
        };
        match recovery(&e, lease.is_some()) {
            Recovery::Resume => self.load_with(
                "Resuming Hub session".into(),
                Entry::World(lease.cloned().map(Box::new)),
            ),
            Recovery::Menu(failure) => {
                let address = self.lobby.options.connect;
                let entry = if self.visitor.is_some() {
                    Entry::Lobby
                } else {
                    Entry::World(None)
                };
                self.home()?;
                if let Some(addr) = address {
                    self.retry = Some(RetryIntent::Cold {
                        label: addr.to_string(),
                        entry,
                        address,
                        link: None,
                        commands: vec![],
                    });
                }
                self.lobby.failure(failure);
                Ok(())
            }
        }
    }
    fn advance(&mut self, now: Instant) -> Result<bool> {
        let delta = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        if let Some(visitor) = &mut self.visitor {
            let before = visitor.stats().received;
            if let Err(e) = visitor.poll_lobby() {
                self.recover(e.into())?;
                return Ok(false);
            }
            let pending = self.lobby.browse.pending;
            self.lobby.sync_visitor(visitor);
            self.dirty |=
                visitor.stats().received != before || pending != self.lobby.browse.pending;
        }
        if let Screen::Game(play) = &mut self.screen {
            if let Err(e) = play.advance(delta, !self.focused || play.paused()) {
                self.recover(e)?;
                return Ok(false);
            } else if play
                .game
                .status()
                .is_some_and(|s| s.place == carve_net::browse::Place::Lobby)
            {
                let menu = Screen::menu(&self.display)?;
                let Screen::Game(old) = self.screen.replace(menu, &mut self.lobby) else {
                    anyhow::bail!("missing active scene")
                };
                let visitor = old.game.into_remote().context("missing Hub connection")?;
                self.park(Box::new(visitor))?;
                return Ok(false);
            } else if let Some(map) = play.game.changing_to() {
                let name = map.to_owned();
                if let Err(e) = self.lobby.options.follow(&name) {
                    self.home()?;
                    self.lobby.failure(LoadFailure::Fatal(e.to_string()));
                    return Ok(false);
                }
                self.load(name)?;
            }
        }
        if matches!(&self.screen, Screen::Game(p) if p.paused()) {
            self.lobby.poll();
        }
        if let Screen::Game(play) = &mut self.screen {
            if let Some(result) = self.lobby.poll_record(&play.game) {
                if play.paused() {
                    self.lobby.message(result);
                } else {
                    play.ui.message(result);
                }
            }
            if play.paused() {
                play.advance_menu(&mut self.lobby);
            }
            play.game
                .controls
                .confirm_practice_reclaim(play.game.stance(), now);
            let action = play.game.poll_protection(now);
            if action != Intent::None {
                return self.intent(action);
            }
        }
        self.grab();
        Ok(false)
    }
    fn draw(&mut self) -> Result<bool> {
        self.requested = false;
        let start = Instant::now();
        if self.advance(start)? {
            return Ok(true);
        }
        let period = match &self.screen {
            _ if !self.focused => self.frame_period.max(Duration::from_millis(100)),
            _ => self.frame_period,
        };
        self.next_frame = next_frame(self.next_frame, start, period);
        if self.display.draw(&mut self.screen, &mut self.lobby)? {
            self.dirty = false;
            let now = Instant::now();
            if !self.loading() {
                self.first_present.get_or_insert(now);
                self.rendered += 1;
            }
            if let Screen::Game(play) = &mut self.screen {
                play.presented(now.saturating_duration_since(self.last_frame));
            }
            self.last_frame = now;
        } else {
            self.next_frame = Instant::now() + Duration::from_millis(50);
            self.dirty = true;
        }
        Ok(false)
    }

    fn schedule(
        &mut self,
        el: &ActiveEventLoop,
        instance: Option<&instance::Instance>,
    ) -> Result<()> {
        if let Some(ipc) = instance
            && Instant::now() >= self.poll_instance
        {
            self.poll_instance = Instant::now() + Duration::from_millis(180);
            if !self.loading()
                && self.lobby.dialog.is_none()
                && let Some(message) = ipc.receive()
            {
                self.display.window.focus_window();
                if let Some(link) = message {
                    self.invitation(link)?;
                }
            }
        }
        if self.pointer == Pointer::Entering {
            self.pointer = Pointer::Inside;
        }
        self.check_worker()?;
        if let Err(e) = self.transfer().and_then(|_| self.sync_transfer()) {
            self.recover(e)?;
        }
        let now = Instant::now();
        self.dirty |= self.lobby.poll_steam();
        if self.advance(now)? {
            el.exit();
            return Ok(());
        }
        let mut deadline = match &self.screen {
            Screen::Game(p) => {
                let paused = (!self.focused || p.paused()) && p.game.can_pause();
                Some(
                    now + if paused {
                        Duration::from_millis(250)
                    } else {
                        p.game.until_tick()
                    },
                )
            }
            Screen::Menu(_) if self.loading() => Some(now + Duration::from_millis(8)),
            Screen::Menu(_) if self.visitor.is_some() => {
                self.dirty |= self.lobby.poll();
                Some(now + Duration::from_millis(12))
            }
            Screen::Menu(_) if self.occluded || !self.display.visible() => None,
            Screen::Menu(_) => {
                self.dirty |= self.lobby.poll();
                self.lobby.wake_after().map(|delay| now + delay)
            }
        };
        if self.lobby.signing_in() {
            let poll = now + Duration::from_millis(20);
            deadline = Some(deadline.map_or(poll, |at| at.min(poll)));
        }
        let animate = matches!(self.screen, Screen::Game(_))
            || self.lobby.options.frames != 0
            || self.lobby.console().is_some_and(|pane| pane.scrolling());
        if let Some(error) = self.lobby.options.profile.save_error() {
            if let Screen::Game(p) = &mut self.screen {
                p.ui.message(&error);
            }
            self.lobby.error(error);
            self.dirty = true;
        }
        if !self.occluded && self.display.visible() && !self.requested && (animate || self.dirty) {
            // WaitUntil yields the CPU until the short tail. Never spin in
            // menus, when uncapped, or across an earlier simulation wake.
            let tail = if self.focused && matches!(&self.screen, Screen::Game(p) if !p.paused()) {
                carve_client::play::frame_spin_tail(self.frame_period)
            } else {
                Duration::ZERO
            };
            let wake = self.next_frame.checked_sub(tail).unwrap_or(self.next_frame);
            let at = Instant::now();
            if at >= self.next_frame
                || (at >= wake && deadline.is_none_or(|d| d >= self.next_frame))
            {
                while Instant::now() < self.next_frame {
                    std::hint::spin_loop();
                }
                self.requested = true;
                self.display.window.request_redraw();
            } else {
                let frame = if at >= wake { self.next_frame } else { wake };
                deadline = Some(deadline.map_or(frame, |d| d.min(frame)));
            }
        }
        if instance.is_some() {
            deadline = Some(deadline.map_or(self.poll_instance, |at| at.min(self.poll_instance)))
        }
        el.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        Ok(())
    }

    fn event(&mut self, event: WindowEvent, limit: usize) -> Result<bool> {
        use WindowEvent::*;
        if self.focused
            && matches!(
                event,
                KeyboardInput {
                    is_synthetic: false,
                    ..
                } | MouseInput { .. }
                    | MouseWheel { .. }
            )
            && let Screen::Game(p) = &mut self.screen
        {
            p.input_received(Instant::now());
        }
        let mut button_source = None;
        let mut intent = Intent::None;
        let confirmed = match &self.lobby.dialog {
            Some(SystemDialog::Confirm(Confirm::Room(action, attempt))) => {
                Some((**action, *attempt))
            }
            Some(SystemDialog::Invite { link, .. }) => {
                self.link_attempt.map(|n| (Intent::Link(*link), n))
            }
            _ => None,
        };
        let previous_fullscreen = self.lobby.options.fullscreen;
        match event {
            Destroyed => return Ok(true),
            CloseRequested => intent = Intent::Quit,
            Resized(size) => {
                self.lobby.invalidate_geometry();
                self.display.resize(&mut self.screen, size)?;
                self.next_frame = Instant::now();
                self.requested = false;
            }
            Occluded(o) => {
                self.occluded = o;
                self.requested = false;
            }
            Focused(focused) => {
                // Disarm held controls, confirmations and pending seeks
                // before advancing the next simulation tick.
                if !focused {
                    self.focus(false);
                }
                if self.advance(Instant::now())? {
                    return Ok(true);
                }
                if focused {
                    self.focus(true);
                }
                self.next_frame = Instant::now();
            }
            RedrawRequested => {
                return Ok(self.draw()? || limit != 0 && self.rendered >= limit);
            }
            ModifiersChanged(keys) => {
                let m = keys.state();
                self.ctrl = m.control_key() || m.super_key();
                self.lobby.modifiers = u8::from(m.control_key())
                    | u8::from(m.shift_key()) << 1
                    | u8::from(m.alt_key()) << 2
                    | u8::from(m.super_key()) << 3;
                return Ok(false);
            }
            KeyboardInput {
                event,
                is_synthetic,
                ..
            } if self.focused && !is_synthetic => {
                // Submitting text is a discrete command. Enter isn't its bind.
                if self.input_mode == ModalInput::Captured
                    && let winit::keyboard::PhysicalKey::Code(k) = event.physical_key
                {
                    button_source = Some(carve_client::input::Button::Code(k));
                }
                intent = self.key(event);
            }
            MouseInput { state, button, .. } if self.focused => {
                if self.input_mode == ModalInput::Captured {
                    button_source = Some(carve_client::input::Button::Mouse(button));
                }
                intent = self.button(button, state.is_pressed())
            }
            MouseWheel { delta, .. } if self.focused => intent = self.scroll(delta),
            CursorEntered { .. } if self.pointer != Pointer::Native => {
                self.pointer = Pointer::Entering
            }
            CursorLeft { .. } => {
                if self.pointer != Pointer::Native {
                    self.pointer = Pointer::Outside;
                }
                self.cursor_pos = None;
                self.lobby.hover = None;
            }
            CursorMoved { position, .. } => {
                self.cursor(position);
                return Ok(false);
            }
            Ime(winit::event::Ime::Commit(s)) if self.input_mode == ModalInput::Text => {
                self.insert(&s)
            }
            _ => return Ok(false),
        }
        self.dirty = true;
        if self.lobby.options.fullscreen != previous_fullscreen {
            self.fullscreen();
        }
        self.dispatch(intent, button_source, confirmed)
    }

    fn dispatch(
        &mut self,
        mut intent: Intent,
        button_source: Option<carve_client::input::Button>,
        confirmed: Option<(Intent, carve_client::interface::ActionEpoch)>,
    ) -> Result<bool> {
        if let Screen::Game(p) = &mut self.screen {
            if let Some((expected, attempt)) = confirmed
                && intent == expected
                && self.lobby.dialog.is_none()
            {
                if p.game.action_epoch() != attempt {
                    self.lobby
                        .error("The run changed. Please select the action again.");
                    return Ok(false);
                }
                return self.intent(intent);
            }
            if intent.confirms_room_change(&p.game) {
                p.game.controls.cancel_confirmation();
                if !p.paused() {
                    self.lobby.overlay(p, Page::Home);
                }
                self.lobby.accept_palette();
                self.lobby
                    .confirm(Confirm::Room(Box::new(intent), p.game.action_epoch()));
                self.grab();
                return Ok(false);
            }
            intent = p.game.request(intent, button_source, Instant::now());
        }
        self.intent(intent)
    }
    fn finish(&mut self) -> Result<()> {
        self.visitor = None;
        if let Screen::Game(p) = &mut self.screen {
            p.game.disconnect();
        }
        self.lobby.options.profile.flush();
        self.transfer.finish();
        self.focus(false);
        if let Some(w) = self.worker.take() {
            w.cancel.store(true, Ordering::Relaxed);
            let _ = w.thread.join();
        }
        self.display.gpu.drain()?;
        if let Some(first) = self.first_present {
            let seconds = self
                .last_frame
                .saturating_duration_since(first)
                .as_secs_f64();
            if seconds > 0. {
                println!(
                    "{} frames  {:.3} s between first and last presentation requests  {:.2} fps",
                    self.rendered,
                    seconds,
                    (self.rendered - 1) as f64 / seconds
                );
            }
        }
        if let Screen::Game(p) = &self.screen {
            p.report(&self.display.gpu);
        } else {
            println!(
                "Menu closed  validation errors {}",
                self.display.gpu.errors()
            );
        }
        Ok(())
    }
}

impl App {
    fn fail(&mut self, el: &ActiveEventLoop, e: anyhow::Error) {
        self.error.get_or_insert(e);
        el.exit();
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.session.is_none() {
            match Session::new(el, &self.options) {
                Ok(s) => self.session = Some(s),
                Err(e) => self.fail(el, e),
            }
        }
    }
    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let Some(s) = &mut self.session
            && s.input_mode == ModalInput::Captured
            && matches!(s.pointer, Pointer::Native | Pointer::Inside)
            && let DeviceEvent::MouseMotion { delta } = event
            && let Screen::Game(p) = &mut s.screen
        {
            p.input_received(Instant::now());
            p.game.controls.motion(delta);
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(s) = &mut self.session else { return };
        if s.display.window.id() != id {
            return;
        }
        match s.event(event, self.options.frames) {
            Ok(true) => el.exit(),
            Ok(false) => {}
            Err(e) => self.fail(el, e),
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let Some(s) = &mut self.session
            && let Err(e) = s.schedule(el, self.instance.as_ref())
        {
            self.fail(el, e);
        }
    }
    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(mut s) = self.session.take()
            && let Err(e) = s.finish()
        {
            self.error.get_or_insert(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_pacing_recovers_from_jitter_sleep_and_uncapped_play() {
        let t = Instant::now();
        let p = Duration::from_secs_f64(1. / 360.);
        let tail = carve_client::play::frame_spin_tail;
        assert_eq!(tail(frame_period(0)), Duration::ZERO);
        assert_eq!(tail(p), Duration::from_micros(180));
        assert_eq!(tail(frame_period(1000)), Duration::from_micros(100));
        let mut deadline = t;
        for i in 0..3600 {
            deadline = next_frame(deadline, deadline + Duration::from_micros(i % 500), p);
        }
        assert_eq!(deadline, t + 3600 * p);
        let woke = deadline + Duration::from_secs(10);
        assert_eq!(next_frame(deadline, woke, p), woke + p);
        assert_eq!(next_frame(deadline, woke, Duration::ZERO), woke);
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use carve_net::{NetError, RejectReason};

    #[test]
    fn commit_failure_selects_resume_only_for_interrupted_links() {
        let error = anyhow::Error::new(NetError::TimedOut).context("committing");
        assert_eq!(recovery(&error, true), Recovery::Resume);
        assert_eq!(
            recovery(&error, false),
            Recovery::Menu(LoadFailure::classify(&error))
        );
        for error in [
            anyhow::Error::new(NetError::Rejected {
                reason: RejectReason::AuthRevoked,
                text: Default::default(),
            }),
            NetError::Protocol(anyhow::anyhow!("server closed the connection")).into(),
            anyhow::anyhow!("prepared scene changed"),
        ] {
            assert_eq!(
                recovery(&error, true),
                Recovery::Menu(LoadFailure::classify(&error))
            );
        }
    }

    #[test]
    fn rejoin_and_resume_ignore_display_text() -> Result<()> {
        let timeout = NetError::TimedOut.to_string();
        for text in [
            "",
            "The arena changed",
            &timeout,
            RejectReason::MapMismatch.message(),
        ] {
            let rejected = |reason| {
                anyhow::Error::new(NetError::Rejected {
                    reason,
                    text: text.try_into().unwrap(),
                })
                .context("joining")
            };
            assert!(map_mismatch(&rejected(RejectReason::MapMismatch)));
            assert!(!map_mismatch(&rejected(RejectReason::AuthRevoked)));
            assert!(!interrupted(&rejected(RejectReason::MapMismatch)));
            assert!(!interrupted(&anyhow::anyhow!("{text}")));
        }
        assert!(interrupted(
            &anyhow::Error::new(NetError::TimedOut).context("polling")
        ));
        assert!(!interrupted(&NetError::HubIdentityMismatch.into()));
        Ok(())
    }
}
