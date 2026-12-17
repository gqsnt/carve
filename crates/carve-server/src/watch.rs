//! A lookup index is only a hint. A slot can be reused between any two
//! commands. The session and its authenticated/guest account must both match.
use super::*;
use carve_db::archive::MediaId;
use carve_net::{LiveFeed, SessionId};
use carve_plugins::ReplayLoad;
pub(super) struct Pending {
    attempt: u64,
    review: bool,
    race: bool,
    reply: ReplayLoad,
}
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

/// Count validated spectators during the existing watch pass. Coalesce
/// changes at the source, without polling or walking the room per viewer.
#[derive(Default)]
pub(super) struct Count {
    pending: u16,
    published: u16,
    last_change: Option<u32>,
}
impl Count {
    fn commit(&mut self, now: u32, interval: u32) {
        let n = std::mem::take(&mut self.pending);
        if n != self.published
            && self
                .last_change
                .is_none_or(|t| now.wrapping_sub(t) >= interval)
        {
            self.last_change = Some(now);
            self.published = n;
        }
    }
}

impl Session {
    pub fn context(&self) -> carve_net::CourseContext {
        let mut card = self.runner.context();
        card.spectators = self.watching.published;
        card
    }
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
        s.archive = None;
        s.reviewing = false;
        s.runner.watch_live();
        s.runner.notice(format_args!(
            "Live  •  #{session}  {name}  •  !spec to return"
        ));
        Ok(())
    }

    fn can_review(&mut self, id: usize) -> bool {
        let Some(s) = self.session(id) else {
            return false;
        };
        self.grants(s.runner.id, s.local_editor, carve_net::auth::now() as i64)
            .moderate
    }
    pub(super) fn archive(&mut self, id: usize, media: MediaId) -> Result<()> {
        self.load_record(id, media, false)
    }
    pub(super) fn load_record(&mut self, id: usize, media: MediaId, race: bool) -> Result<()> {
        ensure!(self.host.setup().features.replays, "Spectating disabled");
        let review = matches!(media, MediaId::Report(_));
        ensure!(
            !review || self.can_review(id),
            "moderator permission required"
        );
        let s = self.session(id).context("not connected")?;
        ensure!(!s.in_event(), "Leave the event before watching");
        ensure!(s.archive.is_none(), "Playback already loading");
        let attempt = s.runner.attempt();
        let board = s.runner.board();
        let reply = self.host.archive(board, media)?;
        self.session_mut(id).context("not connected")?.archive = Some(Pending {
            attempt,
            review,
            race,
            reply,
        });
        Ok(())
    }
    fn finish_archive(&mut self, id: usize) {
        let Some(s) = self.session(id) else { return };
        let active = s.reviewing && s.runner.watching();
        let review = active || s.archive.as_ref().is_some_and(|job| job.review);
        if review && !self.can_review(id) {
            if active {
                let _ = self.command(id, "!r");
            }
            if let Some(s) = self.session_mut(id) {
                s.reviewing = false;
                s.archive = None;
                s.runner
                    .notice(format_args!("Moderator permission expired"));
            }
            return;
        }
        let Some(s) = self.session_mut(id) else {
            return;
        };
        let Some(job) = s.archive.take() else { return };
        if s.in_event() || job.attempt != s.runner.attempt() {
            return;
        }
        let result = job.reply.poll(&self.host);
        let rate = self.host.physics().rate;
        let Some(s) = self.session_mut(id) else {
            return;
        };
        match result {
            Ok(Some(bot)) if job.race => {
                if let Err(e) = s.runner.race_archive(bot, rate) {
                    s.runner.notice(format_args!("{e}"))
                }
            }
            Ok(Some(bot)) => {
                s.focus = None;
                s.reviewing = job.review;
                s.runner.watch_archive(bot)
            }
            Ok(None) => s.archive = Some(job),
            _ => s.runner.notice(format_args!(
                "Playback unavailable for this map revision and rate"
            )),
        }
    }

    pub(super) fn watch_command(&mut self, id: usize, text: &str) -> Result<bool> {
        let word = text.trim_start_matches(['!', '/']);
        let (op, args) = word
            .strip_prefix("sm_")
            .unwrap_or(word)
            .split_once(' ')
            .unwrap_or((word.strip_prefix("sm_").unwrap_or(word), ""));
        let spec = op.eq_ignore_ascii_case("spec") || op.eq_ignore_ascii_case("spectate");
        if spec
            && let Some((kind, value)) = args.trim().split_once(' ')
            && matches!(kind, "record" | "report")
        {
            let n = value.parse::<i64>()?;
            ensure!(n > 0, "invalid playback id");
            self.archive(
                id,
                if kind == "report" {
                    MediaId::Report(n)
                } else {
                    MediaId::Record(carve_db::RecordId(n))
                },
            )?;
            return Ok(true);
        }
        if (spec
            || matches!(
                op,
                "r" | "restart" | "bot" | "replay" | "ghost" | "rival" | "m" | "b"
            ))
            && let Some(s) = self.session_mut(id)
            && s.archive.take().is_some()
            && spec
            && args.is_empty()
            && !s.runner.watching()
        {
            s.runner.notice(format_args!("Playback cancelled"));
            return Ok(true);
        }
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
            let s = self.session_mut(id).context("Not connected")?;
            s.runner.back();
            s.focus = None;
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
            if !s.runner.watching() {
                s.reviewing = false;
            }
            if s.archive.is_some() || s.reviewing {
                self.finish_archive(i);
            }
            let Some(s) = self.slots[i].as_deref_mut() else {
                continue;
            };
            s.feed.take();
            let Some(target) = s.target() else { continue };
            if self.focus(i).is_some() {
                if let Some(subject) = self.session_mut(target.index) {
                    subject.watching.pending += 1;
                }
            } else {
                if let Some(s) = self.session_mut(i) {
                    s.runner.back();
                    s.focus = None;
                    s.runner.notice(format_args!("Runner left the feed"));
                }
            }
        }
        let interval =
            1_000_000_000u32.div_ceil(self.host.physics().rate.interval().as_nanos() as u32);
        for s in self.slots.iter_mut().flatten() {
            s.watching.commit(self.clock, interval);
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
            weapon: r.player.equipment.active,
            eye: (r.player.eye_height * 64.).round().clamp(64., 8192.) as u16,
            speed: (r.player.speed() * 100.).round() as u32,
            buttons: r.player.old_buttons & carve_sim::buttons::ALL,
        });
        v.hud = hud;
        v.widgets = r.widget_values().into();
        v.ghosts = [Some(Avatar::player(&r.player, target.epoch)), None];
        v.timer_tone = r.timer_tone.and_then(|(clock, tone)| {
            let age = r.clock().wrapping_sub(clock);
            (age < 256).then_some((v.tick.wrapping_sub(age as u32), tone))
        });
    }
}
