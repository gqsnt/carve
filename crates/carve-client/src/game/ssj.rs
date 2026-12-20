//! One accumulator per viewer. Only accepted inputs or ordered, previously
//! unseen source ticks advance a flight. Rendering and reconciliation are
//! deliberately outside that clock.
pub(super) mod line;
#[cfg(test)]
mod tests;

use super::Game;
use crate::{
    chat::Line,
    config::{Ssj, Trigger},
};
use anyhow::Result;
use carve_net::watch::{Sample, Selector, WatchAsk, WatchMeta, WatchSamples};
use carve_plugins::{
    Movement, Phase,
    detect::{self, AirTick, AirTotals},
};
use std::collections::VecDeque;

const QUEUE: usize = carve_net::watch::WINDOW + 1;

#[derive(Default)]
struct Flight {
    index: Option<u32>,
    air: Option<AirTotals>,
}

impl Flight {
    fn start() -> Self {
        Self {
            index: Some(0),
            air: None,
        }
    }

    fn takeoff(&mut self, cfg: Ssj, meta: Option<&WatchMeta>, speed: f32, z: f32) -> Option<Line> {
        self.index = self.index.map(|n| n.saturating_add(1));
        let previous = self.air.replace(AirTotals::launch(speed, z));
        if !cfg.enabled() || cfg.trigger == Trigger::Jump && self.index != Some(u32::from(cfg.jump))
        {
            return None;
        }
        line::report(cfg, meta, self.index, speed, previous)
    }

    fn tick(&mut self, cfg: Ssj, meta: Option<&WatchMeta>, s: Sample) -> Option<Line> {
        if s.cut || s.phase == Phase::Finished {
            *self = Self::start();
            return None;
        }
        if s.phase == Phase::Ready && s.grounded {
            *self = Self::start();
        }
        // The launch itself belongs to the new segment. The old flight
        // ends before any gain or strafe from this takeoff is counted.
        let line = if s.jumped {
            if s.phase == Phase::Ready {
                *self = Self::start();
            }
            self.takeoff(cfg, meta, s.after, s.z)
        } else {
            None
        };
        if s.air
            && let Some(totals) = &mut self.air
        {
            totals.airborne(s.before, s.after, s.air_cap, s.z, s.strafing, s.strafe);
        }
        line
    }
}

pub(super) struct Tracker {
    cfg: Ssj,
    previous: [f32; 2],
    flight: Flight,
    source: Option<(u32, u32)>,
    last: Option<u32>,
    serial: u64,
    emitted: VecDeque<Line>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self {
            cfg: Ssj::default(),
            previous: [0.; 2],
            flight: Flight::start(),
            source: None,
            last: None,
            serial: 0,
            emitted: VecDeque::with_capacity(QUEUE),
        }
    }
}

impl Tracker {
    pub(super) fn cut(&mut self) {
        self.previous = [0.; 2];
        self.flight = Flight::start();
        self.source = None;
        self.last = None;
    }

    fn push(&mut self, line: Option<Line>) {
        if let Some(line) = line {
            if self.emitted.len() == QUEUE {
                self.emitted.pop_front();
            }
            self.emitted.push_back(line);
            self.serial = self.serial.wrapping_add(1);
        }
    }

    fn watch(&mut self, m: &WatchMeta, w: &WatchSamples) {
        if !self.cfg.enabled() || !w.matches(m) {
            return;
        }
        let source = Some((m.world_epoch, m.generation));
        if self.source != source {
            self.cut();
            self.source = source;
            if w.base_tick != 0 || matches!(m.selector, Selector::Live(_)) {
                self.flight.index = None;
            } else if let Some(t) = w.launch {
                let line = self.flight.takeoff(self.cfg, Some(m), t.speed, t.z);
                self.push(line);
                self.flight.air = Some(AirTotals {
                    speed: t.speed,
                    z: t.z,
                    peak: t.peak,
                    gain: t.gain,
                    cap: t.cap,
                    air: t.air,
                    gaining: t.gaining,
                    strafes: t.strafes,
                });
            }
        }
        for (i, &s) in w.samples.iter().enumerate() {
            let tick = w.base_tick.wrapping_add(i as u32);
            if let Some(last) = self.last {
                if !carve_net::after(tick, last) {
                    continue;
                }
                if tick != last.wrapping_add(1) {
                    self.flight = Flight::default();
                }
            }
            self.last = Some(tick);
            let line = self.flight.tick(self.cfg, Some(m), s);
            self.push(line);
        }
    }
}

impl Game {
    pub fn set_ssj(&mut self, cfg: Ssj) -> Result<()> {
        if self.ssj.cfg.enabled() != cfg.enabled() {
            self.link.watch_ask(WatchAsk {
                ssj_enabled: cfg.enabled(),
            })?;
            if self.view.hud.watching.is_some() {
                self.ssj.cut();
            }
        }
        self.ssj.cfg = cfg;
        Ok(())
    }

    pub fn watch_meta(&self) -> Option<&WatchMeta> {
        #[cfg(test)]
        if let Some(m) = self.test_meta.as_deref() {
            return Some(m);
        }
        self.link.watch_meta().filter(|m| m.matches(&self.view))
    }

    pub(crate) fn ssj_lines(&self, seen: &mut u64) -> impl Iterator<Item = Line> + '_ {
        let n = self.ssj.serial.wrapping_sub(*seen).min(QUEUE as u64) as usize;
        *seen = self.ssj.serial;
        let q = &self.ssj.emitted;
        q.iter().skip(q.len().saturating_sub(n)).copied()
    }

    pub(super) fn watch_ssj(&mut self) {
        if !self.ssj.cfg.enabled() || self.view.hud.watching.is_none() {
            return;
        }
        if let Some(p) = self.view.playback {
            if !p.cin {
                self.ssj.cut();
                return;
            }
            if p.quarters == 0 {
                return;
            }
        }
        if let Some(m) = self.link.watch_meta().filter(|m| m.matches(&self.view))
            && let Some(w) = self.link.watch_samples()
        {
            self.ssj.watch(m, w);
        }
    }

    pub(super) fn own_ssj(&mut self, tick: u32, before: carve_sim::Player) {
        let m = Movement {
            before,
            result: self.last_step,
            input: self.last_input,
        };
        let p = &self.view.player;
        let t = detect::sample(tick, self.physics, p, &m, &mut self.ssj.previous);
        let sample =
            carve_server::watch_sample(AirTick::from_sample(t, p, &m), self.view.hud.phase);
        let line = self.ssj.flight.tick(self.ssj.cfg, None, sample);
        self.ssj.push(line);
    }
}
