//! The wire boundary for local and network views. All inputs are already
//! measured or cached. Constructing a view never queries a board.
use super::*;
use carve_net::{
    CourseContext, NoticeTone, Readout, ReplayTimeline, SessionId, TimerTone, Watching, chat::Span,
    ordered,
};
use carve_plugins::{PluginNotice, SourceTag, TimerEdge, Tone};

fn timer_tone(v: TimerEdge) -> TimerTone {
    match v {
        TimerEdge::Start => TimerTone::Start,
        TimerEdge::Split => TimerTone::Split,
        TimerEdge::Finish => TimerTone::Finish,
        TimerEdge::PersonalBest => TimerTone::PersonalBest,
        TimerEdge::WorldRecord => TimerTone::WorldRecord,
        TimerEdge::SplitFaster => TimerTone::SplitFaster,
        TimerEdge::SplitSlower => TimerTone::SplitSlower,
    }
}
fn notice_tone(v: Tone) -> NoticeTone {
    match v {
        Tone::Plain => NoticeTone::Plain,
        Tone::Reply => NoticeTone::Reply,
        Tone::Error => NoticeTone::Error,
        Tone::Split => NoticeTone::Split,
        Tone::Finish => NoticeTone::Finish,
        Tone::PB => NoticeTone::PB,
        Tone::WR => NoticeTone::WR,
        Tone::Vote => NoticeTone::Vote,
        Tone::MapChange => NoticeTone::MapChange,
        Tone::Critical => NoticeTone::Critical,
    }
}

pub(super) fn span(t: SourceTag) -> Span {
    Span::new(t.channel, SessionId(t.author), t.name_len)
}

fn event(n: &PluginNotice) -> ordered::Event {
    ordered::Event {
        line: Line {
            id: n.serial,
            text: n.text,
        },
        tone: notice_tone(n.tone),
        span: span(n.span),
    }
}

fn replay_avatar(bot: &carve_plugins::GhostBot) -> Avatar {
    let f = bot.pose;
    Avatar {
        position: f.position,
        pitch: f.pitch,
        yaw: f.yaw,
        ducked: f.ducked,
        // Archived ghosts lack support flags. Never infer steps from z alone.
        grounded: false,
        cut: bot.cut,
    }
}

impl Session {
    /// A sparse window for logical slots 3..6, plus the single comparison
    /// displaced when a watched tape uses one of View's two poses.
    pub fn comparison_poses(&self) -> [Option<Avatar>; carve_net::tools::GHOSTS] {
        let r = &self.runner;
        if r.live() {
            return [None; carve_net::tools::GHOSTS];
        }
        let camera = r.hud_facts().watching.map(|w| usize::from(!w.world));
        std::array::from_fn(|i| {
            if i < 2 && camera != Some(i) {
                return None;
            }
            r.comparison(i).map(replay_avatar)
        })
    }

    pub fn tools(&self) -> carve_net::tools::Tools {
        use carve_net::tools::{Checkpoint, Ghost, Tools};
        use std::fmt::Write;
        let r = &self.runner;
        let hud = readout(r);
        let mut tools = Tools {
            active: std::array::from_fn(|i| {
                let b = r.comparison(i)?;
                let mut g = Ghost {
                    elapsed_ns: b.record.run.elapsed_ns,
                    record_token: if b.record.id.0 > 0 {
                        crate::browse::token(b.record.id)
                    } else {
                        0
                    },
                    ..Ghost::default()
                };
                write!(g.label, "{}", b.target()).ok()?;
                for c in b.record.name.chars().filter(|c| !c.is_control()) {
                    if g.player.try_push(c).is_err() {
                        break;
                    }
                }
                if g.player.is_empty() {
                    g.player.push('-');
                }
                Some(g)
            }),
            saved: r.saved_ghosts(),
            finish: r.finish_buffer(),
            selected: hud.selection as u8,
            ..Default::default()
        };
        for s in r.saves().take(carve_net::tools::SAVES) {
            tools.checkpoint_track = hud.track;
            tools.checkpoints.push(Checkpoint {
                stage: hud.display_stage(s.stage),
                speed: s.speed,
                elapsed_ns: s.elapsed_ns,
            });
        }
        tools
    }
    /// Translate the private observer ABI into the network presentation
    /// model here, for both local play and reliable widget publications.
    pub fn widget_definitions(&self) -> carve_net::Definitions {
        #[cfg(feature = "experimental-extensions")]
        {
            use carve_net::hud::{Definition, Definitions, Hints, SlotId};
            Definitions(self.runner.widgets().0.map(|item| {
                let d = item?;
                Some(Definition {
                    slot: SlotId::new(d.slot.get())?,
                    caption: d.caption,
                    order: d.order,
                    accent: d.accent,
                    hints: Hints::decode(&d.hints.encode())?,
                })
            }))
        }
        #[cfg(not(feature = "experimental-extensions"))]
        carve_net::Definitions::default()
    }

    fn widget_values(&self) -> carve_net::Values {
        #[cfg(feature = "experimental-extensions")]
        {
            carve_net::Values(self.runner.widget_values().0)
        }
        #[cfg(not(feature = "experimental-extensions"))]
        carve_net::Values::default()
    }

    pub fn event_after(&self, seen: Option<u32>) -> Option<ordered::Event> {
        self.runner.notice_after(seen).map(event)
    }

    pub(super) fn begin_delivery(&mut self) {
        let mut lane = Box::<ordered::Outbox>::default();
        for n in self.runner.notices() {
            lane.push_tone(n.text, span(n.span), notice_tone(n.tone));
        }
        self.ordered = Some(lane);
    }

    pub(super) fn drain_notices(&mut self) {
        self.runner.drain_notices(|n| {
            if let Some(lane) = &mut self.ordered {
                lane.push_tone(n.text, span(n.span), notice_tone(n.tone));
            }
        });
    }

    pub(super) fn notice(&mut self, message: std::fmt::Arguments<'_>) {
        self.runner.notice(message);
        self.drain_notices();
    }

    pub fn run_status(&self, world_epoch: u32) -> carve_net::results::RunStatus {
        use carve_net::results::{Completion, RunStatus};
        let r = &self.runner;
        RunStatus {
            world_epoch,
            view_epoch: r.view_epoch,
            in_start: r.in_start(),
            in_end: r.in_end(),
            practice_clocked: r.practice_elapsed().is_some(),
            clocked_saves: r
                .saves()
                .enumerate()
                .fold(0, |mask, (i, s)| mask | (u16::from(s.clocked) << i)),
            completion: r.completion().map(|f| Completion {
                serial: f.serial,
                tick: self
                    .last_tick
                    .wrapping_sub(r.clock().wrapping_sub(f.clock) as u32),
                practice: f.practice,
                elapsed_ns: f.elapsed_ns,
                track: f.track,
                stage: f.stage,
                style: f.style,
                speed: f.speed,
                jumps: f.jumps,
                strafes: f.strafes,
                sync: f.sync,
                wr_ns: f.wr_ns,
                pr_ns: f.pr_ns,
                launch_rank: f.launch_rank,
                rank: f.rank,
                rank_gain: f.rank_gain,
                outcome: f.outcome.map(timer_tone),
            }),
        }
    }

    pub fn context(&self) -> CourseContext {
        let c = self.runner.context();
        CourseContext {
            map: c.map,
            tier: c.tier,
            track: c.track,
            style: c.style,
            interval_ns: c.interval_ns,
            max_velocity: c.max_velocity,
            wr_ns: c.wr_ns,
            holder: c.holder,
            historical: c.historical,
            pb_ns: c.pb_ns,
            rank: c.rank,
            stage: c.stage,
            stage_wr_ns: c.stage_wr_ns,
            stage_pb_ns: c.stage_pb_ns,
            prespeed_limit: c.prespeed_limit,
            rank_gain: c.rank_gain,
            invalid_prespeed: c.invalid_prespeed,

            finish: c.finish.map(timer_tone),
            spectators: self.watching.published,
            world_epoch: 0,
            view_epoch: self.runner.view_epoch,
            // Only a live trial can arm interruption protection. Practice
            // edits must not churn reliable subject cards.
            attempt: (self.runner.phase() == carve_plugins::Phase::Running)
                .then(|| self.runner.attempt()),
        }
    }

    pub fn readout(&self) -> Readout {
        readout(&self.runner)
    }
}

pub(super) fn readout(r: &Runner) -> Readout {
    let h = r.hud_facts();
    let target = h.comparison.and_then(|_| r.race_split());
    Readout {
        phase: h.phase,
        track: h.track,
        stage: h.stage,
        stages: h.stages,
        checkpoint: h.checkpoint,
        checkpoints: h.checkpoints,
        single_stage: h.single_stage,
        elapsed_ns: if r.watching() {
            h.elapsed_ns
        } else {
            r.practice_elapsed().unwrap_or(h.elapsed_ns)
        },
        split_ns: h.split_ns,
        jumps: h.jumps,
        strafes: h.strafes,
        sync: h.sync,
        saved: h.saved,
        selection: h.selection,
        wr_ns: h.wr_ns,
        pr_ns: h.pr_ns,
        comparison: h.comparison,
        target_delta_ms: target.map(|d| d.millis),
        // Target uses whole units, unlike the two historical delta lanes.
        target_speed_delta: target
            .and_then(|d| d.speed)
            .map(|v| ((i64::from(v) + i64::from(v.signum()) * 50) / 100) as i32),
        hidden: h.hidden,
        noclip_ignore_triggers: h.noclip_ignore_triggers,

        watching: h.watching.map(|w| Watching {
            world: w.world,
            weapon: w.weapon,
            speed: w.speed,
            buttons: w.buttons,
            eye: w.eye,
        }),
        ..Default::default()
    }
}

impl World {
    /// Subject facts always carry the viewer's authority epochs.
    pub fn course_context(&self, id: usize) -> Option<CourseContext> {
        let viewer = self.session(id)?;
        let subject = self.focus(id).unwrap_or(viewer);
        Some(CourseContext {
            world_epoch: self.world_epoch,
            view_epoch: viewer.runner.view_epoch,
            ..subject.context()
        })
    }
    pub fn view(&self, id: usize, queued: u8) -> Option<View> {
        let s = self.session(id)?;
        let r = &s.runner;
        let ghosts = std::array::from_fn(|i| r.ghosts()[i].as_ref().map(replay_avatar));
        let mut view = View {
            tick: s.last_tick,
            focus: None,
            playback: r.playback().map(|p| ReplayTimeline {
                tick: p.tick,
                last: p.last,
                quarters: p.quarters,
                cin: p.cin,
            }),
            world_epoch: self.world_epoch,
            timer_tone: r.timer_tone().and_then(|(clock, tone)| {
                let age = r.clock().wrapping_sub(clock);
                (age < 256).then_some((s.last_tick.wrapping_sub(age as u32), timer_tone(tone)))
            }),
            course_generation: 0,
            view_epoch: r.view_epoch,
            line_ack: s.line_ack,
            queued,
            player: r.player,
            hud: {
                let mut h = readout(r);
                h.map_timer = self.map_timer;
                h
            },
            widgets: s.widget_values(),
            ghosts,
        };
        if s.target().is_some() {
            self.live_view(id, &mut view);
        }
        Some(view)
    }
    fn live_view(&self, viewer: usize, v: &mut View) {
        let Some(target) = self.focus(viewer) else {
            return;
        };
        let r = &target.runner;
        v.focus = Some(target.session);
        let mut hud = readout(r);
        hud.map_timer = self.map_timer;
        hud.watching = Some(Watching {
            world: true,
            weapon: r.player.equipment.active,
            eye: (r.player.eye_height * 64.).round().clamp(64., 8192.) as u16,
            speed: (r.player.speed() * 100.).round() as u32,
            buttons: r.player.old_buttons & carve_sim::buttons::ALL,
        });
        v.hud = hud;
        v.widgets = target.widget_values();
        v.ghosts = [Some(Avatar::player(&r.player, target.epoch)), None];
        v.timer_tone = r.timer_tone().and_then(|(clock, tone)| {
            let age = r.clock().wrapping_sub(clock);
            (age < 256).then_some((v.tick.wrapping_sub(age as u32), timer_tone(tone)))
        });
    }
}
