//! A lookup index is only a hint. A slot can be reused between any two
//! commands. The session and its authenticated/guest account must both match.
use super::*;
use carve_net::{LiveFeed, SessionId};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(1000);
pub(super) fn reserve(n: carve_net::SessionId) {
    NEXT.fetch_max(n.0.saturating_add(1), Ordering::Relaxed);
}
pub(super) fn next_session() -> SessionId {
    SessionId(NEXT.fetch_add(1, Ordering::Relaxed).max(1))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpectateTarget {
    pub session: SessionId,
    pub account: carve_db::AccountId,
    index: usize,
}

impl Session {
    pub fn target(&self) -> Option<SpectateTarget> {
        self.focus.filter(|_| self.runner.live())
    }
    pub(super) fn cached_feed(&self, v: &View) -> Option<&LiveFeed> {
        self.feed.get_or_init(|| LiveFeed::encode(v)).as_ref()
    }
}
impl Server {
    pub fn lookup(&self, session: SessionId) -> Option<usize> {
        self.by_session.get(&session).copied()
    }

    pub fn focus(&self, id: usize) -> Option<&Session> {
        let target = self.session(id)?.target()?;
        self.session(target.index).filter(|s| {
            s.session == target.session && s.runner.id == target.account && !s.runner.watching()
        })
    }

    pub fn watch(&mut self, viewer: usize, session: SessionId) -> Result<()> {
        ensure!(
            !self.session(viewer).is_some_and(Session::in_event),
            "Leave the event before watching"
        );
        ensure!(self.host.setup().features.replays, "Spectating disabled");
        let index = self.lookup(session).context("Session unavailable")?;
        ensure!(index != viewer, "Cannot spectate yourself");
        let s = self.session(index).context("No runner")?;
        ensure!(!s.runner.watching(), "Runner is spectating");
        let target = SpectateTarget {
            session,
            account: s.runner.id,
            index,
        };
        let name = carve_net::Name::from(&s.runner.name)
            .ok()
            .context("invalid runner name")?;
        let s = self.session_mut(viewer).context("Not connected")?;
        s.focus = Some(target);
        s.runner.watch_live();
        s.runner.notice(format_args!(
            "Live  •  #{session}  {name}  •  !spec to return"
        ));
        Ok(())
    }

    pub(super) fn watch_command(&mut self, id: usize, text: &str) -> Result<bool> {
        let word = text.trim_start_matches(['!', '/']);
        let (op, args) = word
            .strip_prefix("sm_")
            .unwrap_or(word)
            .split_once(' ')
            .unwrap_or((word.strip_prefix("sm_").unwrap_or(word), ""));
        let spec = op.eq_ignore_ascii_case("spec") || op.eq_ignore_ascii_case("spectate");
        if spec {
            let arg = args.trim().trim_start_matches('#');
            if let Ok(value) = arg.parse::<u32>() {
                self.watch(id, SessionId(value))?;
                return Ok(true);
            }
        }
        let live = self.session(id).is_some_and(|s| s.runner.live());
        if live
            && (spec
                || ["replay", "bot", "ghost", "rival"]
                    .iter()
                    .any(|k| op.eq_ignore_ascii_case(k)))
        {
            self.command(id, "!r")?;
            if spec && matches!(args.trim(), "" | "off" | "none" | "stop") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn finish_watches(&mut self) {
        for i in 0..self.slots.len() {
            let Some(s) = self.slots[i].as_deref_mut() else {
                continue;
            };
            s.feed.take();
            if s.target().is_some() && self.focus(i).is_none() {
                let _ = self.command(i, "!r");
                if let Some(s) = self.session_mut(i) {
                    s.runner.notice(format_args!("Runner left the feed"));
                }
            }
        }
    }

    pub(super) fn live_view(&self, viewer: usize, v: &mut View) {
        let Some(target) = self.focus(viewer) else {
            return;
        };
        let r = &target.runner;
        v.focus = Some(target.session);
        let mut hud = r.readout();
        hud.watching = Some(carve_sim::game::Watching {
            world: true,
            eye: (r.player.eye_height * 64.).round().clamp(64., 8192.) as u16,
            speed: (r.player.speed() * 100.).round() as u32,
            buttons: r.player.old_buttons & carve_sim::buttons::ALL,
        });
        v.hud = hud;
        v.widgets = r.widget_values();
        v.ghosts = [Some(Avatar::player(&r.player, target.epoch)), None];
        v.timer_tone = r.timer_tone.and_then(|(clock, tone)| {
            let age = r.clock().wrapping_sub(clock);
            (age < 256).then_some((v.tick.wrapping_sub(age as u32), tone))
        });
    }
}
