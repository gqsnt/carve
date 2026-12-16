//! One bounded lossless input stream per runner. Keys every 256 commands
//! also provide evidence cut points. No raw second copy of recent commands.
use super::*;
use carve_db::{AccountId, ContentIdentity, Split};
use carve_sim::{Hash, RulesManifest, SIM_VERSION, SimVersion, Style, buttons, game::CourseRules};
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
fn decode(r: &mut Reader<'_>, last: &mut [u32; 6]) -> Result<UserCmd> {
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
        cmd.valid() && buttons & !buttons::ALL == 0,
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

pub(crate) struct Stream {
    history: carve_db::incident::History,
    cfg: Physics,
    bytes: Vec<u8>,
    last: [u32; 6],
    recent: VecDeque<(u64, usize)>,
    window: u64,
    tick: u64,
    segment: usize,
    count: u32,
    truncated: bool,
}
impl Stream {
    pub fn new(cfg: Physics) -> Self {
        Self {
            history: Default::default(),
            cfg,
            bytes: Vec::with_capacity(LIMIT),
            last: [0; 6],
            recent: VecDeque::with_capacity(MAX_RECENT),
            window: (30_000_000_000 / cfg.rate.interval().as_nanos()) as u64,
            tick: 0,
            segment: 0,
            count: 0,
            truncated: false,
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
        self.segment = self.bytes.len();
        self.count = 0;
        self.truncated = false;
    }
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
    pub fn push(&mut self, p: &Player, io: &MapState, cmd: UserCmd) -> Result<()> {
        if self.bytes.len() + MapState::MAX_CHECKPOINT + 180 > LIMIT {
            // Evict old segments, keeping the anchor immediately preceding
            // the 30 second window. Never silently certify a truncated run.
            let keep = self.recent.front().map_or(self.bytes.len(), |x| x.1);
            let discard = if self.segment >= LIMIT / 2 {
                self.segment.min(keep)
            } else {
                keep
            };
            if discard > self.segment {
                self.truncated = true;
            }
            self.bytes.copy_within(discard.., 0);
            self.bytes.truncate(self.bytes.len() - discard);
            self.segment = self.segment.saturating_sub(discard);
            for (_, n) in &mut self.recent {
                *n -= discard;
            }
            if self.bytes.len() + MapState::MAX_CHECKPOINT + 180 > LIMIT {
                self.bytes.clear();
                self.recent.clear();
                self.truncated = true;
                self.segment = 0;
                self.count = 0;
            }
        }
        self.tick += 1;
        while self
            .recent
            .get(1)
            .is_some_and(|(tick, _)| self.tick - *tick >= self.window - 1)
        {
            self.recent.pop_front();
        }
        if self.count.is_multiple_of(INTERVAL) {
            self.recent.push_back((self.tick, self.bytes.len()));
            self.bytes.push(ANCHOR | u8::from(self.count == 0));
            let start = self.bytes.len();
            state(&mut self.bytes, p, io)?;
            let sum = Sha256::digest(&self.bytes[start..]);
            self.bytes.extend_from_slice(&sum);
            self.last = [0; 6];
        }
        encode(&mut self.bytes, &mut self.last, cmd);
        self.count = self.count.saturating_add(1);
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
            stream: &self.bytes[offset..],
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
        let data = &self.bytes[self.segment..];
        let mut out = Vec::with_capacity(course.len() + data.len() + 384 + splits.len() * 20);
        ensure!(
            m.sim_version == m.physics.sim_version() && run.board.sim_version == m.sim_version,
            "wrong simulation version"
        );
        // Private local capture. Public proofs are issued separately after
        // replaying this body and checking the durable eligibility state.
        out.extend_from_slice(b"LCL1");
        out.extend_from_slice(&SIM_VERSION.to_le_bytes());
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
        out.extend_from_slice(data);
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
    let mut commands = Vec::with_capacity(parsed.applied as usize);
    let mut last = [0; 6];
    for i in 0..parsed.applied {
        if i.is_multiple_of(INTERVAL) {
            last = [0; 6];
            r.anchor(map, i == 0)?;
        }
        commands.push(decode(&mut r, &mut last)?);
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
mod portable;
pub use portable::{Portable, export_proof, verify_proof};
mod incident;
pub(super) use incident::replay_incident;
pub use incident::{Incident, inspect_incident};
mod timeline;
pub(super) use timeline::{Cursor, Table};

struct Header<'a> {
    local_ids: usize,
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
        "expected a local or archival capture, use verify-proof for portable files"
    );
    body(map, r, format != b"VFY1", false)
}

fn body<'a>(map: &Map, r: &mut Reader<'a>, versioned: bool, portable: bool) -> Result<Header<'a>> {
    let start = r.0.len();
    ensure!(r.u16()? == SIM_VERSION, "unsupported verifier version");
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
        version.is_none_or(|v| v == sim_version),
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
    let course_rules = CourseRules::decode(map, encoded).context("invalid course")?;
    ensure!(
        course_rules.digest() == course_sha256,
        "wrong course digest"
    );
    let entry_stage = r.u16()?;
    let stage = r.u16()?;
    let style = *Style::ALL.get(r.u8()? as usize).context("bad style")?;
    let local_ids = start - r.0.len();
    let board = Board {
        sim_version,
        map: MapId(if portable { 0 } else { r.u64()? as i64 }),
        content,
        rules,
        track: course_rules.track,
        stage,
        style,
    };
    let run = Run {
        board,
        player: AccountId(if portable { 0 } else { r.u64()? as i64 }),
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
        local_ids,
        encoded,
        manifest,
        course,
        run,
        splits,
        applied,
    })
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
        let input = decode(r, &mut last)?;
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
            let preset = mode.physics();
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
            assert_eq!(words(decode(&mut r, &mut last)?), words(cmd));
        }
        assert!(r.0.is_empty());
        assert!(decode(&mut Reader(&[1, 255, 255, 255, 255, 255, 255]), &mut last).is_err());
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
}
