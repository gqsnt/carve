//! Single-window runner. CPU wakeups follow the earlier of the next fixed
//! tick or presentation deadline. Device input can wake either one early.
mod display;
mod input;

use anyhow::Result;
use carve_client::{interface::Intent, options::Options, play::Play};
use display::Display;
use std::time::{Duration, Instant};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop},
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::WindowId,
};

pub fn run(options: Options) -> Result<()> {
    let events = EventLoop::new()?;
    let mut app = App {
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

struct Session {
    display: Display,
    play: Play,
    focused: bool,
    editing: bool,
    captured: bool,
    pointer: Pointer,
    pointed: Option<usize>,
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

impl Session {
    fn new(el: &ActiveEventLoop, o: &Options) -> Result<Self> {
        let start = Instant::now();
        let (display, play) = Display::new(el, o)?;
        el.listen_device_events(DeviceEvents::WhenFocused);
        let now = Instant::now();
        println!("ready  {:.3} ms", (now - start).as_secs_f64() * 1000.);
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
            pointer,
            display,
            play,
            focused: false,
            editing: false,
            captured: false,
            pointed: None,
            occluded: false,
            last_tick: now,
            last_frame: now,
            next_frame: now,
            requested: false,
            rendered: 0,
            first_present: None,
            frame_period: if o.fps == 0 {
                Duration::ZERO
            } else {
                Duration::from_secs_f64(1. / o.fps as f64)
            },
        };
        s.focus(s.display.window.has_focus());
        Ok(s)
    }
    fn advance(&mut self, now: Instant) -> Result<()> {
        self.play
            .advance(now - self.last_tick, !self.focused || self.play.paused())?;
        self.last_tick = now;
        Ok(())
    }
    fn draw(&mut self) -> Result<()> {
        self.requested = false;
        let started = Instant::now();
        self.advance(started)?;
        let period = if !self.focused || self.play.paused() {
            self.frame_period.max(Duration::from_millis(33))
        } else {
            self.frame_period
        };
        self.next_frame = next_frame(self.next_frame, started, period);
        if self.display.draw(&mut self.play)? {
            let time = Instant::now();
            self.first_present.get_or_insert(time);
            self.rendered += 1;
            self.play.presented(time - self.last_frame);
            self.last_frame = time;
        } else {
            self.next_frame = Instant::now() + Duration::from_millis(50);
        }
        Ok(())
    }

    fn schedule(&mut self, el: &ActiveEventLoop) -> Result<()> {
        if self.pointer == Pointer::Entering {
            self.pointer = Pointer::Inside;
        }
        let now = Instant::now();
        self.advance(now)?;
        let paused = (!self.focused || self.play.paused()) && self.play.game.network().is_none();
        let mut deadline = if paused {
            now + Duration::from_millis(250)
        } else {
            now + self.play.game.until_tick()
        };
        if !self.occluded && self.display.visible() && !self.requested {
            if now >= self.next_frame {
                self.requested = true;
                self.display.window.request_redraw();
            } else {
                deadline = deadline.min(self.next_frame);
            }
        }
        el.set_control_flow(ControlFlow::WaitUntil(deadline));
        Ok(())
    }

    fn event(&mut self, event: WindowEvent, limit: usize) -> Result<bool> {
        use WindowEvent::*;
        let mut intent = Intent::None;
        match event {
            CloseRequested | Destroyed => return Ok(true),
            Resized(size) => {
                self.display.resize(&mut self.play, size)?;
                self.next_frame = Instant::now();
                self.requested = false;
            }
            Occluded(o) => {
                self.occluded = o;
                self.requested = false;
            }
            Focused(focused) => {
                self.advance(Instant::now())?;
                self.focus(focused);
                self.next_frame = Instant::now();
            }
            RedrawRequested => {
                self.draw()?;
                if limit != 0 && self.rendered >= limit {
                    return Ok(true);
                }
            }
            KeyboardInput {
                event,
                is_synthetic,
                ..
            } if self.focused && !is_synthetic => intent = self.key(event),
            MouseInput { state, button, .. } if self.focused => {
                intent = self.button(button, state.is_pressed())
            }
            MouseWheel { delta, .. } if self.captured => self.scroll(delta),
            CursorEntered { .. } if self.pointer != Pointer::Native => {
                self.pointer = Pointer::Entering
            }
            CursorLeft { .. } if self.pointer != Pointer::Native => self.pointer = Pointer::Outside,
            CursorMoved { position, .. } => self.cursor(position),
            Ime(winit::event::Ime::Commit(s)) if self.editing => self.play.ui.insert(&s),
            _ => return Ok(false),
        }
        Ok(self.intent(intent))
    }
    fn finish(&mut self) -> Result<()> {
        self.focus(false);
        self.display.gpu.drain()?;
        if let Some(first) = self.first_present {
            let seconds = (self.last_frame - first).as_secs_f64();
            if seconds > 0. {
                println!(
                    "{} frames  {:.3} s between first and last presentation requests  {:.2} fps",
                    self.rendered,
                    seconds,
                    (self.rendered - 1) as f64 / seconds
                );
            }
        }
        self.play.report(&self.display.gpu);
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
            && s.captured
            && matches!(s.pointer, Pointer::Native | Pointer::Inside)
            && let DeviceEvent::MouseMotion { delta } = event
        {
            s.play.game.controls.motion(delta);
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
            && let Err(e) = s.schedule(el)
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
