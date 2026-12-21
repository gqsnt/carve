//! Consume only a successfully submitted geometry snapshot. Layout cannot
//! advance gameplay, move a page, select a row, or publish a stale pointer.
use super::{Game, Intent, Interface, Scrub, Text, studio::Regions};
use crate::render::hud::{FrameGeometry, ScoreAction, Turn};
use carve_net::{MapTimerKind, world::Navigate};
use std::fmt::Write as _;

impl Interface {
    fn current(&self, frame: &FrameGeometry, game: &Game, viewport: [u32; 2]) -> bool {
        frame.viewport == viewport
            && !viewport.contains(&0)
            && frame.scale == self.mode_hud.scale
            && frame.view == self.hud_view
            && frame.scene == (game.view.world_epoch, game.view.view_epoch)
            && frame.interaction == game.controls.generation()
    }

    pub(crate) fn submitted(&mut self, frame: &FrameGeometry, game: &Game, viewport: [u32; 2]) {
        if self.current(frame, game, viewport) {
            self.frame.clone_from(frame);
        }
    }

    pub(crate) fn invalidate_frame(&mut self) {
        self.frame.viewport = [0; 2];
        self.studio.release();
        self.seek = None;
    }

    pub fn frame_current(&self, game: &Game, viewport: [u32; 2]) -> bool {
        self.current(&self.frame, game, viewport)
    }

    pub fn studio_boxes(&self, game: &Game, viewport: [u32; 2]) -> Option<Regions> {
        (self.in_studio() && self.frame_current(game, viewport)).then_some(self.frame.boxes)
    }

    pub fn scrub_hit(&self, game: &Game, viewport: [u32; 2], point: [f32; 2]) -> Option<Scrub> {
        if !self.frame_current(game, viewport) || !self.frame.transport.current(game, self) {
            return None;
        }
        self.frame.transport.hit(point)
    }

    pub fn scrub_drag(&mut self, game: &Game, viewport: [u32; 2], x: f32) {
        if self.seek.is_some()
            && self.frame_current(game, viewport)
            && self.frame.transport.current(game, self)
        {
            Scrub::drag_tick(game, self, self.frame.transport.tick(x));
        }
    }

    pub fn turn_scores(&self, game: &mut Game, viewport: [u32; 2], forward: bool) {
        if !self.frame_current(game, viewport) || !game.controls.scores() {
            return;
        }
        let Some(turn) = self
            .frame
            .scores
            .as_ref()
            .and_then(|s| s.turn_for(game, forward))
        else {
            return;
        };
        let page = match turn {
            Turn::Local(page) => page,
            Turn::Wire(next) => {
                game.turn_scores(next);
                if next { 0 } else { usize::MAX }
            }
        };
        game.controls.show_page(page);
    }

    pub fn score_click(&self, game: &mut Game, viewport: [u32; 2], point: [f32; 2]) -> Intent {
        if !game.controls.score_cursor() || !self.frame_current(game, viewport) {
            return Intent::None;
        }
        let Some(scores) = &self.frame.scores else {
            return Intent::None;
        };
        let world = game.view.world_epoch;
        if let Some(next) = scores.page_hit(point, world) {
            self.turn_scores(game, viewport, next);
            return Intent::None;
        }
        let Some(action) = scores.action(point, world) else {
            return Intent::None;
        };
        let mut line = Text::new();
        let overtime = game.view.hud.map_timer.kind == MapTimerKind::Overtime;
        let result = match action {
            ScoreAction::Spec(id) => return Intent::Navigate(Navigate::Watch(id)),
            ScoreAction::CopyFinish(serial) => {
                return Intent::CopyLink(crate::link::Share::Finish(serial));
            }
            ScoreAction::Follow => {
                if !overtime {
                    return Intent::None;
                }
                write!(line, "!follow")
            }
            ScoreAction::Vote {
                election_id,
                extend,
                choice,
            } => {
                if overtime
                    || !game.vote_prompt().is_some_and(|v| {
                        v.election_id == election_id && v.extend == extend && choice <= v.count
                    })
                {
                    return Intent::None;
                }
                write!(
                    line,
                    "!vote {} {choice} {election_id}",
                    if extend { "extend" } else { "map" }
                )
            }
        };
        result.map_or(Intent::InvalidCommand, |()| Intent::command(line))
    }
}
