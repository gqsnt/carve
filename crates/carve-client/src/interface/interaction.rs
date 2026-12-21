//! Single writer for input ownership. The physical sampler retains admitted
//! keys and reconciles them *after* a transition. It cannot change a modal,
//! arm capture, or keep a confirmation alive across an ownership boundary.
use super::{
    ClientModal, Confirmation, Game, Intent, Interface, ModalInput, WatchRequest,
    protect::Protection,
};
use crate::input::{Button, Controls, InputOwner};
use carve_plugins::Stance;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Interaction {
    modal: ClientModal,
    owner: InputOwner,
    scores: bool,
    unlocked: bool,
    page: usize,
    generation: u64,
    reclaim: Option<Instant>,
    protection: Protection,
}

impl Interaction {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.protection.cancel();
    }

    fn set(&mut self, modal: ClientModal, owner: InputOwner, scores: bool) {
        self.invalidate();
        self.reclaim = None;
        self.modal = modal;
        self.owner = match owner {
            InputOwner::Play | InputOwner::Peek if scores => InputOwner::Peek,
            InputOwner::Peek => InputOwner::Play,
            other => other,
        };
        self.scores = scores;
        self.unlocked = false;
        self.page = 0;
    }

    pub(crate) fn tab(&mut self, held: bool) {
        if self.modal == ClientModal::Play && self.scores != held {
            self.set(self.modal, self.owner, held);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.set(self.modal, self.owner, false);
    }

    fn mode(&self, focused: bool, lobby_text: bool) -> ModalInput {
        if self.score_cursor() {
            ModalInput::Pointer
        } else {
            self.modal.input(focused, self.owner, lobby_text)
        }
    }

    fn score_cursor(&self) -> bool {
        self.scores && (self.unlocked || self.owner == InputOwner::Watch)
    }
}

/// Owned only while there is no play screen. The editor moves across
/// the screen boundary. The inactive menu never retains a second copy.
pub(crate) struct MenuInput {
    interaction: Interaction,
    pub text: super::TextPane,
}
impl MenuInput {
    pub fn new(text: super::TextPane) -> Self {
        Self {
            interaction: Interaction {
                modal: ClientModal::Lobby,
                owner: InputOwner::Overlay,
                ..Default::default()
            },
            text,
        }
    }
    pub fn show(&mut self, open: bool) {
        if open == self.visible() {
            return;
        }
        if open {
            self.interaction
                .set(ClientModal::Console, InputOwner::Typing, false);
        } else {
            self.interaction
                .set(ClientModal::Lobby, InputOwner::Overlay, false);
        }
        self.text.clear_input();
    }
    pub fn visible(&self) -> bool {
        self.interaction.modal == ClientModal::Console
    }
    pub fn input_mode(&self, focused: bool, editing: bool) -> ModalInput {
        self.interaction.mode(focused, editing)
    }
}

impl Controls {
    pub fn owner(&self) -> InputOwner {
        self.interaction.owner
    }
    pub fn modal(&self) -> ClientModal {
        self.interaction.modal
    }
    pub fn generation(&self) -> u64 {
        self.interaction.generation
    }
    pub fn scores(&self) -> bool {
        self.interaction.scores
    }
    #[cfg(test)]
    pub(crate) fn scores_unlocked(&self) -> bool {
        self.interaction.unlocked
    }
    pub fn score_cursor(&self) -> bool {
        self.interaction.score_cursor()
    }
    pub(crate) fn score_page(&self) -> usize {
        self.interaction.page
    }
    pub(crate) fn show_page(&mut self, page: usize) {
        if self.interaction.page != page {
            self.interaction.invalidate();
            self.interaction.page = page;
        }
    }
    pub fn unlock_scores(&mut self) {
        if self.owner() == InputOwner::Peek && !self.interaction.unlocked {
            self.interaction.invalidate();
            self.interaction.unlocked = true;
        }
    }
    #[cfg(any(test, feature = "qualification"))]
    pub(crate) fn preview_scores(&mut self, held: bool) {
        self.interaction.tab(held);
    }
    pub fn input_mode(&self, focused: bool, lobby_text: bool) -> ModalInput {
        self.interaction.mode(focused, lobby_text)
    }
    pub fn confirmation(&self, now: Instant) -> Option<Confirmation> {
        self.interaction.protection.prompt(now)
    }
    pub fn cancel_confirmation(&mut self) {
        self.interaction.protection.cancel();
    }
    pub fn release_confirmation(&mut self, key: Button, now: Instant) {
        self.interaction.protection.release(key, now)
    }
    pub(super) fn protection_mut(&mut self) -> &mut Protection {
        &mut self.interaction.protection
    }

    fn transition(&mut self, modal: ClientModal, owner: InputOwner) {
        let scores = self.reconcile_keys(owner);
        self.interaction.set(modal, owner, scores);
    }
    #[cfg(test)]
    pub(crate) fn route(&mut self, owner: InputOwner) {
        let modal = match owner {
            InputOwner::Play | InputOwner::Watch | InputOwner::Peek => ClientModal::Play,
            InputOwner::Overlay => ClientModal::Lobby,
            InputOwner::Typing => ClientModal::Console,
        };
        self.transition(modal, owner);
    }
    pub fn arrive(&mut self, watching: bool) {
        self.restore_score_keys();
        self.transition(
            ClientModal::Play,
            if watching {
                InputOwner::Watch
            } else {
                InputOwner::Peek
            },
        );
    }
    pub fn reclaim_play(&mut self) {
        if self.owner() == InputOwner::Watch {
            self.transition(ClientModal::Play, InputOwner::Play);
        }
    }

    /// Rejected practice keeps the pointer. A spontaneous lost target never
    /// arms this window and cannot steal capture from Watch.
    pub(super) fn arm_practice_reclaim(&mut self, now: Instant) {
        self.interaction.reclaim = Some(now + Duration::from_secs(2));
    }
    pub(crate) fn cancel_practice_reclaim(&mut self) {
        self.interaction.reclaim = None;
    }
    pub fn confirm_practice_reclaim(&mut self, stance: Stance, now: Instant) -> bool {
        let Some(deadline) = self.interaction.reclaim else {
            return false;
        };
        if self.owner() != InputOwner::Watch
            || self.modal() != ClientModal::Play
            || now > deadline
            || stance == Stance::Run
        {
            self.cancel_practice_reclaim();
        } else if stance == Stance::Practice {
            self.reclaim_play();
            return true;
        }
        false
    }
}

impl Interface {
    /// Only a local intent can reclaim the pointer after a delayed camera
    /// update. Moving or editing chat in the meantime is not a cancellation.
    pub fn request_camera(&mut self, game: &Game, intent: Intent) {
        if intent.back(game.stance()) || intent.protected() {
            self.watch_request = None;
        }
        if intent.watch() && !intent.back(game.stance()) {
            let target = match intent {
                Intent::Navigate(carve_net::world::Navigate::Watch(id)) => Some(id),
                _ => None,
            };
            let replay = intent.replay_camera();
            self.wait_for_camera(game, std::time::Instant::now(), replay, target);
        }
    }

    fn wait_for_camera(
        &mut self,
        game: &Game,
        started: std::time::Instant,
        replay: bool,
        target: Option<carve_net::SessionId>,
    ) {
        self.watch_request = Some(WatchRequest {
            world: game.view.world_epoch,
            epoch: game.view.view_epoch,
            started,
            replay,
            target,
            seek: None,
            arrived: None,
            denied: false,
        });
    }

    /// Link input is numeric. Never enqueue user-supplied command text.
    pub fn watch_record(
        &mut self,
        game: &mut Game,
        id: i64,
        tick: Option<u32>,
    ) -> anyhow::Result<()> {
        use std::fmt::Write as _;
        anyhow::ensure!(id > 0, "invalid record");
        let mut line = carve_net::Text::new();
        write!(line, "!spec record {id}")?;
        anyhow::ensure!(game.enqueue(&line), "record request queue is full");
        self.accepted(game, Intent::command(line), Instant::now());
        if let Some(request) = &mut self.watch_request {
            request.seek = tick;
        }
        Ok(())
    }

    pub(crate) fn reconcile_camera(&mut self, game: &mut Game) {
        let Some(request) = &mut self.watch_request else {
            return;
        };
        let v = &game.view;
        let expired = request.denied
            || request.world != v.world_epoch
            || request.arrived.is_some_and(|epoch| epoch != v.view_epoch)
            || request.started.elapsed() >= Duration::from_secs(8);
        if !expired && v.view_epoch == request.epoch {
            return;
        }
        let matched = !expired
            && v.hud.watching.is_some()
            && request.target.is_none_or(|id| v.focus == Some(id))
            && request.replay == v.playback.is_some();
        if matched && let Some(tick) = request.seek {
            // Metadata is reliable but can trail the camera snapshot. Never
            // seek a replacement focus, another world, or a live subject.
            request.arrived = Some(v.view_epoch);
            let Some(meta) = game.watch_meta() else {
                return;
            };
            if meta.selector == carve_net::watch::Selector::Archive
                && let Intent::Command(line) = super::Scrub::Tick(tick).intent(game)
                && (!game.seek_ready() || !game.enqueue(line.as_str()))
            {
                return;
            }
        }
        self.watch_request = None;
        let v = &game.view;
        if game.controls.modal() == ClientModal::Play {
            if matched && game.controls.owner() != InputOwner::Watch {
                game.controls
                    .transition(ClientModal::Play, InputOwner::Watch);
            } else if v.hud.watching.is_none() && game.controls.owner() == InputOwner::Watch {
                game.controls
                    .transition(ClientModal::Play, InputOwner::Play);
            }
        }
    }

    pub fn blur(&mut self, game: &mut Game) {
        self.invalidate_frame();
        self.chat.filters_open = false;
        game.controls.clear();
    }

    pub fn arrive(&mut self, game: &mut Game) {
        self.inspection = Default::default();
        self.watch_request = None;
        self.chat.invalidate();
        game.controls.restore_score_keys();
        game.motion.pause(&game.view, false);
        self.switch(
            &mut game.controls,
            ClientModal::Play,
            if game.view.hud.watching.is_some() {
                InputOwner::Watch
            } else {
                InputOwner::Peek
            },
        );
    }

    pub(crate) fn resume_menu(&mut self, game: &mut Game, pending: Option<(u32, Instant)>) {
        if let Some((epoch, since)) = pending
            && epoch == game.view.view_epoch
            && since.elapsed() < Duration::from_secs(8)
        {
            self.wait_for_camera(game, since, true, None);
            game.motion.pause(&game.view, false);
            self.reduce(&mut game.controls, ClientModal::Play, true);
        } else {
            self.open(game, ClientModal::Play);
        }
    }

    pub(super) fn zone_focused(&self, game: &Game) -> bool {
        self.zone.active()
            && game.controls.owner() == InputOwner::Play
            && game.stance() != Stance::Spectate
    }

    pub(super) fn zone_changed(&mut self, game: &mut Game) {
        game.controls.interaction.invalidate();
    }

    pub fn open(&mut self, game: &mut Game, modal: ClientModal) {
        let watching = game.stance() == Stance::Spectate;
        game.motion
            .pause(&game.view, modal == ClientModal::Lobby && game.can_pause());
        self.reduce(&mut game.controls, modal, watching);
    }

    pub(super) fn reduce(&mut self, controls: &mut Controls, modal: ClientModal, watching: bool) {
        let owner = match modal {
            ClientModal::Play if watching => InputOwner::Watch,
            ClientModal::Play => InputOwner::Play,
            ClientModal::Lobby | ClientModal::Studio => InputOwner::Overlay,
            ClientModal::Console | ClientModal::Chat => InputOwner::Typing,
        };
        self.switch(controls, modal, owner);
    }

    fn switch(&mut self, controls: &mut Controls, modal: ClientModal, owner: InputOwner) {
        if modal != ClientModal::Play {
            self.finish.dismiss();
        }
        self.seek = None;
        self.close_studio(false);
        self.chat.filters_open = false;
        self.text.clear_input();
        controls.transition(modal, owner);
        if modal == ClientModal::Studio {
            self.edit_hud();
        }
    }

    /// A successfully queued destructive action invalidates local gestures
    /// immediately, even before the next view or server serial arrives.
    pub fn dispatched(&mut self, game: &mut Game, intent: &Intent) {
        if matches!(
            intent,
            Intent::Command(_) | Intent::Panel(_) | Intent::Browse(_) | Intent::Navigate(_)
        ) {
            self.seek = None;
        }
        if intent.protected() {
            game.controls.interaction.invalidate();
        }
        if intent.resets_finish() {
            self.finish.dismiss();
        }
    }

    /// Resolve capture once after the ordered action was accepted. Returns
    /// whether a text or pause surface closed (the native clock must resume).
    pub fn accepted(&mut self, game: &mut Game, intent: Intent, now: Instant) -> bool {
        self.dispatched(game, &intent);
        self.request_camera(game, intent);
        let stance = game.stance();
        let owner = intent.command_owner(stance);
        let modal = game.controls.modal();
        if modal == ClientModal::Console && owner.is_none() {
            return false;
        }
        let target = owner.or((stance == Stance::Spectate).then_some(InputOwner::Watch));
        if modal != ClientModal::Play {
            game.motion.pause(&game.view, false);
            self.switch(
                &mut game.controls,
                ClientModal::Play,
                target.unwrap_or(InputOwner::Play),
            );
        } else if let Some(owner) = target {
            game.controls.transition(ClientModal::Play, owner);
        }
        if intent.enters_practice_from_spectate(stance) {
            game.controls.arm_practice_reclaim(now);
        }
        modal != ClientModal::Play
    }
}
