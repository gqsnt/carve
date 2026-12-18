use super::*;
use crate::input::Button;
use carve_net::world::Navigate;
use carve_sim::game::{Phase, Readout, Stance};
use std::time::Instant;

const HOLD: Duration = Duration::from_millis(350);

impl Intent {
    fn word(&self) -> Text {
        let mut word = Text::new();
        if let Self::Command(line) = self {
            let line = line.strip_prefix("say ").unwrap_or(line).trim();
            if line.starts_with("/p ") {
                return word;
            }
            let cmd = line
                .trim_start_matches(['!', '/'])
                .split_ascii_whitespace()
                .next()
                .unwrap_or("");
            let _ = word.try_push_str(cmd);
            word.make_ascii_lowercase();
            if let Some(short) = word.strip_prefix("sm_") {
                return Text::from(short).unwrap_or_default();
            }
        }
        word
    }
    fn argument(&self) -> Option<&str> {
        let Self::Command(line) = self else {
            return None;
        };
        line.strip_prefix("say ")
            .unwrap_or(line)
            .split_ascii_whitespace()
            .nth(1)
    }
    pub fn back(&self, stance: Stance) -> bool {
        match self.word().as_str() {
            "r" | "restart" | "m" | "main" | "b" | "bonus" => true,
            "spec" | "spectate" | "bot" | "replay" => match self.argument() {
                Some("off" | "none" | "stop") => true,
                None => {
                    stance == Stance::Spectate
                        && matches!(self.word().as_str(), "spec" | "spectate")
                }
                _ => false,
            },
            _ => false,
        }
    }
    pub fn watch(&self) -> bool {
        matches!(
            self,
            Self::Ask(
                carve_net::menu::Ask {
                    choice: carve_net::menu::Choice::Watch(_),
                    ..
                },
                _
            )
        ) || matches!(
            self,
            Self::Navigate(Navigate::Watch(_) | Navigate::Record(_) | Navigate::Report(_))
        ) || matches!(self.word().as_str(), "bot" | "replay" | "spec" | "spectate")
            && !matches!(self.argument(), Some("off" | "none" | "stop"))
    }
    fn protected(&self) -> bool {
        let word = self.word();
        matches!(
            self,
            Self::Ask(
                carve_net::menu::Ask {
                    choice: carve_net::menu::Choice::Pick(_),
                    ..
                },
                carve_net::menu::Kind::Saves
            )
        ) || self.watch()
            || matches!(self, Self::Link(_))
            || matches!(
                word.as_str(),
                "p" | "practice"
                    | "n"
                    | "noclip"
                    | "end"
                    | "tele"
                    | "prev"
                    | "next"
                    | "teleprev"
                    | "telenext"
                    | "s"
                    | "stage"
            )
            || word
                .strip_prefix('s')
                .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
    }
}

struct Pending {
    button: Button,
    started: Instant,
    action: Intent,
    attempt: u64,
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
        self.cancel();
        if action.protected() && Self::deep(game.stance(), game.view.hud) {
            if let Some(button) = button {
                self.begin(button, action, game.attempt(), now);
            }
            return Intent::None;
        }
        action
    }

    fn begin(&mut self, button: Button, action: Intent, attempt: u64, started: Instant) {
        self.pending = Some(Pending {
            button,
            started,
            action,
            attempt,
        });
    }
    pub fn cancel(&mut self) {
        self.pending = None;
    }
    pub fn release(&mut self, button: Button) {
        if self.pending.as_ref().is_some_and(|p| p.button == button) {
            self.cancel();
        }
    }
    pub fn progress(&self, now: Instant) -> Option<f32> {
        self.pending.as_ref().map(|p| {
            (now.saturating_duration_since(p.started).as_secs_f32() / HOLD.as_secs_f32()).min(1.)
        })
    }
    pub fn poll(&mut self, attempt: u64, now: Instant) -> Intent {
        if let Some(p) = &self.pending {
            if p.attempt != attempt {
                self.cancel();
            } else if now.saturating_duration_since(p.started) >= HOLD {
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
            ("sm_spec wr", true),
            ("/replay", true),
            ("!bot", true),
            ("!r", false),
            ("!save", false),
            ("!ghost", false),
        ] {
            let action = Intent::Command(Text::from(s).unwrap());
            assert_eq!(action.protected(), protected, "{s}");
            let key = Button::Code(KeyCode::F2);
            let mut guard = Protection::default();
            let start = Instant::now();
            let end = start + HOLD;
            guard.begin(key, action, 5, start);
            assert_eq!(guard.poll(5, end - Duration::from_millis(1)), Intent::None);
            guard.release(key);
            assert_eq!(guard.poll(5, end), Intent::None);
            guard.begin(key, action, 5, start);
            assert_eq!(guard.poll(6, end), Intent::None);
            guard.begin(key, action, 6, start);
            assert_eq!(guard.poll(6, end), action);
            assert_eq!(guard.poll(6, end), Intent::None);
        }
    }
}
