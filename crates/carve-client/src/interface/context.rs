//! A camera cut, a phase change and a new completion are distinct events.
//! TAB reads the retained crossing. Only the centered copy expires.
use carve_net::{
    TimerTone, View,
    results::{Completion, RunStatus},
};
use carve_sim::game::Phase;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResultKind {
    Finish,
    First,
    Personal,
    World,
    Practice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LastFinish {
    pub data: Completion,
}

impl LastFinish {
    pub fn kind(self) -> ResultKind {
        match self.data.outcome {
            _ if self.data.practice => ResultKind::Practice,
            Some(TimerTone::WorldRecord) => ResultKind::World,
            Some(TimerTone::PersonalBest) if self.data.pr_ns.is_none() => ResultKind::First,
            Some(TimerTone::PersonalBest) => ResultKind::Personal,
            _ => ResultKind::Finish,
        }
    }

    fn enrich(&mut self, f: Completion) {
        let d = &mut self.data;
        if d.serial != f.serial || d.practice || f.practice {
            return;
        }
        // Writer acceptance can correct a cached comparison. It cannot
        // change time, stats or the board population observed at launch.
        if d.outcome.is_none() && f.outcome.is_some() {
            d.outcome = f.outcome;
            d.wr_ns = f.wr_ns;
            d.pr_ns = f.pr_ns;
            d.rank = None;
        }
        if d.rank.is_none() && d.outcome.is_some() && d.outcome == f.outcome {
            d.rank = f.rank;
            d.rank_gain = f.rank_gain;
        }
    }
}

#[derive(Default)]
pub(crate) struct Context {
    pub last: Option<LastFinish>,
    serial: u64,
    world: u32,
    tick: u32,
    phase: Phase,
    age: Duration,
    in_end: bool,
    visible: bool,
    dismissed: Option<u32>,
    cleared: Option<u32>,
}

fn through(tick: u32, limit: Option<u32>) -> bool {
    limit.is_some_and(|t| t.wrapping_sub(tick) < 1 << 31)
}

impl Context {
    pub fn centered(&self, scores: bool) -> Option<LastFinish> {
        self.last.filter(|_| self.visible && !scores)
    }

    pub fn dismiss(&mut self) {
        self.visible = false;
        self.dismissed = Some(self.tick);
    }

    pub fn clear(&mut self) {
        self.dismiss();
        self.cleared = Some(self.tick);
        self.last = None;
    }

    pub fn update(&mut self, v: &View, status: Option<RunStatus>, dt: Duration, play: bool) {
        if self.world != v.world_epoch {
            *self = Self {
                world: v.world_epoch,
                ..Default::default()
            };
        }
        self.tick = v.tick;
        self.age = self.age.saturating_add(dt);
        let phase = v.hud.phase;
        let practice = phase == Phase::Practice;
        let entered = practice && self.phase != Phase::Practice;
        self.phase = phase;
        if v.hud.watching.is_some() || phase == Phase::Running {
            self.clear();
            return;
        }
        if entered {
            self.last = None;
        }
        if let Some(s) = status {
            self.in_end = s.in_end;
            match s.completion.filter(|f| f.practice == practice) {
                None => self.last = None,
                Some(f) if f.serial == self.serial => {
                    if let Some(last) = &mut self.last {
                        last.enrich(f);
                    }
                }
                Some(f)
                    if f.serial.wrapping_sub(self.serial) < 1 << 63
                        && !through(f.tick, self.cleared)
                        && through(f.tick, Some(v.tick)) =>
                {
                    self.last = Some(LastFinish { data: f });
                    self.serial = f.serial;
                    self.age = Duration::ZERO;
                    self.visible = !through(f.tick, self.dismissed);
                }
                _ => {}
            }
        }
        if !play {
            self.dismiss();
        } else if !self.in_end && self.age >= Duration::from_secs(5) {
            // Expiry only hides the latched serial. Advancing the dismissal
            // tick here would also suppress a crossing still in transit.
            self.visible = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn result(serial: u64, tick: u32) -> RunStatus {
        RunStatus {
            in_end: true,
            completion: Some(Completion {
                serial,
                tick,
                elapsed_ns: Some(40_123_456_789),
                launch_rank: Some((26, 500)),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
    fn draw(c: &mut Context, v: &View, s: RunStatus, ms: u64) {
        c.update(v, Some(s), Duration::from_millis(ms), true);
    }

    #[test]
    fn tab_suppresses_while_the_five_second_floor_and_end_occupancy_keep_running() {
        let mut c = Context::default();
        let mut v = View {
            tick: 30,
            ..Default::default()
        };
        v.hud.phase = Phase::Finished;
        let mut s = result(1, 26);
        draw(&mut c, &v, s, 0);
        assert!(c.centered(false).is_some());
        assert!(c.centered(true).is_none());
        v.view_epoch += 1;
        v.hud.phase = Phase::Ready;
        s.in_end = false;
        draw(&mut c, &v, s, 4999);
        assert!(c.centered(false).is_some());
        draw(&mut c, &v, s, 1);
        assert!(c.centered(false).is_none() && c.last.is_some());
        s.in_end = true;
        draw(&mut c, &v, s, 2);
        assert!(c.centered(false).is_none());
        v.tick = 100;
        v.hud.phase = Phase::Finished;
        s = result(2, 99);
        draw(&mut c, &v, s, 0);
        draw(&mut c, &v, s, 12_345);
        assert!(c.centered(false).is_some());
        s.in_end = false;
        draw(&mut c, &v, s, 1);
        assert!(c.centered(false).is_none() && c.last.is_some());
    }

    #[test]
    fn dismiss_is_final_across_late_receipts_and_same_time_crossings_are_distinct() {
        let mut c = Context::default();
        let mut v = View {
            tick: 3,
            ..Default::default()
        };
        v.hud.phase = Phase::Finished;
        let mut s = result(1, 3);
        draw(&mut c, &v, s, 0);
        c.dismiss();
        let f = s.completion.as_mut().unwrap();
        f.outcome = Some(TimerTone::PersonalBest);
        f.pr_ns = Some(44_000_000_000);
        f.launch_rank = Some((10, 800));
        f.elapsed_ns = Some(999);
        draw(&mut c, &v, s, 0);
        assert_eq!(c.last.unwrap().kind(), ResultKind::Personal);
        assert!(c.centered(false).is_none());
        let f = s.completion.as_mut().unwrap();
        f.rank = Some((9, 520));
        f.rank_gain = Some(17);
        draw(&mut c, &v, s, 0);
        let d = c.last.unwrap().data;
        assert_eq!((d.launch_rank, d.rank), (Some((26, 500)), Some((9, 520))));
        assert_eq!(d.elapsed_ns, Some(40_123_456_789));
        assert!(c.centered(false).is_none());
        v.tick = 4;
        draw(&mut c, &v, result(2, 4), 1);
        assert_eq!(c.centered(false).unwrap().data.serial, 2);
        draw(&mut c, &v, s, 1);
        assert_eq!(c.last.unwrap().kind(), ResultKind::Finish);
        v.tick = 5;
        v.hud.phase = Phase::Running;
        draw(&mut c, &v, result(2, 4), 0);
        assert!(c.last.is_none());
        v.hud.phase = Phase::Ready;
        draw(&mut c, &v, result(2, 4), 1);
        assert!(c.last.is_none());
    }

    #[test]
    fn late_crossing_after_a_long_run_gets_its_own_five_seconds() {
        let mut c = Context::default();
        let mut v = View {
            tick: 600,
            ..Default::default()
        };
        v.hud.phase = Phase::Running;
        draw(&mut c, &v, RunStatus::default(), 6000);

        // Snapshots can arrive before RunStatus. An automatic return to
        // Start can even change the view epoch before its first delivery.
        v.tick = 601;
        v.hud.phase = Phase::Finished;
        draw(&mut c, &v, RunStatus::default(), 10);
        v.tick = 602;
        v.view_epoch += 1;
        v.hud.phase = Phase::Ready;
        c.update(&v, None, Duration::from_millis(10), true);
        let mut s = result(1, 601);
        s.view_epoch = v.view_epoch;
        s.in_end = false;
        v.tick = 603;
        draw(&mut c, &v, s, 10);
        assert!(c.centered(false).is_some());
        draw(&mut c, &v, s, 4999);
        assert!(c.centered(false).is_some());
        draw(&mut c, &v, s, 1);
        assert!(c.centered(false).is_none() && c.last.is_some());
    }

    #[test]
    fn delayed_first_delivery_after_escape_and_practice_teleports_do_not_resurrect() {
        let mut c = Context::default();
        let mut v = View {
            tick: u32::MAX,
            ..Default::default()
        };
        v.hud.phase = Phase::Ready;
        c.update(&v, None, Duration::ZERO, false);
        draw(&mut c, &v, result(1, u32::MAX - 1), 0);
        assert!(c.last.is_some() && c.centered(false).is_none());
        v.hud.phase = Phase::Practice;
        draw(&mut c, &v, result(1, u32::MAX - 1), 0);
        assert!(c.last.is_none());
        v.tick = 5;
        let mut s = result(2, 3);
        s.completion.as_mut().unwrap().practice = true;
        draw(&mut c, &v, s, 1);
        assert_eq!(c.centered(false).unwrap().kind(), ResultKind::Practice);
        c.clear();
        draw(&mut c, &v, s, 20);
        assert!(c.last.is_none());
        v.tick = 10;
        let f = s.completion.as_mut().unwrap();
        f.tick = 10;
        f.serial = 3;
        f.elapsed_ns = None;
        draw(&mut c, &v, s, 1);
        assert!(c.centered(false).unwrap().data.elapsed_ns.is_none());
        v.hud.watching = Some(carve_net::Watching {
            world: true,
            weapon: Default::default(),
            speed: 0,
            buttons: 0,
            eye: 0,
        });
        draw(&mut c, &v, s, 0);
        assert!(c.last.is_none());
    }
}
