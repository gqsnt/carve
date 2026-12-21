//! Votes contain catalog indices only. The server owns loading and switching.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

pub const EXTENSION: Duration = Duration::from_secs(300);
pub(super) struct Maps;

/// Only the catalog and a one-announcement outbox are visible to a vote.
pub(super) struct Catalog<'a> {
    pub setup: &'a Setup,
    pub name: &'a str,
    pub courses: &'a Courses,
    pub physics: Physics,
    pub announcement: &'a mut Option<Announcement>,
}
impl Catalog<'_> {
    fn announce(
        &mut self,
        topic: Topic,
        tone: Tone,
        except: Option<PlayerId>,
        message: fmt::Arguments<'_>,
    ) {
        *self.announcement = Some(Announcement::new(topic, tone, except, message));
    }
}

pub(super) struct Member<'a> {
    pub id: PlayerId,
    pub name: &'a str,
    pub track: u16,
    pub feedback: &'a mut Feedback,
    pub nomination_changed: bool,
}

fn page<'a>(args: &'a str, default: &'a str) -> (&'a str, usize) {
    let (a, b) = args.rsplit_once(' ').unwrap_or((default, args));
    if let Ok(n) = b.parse::<u16>() {
        return (a, usize::from(n.saturating_sub(1)));
    }
    (args, 0)
}

fn list(s: &Catalog<'_>, r: &mut Member<'_>, args: &str) -> Result<()> {
    let (query, page) = page(args, "");
    let pattern = query.to_ascii_lowercase();
    let mut names = s
        .setup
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
    r.feedback.notice(format_args!("{}", message.text));
    Ok(())
}

impl Maps {
    pub(super) fn on_command(
        &mut self,
        s: &mut Catalog<'_>,
        r: &mut Member<'_>,
        cmd: Command<'_>,
    ) -> Result<()> {
        match cmd.action {
            Action::Maps => list(s, r, cmd.args)?,
            Action::Hide => {
                let hide = match cmd.args {
                    "" => !r.feedback.hidden,
                    "1" | "on" => true,
                    "0" | "off" => false,
                    _ => bail!("!hide [on/off]"),
                };
                r.feedback.hidden = hide;
                r.feedback.notice(format_args!(
                    "Other runners {}",
                    if hide { "hidden" } else { "visible" }
                ));
            }
            Action::MapInfo => {
                let course = s.courses.track(r.track).context("unknown course")?;
                let timing = if !s.setup.features.zones || !course.complete {
                    "practice"
                } else if course.stages == 0 {
                    "linear"
                } else {
                    "staged"
                };
                let bonuses = s.courses.tracks.len().saturating_sub(1);
                r.feedback.notice(format_args!(
                    "{}  •  {}  {} Hz  •  {}  •  {} stage{}  •  {} bonus{}  •  air {:.0}",
                    s.name,
                    s.setup.mode.label(),
                    s.physics.rate.label(),
                    timing,
                    course.stages + 1,
                    if course.stages == 0 { "" } else { "s" },
                    bonuses,
                    if bonuses == 1 { "" } else { "es" },
                    s.physics.air_accel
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

const STAGE: Duration = Duration::from_secs(30);

/// Labels live with the stage. A peer can compare the small revision
/// without copying or formatting a single label.
pub struct VotePrompt<'a> {
    pub extend: bool,
    pub remaining: Duration,
    pub my_vote: u8,
    pub count: u8,
    pub labels: &'a [ArrayString<48>; 5],
    pub tallies: &'a [u16; 5],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoteRevision {
    pub election_id: u32,
    pub stage: Option<bool>,
    pub my_vote: u8,
    pub tallies: [u16; 5],
}

/// Consumed once by the channel. The immutable pool belongs to this world
/// generation, and the set records consent at the instant RTV passed.
#[derive(Debug, PartialEq, Eq)]
pub enum BallotDecision {
    Select {
        election_id: u32,
        map: usize,
        rtv: Option<HashSet<PlayerId>>,
    },
    Extend,
    ResetLease {
        election_id: u32,
    },
}

/// Command permissions projected by the scheduler. No lifecycle transitions
/// originate here. A selected map remains visible to !nextmap until lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BallotAccess {
    Open,
    Selected(usize),
    Locked,
}

#[derive(Clone, Debug)]
enum VoteStage {
    Extend {
        reset: ArrayString<7>,
        candidates: arrayvec::ArrayVec<usize, 5>,
    },
    Map {
        candidates: arrayvec::ArrayVec<usize, 5>,
    },
}

#[derive(Clone, Debug)]
struct AutoVote {
    stage: VoteStage,
    deadline: Instant,
    tallies: [u16; 5],
    choices: HashMap<PlayerId, u8>,
    labels: [ArrayString<48>; 5],
    count: u8,
}

/// All indices refer to this world's immutable channel pool.
pub struct Ballot {
    control: Control,
    voters: Vec<Voter>,
    now: Instant,
    cooldown: Option<Instant>,
    result: Option<BallotDecision>,
    auto_vote: Option<AutoVote>,
    election_id: u32,
    access: BallotAccess,
    nomination_epoch: u32,
}
impl Ballot {
    pub(super) fn nomination_epoch(&self) -> u32 {
        self.nomination_epoch
    }
    pub(super) fn revision(&self, viewer: PlayerId) -> VoteRevision {
        let v = self.auto_vote.as_ref();
        VoteRevision {
            election_id: self.election_id,
            stage: v.map(|v| matches!(v.stage, VoteStage::Extend { .. })),
            my_vote: v
                .and_then(|v| v.choices.get(&viewer).copied())
                .unwrap_or_default(),
            tallies: v.map_or([0; 5], |v| v.tallies),
        }
    }

    pub(super) fn nomination(&self, player: PlayerId) -> Option<usize> {
        self.voters.iter().find(|v| v.id == player)?.nomination
    }

    pub fn new(control: Control) -> Self {
        Self {
            control,
            voters: Vec::new(),
            now: Instant::now(),
            cooldown: None,
            result: None,
            auto_vote: None,
            election_id: 0,
            access: BallotAccess::Open,
            nomination_epoch: 0,
        }
    }
    pub fn control(&mut self, control: Control) {
        if self.control != control {
            self.control = control;
            self.reset_state();
        }
    }
    pub fn set_access(&mut self, access: BallotAccess) {
        self.access = access;
        if access == BallotAccess::Locked {
            self.auto_vote = None;
            self.result = None;
        }
    }
    pub fn reset_state(&mut self) {
        self.nomination_epoch = self.nomination_epoch.wrapping_add(1);
        self.result = None;
        self.cooldown = None;
        self.auto_vote = None;
        self.access = BallotAccess::Open;
        for v in &mut self.voters {
            v.nomination = None;
            v.ready = false;
            v.extend = false;
        }
    }
    pub fn take(&mut self) -> Option<BallotDecision> {
        self.result.take()
    }
    pub fn pending(&self) -> Option<&BallotDecision> {
        self.result.as_ref()
    }
    pub fn auto_vote_active(&self) -> bool {
        self.auto_vote.is_some()
    }
    pub fn election_id(&self) -> u32 {
        self.election_id
    }
    pub(super) fn prompt(&self, viewer: PlayerId) -> Option<VotePrompt<'_>> {
        let v = self.auto_vote.as_ref()?;
        Some(VotePrompt {
            extend: matches!(v.stage, VoteStage::Extend { .. }),
            remaining: v.deadline.saturating_duration_since(self.now),
            my_vote: v.choices.get(&viewer).copied().unwrap_or_default(),
            count: v.count,
            labels: &v.labels,
            tallies: &v.tallies,
        })
    }
    fn candidates(
        &self,
        s: &Catalog<'_>,
        available: impl Iterator<Item = usize>,
    ) -> arrayvec::ArrayVec<usize, 5> {
        let maps = &s.setup.rotation;
        let start = maps
            .iter()
            .position(|n| n.eq_ignore_ascii_case(s.name))
            .map_or(0, |i| i + 1);
        let mut counts = HashMap::<usize, usize>::new();
        for index in self.voters.iter().filter_map(|v| v.nomination) {
            *counts.entry(index).or_default() += 1;
        }
        let key = |i: usize| {
            (
                std::cmp::Reverse(counts.get(&i).copied().unwrap_or_default()),
                (i + maps.len() - start) % maps.len(),
            )
        };
        // Stable top five, bounded even for a very large catalog.
        let mut out = arrayvec::ArrayVec::<usize, 5>::new();
        for idx in
            available.filter(|&i| maps.get(i).is_some_and(|m| !m.eq_ignore_ascii_case(s.name)))
        {
            let at = out.partition_point(|&i| key(i) <= key(idx));
            if at < out.capacity() {
                if out.is_full() {
                    out.pop();
                }
                out.insert(at, idx);
            }
        }
        out
    }
    pub(super) fn start_extend_vote(
        &mut self,
        s: &mut Catalog<'_>,
        available: &[usize],
        reset_seconds: u16,
        remaining_secs: u64,
    ) -> bool {
        if self.control != Control::Vote
            || self.access != BallotAccess::Open
            || self.auto_vote.is_some()
            || self.result.is_some()
            || self.voters.is_empty()
        {
            return false;
        }
        let candidates = self.candidates(s, available.iter().copied());
        if candidates.is_empty() {
            return false;
        }
        self.election_id = self.election_id.wrapping_add(1);
        let mut labels = [ArrayString::<48>::new(); 5];
        // A validated u16 horizon fits exactly in mmmm:ss, including
        // configurations which do not span a whole number of minutes.
        let mut reset = ArrayString::new();
        let _ = write!(reset, "{}:{:02}", reset_seconds / 60, reset_seconds % 60);
        let _ = write!(labels[0], "Yes · Reset to {reset}");
        let _ = write!(labels[1], "No · Vote next map");
        self.auto_vote = Some(AutoVote {
            stage: VoteStage::Extend { reset, candidates },
            deadline: self.now + STAGE,
            tallies: [0; 5],
            choices: HashMap::new(),
            labels,
            count: 2,
        });
        let map = s.name.to_owned();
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
            format_args!("{rem} • Extend {map} (reset to {reset})?  !1 Yes  ·  !2 No  (or Tab)"),
        );
        true
    }
    pub(super) fn advance(&mut self, s: &mut Catalog<'_>, now: Instant) {
        self.now = now;
        // An overdue turn can cross both deadlines. Do not extend the next
        // stage by the scheduler delay. An early unanimous result starts it now.
        while let Some(deadline) = self.auto_vote.as_ref().map(|v| v.deadline)
            && now >= deadline
        {
            self.finish_auto_vote(s, deadline);
        }
    }
    fn finish_auto_vote(&mut self, s: &mut Catalog<'_>, ended: Instant) {
        let Some(active) = self.auto_vote.take() else {
            return;
        };
        match active.stage {
            VoteStage::Extend { reset, candidates } => {
                let yes = active.tallies[0];
                let no = active.tallies[1];
                if yes > no {
                    self.result = Some(BallotDecision::ResetLease {
                        election_id: self.election_id,
                    });
                    for v in &mut self.voters {
                        v.ready = false;
                        v.extend = false;
                    }
                    let map = s.name.to_owned();
                    s.announce(
                        crate::Topic::Events,
                        Tone::Vote,
                        None,
                        format_args!("{map} extended ({yes}–{no}) • reset to {reset}"),
                    );
                } else if candidates.len() >= 2 {
                    let mut labels = [ArrayString::<48>::new(); 5];
                    for (i, &idx) in candidates.iter().enumerate() {
                        let name = s.setup.rotation.get(idx).map_or("", String::as_str);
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
                        deadline: ended + STAGE,
                        tallies: [0; 5],
                        choices: HashMap::new(),
                        labels,
                        count,
                    });
                    let mut line = PluginNotice::default();
                    let _ = write!(line, "Vote next map (30s):");
                    for (i, &idx) in candidates.iter().enumerate() {
                        if let Some(name) = s.setup.rotation.get(idx) {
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
                    self.result = Some(BallotDecision::Select {
                        election_id: self.election_id,
                        map: only,
                        rtv: None,
                    });
                    if let Some(name) = s.setup.rotation.get(only).cloned() {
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
                    self.result = Some(BallotDecision::Select {
                        election_id: self.election_id,
                        map: winner,
                        rtv: None,
                    });
                    if let Some(name) = s.setup.rotation.get(winner).cloned() {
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
    fn extend(&mut self) {
        self.result = Some(BallotDecision::Extend);
        self.cooldown = Some(self.now + EXTENSION);
        self.auto_vote = None;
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
    pub(super) fn leave(&mut self, s: &mut Catalog<'_>, id: PlayerId) {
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
            self.finish_auto_vote(s, self.now);
        }
    }
}

fn choose(s: &Catalog<'_>, args: &str) -> Result<usize> {
    ensure!(!args.is_empty(), "!nominate <map or unique substring>");
    let maps = &s.setup.rotation;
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
    fn winner(&self, s: &Catalog<'_>) -> Option<usize> {
        if let BallotAccess::Selected(index) = self.access {
            return Some(index);
        }
        self.candidates(s, 0..s.setup.rotation.len())
            .first()
            .copied()
    }
}

impl Ballot {
    fn cast_auto_vote(
        &mut self,
        s: &mut Catalog<'_>,
        r: &mut Member<'_>,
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
                .setup
                .rotation
                .get(candidates[usize::from(choice - 1)])
                .map_or("option", String::as_str),
        };
        let done = !self.voters.is_empty() && active.choices.len() >= self.voters.len();
        r.feedback
            .notify(Tone::Vote, format_args!("Voted #{choice} • {label}"));
        if done {
            self.finish_auto_vote(s, self.now);
        }
        Ok(())
    }

    pub(super) fn command(
        &mut self,
        s: &mut Catalog<'_>,
        r: &mut Member<'_>,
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
            // TAB qualifies both stage and election. Numeric chat shortcuts
            // deliberately target the currently open stage.
            if let Some(serial) = parts.next() {
                ensure!(
                    expected_extend.is_some()
                        && serial.parse::<u32>().ok() == Some(self.election_id),
                    "That election has ended"
                );
            }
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
            self.access != BallotAccess::Locked && self.result.is_none(),
            "Map change already pending"
        );
        if matches!(cmd.action, Action::Extend | Action::RockTheVote) {
            ensure!(
                self.cooldown.is_none_or(|until| self.now >= until),
                "Channel extended, voting reopens in {}s",
                self.cooldown
                    .unwrap_or(self.now)
                    .saturating_duration_since(self.now)
                    .as_millis()
                    .div_ceil(1000)
            );
        }
        let winner = self.winner(s).context("No other maps in rotation")?;
        let ballot_locked = self.auto_vote.is_some() || self.access != BallotAccess::Open;
        let voter = self
            .voters
            .iter_mut()
            .find(|v| v.id == r.id)
            .context("No voting slot")?;
        let mut note = PluginNotice::default();
        match cmd.action {
            Action::NextMap => {
                r.feedback.notify(
                    Tone::MapChange,
                    format_args!("Next map  •  {}", s.setup.rotation[winner]),
                );
                return Ok(());
            }
            Action::Nominate => {
                let i = choose(s, cmd.args)?;
                let map = &s.setup.rotation[i];
                ensure!(!map.eq_ignore_ascii_case(s.name), "Already on {map}");
                voter.nomination = Some(i);
                r.nomination_changed = true;
                if ballot_locked {
                    write!(note, "{} nominated {map} (next cycle)", r.name)?;
                } else {
                    write!(note, "{} nominated {map}", r.name)?;
                }
            }
            Action::Extend => {
                ensure!(cmd.args.is_empty(), "Use !extend");
                voter.ready = false;
                voter.extend = true;
                let votes = self.voters.iter().filter(|v| v.extend).count();
                let needed = (self.voters.len() * 3).div_ceil(5);
                if votes >= needed {
                    self.extend();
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
                let name = &s.setup.rotation[winner];
                if votes >= needed {
                    write!(note, "RTV passed  {votes}/{needed}  •  Changing to {name}")?;
                    let voters = self
                        .voters
                        .iter()
                        .filter(|v| v.ready)
                        .map(|v| v.id)
                        .collect();
                    self.auto_vote = None;
                    self.election_id = self.election_id.wrapping_add(1);
                    self.result = Some(BallotDecision::Select {
                        election_id: self.election_id,
                        map: winner,
                        rtv: Some(voters),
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
        let tone = if matches!(self.result, Some(BallotDecision::Select { .. })) {
            Tone::MapChange
        } else {
            Tone::Vote
        };
        r.feedback.notify(tone, format_args!("{}", note.text));
        s.announce(
            crate::Topic::Events,
            tone,
            Some(r.id),
            format_args!("{}", note.text),
        );
        Ok(())
    }
}
