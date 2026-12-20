use super::*;

/// Input ownership changes only at a local input boundary. A received
/// camera, sheet or scoreboard can never decide pointer capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputOwner {
    #[default]
    Play,
    Peek,
    Typing,
    Overlay,
    Watch,
}

impl InputOwner {
    pub fn captures(self) -> bool {
        matches!(self, Self::Play | Self::Peek)
    }
}

/// Only movement presses admitted during play are eligible to survive an
/// editor. Keys first pressed in a text field never join this set.
#[derive(Default)]
pub struct PhysicalInput {
    directions: arrayvec::ArrayVec<Key, 32>,
    pub(super) scores: arrayvec::ArrayVec<Key, 32>,
}
impl PhysicalInput {
    pub(super) fn admit(&mut self, key: Key) {
        if !self.directions.contains(&key) {
            let _ = self.directions.try_push(key);
        }
    }
    pub(super) fn release(&mut self, key: Key) {
        self.directions.retain(|v| v.button != key.button);
        self.scores.retain(|v| v.button != key.button);
    }
}

const PRACTICE_RECLAIM_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

impl Controls {
    /// Arm one-shot recapture after an explicit local `!p` from Spectate.
    /// Rejected requests leave stance in Spectate so Watch keeps ownership;
    /// unsolicited lost-target disconnects never arm this window.
    pub fn arm_practice_reclaim(&mut self, now: std::time::Instant) {
        self.practice_reclaim = Some(now + PRACTICE_RECLAIM_WINDOW);
    }

    pub fn cancel_practice_reclaim(&mut self) {
        self.practice_reclaim = None;
    }

    pub fn confirm_practice_reclaim(
        &mut self,
        stance: carve_plugins::Stance,
        in_play_modal: bool,
        now: std::time::Instant,
    ) -> bool {
        let Some(deadline) = self.practice_reclaim else {
            return false;
        };
        if self.owner != InputOwner::Watch || !in_play_modal || now > deadline {
            self.practice_reclaim = None;
            return false;
        }
        if stance == carve_plugins::Stance::Practice {
            self.practice_reclaim = None;
            self.route(InputOwner::Play);
            return true;
        }
        if stance == carve_plugins::Stance::Run {
            self.practice_reclaim = None;
        }
        false
    }

    fn reclaims_play(&self, key: Key) -> bool {
        let bound = self.bound_key(key);
        self.bindings.entries.iter().any(|e| {
            e.key == bound
                && match &e.action {
                    Action::Hold(_) | Action::Select(_) => true,
                    Action::Command(cmd) => carve_net::Text::from(cmd)
                        .ok()
                        .is_none_or(|line| !crate::interface::Intent::Command(line).watch()),
                    _ => false,
                }
        })
    }

    /// A target can disappear or decline a request. Only the next local
    /// movement, weapon, or non-watch play input may reclaim Play, never an
    /// unsolicited snapshot.
    pub fn play_press(&mut self, key: Key, stance: carve_plugins::Stance) -> Option<Event> {
        if self.owner == InputOwner::Watch
            && stance != carve_plugins::Stance::Spectate
            && self.reclaims_play(key)
        {
            self.route(InputOwner::Play);
        }
        self.key(key, true)
    }

    pub fn play_wheel(
        &mut self,
        delta: f64,
        mods: u8,
        stance: carve_plugins::Stance,
    ) -> Option<Event> {
        if !delta.is_finite() || delta == 0. {
            return None;
        }
        let key = if delta > 0. {
            Key::WHEEL_UP
        } else {
            Key::WHEEL_DOWN
        };
        if self.owner == InputOwner::Watch
            && stance != carve_plugins::Stance::Spectate
            && self.reclaims_play(key.chord(mods))
        {
            self.route(InputOwner::Play);
        }
        self.wheel_chord(delta, mods)
    }

    /// Only accepted presses survive the loading overlay. A release there
    /// (or a focus loss) removes the key before destination activation.
    pub fn arrive(&mut self, watching: bool) {
        for e in &mut self.bindings.entries {
            if matches!(e.action, Action::Scores) {
                e.down = self.physical.scores.contains(&e.key);
            }
        }
        self.route(if watching {
            InputOwner::Watch
        } else {
            InputOwner::Peek
        });
    }

    pub fn route(&mut self, owner: InputOwner) {
        self.practice_reclaim = None;
        let [pitch, yaw] = self.look();
        self.aim(pitch, yaw);
        self.owner = owner;
        self.score_page = 0;
        self.scores = false;
        self.score_pointer = false;
        self.held = 0;
        self.pressed = 0;
        self.released = 0;
        for e in &mut self.bindings.entries {
            // Commit resynchronizes the current owner. Retain the actual
            // score presses so releases (including chords) still find them.
            if e.down
                && matches!(e.action, Action::Scores)
                && matches!(owner, InputOwner::Peek | InputOwner::Watch)
            {
                self.scores = true;
                continue;
            }
            e.down = false;
            if matches!(
                owner,
                InputOwner::Play | InputOwner::Typing | InputOwner::Peek
            ) && let Action::Hold(flag) = e.action
                && flag & (FORWARD | LEFT | BACK | RIGHT) != 0
                && self.physical.directions.contains(&e.key)
            {
                self.held |= flag;
                e.down = true;
            }
        }
        if owner == InputOwner::Peek && !self.scores {
            self.owner = InputOwner::Play;
        } else if owner == InputOwner::Watch {
            self.physical.directions.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;
    use std::time::Instant;
    #[test]
    fn tab_down_commit_then_release_or_focus_loss_clears_peek() {
        for owner in [InputOwner::Play, InputOwner::Watch] {
            for blur in [false, true] {
                let mut c = Controls::default();
                c.route(owner);
                c.key(Key::code(Tab), true);
                let held = if owner == InputOwner::Play {
                    InputOwner::Peek
                } else {
                    owner
                };
                assert!(c.scores);
                assert_eq!(c.owner, held);
                c.route(c.owner);
                assert!(c.scores);
                assert_eq!(c.owner, held);
                if blur {
                    c.clear();
                } else {
                    c.key(Key::code(Tab), false);
                }
                assert!(!c.scores);
                assert_eq!(c.owner, owner);
                c.key(Key::code(Tab), true);
                assert!(c.scores);
                c.key(Key::code(Tab), false);
                assert!(!c.scores);
                assert_eq!(c.owner, owner);
            }
        }
    }

    #[test]
    fn ten_thousand_input_transitions() {
        let mut c = Controls::new(Bindings::default(), 0., 0.);
        let w = Key::code(KeyW);
        let mut samples = Vec::with_capacity(10_000);
        for i in 0..10_000 {
            c.key(w, true);
            c.motion((0.7, -0.125));
            let look = c.look();
            let start = Instant::now();
            c.route(InputOwner::Typing);
            assert_eq!(c.buttons(), FORWARD);
            c.route(InputOwner::Overlay);
            assert_eq!(c.buttons(), 0);
            if i % 2 == 0 {
                c.key(w, false);
            }
            c.route(InputOwner::Play);
            samples.push(start.elapsed());
            assert_eq!(look, c.look());
            assert_eq!(c.buttons(), if i % 2 == 0 { 0 } else { FORWARD });
            c.key(w, false);
            c.route(InputOwner::Typing);
            c.key(w, false);
            c.route(InputOwner::Play);
            assert_eq!(c.buttons(), 0);
        }
        samples.sort_unstable();
        println!(
            "input open + close n=10000 p99={:?} snap=0 stuck=0",
            samples[9899]
        );
        assert!(samples[9899] < std::time::Duration::from_millis(1));
    }

    #[test]
    fn a_press_begun_in_an_editor_cannot_leak_into_play() {
        let mut c = Controls::default();
        for owner in [InputOwner::Typing, InputOwner::Overlay, InputOwner::Watch] {
            for code in [KeyW, KeyA, KeyS, KeyD, Space, Digit1] {
                c.route(owner);
                assert!(c.key(Key::code(code), true).is_none());
                assert_eq!(c.buttons(), 0);
                c.route(InputOwner::Play);
                assert_eq!(c.buttons(), 0);
                c.key(Key::code(code), false);
                assert_eq!(c.buttons(), 0);
            }
        }
        c.key(Key::code(KeyW), true);
        c.route(InputOwner::Typing);
        c.key(Key::code(KeyW), false);
        c.key(Key::code(KeyW), true);
        c.route(InputOwner::Play);
        assert_eq!(c.buttons(), 0);
    }

    #[test]
    fn tab_does_not_recapture_the_watch_cursor() {
        let mut c = Controls::new(Bindings::default(), 0., 0.);
        c.route(InputOwner::Watch);
        for down in [true, false] {
            c.key(Key::code(Tab), down);
            assert_eq!(c.scores, down);
            assert_eq!(c.owner, InputOwner::Watch);
            assert!(!c.owner.captures());
        }
    }

    #[test]
    fn digits_belong_to_bindings_in_play_and_peek() -> anyhow::Result<()> {
        let mut b = Bindings::default();
        for digit in 1..=9 {
            b.rebind(None, Key::parse(&digit.to_string()), "slot3")?;
        }
        let mut c = Controls::new(b, 0., 0.);
        for peek in [false, true] {
            c.key(Key::code(Tab), peek);
            for digit in 1..=9 {
                let key = Key::parse(&digit.to_string()).unwrap();
                c.key(key, true);
                c.key(key, false);
                assert_eq!(
                    c.sample_mode(carve_sim::Mode::Bhop, false, carve_sim::TickRate::Hundred)
                        .buttons,
                    Equip::Knife.bits()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn lost_target_waits_for_a_local_press_and_never_steals_a_digit() -> anyhow::Result<()> {
        use carve_plugins::Stance;
        use carve_sim::{Mode, TickRate};
        let mut c = Controls::default();
        for digit in 1..=9 {
            let key = Key::parse(&digit.to_string()).unwrap();
            c.bindings.rebind(None, Some(key), "slot3")?;
            for stance in [Stance::Run, Stance::Practice] {
                c.route(InputOwner::Watch);
                c.play_press(key, Stance::Spectate);
                c.key(key, false);
                assert_eq!(c.buttons(), 0);
                assert_eq!(c.owner, InputOwner::Watch);
                c.play_press(key, stance);
                c.key(key, false);
                assert_eq!(c.owner, InputOwner::Play);
                assert_eq!(
                    c.sample_mode(Mode::Bhop, false, TickRate::Hundred).buttons,
                    Equip::Knife.bits()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn chords_release_in_any_order() -> anyhow::Result<()> {
        for s in [
            "ctrl+shift+f2",
            "alt+mouse5",
            "ctrl+mwheeldown",
            "intlbackslash",
        ] {
            let k = Key::parse(s).unwrap();
            assert_eq!(k.token().as_deref(), Some(s));
            let mut c = Controls::default();
            c.bindings.rebind(None, Some(k), "+forward")?;
            c.key(k, true);
            assert!(c.buttons() & FORWARD != 0);
            c.key(k.chord(0), false);
            c.route(InputOwner::Play);
            assert_eq!(c.buttons(), 0);
        }
        Ok(())
    }
}
