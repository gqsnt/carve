//! Course presentation follows a single authoritative attempt. A camera cut
//! is not a restart. In particular a finish teleport cannot restart this clock.
use carve_net::View;
use carve_sim::game::{Gate, Phase, TimerTone};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ContextSurface {
    #[default]
    Hidden,
    Start,
    Finish,
    EndSummary,
    Practice,
    Peek,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ResultKind {
    #[default]
    Finish,
    First,
    Personal,
    Group,
    World,
    Practice,
}

#[derive(Default)]
pub(super) struct Context {
    pub surface: ContextSurface,
    pub result: ResultKind,
    pub launch_speed: Option<i32>,
    // Cleared on the first observation outside this finish, independent
    // of whether the finish surface was visible behind Tab or an editor.
    end: Option<(Phase, u64)>,
    age: Duration,
    phase: Phase,
    launched: bool,
}

impl Context {
    pub fn update(&mut self, v: &View, dt: Duration, peek: bool, fading: bool, speed: i32) {
        use ContextSurface::*;
        use ResultKind as Kind;
        let h = v.hud;
        let phase = h.phase;
        let playing = h.watching.is_none();
        let crossing = h.comparison.filter(|c| c.gate == Gate::Finish);
        let practice = phase == Phase::Practice && crossing.is_some();
        let completed = phase == Phase::Finished && h.elapsed_ns != 0;
        let end = (playing && (completed || practice)).then_some((phase, h.elapsed_ns));
        if end != self.end {
            self.age = Duration::ZERO;
            self.result = Kind::Finish;
            self.end = end;
        } else if end.is_some() {
            self.age = self.age.saturating_add(dt);
        }
        // Comparison and cue are in the same authority snapshot. They are
        // installed only after the writer matches the capture's submission ID.
        // Never start or promote a finish from an independently delivered card.
        if practice {
            self.result = Kind::Practice;
        } else if completed
            && playing
            && let Some(c) = crossing
            && let Some((_, tone)) = v.timer_tone
        {
            self.result = match tone {
                TimerTone::WorldRecord => Kind::World,
                TimerTone::GroupUp => Kind::Group,
                TimerTone::PersonalBest if c.personal.is_none() => Kind::First,
                TimerTone::PersonalBest => Kind::Personal,
                _ => self.result,
            };
        }
        if phase != self.phase {
            self.launched = phase == Phase::Running && self.phase == Phase::Ready;
            if phase == Phase::Running {
                self.launch_speed = self.launched.then_some(speed);
            } else if !completed {
                self.launch_speed = None;
            }
        }
        self.phase = phase;
        self.surface = if peek {
            Peek
        } else if !playing {
            Hidden
        } else if end.is_some() && self.age < Duration::from_secs(4) {
            Finish
        } else if completed {
            EndSummary
        } else if phase == Phase::Practice {
            Practice
        } else if phase == Phase::Ready || self.launched && fading {
            Start
        } else {
            Hidden
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_sim::game::{Comparison, Delta};
    #[test]
    fn exclusive_six_surfaces_settle_on_the_original_clock() {
        use ContextSurface::*;
        let mut c = Context::default();
        let mut v = View::default();
        let draw = |c: &mut Context, v: &View, ms, peek| {
            c.update(v, Duration::from_millis(ms), peek, false, 381);
            c.surface
        };
        assert_eq!(draw(&mut c, &v, 0, false), Hidden);
        v.hud.phase = Phase::Ready;
        assert_eq!(draw(&mut c, &v, 0, false), Start);
        v.hud.phase = Phase::Running;
        assert_eq!(draw(&mut c, &v, 200, false), Hidden);
        assert_eq!(c.launch_speed, Some(381));
        v.hud.phase = Phase::Finished;
        v.hud.elapsed_ns = 52_123_456_789;
        assert_eq!(draw(&mut c, &v, 16, false), Finish);
        assert_eq!(c.result, ResultKind::Finish);
        v.view_epoch += 1;
        v.player.position.x += 8000.;
        assert_eq!(draw(&mut c, &v, 1100, true), Peek);
        v.hud.comparison = Some(Comparison {
            gate: Gate::Finish,
            speed: 37000,
            personal: None,
            world: None,
        });
        v.timer_tone = Some((104, TimerTone::PersonalBest));
        assert_eq!(draw(&mut c, &v, 800, false), Finish);
        assert_eq!(c.result, ResultKind::First);
        v.hud.comparison.as_mut().unwrap().personal = Some(Delta {
            millis: -320,
            speed: None,
        });
        for (t, k) in [
            (TimerTone::PersonalBest, ResultKind::Personal),
            (TimerTone::GroupUp, ResultKind::Group),
            (TimerTone::WorldRecord, ResultKind::World),
        ] {
            v.timer_tone = Some((104, t));
            assert_eq!(draw(&mut c, &v, 0, false), Finish);
            assert_eq!(c.result, k);
        }
        v.timer_tone = None;
        assert_eq!(draw(&mut c, &v, 2099, false), Finish);
        assert_eq!(draw(&mut c, &v, 1, false), EndSummary);
        assert_eq!(draw(&mut c, &v, 8000, false), EndSummary);
        v.hud.phase = Phase::Ready;
        assert_eq!(draw(&mut c, &v, 0, false), Start);
        assert_eq!(c.result, ResultKind::Finish);
        v.hud.phase = Phase::Practice;
        v.hud.elapsed_ns = 0;
        assert_eq!(draw(&mut c, &v, 0, false), Finish);
        assert_eq!(c.result, ResultKind::Practice);
        assert_eq!(draw(&mut c, &v, 4000, false), Practice);
        v.hud.phase = Phase::Invalid;
        assert_eq!(draw(&mut c, &v, 0, false), Hidden);
        v.hud.phase = Phase::Finished;
        assert_eq!(draw(&mut c, &v, 0, false), Hidden);
    }
}
