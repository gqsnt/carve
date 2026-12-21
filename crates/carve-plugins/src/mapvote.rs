//! Votes contain catalog indices only. The server owns loading and switching.
use super::*;
use std::collections::HashMap;

pub(super) const EXTENSION: std::time::Duration = std::time::Duration::from_secs(300);
pub(super) struct Maps;

fn page<'a>(args: &'a str, default: &'a str) -> (&'a str, usize) {
    let (a, b) = args.rsplit_once(' ').unwrap_or((default, args));
    if let Ok(n) = b.parse::<u16>() {
        return (a, usize::from(n.saturating_sub(1)));
    }
    (args, 0)
}

fn list(s: &Services<'_>, r: &mut Runner, args: &str) -> Result<()> {
    let (query, page) = page(args, "");
    let pattern = query.to_ascii_lowercase();
    let mut names = s
        .setup()
        .rotation
        .iter()
        .filter(|n| pattern.is_empty() || n.to_ascii_lowercase().contains(&pattern));
    let total = names.clone().count();
    ensure!(total > 0, "No matching maps");
    let offset = page * 4;
    ensure!(offset < total, "Only {} pages", total.div_ceil(4));
    let mut message = PluginNotice::default();
    let _ = write!(message, "Maps {}/{}  ", page + 1, total.div_ceil(4));
    for (i, name) in names.by_ref().skip(offset).take(4).enumerate() {
        let _ = write!(message, "{}{}", if i == 0 { "" } else { "  •  " }, name);
    }
    r.notice(format_args!("{}", message.text));
    Ok(())
}

impl Plugin for Maps {
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        match cmd.action {
            Action::Maps => list(s, r, cmd.args)?,
            Action::Hide => {
                let hide = match cmd.args {
                    "" => !r.hidden,
                    "1" | "on" => true,
                    "0" | "off" => false,
                    _ => bail!("!hide [on/off]"),
                };
                r.hidden = hide;
                r.notice(format_args!(
                    "Other runners {}",
                    if hide { "hidden" } else { "visible" }
                ));
            }
            Action::MapInfo => {
                let course = s.course(r.track)?;
                let timing = if !s.setup().features.zones || !course.complete {
                    "practice"
                } else if course.stages == 0 {
                    "linear"
                } else {
                    "staged"
                };
                let bonuses = s.courses().tracks.len().saturating_sub(1);
                r.notice(format_args!(
                    "{}  •  {}  {} Hz  •  {}  •  {} stage{}  •  {} bonus{}  •  air {:.0}",
                    s.name(),
                    s.setup().mode.label(),
                    s.physics().rate.label(),
                    timing,
                    course.stages + 1,
                    if course.stages == 0 { "" } else { "s" },
                    bonuses,
                    if bonuses == 1 { "" } else { "es" },
                    s.physics().air_accel
                ));
            }
            _ => bail!("unknown map command"),
        }
        Ok(())
    }
}

struct Voter {
    id: PlayerId,
    nomination: Option<usize>,
    ready: bool,
    extend: bool,
}

const AUTO_VOTE_SECONDS: f32 = 30.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VoteOptionInfo {
    pub label: ArrayString<48>,
    pub votes: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VotePrompt {
    pub extend: bool,
    pub seconds_left: u8,
    pub my_vote: u8,
    pub count: u8,
    pub options: [VoteOptionInfo; 5],
}

impl Default for VoteOptionInfo {
    fn default() -> Self {
        Self {
            label: ArrayString::new(),
            votes: 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    Rotate { map: usize, rtv: bool },
    Extend(std::time::Duration),
    ResetLease,
    ScheduleNext(usize),
}

#[derive(Clone, Debug)]
enum VoteStage {
    Extend {
        reset_mins: u16,
        candidates: arrayvec::ArrayVec<usize, 5>,
    },
    Map {
        candidates: arrayvec::ArrayVec<usize, 5>,
    },
}

#[derive(Clone, Debug)]
struct AutoVote {
    stage: VoteStage,
    ticks_left: u32,
    tallies: [u16; 5],
    choices: HashMap<PlayerId, u8>,
    labels: [ArrayString<48>; 5],
    count: u8,
}

/// All indices refer to this world's immutable channel pool.
pub struct Ballot {
    control: Control,
    voters: Vec<Voter>,
    cooldown: u32,
    result: Option<Decision>,
    auto_vote: Option<AutoVote>,
    auto_vote_fired: bool,
    rotation_planned: bool,
    scheduled_next: Option<usize>,
    last_rtv_voters: Vec<PlayerId>,
}
impl Host {
    /// Resolve the vote in this world's immutable pool when publishing private
    /// menu state. No vote or pool scan is needed on ordinary input ticks.
    pub fn nomination(&self, player: PlayerId) -> Option<&str> {
        let i = self
            .ballot
            .voters
            .iter()
            .find(|v| v.id == player)?
            .nomination?;
        self.setup().rotation.get(i).map(String::as_str)
    }
}

impl Ballot {
    pub fn new(control: Control) -> Self {
        Self {
            control,
            voters: Vec::new(),
            cooldown: 0,
            result: None,
            auto_vote: None,
            auto_vote_fired: false,
            rotation_planned: false,
            scheduled_next: None,
            last_rtv_voters: Vec::new(),
        }
    }
    pub fn control(&mut self, control: Control) {
        if self.control != control {
            self.control = control;
            self.reset_state();
        }
    }
    pub fn reset_cycle(&mut self) {
        self.reset_state();
    }
    /// Close active votes and reject new map-changing votes once a rotation plan is locked.
    pub fn lock_for_rotation(&mut self) {
        self.rotation_planned = true;
        self.auto_vote = None;
    }
    fn reset_state(&mut self) {
        self.result = None;
        self.cooldown = 0;
        self.auto_vote = None;
        self.auto_vote_fired = false;
        self.rotation_planned = false;
        self.scheduled_next = None;
        self.last_rtv_voters.clear();
        for v in &mut self.voters {
            v.nomination = None;
            v.ready = false;
            v.extend = false;
        }
    }
    pub fn take(&mut self) -> Option<Decision> {
        self.result.take()
    }
    pub fn pending(&self) -> Option<Decision> {
        self.result
    }
    pub fn auto_vote_active(&self) -> bool {
        self.auto_vote.is_some()
    }
    pub fn auto_vote_done(&self) -> bool {
        self.auto_vote_fired
    }
    pub fn scheduled_next(&self) -> Option<usize> {
        self.scheduled_next
    }
    pub fn take_rtv_voters(&mut self) -> Vec<PlayerId> {
        std::mem::take(&mut self.last_rtv_voters)
    }
    pub(super) fn prompt(&self, rate: carve_sim::TickRate, viewer: PlayerId) -> Option<VotePrompt> {
        let active = self.auto_vote.as_ref()?;
        let raw = (active.ticks_left as f32 * rate.dt()).ceil() as u32;
        let seconds_left = if raw <= 5 { raw } else { raw.div_ceil(5) * 5 }.min(255) as u8;
        let my_vote = active.choices.get(&viewer).copied().unwrap_or(0);
        let options = std::array::from_fn(|i| VoteOptionInfo {
            label: active.labels[i],
            votes: active.tallies[i],
        });
        Some(VotePrompt {
            extend: matches!(active.stage, VoteStage::Extend { .. }),
            seconds_left,
            my_vote,
            count: active.count,
            options,
        })
    }
    fn pick_candidates(
        &self,
        s: &Services<'_>,
        available: &[usize],
    ) -> arrayvec::ArrayVec<usize, 5> {
        let maps = &s.setup().rotation;
        let start = maps
            .iter()
            .position(|n| n.eq_ignore_ascii_case(s.name()))
            .map_or(0, |i| i + 1);
        let mut out = arrayvec::ArrayVec::<usize, 5>::new();
        // Nominated maps first, ordered by nomination count desc then rotation order.
        let mut nominated: Vec<(usize, usize)> = available
            .iter()
            .copied()
            .filter_map(|idx| {
                let c = self
                    .voters
                    .iter()
                    .filter(|v| v.nomination == Some(idx))
                    .count();
                (c > 0).then_some((idx, c))
            })
            .collect();
        nominated.sort_by_key(|&(idx, c)| {
            (
                std::cmp::Reverse(c),
                (idx + maps.len() - start) % maps.len().max(1),
            )
        });
        for (idx, _) in nominated {
            if out.try_push(idx).is_err() {
                return out;
            }
        }
        // Fill remaining slots from available maps in rotation order.
        let mut rest: Vec<usize> = available
            .iter()
            .copied()
            .filter(|idx| !out.contains(idx))
            .collect();
        rest.sort_by_key(|&idx| (idx + maps.len() - start) % maps.len().max(1));
        for idx in rest {
            if out.try_push(idx).is_err() {
                break;
            }
        }
        out
    }
    pub(super) fn start_extend_vote(
        &mut self,
        s: &mut Services<'_>,
        available: &[usize],
        reset_mins: u16,
        remaining_secs: u64,
    ) -> bool {
        if self.control != Control::Vote
            || self.rotation_planned
            || self.auto_vote_fired
            || self.auto_vote.is_some()
            || matches!(self.result, Some(Decision::Rotate { .. }))
            || self.voters.is_empty()
        {
            return false;
        }
        let candidates = self.pick_candidates(s, available);
        if candidates.is_empty() {
            return false;
        }
        self.auto_vote_fired = true;
        let mut labels = [ArrayString::<48>::new(); 5];
        let _ = write!(labels[0], "Yes · Reset to {reset_mins}:00");
        let _ = write!(labels[1], "No · Vote next map");
        self.auto_vote = Some(AutoVote {
            stage: VoteStage::Extend {
                reset_mins,
                candidates,
            },
            ticks_left: s.physics().rate.ticks(AUTO_VOTE_SECONDS).max(1),
            tallies: [0; 5],
            choices: HashMap::new(),
            labels,
            count: 2,
        });
        let map = s.name().to_owned();
        let mins = remaining_secs / 60;
        let secs = remaining_secs % 60;
        let mut rem = ArrayString::<16>::new();
        if secs == 0 {
            let _ = write!(rem, "{mins} min left");
        } else {
            let _ = write!(rem, "{mins}:{secs:02} left");
        }
        s.announce(
            crate::Topic::Events,
            Tone::Vote,
            None,
            format_args!(
                "{rem} • Extend {map} (reset to {reset_mins}:00)?  !1 Yes  ·  !2 No  (or Tab)"
            ),
        );
        true
    }
    pub(super) fn tick(&mut self, s: &mut Services<'_>) {
        self.cooldown = self.cooldown.saturating_sub(1);
        let Some(active) = self.auto_vote.as_mut() else {
            return;
        };
        if self.voters.is_empty() {
            self.auto_vote = None;
            return;
        }
        active.ticks_left = active.ticks_left.saturating_sub(1);
        if active.ticks_left == 0 {
            self.finish_auto_vote(s);
        }
    }
    fn finish_auto_vote(&mut self, s: &mut Services<'_>) {
        let Some(active) = self.auto_vote.take() else {
            return;
        };
        match active.stage {
            VoteStage::Extend {
                reset_mins,
                candidates,
            } => {
                let yes = active.tallies[0];
                let no = active.tallies[1];
                if yes > no {
                    self.auto_vote_fired = false;
                    self.scheduled_next = None;
                    self.result = Some(Decision::ResetLease);
                    for v in &mut self.voters {
                        v.ready = false;
                        v.extend = false;
                    }
                    let map = s.name().to_owned();
                    s.announce(
                        crate::Topic::Events,
                        Tone::Vote,
                        None,
                        format_args!("{map} extended ({yes}–{no}) • reset to {reset_mins}:00"),
                    );
                } else if candidates.len() >= 2 {
                    let mut labels = [ArrayString::<48>::new(); 5];
                    for (i, &idx) in candidates.iter().enumerate() {
                        let name = s.setup().rotation.get(idx).map_or("", String::as_str);
                        for ch in name.chars() {
                            if labels[i].try_push(ch).is_err() {
                                break;
                            }
                        }
                    }
                    let count = candidates.len() as u8;
                    self.auto_vote = Some(AutoVote {
                        stage: VoteStage::Map {
                            candidates: candidates.clone(),
                        },
                        ticks_left: s.physics().rate.ticks(AUTO_VOTE_SECONDS).max(1),
                        tallies: [0; 5],
                        choices: HashMap::new(),
                        labels,
                        count,
                    });
                    let mut line = PluginNotice::default();
                    let _ = write!(line, "Vote next map (30s):");
                    for (i, &idx) in candidates.iter().enumerate() {
                        if let Some(name) = s.setup().rotation.get(idx) {
                            let _ = write!(line, "  !{} {name}", i + 1);
                        }
                    }
                    s.announce(
                        crate::Topic::Events,
                        Tone::Vote,
                        None,
                        format_args!("{}", line.text),
                    );
                } else if let Some(&only) = candidates.first() {
                    self.scheduled_next = Some(only);
                    self.result = Some(Decision::ScheduleNext(only));
                    if let Some(name) = s.setup().rotation.get(only).cloned() {
                        s.announce(
                            crate::Topic::Events,
                            Tone::MapChange,
                            None,
                            format_args!("Next map  •  {name}"),
                        );
                    }
                }
            }
            VoteStage::Map { candidates } => {
                let mut best = 0usize;
                let mut best_votes = 0u16;
                for (i, &count) in active.tallies.iter().take(candidates.len()).enumerate() {
                    if count > best_votes {
                        best_votes = count;
                        best = i;
                    }
                }
                if let Some(&winner) = candidates.get(best) {
                    self.scheduled_next = Some(winner);
                    self.result = Some(Decision::ScheduleNext(winner));
                    if let Some(name) = s.setup().rotation.get(winner).cloned() {
                        s.announce(
                            crate::Topic::Events,
                            Tone::MapChange,
                            None,
                            format_args!("Next map  •  {name}  (changing when timer ends)"),
                        );
                    }
                }
            }
        }
    }
    pub(super) fn extend(&mut self, rate: carve_sim::TickRate) {
        self.result = Some(Decision::Extend(EXTENSION));
        self.cooldown = rate.ticks(EXTENSION.as_secs_f32());
        self.auto_vote = None;
        self.auto_vote_fired = false;
        self.scheduled_next = None;
        for v in &mut self.voters {
            v.ready = false;
            v.extend = false;
        }
    }
    pub(super) fn join(&mut self, id: PlayerId) {
        self.voters.push(Voter {
            id,
            nomination: None,
            ready: false,
            extend: false,
        });
    }
    pub(super) fn leave(&mut self, s: &mut Services<'_>, id: PlayerId) {
        self.voters.retain(|v| v.id != id);
        let conclude = if let Some(active) = self.auto_vote.as_mut() {
            if let Some(old) = active.choices.remove(&id)
                && let Some(slot) = active.tallies.get_mut(usize::from(old.saturating_sub(1)))
            {
                *slot = slot.saturating_sub(1);
            }
            if self.voters.is_empty() {
                self.auto_vote = None;
                false
            } else {
                active.choices.len() >= self.voters.len()
            }
        } else {
            false
        };
        if conclude {
            self.finish_auto_vote(s);
        }
    }
}

fn choose(s: &Services<'_>, args: &str) -> Result<usize> {
    ensure!(!args.is_empty(), "!nominate <map or unique substring>");
    let maps = &s.setup().rotation;
    let query = args.strip_suffix(".bsp").unwrap_or(args);
    ensure!(!query.is_empty(), "enter a map");
    if let Some(i) = maps.iter().position(|v| v.eq_ignore_ascii_case(query)) {
        return Ok(i);
    }
    let mut matches = maps.iter().enumerate().filter(|(_, name)| {
        name.as_bytes()
            .windows(query.len())
            .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
    });
    let (chosen, _) = matches.next().context("Map outside rotation. Try !maps")?;
    ensure!(matches.next().is_none(), "Ambiguous. Try !maps {query}");
    Ok(chosen)
}

impl Ballot {
    fn winner(&self, s: &Services<'_>) -> Option<usize> {
        if let Some(chosen) = self.scheduled_next {
            return Some(chosen);
        }
        let maps = &s.setup().rotation;
        let start = maps
            .iter()
            .position(|n| n.eq_ignore_ascii_case(s.name()))
            .map_or(0, |i| i + 1);
        // Prefer the next level in cycle order when nominations tie.
        let mut order = (0..maps.len()).map(|i| (start + i) % maps.len());
        let next = order.find(|&i| !maps[i].eq_ignore_ascii_case(s.name()))?;
        // At most one candidate per active player, regardless of library size.
        self.voters
            .iter()
            .filter_map(|v| v.nomination)
            .min_by_key(|&i| {
                let count = self
                    .voters
                    .iter()
                    .filter(|v| v.nomination == Some(i))
                    .count();
                (
                    std::cmp::Reverse(count),
                    (i + maps.len() - start) % maps.len(),
                )
            })
            .or(Some(next))
    }
}

impl Ballot {
    fn cast_auto_vote(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        choice: u8,
        expected_extend: Option<bool>,
    ) -> Result<()> {
        let Some(active) = self.auto_vote.as_mut() else {
            bail!("No active vote right now");
        };
        let is_extend = matches!(active.stage, VoteStage::Extend { .. });
        if let Some(want_extend) = expected_extend
            && want_extend != is_extend
        {
            bail!(if want_extend {
                "Extend vote already ended"
            } else {
                "Map vote is not open yet"
            });
        }
        let max = active.count;
        ensure!(
            (1..=max).contains(&choice),
            "Choose a vote option from 1 to {max}"
        );
        ensure!(self.voters.iter().any(|v| v.id == r.id), "No voting slot");
        if let Some(old) = active.choices.insert(r.id, choice)
            && let Some(slot) = active.tallies.get_mut(usize::from(old.saturating_sub(1)))
        {
            *slot = slot.saturating_sub(1);
        }
        active.tallies[usize::from(choice - 1)] =
            active.tallies[usize::from(choice - 1)].saturating_add(1);
        let label = match &active.stage {
            VoteStage::Extend { .. } => {
                if choice == 1 {
                    "Extend map"
                } else {
                    "Vote next map"
                }
            }
            VoteStage::Map { candidates } => s
                .setup()
                .rotation
                .get(candidates[usize::from(choice - 1)])
                .map_or("option", String::as_str),
        };
        let done = !self.voters.is_empty() && active.choices.len() >= self.voters.len();
        r.notify(Tone::Vote, format_args!("Voted #{choice} • {label}"));
        if done {
            self.finish_auto_vote(s);
        }
        Ok(())
    }

    pub(super) fn command(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        cmd: Command<'_>,
    ) -> Result<()> {
        ensure!(
            self.control == Control::Vote,
            "Voting is closed in this world"
        );
        if let Action::VoteChoice(choice) = cmd.action {
            ensure!(cmd.args.is_empty(), "Use !{choice}");
            return self.cast_auto_vote(s, r, choice, None);
        }
        if cmd.action == Action::Vote {
            let mut parts = cmd.args.split_whitespace();
            let first = parts.next().context("Use !vote <number>")?;
            let (expected_extend, raw) = match first {
                "extend" => (Some(true), parts.next().context("Use !vote <number>")?),
                "map" => (Some(false), parts.next().context("Use !vote <number>")?),
                other => (None, other),
            };
            ensure!(parts.next().is_none(), "Use !vote <number>");
            let choice = raw.parse::<u8>().ok().context("Use !vote <number>")?;
            return self.cast_auto_vote(s, r, choice, expected_extend);
        }
        if cmd.action == Action::Extend {
            match self.auto_vote.as_ref().map(|v| &v.stage) {
                Some(VoteStage::Extend { .. }) => {
                    ensure!(cmd.args.is_empty(), "Use !extend");
                    return self.cast_auto_vote(s, r, 1, Some(true));
                }
                Some(VoteStage::Map { .. }) => {
                    bail!("Map vote is already in progress");
                }
                None => {}
            }
        }
        ensure!(
            !self.rotation_planned && !matches!(self.result, Some(Decision::Rotate { .. })),
            "Map change already pending"
        );
        if matches!(cmd.action, Action::Extend | Action::RockTheVote) {
            ensure!(
                self.cooldown == 0,
                "Channel extended, voting reopens in {}s",
                (self.cooldown as f32 * s.physics().rate.dt()).ceil()
            );
        }
        let winner = self.winner(s).context("No other maps in rotation")?;
        let ballot_locked = self.auto_vote.is_some() || self.scheduled_next.is_some();
        let voter = self
            .voters
            .iter_mut()
            .find(|v| v.id == r.id)
            .context("No voting slot")?;
        let mut note = PluginNotice::default();
        match cmd.action {
            Action::NextMap => {
                r.notify(
                    Tone::MapChange,
                    format_args!("Next map  •  {}", s.setup().rotation[winner]),
                );
                return Ok(());
            }
            Action::Nominate => {
                let i = choose(s, cmd.args)?;
                let map = &s.setup().rotation[i];
                ensure!(!map.eq_ignore_ascii_case(s.name()), "Already on {map}");
                voter.nomination = Some(i);
                r.tools_changed();
                if ballot_locked {
                    write!(note, "{} nominated {map} (next cycle)", r.name)?;
                } else {
                    write!(note, "{} nominated {map}", r.name)?;
                }
            }
            Action::Extend => {
                ensure!(cmd.args.is_empty(), "Use !extend");
                ensure!(
                    !matches!(self.result, Some(Decision::ResetLease)),
                    "Map extend already pending"
                );
                voter.ready = false;
                voter.extend = true;
                let votes = self.voters.iter().filter(|v| v.extend).count();
                let needed = (self.voters.len() * 3).div_ceil(5);
                if votes >= needed {
                    self.extend(s.physics().rate);
                    write!(note, "Channel extended by 5 min  •  {votes}/{needed}")?;
                } else {
                    write!(note, "{} voted to extend  •  {votes}/{needed}", r.name)?;
                }
            }
            Action::RockTheVote => {
                voter.extend = false;
                voter.ready = true;
                let votes = self.voters.iter().filter(|v| v.ready).count();
                let needed = (self.voters.len() * 3).div_ceil(5);
                let name = &s.setup().rotation[winner];
                if votes >= needed {
                    write!(note, "RTV passed  {votes}/{needed}  •  Changing to {name}")?;
                    self.last_rtv_voters = self
                        .voters
                        .iter()
                        .filter(|v| v.ready)
                        .map(|v| v.id)
                        .collect();
                    self.auto_vote = None;
                    self.result = Some(Decision::Rotate {
                        map: winner,
                        rtv: true,
                    });
                    for v in &mut self.voters {
                        v.ready = false;
                    }
                } else {
                    write!(
                        note,
                        "{} wants to change map  •  RTV {votes}/{needed}",
                        r.name
                    )?;
                }
            }
            _ => bail!("unknown vote command"),
        }
        let tone = if matches!(self.result, Some(Decision::Rotate { .. })) {
            Tone::MapChange
        } else {
            Tone::Vote
        };
        r.notify(tone, format_args!("{}", note.text));
        s.announce(
            crate::Topic::Events,
            tone,
            Some(r.id),
            format_args!("{}", note.text),
        );
        Ok(())
    }
}
