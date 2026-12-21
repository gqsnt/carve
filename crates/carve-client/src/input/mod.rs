//! Physical controls, independent of OS text composition. Only the console
//! uses typed characters. Raw mouse deltas stay unfiltered.
mod config;
mod keys;
use carve_net::Text;
use carve_sim::{Equip, UserCmd, buttons::*};
pub use config::Imported;
pub use keys::{Button, Key};
mod physical;
pub use physical::{InputOwner, PhysicalInput};
use winit::{event::MouseButton, keyboard::KeyCode};

#[derive(Debug, Clone)]
enum Action {
    Hold(u32),
    Select(Equip),
    Scores,
    Console,
    Chat,
    Pause,
    Studio,
    WatchView,
    Command(String),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Console,
    Chat,
    Pause,
    Studio,
    WatchView { reverse: bool },
    Command(Text),
}

#[derive(Clone, Debug)]
struct Entry {
    key: Key,
    action: Action,
    down: bool,
}

#[derive(Clone, Debug)]
pub struct Bindings {
    entries: Vec<Entry>,
    pub sensitivity: f32,
    pub cl_yawspeed: f32,
    pub yaw: f32,
    pub pitch: f32,
}
impl Default for Bindings {
    fn default() -> Self {
        use KeyCode::*;
        let mut b = Self {
            entries: vec![],
            sensitivity: 3.0,
            cl_yawspeed: 210.,
            yaw: 0.022,
            pitch: 0.022,
        };
        for (code, flag) in [
            (KeyW, FORWARD),
            (KeyS, BACK),
            (KeyA, LEFT),
            (KeyD, RIGHT),
            (KeyE, USE),
            (Space, JUMP),
            (ControlLeft, DUCK),
            (ShiftLeft, SPEED),
            (ArrowLeft, TURN_LEFT),
            (ArrowRight, TURN_RIGHT),
        ] {
            b.set(Key::code(code), Action::Hold(flag));
        }
        b.set(Key::WHEEL_UP, Action::Hold(JUMP));
        b.set(Key::WHEEL_DOWN, Action::Hold(USE));
        b.set(Key::code(Backquote), Action::Console);
        b.set(Key::code(KeyY), Action::Chat);
        b.set(Key::code(Tab), Action::Scores);
        b.set(Key::code(Pause), Action::Pause);
        b.default_hud_keys();
        for (key, cmd) in [
            (F1, "!r"),
            (F2, "!m"),
            (F3, "!b"),
            (F4, "!noclip"),
            (F5, "!save"),
            (F6, "!tele"),
            (F7, "!mapsleft"),
            (F9, "!prev"),
            (F10, "!next"),
        ] {
            b.set(Key::code(key), Action::Command(cmd.into()));
        }
        b.set(Key::mouse(MouseButton::Left), Action::Hold(ATTACK));
        for (code, selection) in [
            (Digit1, Equip::Scout),
            (Digit2, Equip::Secondary),
            (Digit3, Equip::Knife),
            (KeyG, Equip::Drop),
            (KeyQ, Equip::Last),
        ] {
            b.set(Key::code(code), Action::Select(selection));
        }
        b.set(
            Key::mouse(MouseButton::Right),
            Action::Command("!tele".into()),
        );
        b
    }
}
impl Bindings {
    /// Fill gaps in complete legacy key tables in memory. An explicit
    /// assignment of either the command or its shortcut always wins.
    pub(crate) fn default_hud_keys(&mut self) {
        for (code, action) in [
            (KeyCode::KeyV, Action::WatchView),
            (KeyCode::F7, Action::Studio),
        ] {
            let key = Key::code(code).chord(1);
            if self.action(key).is_none()
                && !self
                    .entries
                    .iter()
                    .any(|e| e.action.name() == action.name())
            {
                self.set(key, action);
            }
        }
    }

    fn set(&mut self, key: Key, action: Action) {
        self.entries.retain(|e| e.key != key);
        self.entries.push(Entry {
            key,
            action,
            down: false,
        });
    }
    pub fn primary(&self, button: u32) -> Option<Key> {
        self.entries
            .iter()
            .filter(|e| matches!(e.action,Action::Hold(k) if k==button))
            .min_by_key(|e| match e.key.button {
                Button::Code(_) => 0,
                Button::Mouse(_) => 1,
                _ => 2,
            })
            .map(|e| e.key)
    }

    pub(crate) fn course_hints(&self) -> [String; 3] {
        let find = |commands: &[&str]| {
            self.entries
                .iter()
                .find_map(|e| {
                    let Action::Command(cmd) = &e.action else {
                        return None;
                    };
                    let cmd = cmd.trim().trim_start_matches(['!', '/']);
                    let cmd = cmd.strip_prefix("sm_").unwrap_or(cmd);
                    commands
                        .iter()
                        .any(|name| cmd.eq_ignore_ascii_case(name))
                        .then(|| e.key.label())
                })
                .unwrap_or_else(|| format!("!{}", commands[0]))
        };
        [
            find(&["r", "restart"]),
            find(&["spec", "spectate", "spec wr", "replay", "bot"]),
            find(&["p", "practice"]),
        ]
    }

    /// Cached with the bindings. Keep the four independent bindings visible
    /// even if a player only configured one direction of checkpoint travel.
    pub(crate) fn practice_hints(&self) -> [String; 4] {
        let find = |commands: &[&str]| {
            self.entries
                .iter()
                .filter_map(|e| {
                    let Action::Command(cmd) = &e.action else {
                        return None;
                    };
                    let cmd = cmd.trim().trim_start_matches(['!', '/']);
                    let cmd = cmd.strip_prefix("sm_").unwrap_or(cmd);
                    commands
                        .iter()
                        .any(|name| cmd.eq_ignore_ascii_case(name))
                        .then_some(e.key)
                })
                .min_by_key(|key| !matches!(key.button, Button::Code(_)))
                .map(Key::label)
                .unwrap_or_else(|| format!("!{}", commands[0]))
        };
        [
            find(&["save", "saveloc"]),
            find(&["tele"]),
            find(&["prev", "teleprev"]),
            find(&["next", "telenext"]),
        ]
    }

    pub fn labels(&self) -> [String; 6] {
        [FORWARD, LEFT, BACK, RIGHT, JUMP, DUCK]
            .map(|button| self.primary(button).map_or_else(|| "-".into(), Key::label))
    }
}

#[derive(Default)]
pub struct Controls {
    pub bindings: Bindings,
    pub(crate) interaction: crate::interface::Interaction,
    physical: PhysicalInput,
    held: u32,
    pressed: u32,
    released: u32,
    angles: [f32; 2],
    pending: [f64; 2],
}

impl Controls {
    pub fn new(bindings: Bindings, pitch: f32, yaw: f32) -> Self {
        Self {
            bindings,
            angles: [pitch, yaw],
            ..Default::default()
        }
    }
    pub fn clear(&mut self) {
        self.interaction.clear();
        for e in &mut self.bindings.entries {
            e.down = false;
        }
        self.physical = PhysicalInput::default();
        self.held = 0;
        self.pressed = 0;
        self.released = 0;
        self.pending = [0.; 2];
    }
    fn bound_key(&self, key: Key) -> Key {
        if self.bindings.action(key).is_some() {
            key
        } else if self.bindings.action(key.without_shift()) == Some("hudview") {
            key.without_shift()
        } else {
            key.chord(0)
        }
    }
    pub fn watch_binding(&self, key: Key) -> Option<Event> {
        let bound = self.bound_key(key);
        (self.bindings.action(bound) == Some("hudview")).then_some(Event::WatchView {
            reverse: key != bound && key.without_shift() == bound,
        })
    }

    pub fn key(&mut self, key: Key, down: bool) -> Option<Event> {
        let owner = self.owner();
        // Releases reconcile accepted presses even through an editor.
        // Never promote keys first typed in text fields into movement.
        if down && matches!(owner, InputOwner::Typing | InputOwner::Overlay) {
            return None;
        }
        if down
            && self.scores()
            && matches!(
                key.button,
                Button::Mouse(MouseButton::Left | MouseButton::Right)
            )
        {
            return None;
        }
        let original = key;
        let key = if down {
            self.bound_key(key)
        } else {
            self.physical.release(key);
            self.bindings
                .entries
                .iter()
                .find(|e| e.down && e.key.button == key.button)?
                .key
        };
        let entries = &mut self.bindings.entries;
        let e = entries.iter_mut().find(|e| e.key == key)?;
        if e.down == down
            || down
                && owner == InputOwner::Watch
                && matches!(e.action, Action::Hold(_) | Action::Select(_))
        {
            return None;
        }
        e.down = down;
        match &e.action {
            Action::Hold(flag) => {
                let flag = *flag;
                if down {
                    if flag & (FORWARD | LEFT | BACK | RIGHT) != 0 {
                        self.physical.admit(key);
                    }
                    self.pressed |= flag & !self.held;
                    self.held |= flag;
                } else if !entries
                    .iter()
                    .any(|e| e.down && matches!(e.action,Action::Hold(f) if f==flag))
                {
                    self.released |= flag;
                    self.held &= !flag;
                }
            }
            Action::Scores => {
                if down && !self.physical.scores.contains(&key) {
                    let _ = self.physical.scores.try_push(key);
                }
                self.interaction.tab(
                    entries
                        .iter()
                        .any(|e| e.down && matches!(e.action, Action::Scores)),
                );
            }
            _ if !down => return None,
            Action::Select(tool) => self.pressed = (self.pressed & !EQUIP) | tool.bits(),
            Action::Command(cmd) => return Text::from(cmd).ok().map(Event::Command),
            Action::Console => return Some(Event::Console),
            Action::Chat => return Some(Event::Chat),
            Action::Pause => return Some(Event::Pause),
            Action::Studio => return Some(Event::Studio),
            Action::WatchView => {
                return Some(Event::WatchView {
                    reverse: key != original && original.without_shift() == key,
                });
            }
        }
        None
    }
    pub fn wheel(&mut self, delta: f64) -> Option<Event> {
        self.wheel_chord(delta, 0)
    }
    pub fn wheel_chord(&mut self, delta: f64, mods: u8) -> Option<Event> {
        if !delta.is_finite() || delta == 0. {
            return None;
        }
        let key = if delta > 0. {
            Key::WHEEL_UP
        } else {
            Key::WHEEL_DOWN
        };
        let event = self.key(key.chord(mods), true);
        self.key(key, false);
        event
    }
    pub fn buttons(&self) -> u32 {
        self.held | self.pressed
    }
    pub fn motion(&mut self, (dx, dy): (f64, f64)) {
        for (slot, value) in self.pending.iter_mut().zip([dx, dy]) {
            if value.is_finite() {
                *slot = (*slot + value).clamp(-1e7, 1e7);
            }
        }
    }
    pub fn aim(&mut self, pitch: f32, yaw: f32) {
        self.angles = [pitch, yaw];
        self.pending = [0.; 2];
    }
    pub fn look(&self) -> [f32; 2] {
        let b = &self.bindings;
        let [dx, dy] = self.pending.map(|n| n as f32 * b.sensitivity);
        let pitch = (self.angles[0] + b.pitch * dy).clamp(-89., 89.);
        let mut yaw = self.angles[1] - b.yaw * dx;
        if yaw.abs() > 180. {
            yaw = (yaw + 180.).rem_euclid(360.) - 180.;
        }
        [pitch, yaw]
    }
    /// Read the current mouse delta without consuming it. Project only
    /// held turn keys up to the next tick, including a partial first press.
    pub(crate) fn visual_look(
        &self,
        mode: carve_sim::Mode,
        rate: carve_sim::TickRate,
        fraction: f32,
    ) -> [f32; 2] {
        let [pitch, mut yaw] = self.look();
        if mode == carve_sim::Mode::Surf && self.held & (TURN_LEFT | TURN_RIGHT) != 0 {
            let weight = |bit| {
                if self.held & bit == 0 {
                    0.
                } else if self.pressed & bit == 0 {
                    1.
                } else if self.released & bit != 0 {
                    0.75
                } else {
                    0.5
                }
            };
            let step = rate.dt()
                * if self.held & SPEED != 0 { 0.67 } else { 1. }
                * self.bindings.cl_yawspeed;
            yaw += step * (weight(TURN_LEFT) - weight(TURN_RIGHT)) * fraction;
            if yaw.abs() > 180. {
                yaw = (yaw + 180.).rem_euclid(360.) - 180.;
            }
        }
        [pitch, yaw]
    }
    /// The SDK distinguishes a partial press, a quick tap, and a release
    /// followed by a re-press before the next sampled movement command.
    pub fn sample_mode(
        &mut self,
        mode: carve_sim::Mode,
        noclip: bool,
        rate: carve_sim::TickRate,
    ) -> UserCmd {
        let [pitch, mut yaw] = self.look();
        let held = |bit| self.held & bit != 0;
        let movement = |bit| match (self.pressed & bit != 0, self.released & bit != 0, held(bit)) {
            (true, true, true) => 300.,
            (true, true, false) => 100.,
            (true, false, true) => 200.,
            (false, false, true) => 400.,
            _ => 0.,
        };
        // Source AdjustYaw samples the two turn keys independently. Mouse
        // motion remains a raw displacement, never multiplied by tick time.
        let step = rate.dt() * if held(SPEED) { 0.67 } else { 1. } * self.bindings.cl_yawspeed;
        if mode == carve_sim::Mode::Surf {
            yaw -= step * (movement(TURN_RIGHT) / 400.);
            yaw += step * (movement(TURN_LEFT) / 400.);
        }
        if yaw.abs() > 180. {
            yaw = (yaw + 180.).rem_euclid(360.) - 180.;
        }
        let mut buttons = self.held | (self.pressed & !(FORWARD | LEFT | BACK | RIGHT));
        if mode == carve_sim::Mode::Bhop {
            buttons &= !(TURN_LEFT | TURN_RIGHT);
        }
        let cmd = UserCmd {
            pitch,
            yaw,
            buttons,
            forward: movement(FORWARD) - movement(BACK),
            side: movement(RIGHT) - movement(LEFT),
            up: if noclip {
                320. * (i32::from(held(JUMP)) - i32::from(held(DUCK))) as f32
            } else {
                0.
            },
        };
        self.aim(pitch, yaw);
        self.pressed = 0;
        self.released = 0;
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;
    use anyhow::Result;

    #[test]
    fn import_is_data_only_and_honors_supported_duplicates() -> Result<()> {
        let mut b = Bindings::default();
        let n = b.import(
            r#"unbindall
bind "w" "+forward"
bind F10 sm_telenext
bind F10 "quit prompt"
bind F2 "say !m" // return
bind "a" "say !r; quit"
bind "MOUSE1" "sm_saveloc"
bind "MOUSE2" "sm_tele"
sensitivity "1.25"
m_yaw "0.022"
m_pitch "-0.022"
sensitivity NaN
m_pitch 1e15
exec config
"#,
        )?;
        assert_eq!((n.binds, n.ignored_binds, n.settings), (5, 1, 3));
        assert_eq!(b.labels()[0], "W");
        let mut c = Controls::new(b, 0., 0.);
        c.motion((400., 80.));
        assert_eq!(c.look(), [-2.2, -11.]);
        assert_eq!(c.key(Key::code(KeyA), true), None);
        for (key, cmd) in [
            (Key::code(F10), "!telenext"),
            (Key::code(F2), "!m"),
            (Key::mouse(MouseButton::Left), "!saveloc"),
            (Key::mouse(MouseButton::Right), "!tele"),
        ] {
            assert!(matches!(c.key(key,true),Some(Event::Command(s)) if s.as_str()==cmd));
            assert_eq!(c.key(key, true), None);
            c.key(key, false);
        }
        Ok(())
    }
    #[test]
    fn tools_are_one_shot_attack_is_held_and_custom_import_wins() -> Result<()> {
        use carve_sim::TickRate::Hundred;
        let mut c = Controls::default();
        let trigger = Key::mouse(MouseButton::Left);
        c.key(trigger, true);
        for (key, selection) in [
            (Digit1, Equip::Scout),
            (Digit2, Equip::Secondary),
            (Digit3, Equip::Knife),
            (KeyG, Equip::Drop),
            (KeyQ, Equip::Last),
        ] {
            c.key(Key::code(key), true);
            assert_eq!(
                c.sample_mode(carve_sim::Mode::Surf, false, Hundred).buttons,
                ATTACK | selection.bits()
            );
            assert_eq!(
                c.sample_mode(carve_sim::Mode::Surf, false, Hundred).buttons,
                ATTACK
            );
            c.key(Key::code(key), false);
        }
        c.key(trigger, false);
        c.key(Key::code(Digit1), true);
        c.key(Key::code(Digit2), true);
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, Hundred).buttons,
            Equip::Secondary.bits()
        );
        c.clear();
        let n = c
            .bindings
            .import("bind mouse1 sm_saveloc\nbind mouse4 +attack\nbind 4 lastinv\nbind g +use")?;
        assert_eq!(n.binds, 4);
        assert!(matches!(c.key(trigger,true),Some(Event::Command(s)) if s.as_str()=="!saveloc"));
        c.key(Key::mouse(MouseButton::Back), true);
        c.key(Key::mouse(MouseButton::Back), false);
        c.key(Key::code(Digit4), true);
        c.key(Key::code(KeyG), true);
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, Hundred).buttons,
            ATTACK | USE | Equip::Last.bits()
        );
        c.clear();
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, Hundred).buttons,
            0
        );
        Ok(())
    }
    #[test]
    fn esdf_pulses_taps_and_focus_loss() {
        let mut binds = Bindings::default();
        binds.import("unbindall\nbind e +forward\nbind s +moveleft\nbind d +back\nbind f +moveright\nbind space +jump\nbind mwheelup +jump\nbind mwheeldown +use").unwrap();
        let mut c = Controls::new(binds, 0., 0.);
        c.key(Key::code(KeyE), true);
        c.key(Key::code(KeyS), true);
        let first = c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred);
        assert_eq!(
            (first.forward, first.side, first.buttons),
            (200., -200., FORWARD | LEFT)
        );
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred)
                .forward,
            400.
        );
        c.key(Key::code(KeyE), false);
        c.key(Key::code(KeyE), true);
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred)
                .forward,
            300.
        );
        c.key(Key::code(KeyF), true);
        c.key(Key::code(KeyF), false);
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred)
                .side,
            -300.
        );
        c.wheel(1.);
        assert!(
            c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred)
                .held(JUMP)
        );
        assert!(
            !c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred)
                .held(JUMP)
        );
        c.key(Key::code(Space), true);
        c.wheel(1.);
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, true, carve_sim::TickRate::Hundred)
                .up,
            320.
        );
        c.wheel(-1.);
        assert!(
            c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred)
                .held(USE)
        );
        c.clear();
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred),
            UserCmd::default()
        );
    }
    #[test]
    fn turnbinds_are_rate_aware_and_do_not_strafe() -> Result<()> {
        for rate in carve_sim::TickRate::ALL {
            let mut bindings = Bindings::default();
            bindings.import("bind j +left\nbind k +right\ncl_yawspeed 300")?;
            let mut c = Controls::new(bindings, 0., 0.);
            let left = Key::code(KeyJ);
            c.key(left, true);
            let first = c.sample_mode(carve_sim::Mode::Surf, false, rate);
            assert!(first.held(TURN_LEFT));
            assert_eq!(first.side, 0.);
            let step = 300. * rate.dt();
            assert_eq!(first.yaw, step * 0.5);
            assert_eq!(
                c.sample_mode(carve_sim::Mode::Surf, false, rate).yaw,
                step * 1.5
            );
            c.key(left, false);
            c.key(Key::code(KeyK), true);
            c.key(Key::code(ShiftLeft), true);
            let r = c.sample_mode(carve_sim::Mode::Surf, false, rate);
            assert!(r.held(TURN_RIGHT));
            assert!((r.yaw - step * (1.5 - 0.335)).abs() < 1e-5);
            c.clear();
            assert_eq!(c.sample_mode(carve_sim::Mode::Surf, false, rate).yaw, r.yaw);
        }
        Ok(())
    }

    #[test]
    fn bhop_ignores_turn_keys_without_swallowing_mouse_or_strafe() {
        for rate in carve_sim::TickRate::ALL {
            for turn in [ArrowLeft, ArrowRight] {
                let mut c = Controls::new(Bindings::default(), 0., 10.);
                c.key(Key::code(turn), true);
                c.key(Key::code(KeyD), true);
                c.motion((31., 0.));
                let yaw = c.look()[1];
                for _ in 0..2 {
                    let cmd = c.sample_mode(carve_sim::Mode::Bhop, false, rate);
                    assert_eq!(cmd.yaw, yaw);
                    assert!(!cmd.held(TURN_LEFT | TURN_RIGHT));
                    assert!(cmd.side > 0.);
                }
            }
        }
    }

    #[test]
    fn mouse_is_raw_and_render_look_does_not_consume_a_tick() {
        let mut c = Controls::new(
            Bindings {
                sensitivity: 1.25,
                ..Default::default()
            },
            0.,
            0.,
        );
        c.motion((10., -40.));
        c.motion((30., 0.));
        let [pitch, yaw] = c.look();
        assert!((pitch + 1.1).abs() < 0.00001);
        assert_eq!(c.look(), [pitch, yaw]);
        assert_eq!(
            c.sample_mode(carve_sim::Mode::Surf, false, carve_sim::TickRate::Hundred),
            UserCmd::look(pitch, yaw)
        );
        c.motion((f64::NAN, -1e10));
        assert_eq!(c.look(), [-89., yaw]);
        c.aim(0., 172.);
        c.motion((-800., 0.));
        assert_eq!(c.look(), [0., -166.]);
    }
}

#[test]
fn score_cursor_is_direct_on_watch_and_peek_consumes_mouse_binds_but_preserves_jump() {
    let mut c = Controls::default();
    let tab = Key::code(KeyCode::Tab);
    c.key(tab, true);
    assert!(c.scores() && c.owner() == InputOwner::Peek && !c.score_cursor());
    for button in [MouseButton::Left, MouseButton::Right] {
        c.key(Key::mouse(button), true);
        assert_eq!(c.buttons(), 0);
    }
    c.wheel(1.);
    assert_ne!(c.buttons() & JUMP, 0);
    c.unlock_scores();
    c.show_page(2);
    assert!(c.score_cursor());
    c.key(tab, false);
    assert!(!c.score_cursor() && c.score_page() == 0);
    c.route(InputOwner::Watch);
    c.key(tab, true);
    assert!(c.score_cursor() && !c.scores_unlocked());
    c.key(tab, false);
    assert!(!c.score_cursor() && c.owner() == InputOwner::Watch);
}

#[test]
fn checkpoint_hints_resolve_commands_and_aliases_without_touching_course_keys() -> anyhow::Result<()>
{
    use winit::keyboard::KeyCode::*;
    let mut b = Bindings::default();
    let course = b.course_hints();
    assert_eq!(
        b.practice_hints(),
        [F5, F6, F9, F10].map(|key| Key::code(key).label())
    );
    for (old, new, command) in [
        (F5, KeyX, "!saveloc"),
        (F6, KeyC, "!tele"),
        (F9, KeyJ, "!teleprev"),
        (F10, KeyK, "!telenext"),
    ] {
        b.rebind(Some(Key::code(old)), Some(Key::code(new)), command)?;
    }
    assert_eq!(
        b.practice_hints(),
        [KeyX, KeyC, KeyJ, KeyK].map(|key| Key::code(key).label())
    );
    assert_eq!(b.course_hints(), course);
    Ok(())
}
