//! Trusted dispatcher. A registered world module has one group in this
//! epoch, a private KV namespace and a small set of one-shot timers.
//! Ranking, tints, phases, progression and elimination are plugin decisions.
mod group;
mod hooks;

use super::{MapWorld, Session};
use crate::events::group::Group;
use anyhow::{Context, Result, ensure};
use carve_ext_abi::{Caption, Message, world::*};
use carve_extensions::world::PLUGINS;
use carve_net::after;
use carve_sim::game::Phase;
pub use group::SyncStart;
pub use hooks::WorldRecord;
use std::sync::Arc;

const ALARMS: usize = 8;
// Even a full-grid cutoff can emit one notice, rank, avatar and
// spectate change per participant plus the shared phase and alarms.
const OUTPUTS: usize = MAX_GROUP * 4 + 32;
pub(super) fn known(name: &str) -> bool {
    PLUGINS.iter().any(|d| d.name == name)
}

#[derive(Default)]
pub(super) struct Seat {
    pub(super) rtt_ms: u16,
    group: Option<group::Ticket>,
    listening: u32,
    last: Phase,
    gate: u16,
    kv: Vec<(usize, Caption, i64)>,
}
struct Instance {
    name: &'static str,
    title: Caption,
    ext: Box<dyn WorldExtension>,
    group: Option<Box<Group>>,
    epoch: Option<u32>,
    timers: [Option<u32>; ALARMS],
}
#[derive(Default)]
pub(super) struct Host {
    plugins: Vec<Instance>,
    out: Vec<Effect>,
    serial: u32,
    hooks: hooks::Hooks,
}

impl MapWorld {
    pub fn enable_event(&mut self, name: &str) -> Result<()> {
        let d = PLUGINS
            .iter()
            .find(|p| p.name == name)
            .context("unknown extension")?;
        ensure!(
            self.events.plugins.len() < 32 && !self.events.plugins.iter().any(|p| p.name == name),
            "duplicate or excessive extension registration"
        );
        self.events.out.reserve(OUTPUTS);
        self.events.plugins.push(Instance {
            name: d.name,
            title: Caption::from(d.title).map_err(|_| anyhow::anyhow!("bad event name"))?,
            ext: (d.build)(),
            group: None,
            epoch: None,
            timers: [None; ALARMS],
        });
        Ok(())
    }
    pub fn event_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.events.plugins.iter().map(|p| p.name)
    }
    fn can_enter(&self, s: &Session, n: usize) -> bool {
        self.host.setup().features.zones
            && self.host.courses().track(0).is_some_and(|c| c.complete)
            && s.event.group.is_none_or(|g| g.plugin == n)
    }
    pub(super) fn event_choice(&mut self, id: usize, n: usize, item: u8) -> Result<()> {
        let s = self.session(id).context("missing player")?;
        self.dispatch(
            n,
            Signal::Select {
                user: s.session,
                item,
                may_join: self.can_enter(s, n),
            },
        )
    }
    pub(super) fn event_command(&mut self, id: usize, text: &str) -> Result<bool> {
        if self.events.plugins.is_empty() {
            return Ok(false);
        }
        let raw = text.trim().trim_start_matches(['!', '/']);
        let (op, body) = raw.split_once(char::is_whitespace).unwrap_or((raw, ""));
        let mut word = Caption::from(op).unwrap_or_default();
        word.make_ascii_lowercase();
        let cmd = word.strip_prefix("sm_").unwrap_or(&word);
        let s = self.session(id).context("not connected")?;
        if let Some(n) = self.events.plugins.iter().position(|p| p.name == cmd) {
            let args = Message::from(body.trim())
                .ok()
                .context("event arguments too long")?;
            self.dispatch(
                n,
                Signal::Command {
                    user: s.session,
                    args,
                    may_join: self.can_enter(s, n),
                },
            )?;
            return Ok(true);
        }
        // Deny by default during a synchronized attempt. Console aliases,
        // menu choices and chat actions all pass through this boundary.
        if s.in_event() {
            ensure!(
                matches!(
                    cmd,
                    "ssj"
                        | "strafetrainer"
                        | "help"
                        | "commands"
                        | "wr"
                        | "pr"
                        | "top"
                        | "mapsleft"
                        | "mapinfo"
                        | "rank"
                        | "hide"
                        | "maps"
                        | "nominate"
                        | "rtv"
                        | "report"
                        | "kick"
                        | "ban"
                        | "mute"
                        | "unban"
                        | "party"
                ),
                "Event active  •  use the event's dnf command to withdraw"
            );
        }
        Ok(false)
    }

    fn dispatch(&mut self, n: usize, mut signal: Signal) -> Result<()> {
        // Synchronous KV responses have a strict chain and output budget.
        // Reuse a single world buffer. This path never awaits a worker.
        for _ in 0..4 {
            let p = self
                .events
                .plugins
                .get_mut(n)
                .context("missing extension")?;
            let caps = p.ext.capabilities();
            let out = &mut self.events.out;
            out.clear();
            let mut ok = true;
            let mut push = |v: Effect| {
                if v.capability() & caps == 0 || out.len() >= OUTPUTS {
                    ok = false;
                } else {
                    out.push(v)
                }
            };
            if p.epoch != Some(self.world_epoch) {
                p.epoch = Some(self.world_epoch);
                p.ext.dispatch(
                    Signal::World {
                        epoch: self.world_epoch,
                        tick_ns: self.host.physics().rate.interval().as_nanos() as u32,
                    },
                    &mut push,
                );
            }
            p.ext.dispatch(signal, &mut push);
            ensure!(ok, "extension capability or output budget");
            let mut response = None;
            for k in 0..self.events.out.len() {
                let e = self.events.out[k];
                match e {
                    Effect::Listen { user, enabled } => {
                        if let Some(s) = self.event_user(user) {
                            s.event.listening &= !(1 << n);
                            if enabled {
                                s.event.listening |= 1 << n;
                            }
                        }
                    }
                    Effect::Set { user, key, value } => {
                        if let Some(s) = self.event_user(user) {
                            let kv = &mut s.event.kv;
                            if let Some(entry) = kv.iter_mut().find(|e| e.0 == n && e.1 == key) {
                                entry.2 = value;
                            } else {
                                ensure!(kv.len() < 32, "session namespace full");
                                kv.push((n, key, value));
                            }
                        }
                    }
                    Effect::Get { user, key } => {
                        if let Some(s) = self.event_user(user) {
                            let value = s
                                .event
                                .kv
                                .iter()
                                .find(|e| e.0 == n && e.1 == key)
                                .map_or(0, |e| e.2);
                            response = Some(Signal::Value { user, key, value });
                        }
                    }
                    Effect::Timer { key, after_ticks } => {
                        ensure!((1..=0x7fff_ffff).contains(&after_ticks), "invalid timer");
                        *self.events.plugins[n]
                            .timers
                            .get_mut(usize::from(key))
                            .context("timer budget")? = Some(self.clock.wrapping_add(after_ticks));
                    }
                    Effect::Menu { user, labels } => {
                        if let Some(s) = self.event_user(user) {
                            s.extension_menu(n, labels)?;
                        }
                    }
                    Effect::Notice { user, text } => {
                        if user.0 != 0 {
                            if let Some(s) = self.event_user(user) {
                                s.runner.notice(format_args!("{text}"));
                            }
                        } else {
                            for s in self
                                .slots
                                .iter_mut()
                                .flatten()
                                .filter(|s| s.event.belongs(n))
                            {
                                s.channel_notice(
                                    carve_net::chat::EVENTS,
                                    carve_net::NoticeTone::Plain,
                                    &text,
                                );
                            }
                        }
                    }
                    Effect::Webhook { run } => {
                        if let Signal::WorldRecord { run: id, .. } = signal
                            && run == id
                        {
                            self.events.hooks.send(id);
                        }
                    }
                    action => self.group_action(n, action)?,
                }
            }
            let Some(reply) = response else { return Ok(()) };
            signal = reply;
        }
        anyhow::bail!("extension callback limit")
    }
    fn event_user(&mut self, user: SessionId) -> Option<&mut Session> {
        self.session_mut(self.lookup(user)?)
    }
    fn signal(&mut self, n: usize, signal: Signal) {
        if let Err(e) = self.dispatch(n, signal) {
            eprintln!("Event dispatch  {e:#}");
            self.close_group(n);
        }
    }
    pub(super) fn event_tick(&mut self) {
        for n in 0..self.events.plugins.len() {
            if self.events.plugins[n].group.is_some()
                && let Err(e) = self.clock_group(n)
            {
                eprintln!("Group canceled  {e:#}");
                self.signal(n, Signal::Cancel {});
            }
            for k in 0..ALARMS {
                let t = &mut self.events.plugins[n].timers[k];
                if t.is_some_and(|due| !after(due, self.clock)) {
                    *t = None;
                    self.signal(
                        n,
                        Signal::Timer {
                            key: k as u8,
                            tick: self.clock,
                        },
                    );
                }
            }
            if let Some(g) = self.events.plugins[n].group.as_mut() {
                g.publish(self.clock, self.host.physics().rate.ticks(0.2));
            }
        }
    }
    pub(super) fn event_observe(&mut self, i: usize) {
        let Some(s) = self.slots.get_mut(i).and_then(Option::as_deref_mut) else {
            return;
        };
        let seat = &mut s.event;
        let mut mask = seat.listening;
        let mut ticks = 0;
        if let Some(t) = seat.group.filter(|g| g.locked) {
            mask |= 1 << t.plugin;
            ticks = t.elapsed(self.clock);
        }
        if mask == 0 {
            return;
        }
        let phase = s.runner.phase();
        let gate = s.runner.split_count();
        if (phase, gate) == (seat.last, seat.gate) {
            return;
        }
        let prev = seat.last;
        let split = seat.gate != gate && gate != 0;
        seat.last = phase;
        seat.gate = gate;
        let user = s.session;
        let hud = s.runner.readout();
        let delta_ms = hud
            .comparison
            .and_then(|c| c.world)
            .map_or(i32::MIN, |d| d.millis);
        let run = |edge, elapsed_ns| Signal::Run {
            user,
            edge,
            gate,
            ticks,
            elapsed_ns,
            delta_ms,
        };
        let edge = match phase {
            Phase::Running if prev != phase => Some(Edge::Start),
            Phase::Finished if prev != phase => Some(Edge::Finish),
            Phase::Invalid | Phase::Practice => Some(Edge::Invalid),
            _ => None,
        };
        while mask != 0 {
            let n = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if split {
                self.signal(n, run(Edge::Split, hud.split_ns));
            }
            if let Some(edge) = edge {
                self.signal(n, run(edge, hud.elapsed_ns));
            }
        }
    }
}
