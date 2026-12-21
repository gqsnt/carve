//! A lookup index is only a hint. A slot can be reused between any two
//! commands. The session and its authenticated/guest account must both match.
use super::*;
mod presentation;
use carve_db::archive::MediaId;
use carve_net::{LiveFeed, SessionId};
use carve_plugins::command::Action;
use carve_plugins::{ReplayLoad, ReplayTarget};
pub(crate) use presentation::Presentation;
pub use presentation::watch_sample;
pub(super) struct Pending {
    attempt: u64,
    review: bool,
    mode: Playback,
    reply: ReplayLoad,
}
#[derive(Clone, Copy)]
pub(super) enum Playback {
    Play,
    Paused,
    Race,
}
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(1000);
pub(super) fn reserve(n: carve_net::SessionId) {
    NEXT.fetch_max(n.0.saturating_add(1), Ordering::Relaxed);
}
pub(super) fn next_session() -> SessionId {
    loop {
        let n = NEXT.load(Ordering::Relaxed);
        let id = if (1..carve_net::tools::FIRST_VIRTUAL).contains(&n) {
            n
        } else {
            1
        };
        if NEXT
            .compare_exchange_weak(n, id + 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return SessionId(id);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpectateTarget {
    pub session: SessionId,
    pub account: carve_db::AccountId,
    pub(crate) index: usize,
}

/// Count validated spectators during the existing watch pass. Coalesce
/// changes at the source, without polling or walking the room per viewer.
#[derive(Default)]
pub(super) struct Count {
    pending: u16,
    history: Option<Box<presentation::History>>,
    pub(super) published: u16,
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

pub(crate) struct SubjectFeed {
    turn: u32,
    session: SessionId,
    encoded: Option<LiveFeed>,
}

impl Session {
    pub fn target(&self) -> Option<SpectateTarget> {
        self.focus.filter(|_| self.runner.live())
    }
    pub(super) fn cached_feed(&self, v: &View, turn: u32) -> Option<&LiveFeed> {
        let session = v.focus.filter(|&s| s == self.session)?;
        let cached = self.feed.get_or_init(|| SubjectFeed {
            turn,
            session,
            encoded: LiveFeed::encode(v),
        });
        // The watch pass retires each turn. If an out-of-band snapshot
        // ever crosses that boundary, let Sender encode its current view.
        if (cached.turn, cached.session) != (turn, session) {
            return None;
        }
        cached.encoded.as_ref()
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
        self.start_watch(viewer, session)?.drain_notices();
        Ok(())
    }

    // A transfer installs the original ordered outbox after staging the
    // viewer. Defer delivery until that handoff succeeds.
    pub(super) fn start_watch(
        &mut self,
        viewer: usize,
        session: SessionId,
    ) -> Result<&mut Session> {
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
            "Live  •  !spec live {session}  {name}  •  !spec to return"
        ));
        Ok(s)
    }

    fn can_review(&mut self, id: usize) -> bool {
        let Some(s) = self.session(id) else {
            return false;
        };
        self.grants(s.runner.id, s.local_editor, carve_net::auth::now() as i64)
            .moderate
    }
    pub(super) fn archive(&mut self, id: usize, media: MediaId) -> Result<()> {
        self.prepare_playback(id, media, Playback::Play)
    }
    pub(super) fn prepare_playback(
        &mut self,
        id: usize,
        media: MediaId,
        mode: Playback,
    ) -> Result<()> {
        ensure!(self.host.setup().features.replays, "Spectating disabled");
        let review = matches!(media, MediaId::Report(_));
        ensure!(
            !review || self.can_review(id),
            "moderator permission required"
        );
        let s = self.session(id).context("not connected")?;
        ensure!(s.archive.is_none(), "Playback already loading");
        let attempt = s.runner.attempt();
        let board = s.runner.board();
        let reply = self.host.archive(board, media)?;
        self.session_mut(id).context("not connected")?.archive = Some(Pending {
            attempt,
            review,
            mode,
            reply,
        });
        Ok(())
    }
    pub(crate) fn finish_archive(&mut self, id: usize) {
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
                s.notice(format_args!("Moderator permission expired"));
            }
            return;
        }
        let Some(s) = self.session_mut(id) else {
            return;
        };
        let Some(job) = s.archive.take() else { return };
        if job.attempt != s.runner.attempt() {
            return;
        }
        let result = job.reply.poll(&self.host);
        let Some(s) = self.session_mut(id) else {
            return;
        };
        match result {
            Ok(Some(bot)) => match job.mode {
                Playback::Race => {
                    if let Err(e) = s.runner.race_archive(bot) {
                        s.notice(format_args!("{e}"));
                    }
                }
                Playback::Paused | Playback::Play => {
                    s.focus = None;
                    s.reviewing = job.review;
                    s.runner
                        .watch_archive_at(bot, matches!(job.mode, Playback::Paused));
                }
            },
            Ok(None) => s.archive = Some(job),
            _ => s.notice(format_args!(
                "Playback unavailable for this map revision and rate"
            )),
        }
    }

    pub(super) fn watch_command(&mut self, id: usize, op: Action, args: &str) -> Result<bool> {
        let spec = op == Action::Spectate;
        if spec
            && let Some((kind, key)) = args.trim().split_once(' ')
            && kind.eq_ignore_ascii_case("live")
            && (key.trim().eq_ignore_ascii_case("prev") || key.trim().eq_ignore_ascii_case("next"))
        {
            self.cycle_live(id, key.trim().eq_ignore_ascii_case("next"))?;
            return Ok(true);
        }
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
        if let Some(s) = self.session_mut(id)
            && s.archive.take().is_some()
            && spec
            && args.is_empty()
            && !s.runner.watching()
        {
            s.notice(format_args!("Playback cancelled"));
            return Ok(true);
        }
        let replay = ReplayTarget::parse(args);
        if spec
            && !args.is_empty()
            && replay.is_none()
            && !args.starts_with('#')
            && !args.eq_ignore_ascii_case("pb")
        {
            // #N and 1 belong to the leaderboard. Explicit live names and
            // session numbers remain unambiguous even for reserved tokens.
            let args = args
                .split_once(' ')
                .filter(|(k, _)| k.eq_ignore_ascii_case("live"))
                .map_or(args, |(_, key)| key.trim());
            let key = args.strip_prefix('#').unwrap_or(args);
            let target = if key.bytes().all(|c| c.is_ascii_digit()) {
                let serial = key.parse::<u32>().context("invalid session")?;
                ensure!(serial != 0, "invalid session");
                Some(SessionId(serial))
            } else {
                None
            };
            if self.policy().routed {
                let from = self.session(id).context("not connected")?.session;
                let travel = if let Some(target) = target {
                    TravelTarget::Route(carve_net::world::Navigate::Watch(target))
                } else {
                    TravelTarget::WatchName(Text::from(args).ok().context("runner unavailable")?)
                };
                self.emit(Upcall::Travel(from, travel))?;
                return Ok(true);
            }
            let target = target
                .or_else(|| self.find_chat(args).map(|p| p.0))
                .context("runner unavailable")?;
            self.watch(id, target)?;
            return Ok(true);
        }
        let live = self.session(id).is_some_and(|s| s.runner.live());
        if live && (spec || matches!(op, Action::Replay | Action::Ghost)) {
            let s = self.session_mut(id).context("Not connected")?;
            s.runner.back();
            s.focus = None;
            if spec && (args.is_empty() || replay == Some(ReplayTarget::Off)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn cycle_live(&mut self, viewer: usize, next: bool) -> Result<()> {
        let current = self
            .session(viewer)
            .context("Not connected")?
            .target()
            .map_or(viewer, |t| t.index);
        let n = self.slots.len();
        let mut eligible = (1..=n)
            .map(|d| {
                if next {
                    (current + d) % n
                } else {
                    (current + n - d) % n
                }
            })
            .filter(|&i| i != viewer)
            .filter_map(|i| {
                self.session(i)
                    .filter(|s| !s.runner.watching())
                    .map(|s| s.session)
            });
        if let Some(target) = eligible.next()
            && eligible.next().is_some()
        {
            self.watch(viewer, target)?;
        }
        Ok(())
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
                    s.notice(format_args!("Runner left the feed"));
                }
            }
        }
        let interval =
            1_000_000_000u32.div_ceil(self.host.physics().rate.interval().as_nanos() as u32);
        self.eligible_live = 0;
        for s in self.slots.iter_mut().flatten() {
            self.eligible_live += u16::from(!s.runner.watching());
            s.watching.record(&s.runner, s.last_tick);
            s.watching.commit(self.clock, interval);
        }
    }
}

#[test]
fn live_switch_wraps_authoritative_slots_before_routing() -> Result<()> {
    let mut server = crate::common::server()?;
    server.attach(WorldPolicy {
        routed: true,
        lock_layout: false,
    });
    let runner = |s: &mut Server, name: &str| -> Result<_> {
        let i = s.join(name, false)?;
        Ok((i, s.session(i).context("runner")?.session))
    };
    let (_, a) = runner(&mut server, "A")?;
    let (viewer, _) = runner(&mut server, "viewer")?;
    let (other, _) = runner(&mut server, "other")?;
    let (second, b) = runner(&mut server, "B")?;
    server.watch(viewer, a)?;
    server.watch(other, a)?;
    for (op, target) in [("next", b), ("next", a), ("prev", b), ("prev", a)] {
        server.command(viewer, &format!("!spec live {op}"))?;
        server.finish_watches();
        assert_eq!(server.eligible_live, 2);
        assert!(server.upcalls.is_empty());
        assert_eq!(
            server.focus(viewer).context("viewer lost focus")?.session,
            target
        );
        assert_eq!(server.focus(other).context("other lost focus")?.session, a);
    }
    server.watch(second, a)?;
    let epoch = server.session(viewer).context("viewer")?.runner.view_epoch;
    server.command(viewer, "!spec live next")?;
    server.finish_watches();
    assert_eq!(server.eligible_live, 1);
    assert_eq!(
        server.session(viewer).context("viewer")?.runner.view_epoch,
        epoch
    );
    assert!(server.upcalls.is_empty());
    Ok(())
}
