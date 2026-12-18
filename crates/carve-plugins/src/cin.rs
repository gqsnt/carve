//! One bounded lossless input stream per runner. Keys every 256 commands
//! also provide evidence cut points. No raw second copy of recent commands.
use super::*;
use carve_db::{AccountId, ContentIdentity, Split};
use carve_sim::{
    Hash, RulesManifest, SIM_VERSION, SimRevision, SimVersion, Style, buttons, game::CourseRules,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const LIMIT: usize = 8 * 1024 * 1024;
const INTERVAL: u32 = 256;
const MAX_TICKS: u32 = 4_000_000;
const ANCHOR: u8 = 0x80;
const MAX_RECENT: usize = 30 * 128 + 2;

fn words(cmd: UserCmd) -> [u32; 6] {
    [
        cmd.pitch.to_bits(),
        cmd.yaw.to_bits(),
        cmd.forward.to_bits(),
        cmd.side.to_bits(),
        cmd.up.to_bits(),
        cmd.buttons,
    ]
}
fn encode(v: &mut Vec<u8>, last: &mut [u32; 6], cmd: UserCmd) {
    let next = words(cmd);
    let at = v.len();
    v.push(0);
    for (i, (a, b)) in next.into_iter().zip(*last).enumerate() {
        if a == b {
            continue;
        }
        v[at] |= 1 << i;
        let delta = a.wrapping_sub(b) as i32;
        let mut u = ((delta << 1) ^ (delta >> 31)) as u32;
        while u >= 0x80 {
            v.push((u as u8) | 0x80);
            u >>= 7;
        }
        v.push(u as u8);
    }
    *last = next;
}
fn decode(r: &mut Reader<'_>, last: &mut [u32; 6], revision: SimRevision) -> Result<UserCmd> {
    let mask = r.u8()?;
    ensure!(mask < 64, "unexpected command tag");
    for (i, v) in last.iter_mut().enumerate() {
        if mask & (1 << i) == 0 {
            continue;
        }
        let mut n = 0u32;
        for shift in (0..=28).step_by(7) {
            let b = r.u8()?;
            ensure!(shift < 28 || b <= 15, "varint overflow");
            n |= u32::from(b & 0x7f) << shift;
            if b < 128 {
                ensure!(b != 0, "noncanonical command");
                break;
            }
        }
        let d = ((n >> 1) as i32) ^ -((n & 1) as i32);
        *v = v.wrapping_add(d as u32);
    }
    let [pitch, yaw, forward, side, up, buttons] = *last;
    let cmd = UserCmd {
        pitch: f32::from_bits(pitch),
        yaw: f32::from_bits(yaw),
        forward: f32::from_bits(forward),
        side: f32::from_bits(side),
        up: f32::from_bits(up),
        buttons,
    };
    ensure!(
        cmd.valid()
            && buttons & !buttons::ALL == 0
            && (revision == SimRevision::V2 || buttons & (buttons::ATTACK | buttons::EQUIP) == 0),
        "invalid applied command"
    );
    Ok(cmd)
}

fn state(out: &mut Vec<u8>, p: &Player, io: &MapState) -> Result<()> {
    for w in p.words() {
        out.extend_from_slice(&w.to_le_bytes());
    }
    io.write_checkpoint(out)?;
    Ok(())
}
fn digest(p: &Player, io: &MapState) -> Result<Hash> {
    let mut buffer = Vec::with_capacity(256);
    state(&mut buffer, p, io)?;
    Ok(Sha256::digest(&buffer).into())
}

const ANCHOR_SPACE: usize = MapState::MAX_CHECKPOINT + 1 + 25 * 4 + 32 + 31;
// At most 3,840 reset anchors, plus an incomplete leading key interval.
// The attempt and the evidence window overlap in one copy of the input.
const RECENT_LIMIT: usize = MAX_RECENT * ANCHOR_SPACE + INTERVAL as usize * 31;
const _: () = assert!(RECENT_LIMIT + 12 < carve_db::MAX_REPLAY);
/// Reserve for a reset on every tick, but recycle slots within the
/// actual high-water mark. Cycling a mostly-empty VecDeque through all
/// 3,842 positions would fault in new pages for up to two hours.
struct Anchors {
    slots: Vec<(u64, u64)>,
    head: usize,
    count: usize,
}
impl Anchors {
    fn new() -> Self {
        Self {
            slots: Vec::with_capacity(MAX_RECENT),
            head: 0,
            count: 0,
        }
    }
    fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
    }
    fn front(&self) -> Option<&(u64, u64)> {
        if self.count == 0 {
            None
        } else {
            self.slots.get(self.head)
        }
    }
    fn advance(&mut self, now: u64, window: u64) {
        while self.count > 1 {
            let next = if self.head + 1 == self.slots.len() {
                0
            } else {
                self.head + 1
            };
            if now - self.slots[next].0 < window - 1 {
                break;
            }
            self.head = next;
            self.count -= 1;
        }
    }
    fn push(&mut self, point: (u64, u64)) {
        if self.count == self.slots.len() {
            if self.head != 0 {
                self.slots.rotate_left(self.head);
                self.head = 0;
            }
            // Reserve is fixed up front. Subsequent expansions of the
            // occupied span are geometric, with no reallocations.
            let n = (self.count * 2).clamp(16, MAX_RECENT);
            self.slots.resize(n, (0, 0));
        }
        let mut i = self.head + self.count;
        if i >= self.slots.len() {
            i -= self.slots.len();
        }
        self.slots[i] = point;
        self.count += 1;
    }
}

pub(crate) struct Stream {
    pages: pages::Pages,
    history: carve_db::incident::History,
    cfg: Physics,
    bytes: Vec<u8>,
    anchor: Vec<u8>,
    last: [u32; 6],
    recent: Anchors,
    window: u64,
    tick: u64,
    segment: u64,
    count: u32,
    truncated: bool,
    continuation: bool,
}
impl Drop for Stream {
    fn drop(&mut self) {
        pages::release(&mut self.bytes)
    }
}
impl Stream {
    pub fn new(cfg: Physics) -> Self {
        Self {
            history: Default::default(),
            cfg,
            pages: pages::Pages::new(LIMIT + RECENT_LIMIT, ANCHOR_SPACE),
            bytes: pages::initial(),
            anchor: Vec::with_capacity(ANCHOR_SPACE),
            last: [0; 6],
            recent: Anchors::new(),
            window: (30_000_000_000 / cfg.rate.interval().as_nanos()) as u64,
            tick: 0,
            segment: 0,
            count: 0,
            truncated: false,
            continuation: false,
        }
    }
    pub(super) fn select(&mut self, course: &Arc<CourseRules>) {
        self.history.select(self.tick + 1, course);
    }
    pub(super) fn incident(
        &self,
        content: ContentIdentity,
    ) -> Result<carve_db::incident::Clip<'_>> {
        let &(tick, _) = self.recent.front().context("no commands yet")?;
        Ok(self.history.clip(self.slice()?, tick, content, self.cfg))
    }
    pub fn restart(&mut self) {
        self.segment = self.pages.end(&self.bytes);
        self.count = 0;
        self.truncated = false;
        self.continuation = false;
        self.trim();
    }
    pub fn len(&self) -> usize {
        self.pages.used + self.bytes.len()
    }
    fn trim(&mut self) {
        let evidence = self
            .recent
            .front()
            .map_or_else(|| self.pages.end(&self.bytes), |v| v.1);
        let at = if self.truncated {
            evidence
        } else {
            self.segment.min(evidence)
        };
        self.pages.discard_before(at);
    }
    pub(super) fn clear(&mut self) {
        self.pages.clear();
        self.bytes.clear();
        self.recent.clear();
        self.continuation = false;
        self.anchor.clear();
        self.segment = 0;
        self.count = 0;
        self.truncated = false;
    }
    // Between attempts an ordinary checkpoint can become the next
    // verification start. Retain the reset marker in incident evidence
    // only on actual resets. Keep the whole live takeoff and run.
    pub(super) fn idle(&mut self) {
        if u64::from(self.count) >= self.window && self.count.is_multiple_of(INTERVAL) {
            self.restart();
            self.continuation = true;
        }
    }
    fn range(&self, at: u64) -> carve_db::admin::Fragmented<'_> {
        carve_db::admin::Fragmented {
            blocks: &self.pages.blocks,
            tail: &self.bytes,
            skip: (at - self.pages.base) as usize,
        }
    }
    pub fn push(&mut self, p: &Player, io: &MapState, cmd: UserCmd) -> Result<()> {
        let anchor = self.count.is_multiple_of(INTERVAL);
        // Only roll when the actual compact checkpoint does not fit.
        // Empty map states are six bytes, the maximum is thousands.
        let mut needed = 31;
        if anchor {
            self.anchor.clear();
            state(&mut self.anchor, p, io)?;
            let sum = Sha256::digest(&self.anchor);
            self.anchor.extend_from_slice(&sum);
            needed += 1 + self.anchor.len();
        }
        ensure!(
            self.pages.room(&mut self.bytes, needed, 0),
            "input page supply exhausted"
        );
        self.tick += 1;
        self.recent.advance(self.tick, self.window);
        if anchor {
            self.recent.push((self.tick, self.pages.end(&self.bytes)));
            self.bytes
                .push(ANCHOR | u8::from(self.count == 0 && !self.continuation));
            self.bytes.extend_from_slice(&self.anchor);
            self.last = [0; 6];
        }
        encode(&mut self.bytes, &mut self.last, cmd);
        self.count = self.count.saturating_add(1);
        if self.pages.end(&self.bytes) - self.segment > LIMIT as u64 || self.count > MAX_TICKS {
            self.truncated = true;
        }
        self.trim();
        Ok(())
    }

    /// Prefix commands let an investigator start at a valid checkpoint.
    /// The evidence range itself excludes the prefix and is exactly 30 s
    /// (or all commands since joining a shorter session).
    #[cfg(test)]
    pub fn evidence(&self) -> Result<Vec<u8>> {
        Ok(self.slice()?.to_vec())
    }
    pub(super) fn slice(&self) -> Result<carve_db::admin::EvidenceSlice<'_>> {
        let &(tick, offset) = self.recent.front().context("no commands yet")?;
        let visible = (self.tick + 1 - tick).min(self.window);
        let prefix = self.tick + 1 - tick - visible;
        Ok(carve_db::admin::EvidenceSlice {
            prefix: prefix as u32,
            visible: visible as u32,
            stream: self.range(offset),
        })
    }

    pub(super) fn seal(
        &self,
        m: &VerificationManifest,
        course: &Course,
        run: Run,
        splits: &[Split],
    ) -> Result<Vec<u8>> {
        ensure!(
            !self.truncated && (1..=MAX_TICKS).contains(&self.count),
            "recording capacity exceeded"
        );
        let course = course.encode();
        let data = self.range(self.segment);
        let mut out = Vec::with_capacity(course.len() + data.len() + 384 + splits.len() * 20);
        ensure!(
            m.sim_version == m.physics.sim_version() && run.board.sim_version == m.sim_version,
            "wrong simulation version"
        );
        // Local capture includes both durable identifiers.
        out.extend_from_slice(b"LCL1");
        out.extend_from_slice(&(m.physics.revision as u16).to_le_bytes());
        let tag = m.sim_version.name().as_bytes();
        out.push(tag.len() as u8);
        out.extend_from_slice(tag);
        out.push(m.mode as u8);
        out.extend_from_slice(&m.physics.bytes());
        out.extend_from_slice(&run.board.content.map_sha256);
        out.extend_from_slice(&run.board.content.supplement_sha256);
        out.extend_from_slice(&m.course_sha256);
        out.extend_from_slice(&run.board.rules);
        out.extend_from_slice(&(course.len() as u32).to_le_bytes());
        out.extend_from_slice(&course);
        out.extend_from_slice(&m.entry_stage.to_le_bytes());
        out.extend_from_slice(&run.board.stage.to_le_bytes());
        out.push(run.board.style as u8);
        out.extend_from_slice(&run.board.map.0.to_le_bytes());
        out.extend_from_slice(&run.player.0.to_le_bytes());
        out.extend_from_slice(&run.ticks.to_le_bytes());
        out.extend_from_slice(&run.elapsed_ns.to_le_bytes());
        out.extend_from_slice(&run.jumps.to_le_bytes());
        out.extend_from_slice(&run.strafes.to_le_bytes());
        out.extend_from_slice(&run.sync.to_le_bytes());
        out.extend_from_slice(
            &run.finish_speed
                .context("missing recorded speed")?
                .to_le_bytes(),
        );
        out.extend_from_slice(&(splits.len() as u16).to_le_bytes());
        for s in splits {
            out.push(s.kind as u8);
            out.extend_from_slice(&s.number.to_le_bytes());
            out.extend_from_slice(&s.tick.to_le_bytes());
            out.extend_from_slice(&s.elapsed_ns.to_le_bytes());
            out.extend_from_slice(&s.speed.context("missing split speed")?.to_le_bytes());
        }
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&m.finish_sha256);
        let first = out.len();
        data.append(&mut out);
        if self.continuation {
            ensure!(
                out.get(first) == Some(&ANCHOR),
                "missing verification start"
            );
            out[first] = ANCHOR | 1;
        }
        Ok(out)
    }
}

#[derive(Clone, Debug)]
pub struct VerificationManifest {
    pub sim_version: SimVersion,
    pub physics: Physics,
    pub mode: Mode,
    pub entry_stage: u16,
    pub course_sha256: Hash,
    pub finish_sha256: Hash,
}
impl VerificationManifest {
    pub(super) fn new(
        cfg: Physics,
        mode: Mode,
        entry_stage: u16,
        course: &Course,
        p: &Player,
        io: &MapState,
    ) -> Result<Self> {
        Ok(Self {
            sim_version: cfg.sim_version(),
            physics: cfg,
            mode,
            entry_stage,
            course_sha256: course.digest(),
            finish_sha256: digest(p, io)?,
        })
    }
}
pub struct Verification {
    pub signals: SignalCounts,
    pub run: Run,
    pub splits: Vec<Split>,
    pub manifest: VerificationManifest,
    pub applied: u32,
    pub checkpoints: u32,
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).context("truncated capture")?;
        self.0 = rest;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into()?)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn anchor(&mut self, map: &Map, reset: bool) -> Result<(Player, MapState)> {
        ensure!(
            self.u8()? == (ANCHOR | u8::from(reset)),
            "bad checkpoint alignment"
        );
        let before = self.0;
        let mut lanes = [0; 25];
        for w in &mut lanes {
            *w = self.u32()?;
        }
        if map.sim_revision() == SimRevision::V1 {
            ensure!(
                lanes[13] < 512 && lanes[11] & (buttons::ATTACK | buttons::EQUIP) == 0,
                "v2 player state in legacy proof"
            );
        }
        let p = Player::from_words(lanes).context("bad initial player")?;
        let io = map
            .read_checkpoint(&mut self.0)
            .context("bad initial map state")?;
        let end = before.len() - self.0.len();
        ensure!(
            Hash::from(Sha256::digest(&before[..end])) == self.array()?,
            "checkpoint digest mismatch"
        );
        Ok((p, io))
    }
}

/// Off-tick load replay uses the same validated packet-independent inputs.
/// Validate all anchors, finish and splits before opening any sockets.
pub fn applied_commands(map: &Map, bytes: &[u8]) -> Result<(Verification, Vec<UserCmd>)> {
    let verified = verify(map, bytes)?;
    let raw = carve_db::blob::unpack_inputs(bytes)?;
    let mut r = Reader(&raw);
    let parsed = header(map, &mut r)?;
    let map = parsed.program.as_ref().unwrap_or(map);
    let mut commands = Vec::with_capacity(parsed.applied as usize);
    let mut last = [0; 6];
    for i in 0..parsed.applied {
        if i.is_multiple_of(INTERVAL) {
            last = [0; 6];
            r.anchor(map, i == 0)?;
        }
        commands.push(decode(&mut r, &mut last, map.sim_revision())?);
    }
    ensure!(r.0.is_empty(), "trailing commands");
    Ok((verified, commands))
}

pub fn verify(map: &Map, bytes: &[u8]) -> Result<Verification> {
    replay(map, None, bytes)
}
pub fn verify_pair(map: &Map, cooked: &Map, bytes: &[u8]) -> Result<Verification> {
    ensure!(
        map.stats == cooked.stats
            && map.collision.content == cooked.collision.content
            && map.spawns == cooked.spawns,
        "cooked map identity or gameplay mismatch"
    );
    replay(map, Some(cooked), bytes)
}
mod incident;
pub(super) use incident::replay_incident;
pub use incident::{Incident, inspect_incident};
mod timeline;
pub(super) use timeline::Table;

struct Header<'a> {
    program: Option<Map>,
    encoded: &'a [u8],
    manifest: VerificationManifest,
    course: Course,
    run: Run,
    splits: Vec<Split>,
    applied: u32,
}

fn header<'a>(map: &Map, r: &mut Reader<'a>) -> Result<Header<'a>> {
    let format = r.bytes(4)?;
    ensure!(
        matches!(format, b"VFY1" | b"VFY2" | b"LCL1"),
        "expected a local or archival capture"
    );
    let versioned = format != b"VFY1";
    let revision = r.u16()?;
    ensure!(
        (1..=SIM_VERSION).contains(&revision) && (revision == 1 || versioned),
        "unsupported verifier version"
    );
    let version = if versioned {
        let n = usize::from(r.u8()?);
        Some(
            SimVersion::parse(std::str::from_utf8(r.bytes(n)?)?)
                .context("unknown simulation profile")?,
        )
    } else {
        None
    };
    let mode = match r.u8()? {
        0 => Mode::Surf,
        1 => Mode::Bhop,
        _ => bail!("bad mode"),
    };
    let physics = Physics::from_bytes(r.bytes(Physics::WIDTH)?).context("bad physics")?;
    let sim_version = physics.sim_version();
    ensure!(
        revision == physics.revision as u16 && version.is_none_or(|v| v == sim_version),
        "simulation version mismatch"
    );
    let content = ContentIdentity {
        map_sha256: r.array()?,
        supplement_sha256: r.array()?,
    };
    ensure!(
        content == map.collision.content,
        "map or collision supplement mismatch"
    );
    let course_sha256 = r.array()?;
    let rules = r.array()?;
    let len = r.u32()? as usize;
    let encoded = r.bytes(len)?;
    let program = map.replay_program(physics.revision)?;
    let map = program.as_ref().unwrap_or(map);
    let course_rules = CourseRules::decode(map, encoded).context("invalid course")?;
    ensure!(
        course_rules.digest() == course_sha256,
        "wrong course digest"
    );
    let entry_stage = r.u16()?;
    let stage = r.u16()?;
    let style = *Style::ALL.get(r.u8()? as usize).context("bad style")?;
    let board = Board {
        sim_version,
        map: MapId(r.u64()? as i64),
        content,
        rules,
        track: course_rules.track,
        stage,
        style,
    };
    let run = Run {
        board,
        player: AccountId(r.u64()? as i64),
        rate: physics.rate,
        ticks: r.u32()?,
        elapsed_ns: r.u64()?,
        jumps: r.u32()?,
        strafes: r.u32()?,
        sync: r.u16()?,
        finish_speed: Some(r.u32()?),
    };
    run.validate()?;
    let count = usize::from(r.u16()?);
    ensure!(count <= carve_db::MAX_ZONES, "excessive split count");
    let mut splits = Vec::with_capacity(count);
    for _ in 0..count {
        splits.push(Split {
            kind: ZoneKind::from_code(r.u8()?).context("invalid split")?,
            number: r.u16()?,
            tick: r.u32()?,
            elapsed_ns: r.u64()?,
            speed: Some(r.u32()?),
        });
    }
    let applied = r.u32()?;
    ensure!(
        (1..=MAX_TICKS).contains(&applied) && applied >= run.ticks,
        "bad command count"
    );
    let finish_sha256 = r.array()?;
    let manifest = VerificationManifest {
        sim_version,
        physics,
        mode,
        entry_stage,
        course_sha256,
        finish_sha256,
    };
    let (gates, stages) = courses::timing_gates(&course_rules.zones);
    let course = Course {
        name: None,
        spawn_tier: courses::SpawnTier::Saved,
        rules: Arc::new(course_rules),
        manifest: RulesManifest {
            physics,
            style: Style::Normal,
            course: course_sha256,
        },
        gates,
        stages,
        complete: true,
        fingerprint: 0,
    };
    ensure!(
        course.board_rules(mode, stage, style) == rules,
        "rules fingerprint mismatch"
    );
    Ok(Header {
        program,
        encoded,
        manifest,
        course,
        run,
        splits,
        applied,
    })
}

/// Run the archival verifier directly on the uncompressed local proof
/// submitted by the timer. The frame tape cannot authorize a record.
pub fn verify_submission(
    map: &Map,
    rules: &CertifiedRules,
    expected: ExpectedCourse,
    attempt: &carve_db::Submission,
) -> Result<()> {
    let run = attempt.run;
    ensure!(
        rules.identity.allows(run.player) && rules.allows_style(run.board.style),
        "uncertified identity or style"
    );
    ensure!(
        expected == rules.expected(run.board)?
            && attempt.expected_course == expected.course_sha256
            && run.board.rules == expected.rules_sha256,
        "attempt differs from pinned course or stage rules"
    );
    ensure!(
        !rules.proof.require_ghost || attempt.replay.as_ref().is_some_and(|v| !v.is_empty()),
        "missing required ghost"
    );
    let raw = attempt.inputs.as_deref().context("missing input proof")?;
    ensure!(raw.starts_with(b"LCL1"), "expected LCL1");
    let mut r = Reader(raw);
    let fields = header(map, &mut r)?;
    // The LCL1 content hashes are decoded directly into the run board.
    ensure!(
        fields.run == run
            && fields.splits == attempt.splits.as_ref()
            && fields.manifest.sim_version == rules.sim_version
            && fields.manifest.physics == rules.physics
            && fields.manifest.mode == rules.mode
            && fields.run.board.content == rules.content
            && fields.manifest.course_sha256 == expected.course_sha256,
        "attempt and proof disagree"
    );
    let proof = replay_stream(map, None, &mut r, fields)?;
    ensure!(
        proof.signals.samples == u64::from(proof.applied) && proof.signals.dropped == 0,
        "incomplete telemetry"
    );
    Ok(())
}

fn replay(map: &Map, paired: Option<&Map>, bytes: &[u8]) -> Result<Verification> {
    let raw = carve_db::blob::unpack_inputs(bytes)?;
    let mut r = Reader(&raw);
    let fields = header(map, &mut r)?;
    replay_stream(map, paired, &mut r, fields)
}
fn replay_stream(
    map: &Map,
    paired: Option<&Map>,
    r: &mut Reader<'_>,
    fields: Header<'_>,
) -> Result<Verification> {
    let Header {
        program,
        encoded,
        manifest,
        course,
        run,
        splits,
        applied,
        ..
    } = fields;
    let VerificationManifest {
        course_sha256,
        physics,
        mode,
        finish_sha256,
        ..
    } = manifest;
    let map = program.as_ref().unwrap_or(map);
    let other_program = paired
        .map(|other| other.replay_program(physics.revision))
        .transpose()?
        .flatten();
    let paired = other_program.as_ref().or(paired);
    let style = run.board.style;
    let (mut p, mut io) = r.anchor(map, true)?;
    ensure!(p.style == style, "style mismatch");
    let mut pair = if let Some(other) = paired {
        let rules = CourseRules::decode(other, encoded).context("invalid cooked course")?;
        ensure!(rules.digest() == course_sha256, "wrong cooked digest");
        Some((other, rules, p, io.clone(), p, io.clone(), p, io.clone()))
    } else {
        None
    };
    let mut verifier = timer::Verifier::new(&course, &manifest, run, &p)?;
    let mut last = [0; 6];
    let mut checkpoints = 1;
    let mut monitor = Monitor::default();
    for tick in 0..applied {
        if tick > 0 && tick.is_multiple_of(INTERVAL) {
            let (expected, expected_io) = r.anchor(map, false)?;
            ensure!(
                digest(&expected, &expected_io)? == digest(&p, &io)?,
                "state divergence before command {tick}"
            );
            last = [0; 6];
            checkpoints += 1;
        }
        let input = decode(r, &mut last, physics.revision)?;
        let before = p;
        let result = map.step_course(&physics, Some(&course), &mut p, &mut io, input);
        ensure!(
            !result.died && !result.overflow,
            "invalid movement on command {tick}"
        );
        if let Some((other, rules, q, state, a, ax, b, bx)) = &mut pair {
            let second = other.step_course(&physics, Some(rules), q, state, input);
            ensure!(
                result == second
                    && q.words() == p.words()
                    && *state == io
                    && digest(q, state)? == digest(&p, &io)?,
                "cooked divergence at {tick}"
            );
            // Frozen pilots can depend on SDK arithmetic. Exercise the same
            // complete command stream independently with the shipping preset.
            let preset = Physics {
                revision: physics.revision,
                ..mode.physics()
            };
            let raw = map.step_course(&preset, Some(&course), a, ax, input);
            let cooked = other.step_course(&preset, Some(rules), b, bx, input);
            ensure!(
                raw == cooked
                    && a.words() == b.words()
                    && ax == bx
                    && digest(a, ax)? == digest(b, bx)?,
                "portable pair diverged at {tick}"
            );
        }
        let movement = Movement {
            before,
            input,
            result,
        };
        monitor.record(tick + 1, physics, &p, &movement, false);
        verifier.observe(map, &p, &io, &movement, tick + 1 == applied, &splits)?;
    }
    ensure!(r.0.is_empty(), "trailing input bytes");
    ensure!(digest(&p, &io)? == finish_sha256, "finish state mismatch");
    Ok(Verification {
        signals: monitor.counts,
        run,
        splits,
        manifest,
        applied,
        checkpoints,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_float_deltas_even_across_sign_and_wrap() -> Result<()> {
        let mut data = vec![];
        let mut last = [0; 6];
        let commands = [
            UserCmd {
                yaw: -0.,
                pitch: -45.,
                forward: 400.,
                buttons: buttons::JUMP,
                ..Default::default()
            },
            UserCmd {
                yaw: -358.7,
                side: -400.,
                ..Default::default()
            },
            UserCmd::default(),
        ];
        for cmd in commands {
            encode(&mut data, &mut last, cmd);
        }
        let mut r = Reader(&data);
        last = [0; 6];
        for cmd in commands {
            assert_eq!(
                words(decode(&mut r, &mut last, SimRevision::V2)?),
                words(cmd)
            );
        }
        assert!(r.0.is_empty());
        assert!(
            decode(
                &mut Reader(&[1, 255, 255, 255, 255, 255, 255]),
                &mut last,
                SimRevision::V2
            )
            .is_err()
        );
        let mut bytes = vec![];
        encode(
            &mut bytes,
            &mut [0; 6],
            UserCmd {
                buttons: carve_sim::Equip::Glock.bits() | buttons::ATTACK,
                ..Default::default()
            },
        );
        assert!(decode(&mut Reader(&bytes), &mut [0; 6], SimRevision::V1).is_err());
        assert!(decode(&mut Reader(&bytes), &mut [0; 6], SimRevision::V2).is_ok());
        Ok(())
    }
    #[test]
    fn rolling_window_spans_restarts_without_duplicate_inputs_or_tick_allocations() -> Result<()> {
        for rate in carve_sim::TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::BHOP
            };
            let mut s = Stream::new(cfg);
            let player = Player::default();
            let io = MapState::default();
            let alloc = allocation_counter::measure(|| {
                for i in 0..9000 {
                    if i % 610 == 0 {
                        s.restart();
                    }
                    assert!(
                        s.push(
                            &player,
                            &io,
                            UserCmd {
                                yaw: (i % 360) as f32,
                                ..Default::default()
                            }
                        )
                        .is_ok()
                    );
                }
            });
            assert_eq!(alloc.count_total, 0);
            let data = s.evidence()?;
            let mut r = Reader(&data);
            assert_eq!(r.bytes(4)?, b"EVD1");
            assert!(r.u32()? < INTERVAL);
            assert_eq!(
                u128::from(r.u32()?),
                30_000_000_000 / rate.interval().as_nanos()
            );
            assert!(data.len() < s.len() && s.len() < 9000 * 8);
        }
        Ok(())
    }
    #[test]
    fn exact_evidence_after_every_tick_reset_and_proof_limit_eviction() -> Result<()> {
        use carve_bsp::{
            Entities,
            collision::{CollisionBuilder, Level},
        };
        let map = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
            models: vec![],
        })?;
        let cfg = Physics {
            rate: carve_sim::TickRate::OneTwentyEight,
            ..Physics::BHOP
        };
        let player = Player::default();
        let io = MapState::default();
        let input = |tick: u32| {
            let sign = if tick & 1 == 0 { 1. } else { -1. };
            UserCmd {
                pitch: sign * 33.,
                yaw: sign * 159.,
                forward: sign * 400.,
                side: sign * 300.,
                up: sign * 12.,
                buttons: if tick & 2 == 0 { buttons::JUMP } else { 0 },
            }
        };
        for (resets, n) in [(true, 12_000u32), (false, 500_005)] {
            let mut s = Stream::new(cfg);
            let coverage = allocation_counter::measure(|| {
                for tick in 0..n {
                    if resets {
                        s.restart();
                    }
                    s.push(&player, &io, input(tick)).unwrap();
                }
            });
            assert_eq!(coverage.count_total, 0);
            assert_eq!(s.truncated, !resets);
            assert!(s.pages.base > 0 && s.len() < 1024 * 1024);
            let bytes = s.evidence()?;
            let mut r = Reader(&bytes);
            assert_eq!(r.bytes(4)?, b"EVD1");
            let prefix = r.u32()?;
            assert_eq!(prefix, if resets { 0 } else { (n - 3840) % INTERVAL });
            assert_eq!(r.u32()?, 3840);
            let mut last = [0; 6];
            for tick in n - 3840 - prefix..n {
                if resets || tick.is_multiple_of(INTERVAL) {
                    let (p, state) = r.anchor(&map, resets)?;
                    assert_eq!(p.words(), player.words());
                    assert_eq!(state, io);
                    last = [0; 6];
                }
                assert_eq!(
                    words(decode(&mut r, &mut last, SimRevision::V2)?),
                    words(input(tick))
                );
            }
            assert!(r.0.is_empty());
            println!(
                "window ticks={n} resets={resets} prefix={prefix} visible=3840 alloc=0 bytes={} sha={}",
                bytes.len(),
                carve_db::blob::hex(Sha256::digest(&bytes).into())
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod comparison;
