use super::*;
use crate::input::{Button, InputOwner};
use carve_net::{
    Readout,
    menu::{Choice, Kind},
    world::Navigate,
};
use carve_plugins::{
    ReplayTarget, Stance,
    command::{Action, Command, CommandTable},
};
use carve_sim::game::Phase;
use std::time::Instant;

const HOLD: Duration = Duration::from_millis(350);
const DOUBLE_TAP: Duration = Duration::from_millis(1500);
const REPEAT: Duration = Duration::from_secs(3);
const WHEEL_GAP: Duration = Duration::from_millis(250);

impl Intent {
    pub(super) fn command(&self) -> Option<Command<'_>> {
        let (Self::Command(line) | Self::Panel(line)) = self else {
            return None;
        };
        CommandTable::parse(line).ok()
    }

    pub fn back(&self, stance: Stance) -> bool {
        self.command().is_some_and(|c| match c.action {
            Action::Restart | Action::Main | Action::Bonus => true,
            Action::Spectate | Action::Replay => {
                ReplayTarget::parse(c.args) == Some(ReplayTarget::Off)
                    || c.action == Action::Spectate
                        && c.args.is_empty()
                        && stance == Stance::Spectate
            }
            _ => false,
        })
    }

    pub fn enters_practice_from_spectate(&self, stance: Stance) -> bool {
        stance == Stance::Spectate
            && self.command().is_some_and(|c| {
                (c.action == Action::Practice && c.args.is_empty())
                    || matches!(
                        c.action,
                        Action::Teleport | Action::TeleportTo(_) | Action::Previous | Action::Next
                    )
            })
    }

    pub fn resets_finish(&self) -> bool {
        use Action::*;
        self.watch()
            || self.command().is_some_and(|c| {
                matches!(
                    c.action,
                    Restart
                        | Main
                        | Bonus
                        | Practice
                        | End
                        | Stage
                        | Teleport
                        | TeleportTo(_)
                        | Previous
                        | Next
                        | SetStyle(_)
                        | Shortcut(_)
                        | Follow
                ) || c.action == Noclip && c.args.is_empty()
            })
    }

    pub fn command_owner(&self, stance: Stance) -> Option<InputOwner> {
        if self.back(stance) {
            Some(InputOwner::Play)
        } else if self.watch() || self.enters_practice_from_spectate(stance) {
            // Practice can fail. Keep Watch until the server confirms Practice
            // or a local play input reclaims capture.
            Some(InputOwner::Watch)
        } else {
            None
        }
    }

    pub fn watch(&self) -> bool {
        match self {
            Self::Browse(carve_net::browse::Ask::SpecRecord { .. }) => true,
            Self::Ask(ask, _) => matches!(ask.choice, Choice::Watch(_)),
            Self::Navigate(Navigate::Watch(_)) => true,
            _ => self.command().is_some_and(|c| {
                matches!(c.action, Action::Spectate | Action::Replay)
                    && ReplayTarget::parse(c.args) != Some(ReplayTarget::Off)
                    || c.action == Action::Ghost
                        && c.args
                            .split_whitespace()
                            .next()
                            .is_some_and(|op| op.eq_ignore_ascii_case("inspect"))
            }),
        }
    }

    pub fn confirms_room_change(&self, game: &Game) -> bool {
        self.leaves_room()
            && game
                .status()
                .is_some_and(|s| s.place == carve_net::browse::Place::Solo)
            && (game.view.hud.saved > 0
                || game.view.hud.phase == Phase::Running
                || game
                    .tools()
                    .is_some_and(|t| t.saved.iter().any(Option::is_some) || t.finish.is_some()))
    }
    fn leaves_room(&self) -> bool {
        matches!(
            self,
            Self::Browse(carve_net::browse::Ask::Solo(_) | carve_net::browse::Ask::Leave)
                | Self::Navigate(_)
                | Self::Link(_)
                | Self::Map(_)
                | Self::Connect(_)
                | Self::Disconnect
                | Self::Quit
        ) || self.command().is_some_and(|c| {
            matches!(c.action, Action::Channel | Action::World | Action::Follow)
                || c.action == Action::Spectate
                    && !c.args.is_empty()
                    && !c.args.starts_with('#')
                    && !c.args.eq_ignore_ascii_case("pb")
                    && ReplayTarget::parse(c.args).is_none()
                    && !["live prev", "live next"]
                        .iter()
                        .any(|s| c.args.eq_ignore_ascii_case(s))
        })
    }
    pub fn transfer_request(&self) -> bool {
        matches!(
            self,
            Self::Navigate(_) | Self::Browse(carve_net::browse::Ask::Solo(_))
        ) || self.command().is_some_and(|c| {
            matches!(c.action, Action::Channel | Action::World | Action::Follow)
                || c.action == Action::Spectate && self.leaves_room()
        })
    }

    pub fn protected(&self) -> bool {
        use Action::*;
        match self {
            Self::Command(_) | Self::Panel(_) => self.command().is_some_and(|c| match c.action {
                Practice | End | Teleport | TeleportTo(_) | Previous | Next | Stage | Restart
                | Main | Bonus | SetStyle(_) | Shortcut(_) | Channel | World | Follow => true,
                Noclip => c.args.is_empty(),
                // A query only opens information. Placing a zone resets
                // the editor's proof and moves that runner to practice.
                Ghost => c
                    .args
                    .split_whitespace()
                    .next()
                    .is_some_and(|op| op.eq_ignore_ascii_case("inspect")),
                Style => !c.args.is_empty(),
                Zone => c
                    .args
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|word| word == "save" || !super::zone_editor::local(word)),
                Spectate | Replay => ReplayTarget::parse(c.args) != Some(ReplayTarget::Off),
                _ => false,
            }),
            Self::Browse(ask) => matches!(
                ask,
                carve_net::browse::Ask::SpecRecord { .. }
                    | carve_net::browse::Ask::Leave
                    | carve_net::browse::Ask::Solo(_)
            ),
            Self::Ask(ask, kind) => {
                matches!(ask.choice, Choice::Watch(_))
                    || (ask.choice == Choice::Alternate && *kind == Kind::Styles)
                    || matches!(ask.choice, Choice::Pick(_))
                        && matches!(kind, Kind::Saves | Kind::Styles)
            }
            Self::Navigate(_)
            | Self::Link(_)
            | Self::Map(_)
            | Self::Connect(_)
            | Self::Disconnect
            | Self::Quit => true,
            _ => false,
        }
    }
}

struct Pending {
    button: Option<Button>,
    released: bool,
    started: Instant,
    last_event: Instant,
    action: Intent,
    attempt: u64,
    board_epoch: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Confirmation {
    Hold(f32),
    PressAgain,
    Repeat,
}

#[derive(Default)]
pub struct Protection {
    pending: Option<Pending>,
}

impl Protection {
    fn deep(stance: Stance, hud: Readout) -> bool {
        stance == Stance::Run
            && hud.phase == Phase::Running
            && (hud.elapsed_ns > 5_000_000_000 || hud.stage > 1)
    }

    pub fn request(
        &mut self,
        game: &Game,
        action: Intent,
        button: Option<Button>,
        now: Instant,
    ) -> Intent {
        if action == Intent::None {
            return action;
        }
        if !Self::deep(game.stance(), game.view.hud) {
            self.cancel();
            return action;
        }
        self.score_state(game.controls.scores, game.view.world_epoch);
        let result = self.confirm(action, button, game.attempt(), now);
        if game.controls.scores
            && (action.watch()
                || matches!(
                    action,
                    Intent::Navigate(carve_net::world::Navigate::Channel(_))
                ))
            && button.is_none()
            && let Some(p) = &mut self.pending
        {
            p.board_epoch = Some(game.view.world_epoch);
        }
        result
    }

    pub fn score_state(&mut self, held: bool, epoch: u32) {
        if self
            .pending
            .as_ref()
            .and_then(|p| p.board_epoch)
            .is_some_and(|e| !held || e != epoch)
        {
            self.cancel();
        }
    }

    fn confirm(
        &mut self,
        action: Intent,
        button: Option<Button>,
        attempt: u64,
        now: Instant,
    ) -> Intent {
        let prior = self.pending.take();
        if !action.protected() {
            return action;
        }
        if let Some(mut p) = prior
            && p.button == button
            && p.action == action
            && p.attempt == attempt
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
            attempt,
            board_epoch: None,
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
    pub fn poll_game(&mut self, game: &Game, now: Instant) -> Intent {
        if !Self::deep(game.stance(), game.view.hud) {
            self.cancel();
            return Intent::None;
        }
        self.poll(game.attempt(), now)
    }

    fn poll(&mut self, attempt: u64, now: Instant) -> Intent {
        if let Some(p) = &self.pending {
            let elapsed = now.saturating_duration_since(p.started);
            if p.attempt != attempt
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
    #[test]
    fn intentional_spectate_exits_return_input_to_play() {
        for line in [
            "!spec live 42",
            "!spec LIVE runner",
            "sm_spec visitor",
            "!world 5",
        ] {
            assert!(
                Intent::Command(Text::from(line).unwrap()).leaves_room(),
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
                !Intent::Command(Text::from(line).unwrap()).leaves_room(),
                "{line}"
            );
        }
        for line in ["!spec", "!spec NONE", "!r"] {
            assert!(Intent::Command(Text::from(line).unwrap()).back(Stance::Spectate));
        }
        for line in ["!spec #1", "!spec next", "!seek back", "!p extra"] {
            assert!(!Intent::Command(Text::from(line).unwrap()).back(Stance::Spectate));
        }
    }

    #[test]
    fn rejected_practice_keeps_the_watch_pointer_and_scrubber() {
        use crate::input::{Controls, Key};
        use crate::render::hud::Scrub;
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
            let request = Intent::Command(Text::from(line).unwrap());
            assert!(!request.back(Stance::Spectate));
            assert!(request.enters_practice_from_spectate(Stance::Spectate));
            controls.route(request.command_owner(Stance::Spectate).unwrap());
            controls.arm_practice_reclaim(now);
            // Rejected !p keeps Stance::Spectate: Watch, pointer and scrubber stay intact.
            assert!(!controls.confirm_practice_reclaim(Stance::Spectate, true, now));
            controls.play_press(key, Stance::Spectate);
            assert_eq!(controls.owner, InputOwner::Watch);
            assert_eq!(
                ui.modal().input(true, controls.owner, false),
                ModalInput::Pointer
            );
            assert_eq!(
                Scrub::hit(&game, &ui, [1600., 900.], [800., 824.]),
                Some(Scrub::Tick(50))
            );
            controls.key(key, false);
            // Confirmed !p transitions to Stance::Practice: immediate recapture for mouse-look.
            assert!(controls.confirm_practice_reclaim(Stance::Practice, true, now));
            assert_eq!(controls.owner, InputOwner::Play);
            assert_eq!(
                ui.modal().input(true, controls.owner, false),
                ModalInput::Captured
            );
        }
        let noclip = Intent::Command(Text::from("!noclip").unwrap());
        controls.route(InputOwner::Watch);
        assert!(!noclip.enters_practice_from_spectate(Stance::Spectate));
        assert_eq!(noclip.command_owner(Stance::Spectate), None);
        assert!(!controls.confirm_practice_reclaim(Stance::Spectate, true, now));
        assert_eq!(controls.owner, InputOwner::Watch);
        // Unsolicited lost-target drop to Run never steals capture, while mouse wheel/click reclaim Play.
        controls.route(InputOwner::Watch);
        assert!(!controls.confirm_practice_reclaim(Stance::Run, true, now));
        assert_eq!(controls.owner, InputOwner::Watch);
        controls.play_wheel(1.0, 0, Stance::Run);
        assert_eq!(controls.owner, InputOwner::Play);
        controls.route(InputOwner::Watch);
        controls.play_press(
            Key::mouse(winit::event::MouseButton::Left),
            Stance::Practice,
        );
        assert_eq!(controls.owner, InputOwner::Play);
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
            let action = Intent::Command(Text::from(s).unwrap());
            assert_eq!(action.protected(), protected, "{s}");
            let key = Button::Code(KeyCode::F2);
            let mut guard = Protection::default();
            let start = Instant::now();
            let end = start + HOLD;
            if !protected {
                assert_eq!(guard.confirm(action, None, 5, start), action);
                assert_eq!(guard.confirm(action, Some(key), 5, start), action);
                assert_eq!(guard.prompt(start), None);
                continue;
            }
            assert_eq!(guard.confirm(action, Some(key), 5, start), Intent::None);
            assert_eq!(
                guard.prompt(start + HOLD / 2),
                Some(Confirmation::Hold(0.5))
            );
            assert_eq!(guard.poll(5, end - Duration::from_millis(1)), Intent::None);
            guard.release(key, end - Duration::from_millis(1));
            assert_eq!(guard.poll(5, end), Intent::None);
            assert_eq!(guard.prompt(end), Some(Confirmation::PressAgain));
            guard.cancel();
            assert_eq!(guard.confirm(action, Some(key), 5, start), Intent::None);
            assert_eq!(guard.poll(6, end), Intent::None);
            assert_eq!(guard.confirm(action, Some(key), 6, start), Intent::None);
            assert_eq!(guard.poll(6, end), action);
            assert_eq!(guard.poll(6, end), Intent::None);
        }
    }
    #[test]
    fn protected_bind_confirms_only_a_full_hold_or_a_fresh_second_press() -> Result<()> {
        let key = Button::Code(KeyCode::KeyR);
        let other = Button::Code(KeyCode::KeyP);
        let action = Intent::Command(Text::from("!r")?);
        let t = Instant::now();
        let up = t + Duration::from_millis(120);
        let late = up + DOUBLE_TAP + Duration::from_nanos(1);
        let tap = || {
            let mut p = Protection::default();
            assert_eq!(p.confirm(action, Some(key), 7, t), Intent::None);
            p.release(key, up);
            assert_eq!(p.prompt(up), Some(Confirmation::PressAgain));
            p
        };
        let mut p = tap();
        assert_eq!(p.poll(7, t + HOLD), Intent::None);
        p.release(key, up + HOLD);
        assert_eq!(p.prompt(late), None);
        assert_eq!(p.poll(7, late), Intent::None);
        assert!(p.pending.is_none());
        assert_eq!(tap().confirm(action, Some(key), 7, late), Intent::None);
        for delay in [Duration::from_millis(40), DOUBLE_TAP] {
            let mut p = tap();
            assert_eq!(p.confirm(action, Some(key), 7, up + delay), action);
            assert_eq!(p.poll(7, up + delay + HOLD), Intent::None);
        }
        let mut p = Protection::default();
        for dt in [0, 100, 349] {
            assert_eq!(
                p.confirm(action, Some(key), 7, t + Duration::from_millis(dt)),
                Intent::None
            );
        }
        assert_eq!(p.poll(7, t + HOLD), action);
        assert_eq!(p.poll(7, t + HOLD), Intent::None);
        let mut p = tap();
        assert_eq!(p.poll(8, up), Intent::None);
        assert!(p.pending.is_none());
        assert_eq!(tap().confirm(action, Some(key), 8, up), Intent::None);
        let mut p = tap();
        assert_eq!(p.confirm(action, Some(other), 7, up), Intent::None);
        assert_eq!(p.confirm(action, Some(key), 7, up), Intent::None);
        assert_eq!(
            p.confirm(Intent::Overlay, Some(Button::Code(KeyCode::Escape)), 7, up),
            Intent::Overlay
        );
        assert!(p.pending.is_none());
        Ok(())
    }

    #[test]
    fn crossing_finish_cancels_both_protected_bind_gestures() -> Result<()> {
        let mut game = Game::local(
            crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
            Default::default(),
        )?;
        let key = Button::Code(KeyCode::KeyR);
        let action = Intent::Command(Text::from("!r")?);
        let t = Instant::now();
        for released in [false, true] {
            game.view.hud.phase = Phase::Running;
            game.view.hud.elapsed_ns = 6_000_000_000;
            let mut guard = Protection::default();
            assert_eq!(guard.request(&game, action, Some(key), t), Intent::None);
            if released {
                guard.release(key, t);
            }
            game.view.hud.phase = Phase::Finished;
            assert_eq!(guard.poll_game(&game, t + HOLD), Intent::None);
            assert!(guard.pending.is_none());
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
        let other = Intent::Command(Text::from("!n")?);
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
            Intent::Command(line),
            Intent::Command(Text::from("!zone end")?),
            Intent::Command(Text::from("!s2")?),
            Intent::Command(Text::from("!tele 2")?),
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
            assert_eq!(guard.confirm(action, None, 5, start), Intent::None);
            assert_eq!(guard.prompt(start), Some(Confirmation::Repeat));
            assert_eq!(guard.poll(5, start + HOLD), Intent::None);
            guard.release(Button::Code(KeyCode::Enter), start + HOLD);
            assert_eq!(guard.confirm(action, None, 5, start + REPEAT), action);
            assert_eq!(guard.prompt(start + REPEAT), None);
            assert_eq!(guard.confirm(action, None, 5, start), Intent::None);
            assert_eq!(guard.confirm(other, None, 5, start), Intent::None);
            assert_eq!(guard.confirm(action, None, 5, start), Intent::None);
            assert_eq!(guard.confirm(action, None, 6, start), Intent::None);
            assert_eq!(guard.poll(7, start), Intent::None);
            assert_eq!(guard.prompt(start), None);
            assert_eq!(guard.confirm(action, None, 7, start), Intent::None);
            let expired = start + REPEAT + Duration::from_nanos(1);
            assert_eq!(guard.prompt(expired), None);
            assert_eq!(guard.confirm(action, None, 7, expired), Intent::None);
            // Continuous scroll / momentum (events every 80 ms for 400 ms) must never
            // self-confirm without a >= 250 ms quiet gap between gestures.
            for step in 1..=5 {
                assert_eq!(
                    guard.confirm(action, None, 7, expired + Duration::from_millis(step * 80)),
                    Intent::None
                );
            }
            assert_eq!(
                guard.confirm(action, None, 7, expired + Duration::from_millis(400 + 249)),
                Intent::None
            );
            // Pausing >= 250 ms after the last event confirms within REPEAT.
            assert_eq!(
                guard.confirm(
                    action,
                    None,
                    7,
                    expired + Duration::from_millis(400 + 249 + 260)
                ),
                action
            );
            // Continuous events must not reset `started` past REPEAT (3 s).
            assert_eq!(guard.confirm(action, None, 7, start), Intent::None);
            for step in 1..=36 {
                assert_eq!(
                    guard.confirm(action, None, 7, start + Duration::from_millis(step * 80)),
                    Intent::None
                );
            }
            assert_eq!(
                guard.confirm(
                    action,
                    None,
                    7,
                    start + Duration::from_millis(36 * 80 + 260)
                ),
                Intent::None
            );
            assert_eq!(guard.confirm(action, None, 7, start), Intent::None);
            assert_eq!(
                guard.confirm(action, None, 7, start + Duration::from_millis(300)),
                action
            );
        }
        Ok(())
    }
}
