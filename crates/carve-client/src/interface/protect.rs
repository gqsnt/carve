use super::*;
use crate::input::Button;
use carve_net::Readout;
use carve_plugins::Stance;
use carve_sim::game::Phase;
use std::time::Instant;

const HOLD: Duration = Duration::from_millis(350);
const DOUBLE_TAP: Duration = Duration::from_millis(1500);
const REPEAT: Duration = Duration::from_secs(3);
const WHEEL_GAP: Duration = Duration::from_millis(250);

/// A matching local observation alone cannot identify a run. In particular,
/// fast rearm can return an identical snapshot while changing the server serial.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActionEpoch {
    world: u32,
    view: u32,
    attempt: Option<u64>,
    local: u64,
    interaction: u64,
}

impl Game {
    pub fn action_epoch(&self) -> ActionEpoch {
        ActionEpoch {
            world: self.view.world_epoch,
            view: self.view.view_epoch,
            attempt: if self.view.hud.watching.is_none() {
                self.context().and_then(|card| card.attempt)
            } else {
                None // A borrowed camera can carry a different runner's serial.
            },
            local: self.local_generation(),
            interaction: self.controls.generation(),
        }
    }

    pub fn request(&mut self, action: Intent, button: Option<Button>, now: Instant) -> Intent {
        if action == Intent::None {
            return action;
        }
        if !Protection::deep(self.stance(), self.view.hud) {
            self.controls.cancel_confirmation();
            return action;
        }
        let epoch = self.action_epoch();
        self.controls
            .protection_mut()
            .confirm(action, button, epoch, now)
    }

    pub fn poll_protection(&mut self, now: Instant) -> Intent {
        if self.controls.protection_mut().pending.is_none() {
            return Intent::None;
        }
        if !Protection::deep(self.stance(), self.view.hud) {
            self.controls.cancel_confirmation();
            return Intent::None;
        }
        let epoch = self.action_epoch();
        self.controls.protection_mut().poll(epoch, now)
    }
}

struct Pending {
    button: Option<Button>,
    released: bool,
    started: Instant,
    last_event: Instant,
    action: Intent,
    epoch: ActionEpoch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Confirmation {
    Hold(f32),
    PressAgain,
    Repeat,
}

#[derive(Default)]
pub(crate) struct Protection {
    pending: Option<Pending>,
}

impl Protection {
    fn deep(stance: Stance, hud: Readout) -> bool {
        stance == Stance::Run
            && hud.phase == Phase::Running
            && (hud.elapsed_ns > 5_000_000_000 || hud.stage > 1)
    }

    fn confirm(
        &mut self,
        action: Intent,
        button: Option<Button>,
        epoch: ActionEpoch,
        now: Instant,
    ) -> Intent {
        let prior = self.pending.take();
        if !action.protected() {
            return action;
        }
        if let Some(mut p) = prior
            && p.button == button
            && p.action.same_effect(&action)
            && p.epoch == epoch
        {
            let elapsed = now.saturating_duration_since(p.started);
            if button.is_some() {
                if !p.released {
                    // A repeat event neither confirms nor restarts a hold.
                    self.pending = Some(p);
                    return Intent::None;
                }
                if now.saturating_duration_since(p.last_event) <= DOUBLE_TAP {
                    return action;
                }
            } else if elapsed <= REPEAT {
                if now.saturating_duration_since(p.last_event) < WHEEL_GAP {
                    p.last_event = now;
                    self.pending = Some(p);
                    return Intent::None;
                }
                return action;
            }
        }
        self.pending = Some(Pending {
            button,
            released: false,
            started: now,
            last_event: now,
            action,
            epoch,
        });
        Intent::None
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }
    pub fn release(&mut self, button: Button, now: Instant) {
        if let Some(p) = &mut self.pending
            && p.button == Some(button)
            && !p.released
            && now.saturating_duration_since(p.started) < HOLD
        {
            p.released = true;
            p.last_event = now;
        }
        // At or beyond HOLD a slow frame may not yet have polled the
        // completed hold. Leave it ready for the next validated poll.
    }
    pub fn prompt(&self, now: Instant) -> Option<Confirmation> {
        let p = self.pending.as_ref()?;
        let elapsed = now.saturating_duration_since(p.started);
        match p.button {
            Some(_) if p.released => (now.saturating_duration_since(p.last_event) <= DOUBLE_TAP)
                .then_some(Confirmation::PressAgain),
            Some(_) => Some(Confirmation::Hold(
                (elapsed.as_secs_f32() / HOLD.as_secs_f32()).min(1.),
            )),
            None => (elapsed <= REPEAT).then_some(Confirmation::Repeat),
        }
    }
    fn poll(&mut self, epoch: ActionEpoch, now: Instant) -> Intent {
        if let Some(p) = &self.pending {
            let elapsed = now.saturating_duration_since(p.started);
            if p.epoch != epoch
                || p.button.is_none() && elapsed > REPEAT
                || p.released && now.saturating_duration_since(p.last_event) > DOUBLE_TAP
            {
                self.cancel();
            } else if p.button.is_some() && !p.released && elapsed >= HOLD {
                let action = p.action;
                self.cancel();
                return action;
            }
        }
        Intent::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::InputOwner;
    use carve_net::{
        menu::{Choice, Kind},
        world::Navigate,
    };
    fn epoch(local: u64) -> ActionEpoch {
        ActionEpoch {
            local,
            ..Default::default()
        }
    }

    #[test]
    fn intentional_spectate_exits_return_input_to_play() {
        for line in [
            "!spec live 42",
            "!spec LIVE runner",
            "sm_spec visitor",
            "!world 5",
        ] {
            assert!(
                Intent::command(Text::from(line).unwrap()).leaves_room(),
                "{line}"
            );
        }
        for line in [
            "!spec",
            "!spec off",
            "!spec wr",
            "!spec #2",
            "!spec next",
            "!spec live prev",
            "!ghost inspect s1",
            "!seek tick 8",
        ] {
            assert!(
                !Intent::command(Text::from(line).unwrap()).leaves_room(),
                "{line}"
            );
        }
        for line in ["!spec", "!spec NONE", "!r"] {
            assert!(Intent::command(Text::from(line).unwrap()).back(Stance::Spectate));
        }
        for line in ["!spec #1", "!spec next", "!seek back", "!p extra"] {
            assert!(!Intent::command(Text::from(line).unwrap()).back(Stance::Spectate));
        }
    }

    #[test]
    fn rejected_practice_keeps_the_watch_pointer_and_scrubber() {
        use crate::input::{Controls, Key};
        use crate::interface::Scrub;
        let ui = Interface::default();
        let mut game = crate::game::Game::local(
            crate::test_level::cinema(carve_db::Sqlite::memory().unwrap()).unwrap(),
            Default::default(),
        )
        .unwrap();
        game.view.playback = Some(carve_net::ReplayTimeline {
            tick: 20,
            last: 100,
            quarters: 0,
            cin: false,
        });
        let mut controls = Controls::default();
        let key = Key::code(KeyCode::KeyW);
        let now = Instant::now();
        for line in [
            "!p",
            "!practice",
            "!tele",
            "!tele 2",
            "!teleprev",
            "!telenext",
        ] {
            controls.route(InputOwner::Watch);
            let request = Intent::command(Text::from(line).unwrap());
            assert!(!request.back(Stance::Spectate));
            assert!(request.enters_practice_from_spectate(Stance::Spectate));
            controls.route(request.command_owner(Stance::Spectate).unwrap());
            controls.arm_practice_reclaim(now);
            // Rejected !p keeps Stance::Spectate: Watch, pointer and scrubber stay intact.
            assert!(!controls.confirm_practice_reclaim(Stance::Spectate, now));
            controls.play_press(key, Stance::Spectate);
            assert_eq!(controls.owner(), InputOwner::Watch);
            assert_eq!(controls.input_mode(true, false), ModalInput::Pointer);
            assert_eq!(
                Scrub::hit(&game, &ui, [1600., 900.], [800., 824.]),
                Some(Scrub::Tick(50))
            );
            controls.key(key, false);
            // Confirmed !p transitions to Stance::Practice: immediate recapture for mouse-look.
            assert!(controls.confirm_practice_reclaim(Stance::Practice, now));
            assert_eq!(controls.owner(), InputOwner::Play);
            assert_eq!(controls.input_mode(true, false), ModalInput::Captured);
        }
        let noclip = Intent::command(Text::from("!noclip").unwrap());
        controls.route(InputOwner::Watch);
        assert!(!noclip.enters_practice_from_spectate(Stance::Spectate));
        assert_eq!(noclip.command_owner(Stance::Spectate), None);
        assert!(!controls.confirm_practice_reclaim(Stance::Spectate, now));
        assert_eq!(controls.owner(), InputOwner::Watch);
        // Unsolicited lost-target drop to Run never steals capture, while mouse wheel/click reclaim Play.
        controls.route(InputOwner::Watch);
        assert!(!controls.confirm_practice_reclaim(Stance::Run, now));
        assert_eq!(controls.owner(), InputOwner::Watch);
        controls.play_wheel(1.0, 0, Stance::Run);
        assert_eq!(controls.owner(), InputOwner::Play);
        controls.route(InputOwner::Watch);
        controls.play_press(
            Key::mouse(winit::event::MouseButton::Left),
            Stance::Practice,
        );
        assert_eq!(controls.owner(), InputOwner::Play);
    }

    #[test]
    fn deep_run_guards_only_transitions_and_never_acts_on_a_new_attempt() {
        let mut hud = Readout {
            phase: Phase::Running,
            elapsed_ns: 5_000_000_000,
            stage: 1,
            ..Default::default()
        };
        assert!(!Protection::deep(Stance::Run, hud));
        hud.stage = 2;
        assert!(Protection::deep(Stance::Run, hud));
        hud.stage = 1;
        hud.elapsed_ns += 1;
        assert!(Protection::deep(Stance::Run, hud));
        for stance in [Stance::Practice, Stance::Spectate] {
            assert!(!Protection::deep(stance, hud));
        }
        for phase in [Phase::Ready, Phase::Invalid, Phase::Finished] {
            hud.phase = phase;
            assert!(!Protection::deep(Stance::Run, hud));
        }
        for (s, protected) in [
            ("!p", true),
            ("!tele 2", true),
            ("!s2 p", true),
            ("!N", true),
            ("!noclip triggers", false),
            ("!n tp off", false),
            ("!follow", true),
            ("!vote 1", false),
            ("!1", false),
            ("sm_spec wr", true),
            ("/replay", true),
            ("!bot", true),
            ("!r", true),
            ("!main", true),
            ("!b1", true),
            ("!channel 2", true),
            ("!world 9", true),
            ("!style scroll", true),
            ("!style", false),
            ("!zone start", true),
            ("!zone box start 0 0 0 64 64 64", true),
            ("!zone delete cp 1", true),
            ("!zone save", true),
            ("!zone new start", false),
            ("!zone grow +x", false),
            ("!zone undo", false),
            ("!zone cancel", false),
            ("!zone", false),
            ("!zones", false),
            ("!nominate surf_test", false),
            ("!spec off", false),
            ("!spec STOP", false),
            ("!spec #5", true),
            ("!spec next", true),
            ("!spec G6", true),
            ("!delsave 3", false),
            ("!clearsaves", false),
            ("!s34oops", false),
            ("/world !n", false),
            ("say /end", false),
            ("say noclip is fun", false),
            ("say !p", false),
            ("!save", false),
            ("!ghost", false),
        ] {
            let action = Intent::command(Text::from(s).unwrap());
            assert_eq!(action.protected(), protected, "{s}");
            let key = Button::Code(KeyCode::F2);
            let mut guard = Protection::default();
            let start = Instant::now();
            let end = start + HOLD;
            if !protected {
                assert_eq!(guard.confirm(action, None, epoch(5), start), action);
                assert_eq!(guard.confirm(action, Some(key), epoch(5), start), action);
                assert_eq!(guard.prompt(start), None);
                continue;
            }
            assert_eq!(
                guard.confirm(action, Some(key), epoch(5), start),
                Intent::None
            );
            assert_eq!(
                guard.prompt(start + HOLD / 2),
                Some(Confirmation::Hold(0.5))
            );
            assert_eq!(
                guard.poll(epoch(5), end - Duration::from_millis(1)),
                Intent::None
            );
            guard.release(key, end - Duration::from_millis(1));
            assert_eq!(guard.poll(epoch(5), end), Intent::None);
            assert_eq!(guard.prompt(end), Some(Confirmation::PressAgain));
            guard.cancel();
            assert_eq!(
                guard.confirm(action, Some(key), epoch(5), start),
                Intent::None
            );
            assert_eq!(guard.poll(epoch(6), end), Intent::None);
            assert_eq!(
                guard.confirm(action, Some(key), epoch(6), start),
                Intent::None
            );
            assert_eq!(guard.poll(epoch(6), end), action);
            assert_eq!(guard.poll(epoch(6), end), Intent::None);
        }
    }
    #[test]
    fn protected_bind_confirms_only_a_full_hold_or_a_fresh_second_press() -> Result<()> {
        let key = Button::Code(KeyCode::KeyR);
        let other = Button::Code(KeyCode::KeyP);
        let action = Intent::command(Text::from("!r")?);
        let t = Instant::now();
        let up = t + Duration::from_millis(120);
        let late = up + DOUBLE_TAP + Duration::from_nanos(1);
        let tap = || {
            let mut p = Protection::default();
            assert_eq!(p.confirm(action, Some(key), epoch(7), t), Intent::None);
            p.release(key, up);
            assert_eq!(p.prompt(up), Some(Confirmation::PressAgain));
            p
        };
        let mut p = tap();
        assert_eq!(p.poll(epoch(7), t + HOLD), Intent::None);
        p.release(key, up + HOLD);
        assert_eq!(p.prompt(late), None);
        assert_eq!(p.poll(epoch(7), late), Intent::None);
        assert!(p.pending.is_none());
        assert_eq!(
            tap().confirm(action, Some(key), epoch(7), late),
            Intent::None
        );
        for delay in [Duration::from_millis(40), DOUBLE_TAP] {
            let mut p = tap();
            assert_eq!(p.confirm(action, Some(key), epoch(7), up + delay), action);
            assert_eq!(p.poll(epoch(7), up + delay + HOLD), Intent::None);
        }
        let mut p = Protection::default();
        for dt in [0, 100, 349] {
            assert_eq!(
                p.confirm(action, Some(key), epoch(7), t + Duration::from_millis(dt)),
                Intent::None
            );
        }
        assert_eq!(p.poll(epoch(7), t + HOLD), action);
        assert_eq!(p.poll(epoch(7), t + HOLD), Intent::None);
        let mut p = tap();
        assert_eq!(p.poll(epoch(8), up), Intent::None);
        assert!(p.pending.is_none());
        assert_eq!(tap().confirm(action, Some(key), epoch(8), up), Intent::None);
        let mut p = tap();
        assert_eq!(p.confirm(action, Some(other), epoch(7), up), Intent::None);
        assert_eq!(p.confirm(action, Some(key), epoch(7), up), Intent::None);
        assert_eq!(
            p.confirm(
                Intent::Overlay,
                Some(Button::Code(KeyCode::Escape)),
                epoch(7),
                up
            ),
            Intent::Overlay
        );
        assert!(p.pending.is_none());
        Ok(())
    }

    #[test]
    fn aliases_confirm_only_identical_effects_and_valid_commands() -> Result<()> {
        let start = Instant::now();
        for (one, two, yes) in [
            ("!r", "/SM_RESTART", true),
            ("!tele 2", "sm_tele  2", true),
            ("!tele 2", "!tele 3", false),
            ("!s2", "!s2 p", false),
            ("!s2 practice", "!s2 repeat", true),
            ("!spec live James", "!spec live Jane", false),
            ("!spec live 3", "!spec record 3", false),
            ("!follow", "!world 2", false),
        ] {
            let first = Intent::command(Text::from(one)?);
            let second = Intent::command(Text::from(two)?);
            let mut p = Protection::default();
            assert!(first.protected() && second.protected(), "{one} / {two}");
            assert_eq!(p.confirm(first, None, epoch(1), start), Intent::None);
            assert_eq!(
                p.confirm(second, None, epoch(1), start + WHEEL_GAP),
                if yes { second } else { Intent::None },
                "{one} / {two}"
            );
        }
        for line in ["", "!", "!s2 bad", "!r\n!p", "sm_"] {
            assert_eq!(Intent::command(Text::from(line)?), Intent::InvalidCommand);
        }
        for line in ["!spec record 8", "!spec report 8", "!ghost inspect 8"] {
            let intent = Intent::panel(Text::from(line)?);
            assert!(intent.protected() && intent.watch() && intent.resets_finish());
            assert!(!intent.leaves_room());
        }
        for line in ["!follow", "!world 2", "!spec live 4", "!channel 8"] {
            let intent = Intent::command(Text::from(line)?);
            assert!(intent.transfer_request() && intent.protected() && intent.leaves_room());
        }
        Ok(())
    }

    #[test]
    fn authoritative_rearm_and_local_transitions_cancel_stale_gestures() -> Result<()> {
        let mut game = Game::local(
            crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
            Default::default(),
        )?;
        let mut ui = Interface::default();
        let key = Button::Code(KeyCode::KeyR);
        let reset = Intent::command(Text::from("!r")?);
        let at = Instant::now();
        game.view.hud.phase = Phase::Running;
        game.view.hud.elapsed_ns = 6_000_000_000;
        for change in 0..7 {
            for pressed in [None, Some(key)] {
                game.test_card = Some(carve_net::CourseContext {
                    attempt: Some(7),
                    ..Default::default()
                });
                let before = game.action_epoch();
                assert_eq!(game.request(reset, pressed, at), Intent::None);
                match change {
                    0 => game.test_card.as_mut().unwrap().attempt = Some(8),
                    1 => game.test_card.as_mut().unwrap().attempt = None,
                    2 => game.view.world_epoch += 1,
                    3 => game.view.view_epoch += 1,
                    4 => ui.dispatched(&mut game, &reset),
                    5 => ui.blur(&mut game),
                    _ => {
                        ui.open(&mut game, ClientModal::Console);
                        ui.open(&mut game, ClientModal::Play);
                    }
                }
                assert_ne!(before, game.action_epoch());
                assert_eq!(game.poll_protection(at + HOLD), Intent::None);
                assert_eq!(game.controls.confirmation(at + HOLD), None);
                assert_eq!(game.request(reset, pressed, at + HOLD), Intent::None);
                game.controls.cancel_confirmation();
            }
        }
        Ok(())
    }

    #[test]
    fn crossing_finish_cancels_both_protected_bind_gestures() -> Result<()> {
        let mut game = Game::local(
            crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
            Default::default(),
        )?;
        let key = Button::Code(KeyCode::KeyR);
        let action = Intent::command(Text::from("!r")?);
        let t = Instant::now();
        for released in [false, true] {
            game.view.hud.phase = Phase::Running;
            game.view.hud.elapsed_ns = 6_000_000_000;
            assert_eq!(game.request(action, Some(key), t), Intent::None);
            if released {
                game.controls.release_confirmation(key, t);
            }
            game.view.hud.phase = Phase::Finished;
            assert_eq!(game.poll_protection(t + HOLD), Intent::None);
            assert_eq!(game.controls.confirmation(t + HOLD), None);
        }
        Ok(())
    }

    #[test]
    fn typed_and_wheel_confirm_only_the_same_action_and_attempt_within_three_seconds() -> Result<()>
    {
        use crate::input::{Controls, Key};
        let mut controls = Controls::default();
        controls.bindings.rebind(None, Some(Key::WHEEL_UP), "!p")?;
        let Some(Event::Command(line)) = controls.wheel(1.) else {
            panic!("missing wheel bind")
        };
        let start = Instant::now();
        let other = Intent::command(Text::from("!n")?);
        // A server-side map sheet pick only nominates. An actual local
        // map change and Hub navigation are distinct protected intents.
        let nomination = Intent::Ask(
            carve_net::menu::Ask {
                generation: 1,
                choice: Choice::Pick(2),
            },
            Kind::Maps,
        );
        assert!(!nomination.protected());
        for action in [
            Intent::command(line),
            Intent::command(Text::from("!zone end")?),
            Intent::command(Text::from("!s2")?),
            Intent::command(Text::from("!tele 2")?),
            Intent::Navigate(Navigate::Channel(2)),
            Intent::Navigate(Navigate::World(3)),
            Intent::Ask(
                carve_net::menu::Ask {
                    generation: 1,
                    choice: Choice::Pick(2),
                },
                Kind::Saves,
            ),
            Intent::Ask(
                carve_net::menu::Ask {
                    generation: 1,
                    choice: Choice::Alternate,
                },
                Kind::Styles,
            ),
            Intent::Map(Text::from("surf_test")?),
        ] {
            let mut guard = Protection::default();
            assert_eq!(guard.confirm(action, None, epoch(5), start), Intent::None);
            assert_eq!(guard.prompt(start), Some(Confirmation::Repeat));
            assert_eq!(guard.poll(epoch(5), start + HOLD), Intent::None);
            guard.release(Button::Code(KeyCode::Enter), start + HOLD);
            assert_eq!(
                guard.confirm(action, None, epoch(5), start + REPEAT),
                action
            );
            assert_eq!(guard.prompt(start + REPEAT), None);
            assert_eq!(guard.confirm(action, None, epoch(5), start), Intent::None);
            assert_eq!(guard.confirm(other, None, epoch(5), start), Intent::None);
            assert_eq!(guard.confirm(action, None, epoch(5), start), Intent::None);
            assert_eq!(guard.confirm(action, None, epoch(6), start), Intent::None);
            assert_eq!(guard.poll(epoch(7), start), Intent::None);
            assert_eq!(guard.prompt(start), None);
            assert_eq!(guard.confirm(action, None, epoch(7), start), Intent::None);
            let expired = start + REPEAT + Duration::from_nanos(1);
            assert_eq!(guard.prompt(expired), None);
            assert_eq!(guard.confirm(action, None, epoch(7), expired), Intent::None);
            // Continuous scroll / momentum (events every 80 ms for 400 ms) must never
            // self-confirm without a >= 250 ms quiet gap between gestures.
            for step in 1..=5 {
                assert_eq!(
                    guard.confirm(
                        action,
                        None,
                        epoch(7),
                        expired + Duration::from_millis(step * 80)
                    ),
                    Intent::None
                );
            }
            assert_eq!(
                guard.confirm(
                    action,
                    None,
                    epoch(7),
                    expired + Duration::from_millis(400 + 249)
                ),
                Intent::None
            );
            // Pausing >= 250 ms after the last event confirms within REPEAT.
            assert_eq!(
                guard.confirm(
                    action,
                    None,
                    epoch(7),
                    expired + Duration::from_millis(400 + 249 + 260)
                ),
                action
            );
            // Continuous events must not reset `started` past REPEAT (3 s).
            assert_eq!(guard.confirm(action, None, epoch(7), start), Intent::None);
            for step in 1..=36 {
                assert_eq!(
                    guard.confirm(
                        action,
                        None,
                        epoch(7),
                        start + Duration::from_millis(step * 80)
                    ),
                    Intent::None
                );
            }
            assert_eq!(
                guard.confirm(
                    action,
                    None,
                    epoch(7),
                    start + Duration::from_millis(36 * 80 + 260)
                ),
                Intent::None
            );
            assert_eq!(guard.confirm(action, None, epoch(7), start), Intent::None);
            assert_eq!(
                guard.confirm(action, None, epoch(7), start + Duration::from_millis(300)),
                action
            );
        }
        Ok(())
    }
}
