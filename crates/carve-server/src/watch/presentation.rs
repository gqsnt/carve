//! Shared Local and UDP watch projection. The only history for a live
//! runner is a short window shared by every viewer of that runner.
use super::*;
use carve_net::watch::{Launch, Sample, Selector, WINDOW, WatchMeta, WatchSamples};
use carve_plugins::{
    GhostBot, Phase,
    detect::{self, AirTick},
};

pub fn watch_sample(t: AirTick, phase: Phase) -> Sample {
    Sample {
        phase,
        before: t.before,
        after: t.after,
        air_cap: t.air_cap,
        z: t.z,
        jumped: t.has(detect::JUMP),
        grounded: t.has(detect::GROUND),
        air: t.air(),
        strafe: t.has(detect::STRAFE),
        strafing: t.strafing(),
        cut: t.has(detect::TELEPORT),
    }
}

#[derive(Default)]
pub(super) struct History {
    last: Option<(u32, u32)>,
    window: WatchSamples,
}

impl Count {
    pub(super) fn record(&mut self, r: &Runner, tick: u32) {
        if self.pending == 0 {
            self.history = None;
            return;
        }
        let Some(t) = r.air_tick() else { return };
        let hist = self.history.get_or_insert_with(Box::default);
        let id = (r.view_epoch, tick);
        if hist.last == Some(id) {
            return;
        }
        if hist.last != Some((r.view_epoch, tick.wrapping_sub(1))) {
            hist.window.samples.clear();
            hist.window.base_tick = tick;
        }
        if hist.window.samples.is_full() {
            hist.window.samples.remove(0);
            hist.window.base_tick = hist.window.base_tick.wrapping_add(1);
        }
        hist.window.samples.push(watch_sample(t, r.phase()));
        hist.last = Some(id);
    }
}

fn selector(bot: &GhostBot) -> Selector {
    match bot.target() {
        ReplayTarget::Wr => Selector::Wr,
        ReplayTarget::Pr => Selector::Pr,
        ReplayTarget::Rank(n) => Selector::Rank(n),
        ReplayTarget::Group(n) => Selector::Group(n),
        ReplayTarget::Saved(n) => Selector::Saved(n),
        ReplayTarget::Next => Selector::Next,
        ReplayTarget::Archive | ReplayTarget::Off => Selector::Archive,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    world: u32,
    attempt: u64,
    selector: Selector,
    discontinuity: u32,
    paused: bool,
    enabled: bool,
}

enum Source<'a> {
    Live(&'a Session),
    Replay(&'a GhostBot),
}

impl Source<'_> {
    fn tick(&self) -> u32 {
        match self {
            Self::Live(s) => s.last_tick,
            Self::Replay(bot) => bot.tick(),
        }
    }

    fn metadata(&self, key: Key, generation: u32) -> WatchMeta {
        let mut m = WatchMeta {
            generation,
            world_epoch: key.world,
            focus_epoch: key.attempt,
            selector: key.selector,
            ..Default::default()
        };
        let name = match *self {
            Self::Live(s) => &s.runner.name,
            Self::Replay(bot) => {
                m.last = bot.record.run.ticks;
                m.total_ns = bot.record.run.elapsed_ns;
                m.stage_ticks
                    .extend(bot.stage_ticks().take(carve_net::watch::STAGES));
                &bot.record.name
            }
        };
        for c in name.trim().chars().filter(|c| !c.is_control()) {
            if m.holder_name.try_push(c).is_err() {
                break;
            }
        }
        if m.holder_name.is_empty() {
            m.holder_name.push_str("Runner");
        }
        m
    }

    fn window(&self, first: u32, m: &WatchMeta) -> Option<WatchSamples> {
        let tick = self.tick();
        if carve_net::after(first, tick) {
            return None;
        }
        let count = (tick.wrapping_sub(first) as usize).min(WINDOW - 1) + 1;
        let mut w = WatchSamples {
            generation: m.generation,
            world_epoch: m.world_epoch,
            ..Default::default()
        };
        match *self {
            Self::Live(s) => {
                let hist = s.watching.history.as_deref()?;
                let rows = &hist.window.samples;
                if hist.last != Some((s.runner.view_epoch, tick)) || rows.is_empty() {
                    return None;
                }
                let tail = &rows[rows.len().saturating_sub(count)..];
                w.base_tick = tick.wrapping_sub(tail.len() as u32 - 1);
                w.samples.try_extend_from_slice(tail).ok()?;
            }
            Self::Replay(bot) => {
                w.base_tick = tick.checked_sub(count as u32 - 1)?;
                if w.base_tick == 0 {
                    w.launch = bot.launch().map(|p| Launch {
                        speed: p.speed,
                        z: p.z,
                        peak: p.peak,
                        gain: p.gain,
                        cap: p.cap,
                        air: p.air,
                        gaining: p.gaining,
                        strafes: p.strafes,
                    });
                }
                for n in w.base_tick..=tick {
                    let phase = if n == m.last {
                        Phase::Finished
                    } else {
                        Phase::Running
                    };
                    w.samples.push(watch_sample(bot.air_tick(n)?, phase));
                }
            }
        }
        Some(w)
    }
}

struct Stream {
    key: Key,
    first: u32,
    recent: Option<u32>,
    meta: WatchMeta,
    samples: Option<WatchSamples>,
}

#[derive(Default)]
pub(crate) struct Presentation {
    generation: u32,
    stream: Option<Box<Stream>>,
}

#[derive(Default)]
pub(crate) struct Change {
    pub meta: bool,
    pub samples: bool,
}

impl Presentation {
    pub fn meta(&self) -> Option<&WatchMeta> {
        Some(&self.stream.as_ref()?.meta)
    }
    pub fn samples(&self) -> Option<&WatchSamples> {
        self.stream.as_ref()?.samples.as_ref()
    }

    pub fn update(
        &mut self,
        server: &Server,
        id: usize,
        enabled: bool,
        ping: Option<u16>,
        stride: u32,
    ) -> Change {
        let Some(viewer) = server.session(id).filter(|s| s.runner.watching()) else {
            let removed = self.stream.take().is_some();
            return Change {
                meta: removed,
                samples: removed,
            };
        };
        let r = &viewer.runner;
        let (source, selector, discontinuity, paused, cin) = if let Some(s) = server.focus(id) {
            (
                Source::Live(s),
                Selector::Live(s.session),
                s.runner.view_epoch,
                false,
                true,
            )
        } else if let Some(bot) = r.watched_replay()
            && let Some(p) = r.playback()
        {
            (
                Source::Replay(bot),
                selector(bot),
                u32::from(bot.cut),
                p.quarters == 0,
                p.cin,
            )
        } else {
            self.stream = None;
            return Change {
                meta: true,
                samples: true,
            };
        };
        let key = Key {
            world: server.world_epoch,
            attempt: r.attempt(),
            selector,
            discontinuity,
            paused,
            enabled: enabled && cin,
        };
        let tick = source.tick();
        let reset = self.stream.as_ref().is_none_or(|s| s.key != key);
        let mut change = Change {
            meta: reset,
            samples: reset,
        };
        if reset {
            self.generation = self.generation.wrapping_add(1).max(1);
            // While paused, remember the first *unseen* source tick. A
            // fresh record inspection at zero has yet to play its launch.
            // Pausing after it played (even at ¼ speed on the same frame)
            // must instead resume at the next tick.
            let prior = self.stream.as_ref().filter(|s| {
                Key {
                    paused,
                    enabled: key.enabled,
                    ..s.key
                } == key
            });
            let first = match source {
                Source::Live(_) => tick,
                Source::Replay(_) if let Some(old) = prior.filter(|s| s.key.paused) => old.first,
                Source::Replay(_) if paused => {
                    if tick == 0 && prior.is_none_or(|s| s.recent.is_none()) {
                        0
                    } else {
                        tick.saturating_add(1)
                    }
                }
                Source::Replay(_) if tick <= 2 => 0,
                Source::Replay(_) => tick.saturating_add(1),
            };
            self.stream = Some(Box::new(Stream {
                key,
                first,
                recent: None,
                meta: source.metadata(key, self.generation),
                samples: None,
            }));
        }
        let Some(stream) = self.stream.as_mut() else {
            return change;
        };
        let m = &mut stream.meta;
        change.meta |= m.view_epoch != r.view_epoch;
        m.view_epoch = r.view_epoch;
        if let Source::Live(s) = source {
            let pr = s.runner.hud_facts().pr_ns;
            let count = server.eligible_live;
            change.meta |= (m.ping_ms, m.pr_ns, m.eligible_live_count) != (ping, pr, count);
            m.ping_ms = ping;
            m.pr_ns = pr;
            m.eligible_live_count = count;
        }
        if !key.enabled || paused || stream.recent == Some(tick) {
            return change;
        }
        // Reuse a sliding 32-tick overlap and publish promptly at takeoff.
        // Never block a new window on ACK of its predecessor.
        let jump = match source {
            Source::Live(s) => s.runner.air_tick().is_some_and(|t| t.has(detect::JUMP)),
            Source::Replay(bot) => {
                tick == m.last
                    || (tick.saturating_sub(1)..=tick).any(|n| {
                        stream.recent.is_none_or(|last| n > last)
                            && bot.air_tick(n).is_some_and(|t| t.has(detect::JUMP))
                    })
            }
        };
        if !jump && stream.recent.is_some_and(|n| tick.wrapping_sub(n) < stride) {
            return change;
        }
        if let Some(window) = source.window(stream.first, m) {
            stream.samples = Some(window);
            stream.recent = Some(tick);
            change.samples = true;
        }
        change
    }
}
