use super::*;
use crate::codec::{self, Buffer, Reader};
use carve_sim::game::{Comparison, Delta, Gate, Map, MapState};

const HISTORY: usize = 64;
const HUD_WORDS: usize = 28;
// High half of Word 26. Rewind owns all but bits 7 and 8.
const TARGET_PRESENT: u16 = 1 << 7;
const TARGET_SPEED_PRESENT: u16 = 1 << 8;
// Word 27 is preference telemetry and a map timer. Write zero and
// ignore future fields in bits 3..=15.
const IGNORE_PREFERENCE: u32 = 1;
const TIMER_KIND_SHIFT: u32 = 1;
const TIMER_KIND_MASK: u32 = 3 << TIMER_KIND_SHIFT;
const TIMER_SECONDS_SHIFT: u32 = 16;
const KEY_INTERVAL: u32 = 32;
const MAX_STATE: usize = 4096;
const PART: usize = codec::PAYLOAD - 11;
const _: () = assert!(MapState::MAX_CHECKPOINT + 640 <= MAX_STATE && MAX_STATE.div_ceil(PART) <= 8);

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct View {
    /// Last input consumed (or filled in by the server).
    pub tick: u32,
    pub view_epoch: u32,
    pub course_generation: u32,
    pub line_ack: u32,
    pub queued: u8,
    pub player: Player,
    pub hud: Readout,
    pub widgets: Values,
    pub timer_tone: Option<(u32, TimerTone)>,
    pub ghosts: [Option<Avatar>; 2],
    pub playback: Option<ReplayTimeline>,
    pub focus: Option<SessionId>,
    pub world_epoch: u32,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Authoritative {
    pub view: View,
    pub io: MapState,
}

pub(super) fn player(p: Player) -> [u32; 25] {
    p.words()
}
fn unplayer(s: [u32; 25]) -> Option<Player> {
    Player::from_words_for(carve_sim::SimRevision::V2, s)
}

fn hud(r: Readout) -> [u32; HUD_WORDS] {
    let pair = |a: u16, b: u16| u32::from(a) | (u32::from(b) << 16);
    let pr = r.pr_ns.unwrap_or(0);
    let wr = r.wr_ns.unwrap_or(0);
    let (kind, number) = match r.comparison.map(|c| c.gate) {
        None => (0, 0),
        Some(Gate::Checkpoint(n)) => (1, n),
        Some(Gate::Stage(n)) => (2, n),
        Some(Gate::Finish) => (3, 0),
    };
    let p = r.comparison.and_then(|c| c.personal);
    let w = r.comparison.and_then(|c| c.world);
    let flags = kind
        | u16::from(p.is_some()) << 2
        | u16::from(p.is_some_and(|x| x.speed.is_some())) << 3
        | u16::from(w.is_some()) << 4
        | u16::from(w.is_some_and(|x| x.speed.is_some())) << 5
        | u16::from(r.single_stage) << 9
        | u16::from(r.hidden) << 6
        | u16::from(r.watching.is_some()) << 7
        | u16::from(r.watching.is_some_and(|v| v.world)) << 8
        | r.watching.map_or(0, |w| u16::from(w.weapon.wire_id())) << 10;
    [
        pair(u16::from(r.phase.wire_id()), r.track),
        pair(r.stage, r.stages),
        r.elapsed_ns as u32,
        (r.elapsed_ns >> 32) as u32,
        r.split_ns as u32,
        (r.split_ns >> 32) as u32,
        r.jumps,
        r.strafes,
        pair(r.sync, r.saved),
        pair(r.selection, r.watching.map_or(0, |w| w.eye)),
        wr as u32,
        (wr >> 32) as u32,
        pr as u32,
        (pr >> 32) as u32,
        pair(flags, number),
        r.comparison.map_or(0, |c| c.speed),
        p.map_or(0, |d| d.millis as u32),
        p.and_then(|d| d.speed).unwrap_or(0) as u32,
        w.map_or(0, |d| d.millis as u32),
        w.and_then(|d| d.speed).unwrap_or(0) as u32,
        r.watching.map_or(0, |v| v.speed),
        r.watching.map_or(0, |v| v.buttons),
        pair(r.checkpoint, r.checkpoints),
        r.target_delta_ms.unwrap_or_default() as u32,
        r.target_speed_delta.unwrap_or_default() as u32,
        pair(r.rewind.back_deci_s, r.rewind.available_deci_s),
        pair(
            r.rewind.stage,
            (r.rewind.flags & !(TARGET_PRESENT | TARGET_SPEED_PRESENT))
                | (u16::from(r.target_delta_ms.is_some()) * TARGET_PRESENT)
                | (u16::from(r.target_speed_delta.is_some()) * TARGET_SPEED_PRESENT),
        ),
        (u32::from(r.noclip_ignore_triggers) * IGNORE_PREFERENCE)
            | (u32::from(r.map_timer.kind as u8) << TIMER_KIND_SHIFT)
            | (u32::from(r.map_timer.seconds) << TIMER_SECONDS_SHIFT),
    ]
}

fn unhud(s: [u32; HUD_WORDS]) -> Option<Readout> {
    let low = |i: usize| s[i] as u16;
    let high = |i: usize| (s[i] >> 16) as u16;
    let long = |i: usize| u64::from(s[i]) | (u64::from(s[i + 1]) << 32);
    let time = |i| {
        let v = long(i);
        (v > 0).then_some(v)
    };
    let phase = carve_sim::game::Phase::from_wire_id(low(0).try_into().ok()?)?;
    if low(8) > 10000 || low(9) > high(8) {
        return None;
    }
    let flags = low(14);
    let number = high(14);
    let map_timer = MapTimer {
        kind: match (s[27] & TIMER_KIND_MASK) >> TIMER_KIND_SHIFT {
            0 => MapTimerKind::None,
            1 => MapTimerKind::Active,
            2 => MapTimerKind::Overtime,
            _ => MapTimerKind::Vote,
        },
        seconds: (s[27] >> TIMER_SECONDS_SHIFT) as u16,
    };
    if low(22) > high(22)
        || (flags & 128 == 0 && flags >> 10 != 0)
        || (high(9) != 0 && (flags & 128 == 0 || !(64..=8192).contains(&high(9))))
        || flags & 12 == 8
        || flags & 48 == 32
        || flags & 384 == 256
        || s[21] & !carve_sim::buttons::ALL != 0
        || (map_timer.kind == MapTimerKind::None && map_timer.seconds != 0)
    {
        return None;
    }
    let delta = |i: usize, mask: u16| {
        (flags & mask != 0).then_some(Delta {
            millis: s[i] as i32,
            speed: (flags & (mask << 1) != 0).then_some(s[i + 1] as i32),
        })
    };
    let gate = match flags & 3 {
        0 if number == 0 && flags & 60 == 0 => None,
        1 => Some(Gate::Checkpoint(number)),
        2 => Some(Gate::Stage(number)),
        3 if number == 0 => Some(Gate::Finish),
        _ => return None,
    };
    let comparison = gate.map(|gate| Comparison {
        gate,
        speed: s[15],
        personal: delta(16, 4),
        world: delta(18, 16),
    });
    let watching = (flags & 128 != 0).then_some(Watching {
        world: flags & 256 != 0,
        weapon: carve_sim::Weapon::from_wire_id((flags >> 10) as u8)?,
        eye: high(9),
        speed: s[20],
        buttons: s[21],
    });
    Some(Readout {
        phase,
        track: high(0),
        stage: low(1),
        stages: high(1),
        checkpoint: low(22),
        checkpoints: high(22),
        elapsed_ns: long(2),
        split_ns: long(4),
        jumps: s[6],
        strafes: s[7],
        sync: low(8),
        saved: high(8),
        selection: low(9),
        wr_ns: time(10),
        pr_ns: time(12),
        comparison,
        watching,
        single_stage: flags & 512 != 0,
        hidden: flags & 64 != 0,
        noclip_ignore_triggers: s[27] & IGNORE_PREFERENCE != 0,
        map_timer,
        target_delta_ms: (high(26) & TARGET_PRESENT != 0).then_some(s[23] as i32),
        target_speed_delta: (high(26) & TARGET_SPEED_PRESENT != 0).then_some(s[24] as i32),
        rewind: Rewind {
            back_deci_s: low(25),
            available_deci_s: high(25),
            stage: low(26),
            flags: high(26) & !(TARGET_PRESENT | TARGET_SPEED_PRESENT),
        },
    })
}

// Keep the exact wire lanes for each acknowledged baseline. Storing
// the aggregate a second time would require converting it every delta.
#[derive(Clone)]
struct Base {
    tick: u32,
    player: [u32; 25],
    hud: [u32; HUD_WORDS],
    widgets: [u32; hud::WORDS],
    timer: [u32; 2],
}
impl Base {
    fn new(v: &View) -> Self {
        Self {
            tick: v.tick,
            player: player(v.player),
            hud: hud(v.hud),
            widgets: hud::lanes(&v.widgets),
            timer: v.timer_tone.map_or([0, 0], |(t, k)| [t, k as u32]),
        }
    }
}
struct History {
    frames: Box<[Option<Base>]>,
    keyframe: Base,
}
impl Default for History {
    fn default() -> Self {
        Self {
            frames: vec![None; HISTORY].into_boxed_slice(),
            keyframe: Base::new(&View::default()),
        }
    }
}
impl History {
    fn get(&self, tick: u32) -> Option<&Base> {
        self.frames[tick as usize % HISTORY]
            .as_ref()
            .filter(|e| e.tick == tick)
    }
    fn save(&mut self, value: Base) {
        let index = value.tick as usize % HISTORY;
        self.frames[index] = Some(value);
    }
}

/// A spectator's tick and command history stay private.
/// Everything about the watched runner is encoded once per simulation tick.
pub struct LiveFeed {
    session: SessionId,
    bytes: ArrayVec<u8, 256>,
}
impl LiveFeed {
    pub fn encode(v: &View) -> Option<Self> {
        let session = v.focus?;
        let mut b = Buffer::default();
        b.u32(session.0)?;
        b.avatar(v.ghosts[0]?)?;
        b.lanes(hud(v.hud), [0; HUD_WORDS])?;
        b.lanes(hud::lanes(&v.widgets), [0; hud::WORDS])?;
        Some(Self {
            session,
            bytes: b.0,
        })
    }
}
fn write_state(
    b: &mut Buffer<MAX_STATE>,
    v: &View,
    io: &MapState,
    delta: u8,
    base: &Base,
    next: &Base,
    live: Option<&LiveFeed>,
) -> Option<()> {
    b.u32(v.tick)?;
    b.u32(v.course_generation)?;
    // A six-bit baseline distance leaves a bit for eliding the whole
    // HUD mask on an unchanged, non-spectator delta.
    let same_hud = delta != 0 && v.focus.is_none() && base.hud == next.hud;
    b.u8(delta | (u8::from(same_hud) << 7))?;
    let mut flags = u8::from(v.view_epoch != 0) | u8::from(v.line_ack != 0) << 1;
    if v.focus.is_some() {
        flags |= 64;
    } else {
        flags |= u8::from(v.ghosts[0].is_some()) << 3 | u8::from(v.ghosts[1].is_some()) << 4;
        flags |= u8::from(v.playback.is_some()) << 5;
    }
    flags |= u8::from(v.world_epoch != 0) << 7;
    b.u8(flags)?;
    if v.queued > 64 {
        return None;
    }
    b.u8(v.queued)?;
    if v.view_epoch != 0 {
        b.u32(v.view_epoch)?;
    }
    if v.line_ack != 0 {
        b.u32(v.line_ack)?;
    }
    if v.world_epoch != 0 {
        b.u32(v.world_epoch)?;
    }
    b.lanes(next.player, base.player)?;
    if let Some(session) = v.focus {
        let local;
        let feed = if let Some(feed) = live.filter(|f| f.session == session) {
            feed
        } else {
            local = LiveFeed::encode(v)?;
            &local
        };
        b.bytes(&feed.bytes)?;
    } else {
        if let Some(t) = v.playback {
            b.u32(t.tick)?;
            b.u32(t.last)?;
            b.u8(t.quarters | (u8::from(t.cin) << 7))?;
        }
        for &pose in v.ghosts.iter().flatten() {
            b.avatar(pose)?;
        }
        if !same_hud {
            b.lanes(next.hud, base.hud)?;
        }
        b.lanes(next.widgets, base.widgets)?;
    }
    b.lanes(next.timer, base.timer)?;
    io.write_checkpoint(&mut b.0).ok()?;
    Some(())
}

fn read_state(
    map: &Map,
    bytes: &[u8],
    history: &History,
    full_only: bool,
) -> Option<Authoritative> {
    let mut r = Reader(bytes);
    let tick = r.u32()?;
    let course_generation = r.u32()?;
    let distance = r.u8()?;
    let same_hud = distance & 128 != 0;
    let delta = u32::from(distance & 127);
    if delta >= HISTORY as u32 || (full_only && delta != 0) {
        return None;
    }
    let base = if delta == 0 {
        &history.keyframe
    } else {
        history.get(tick.wrapping_sub(delta))?
    };
    let flags = r.u8()?;
    if (same_hud && (delta == 0 || flags & 64 != 0)) || flags & 64 != 0 && flags & 56 != 0 {
        return None;
    }
    let queued = r.u8()?;
    // State flags bit 2 and queued bit 7 are permanently reserved.
    if flags & 4 != 0 || queued > 64 {
        return None;
    }
    let view_epoch = if flags & 1 != 0 { r.u32()? } else { 0 };
    let line_ack = if flags & 2 != 0 { r.u32()? } else { 0 };
    let world_epoch = if flags & 128 != 0 { r.u32()? } else { 0 };
    let player = unplayer(r.lanes(base.player)?)?;
    let mut ghosts = [None; 2];
    let mut focus = None;
    let mut playback = None;
    let (hud, fields) = if flags & 64 != 0 {
        let id = r.u32()?;
        if id == 0 {
            return None;
        }
        focus = Some(SessionId(id));
        ghosts[0] = Some(r.avatar()?);
        let hud = unhud(r.lanes([0; HUD_WORDS])?)?;
        if !hud.watching?.world {
            return None;
        }
        let fields = r.lanes([0; hud::WORDS])?;
        (hud, fields)
    } else {
        if flags & 32 != 0 {
            let at = r.u32()?;
            let last = r.u32()?;
            let rate = r.u8()?;
            if last == 0
                || last > 4_000_000
                || at > last
                || !matches!(rate & 127, 0 | 1 | 2 | 4 | 8)
            {
                return None;
            }
            playback = Some(ReplayTimeline {
                tick: at,
                last,
                quarters: rate & 127,
                cin: rate & 128 != 0,
            });
        }
        for (i, p) in ghosts.iter_mut().enumerate() {
            if flags & (8 << i) != 0 {
                *p = Some(r.avatar()?);
            }
        }
        let hud = unhud(if same_hud {
            base.hud
        } else {
            r.lanes(base.hud)?
        })?;
        if playback.is_some() {
            ghosts[usize::from(!hud.watching?.world)]?;
        }
        (hud, r.lanes(base.widgets)?)
    };
    let [when, kind] = r.lanes(base.timer)?;
    let timer_tone = match kind {
        0 if when == 0 => None,
        8 => return None, // retired tone
        1.. if tick.wrapping_sub(when) < 256 => Some((
            when,
            u8::try_from(kind)
                .ok()
                .and_then(TimerTone::decode)
                .unwrap_or(TimerTone::Split),
        )),
        _ => return None,
    };
    let widgets = hud::from_lanes(fields);
    let io = map.read_checkpoint(&mut r.0)?;
    if !r.0.is_empty() {
        return None;
    }
    Some(Authoritative {
        view: View {
            tick,
            course_generation,
            view_epoch,
            line_ack,
            queued,

            player,
            hud,
            widgets,
            timer_tone,
            ghosts,
            world_epoch,
            playback,
            focus,
        },
        io,
    })
}

#[derive(Default)]
pub struct Sender {
    history: History,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Transmission {
    pub delta: bool,
    pub packets: u8,
    pub bytes: usize,
}

impl Sender {
    /// Delta only against a complete snapshot acknowledged by this peer.
    /// Keyframes are also sent if an ACK is stale, absent, or unknown.
    pub fn send(
        &mut self,
        token: u64,
        v: &View,
        io: &MapState,
        ack: Option<u32>,
        send: impl FnMut(&mut Packet),
    ) -> Option<Transmission> {
        self.send_cached(token, v, io, ack, None, send)
    }
    pub fn send_cached(
        &mut self,
        token: u64,
        v: &View,
        io: &MapState,
        ack: Option<u32>,
        live: Option<&LiveFeed>,
        mut send: impl FnMut(&mut Packet),
    ) -> Option<Transmission> {
        let base = ack
            .filter(|&tick| {
                !v.tick.is_multiple_of(KEY_INTERVAL)
                    && (1..HISTORY as u32).contains(&v.tick.wrapping_sub(tick))
            })
            .and_then(|tick| self.history.get(tick));
        let mut b = Buffer::default();
        let next = Base::new(v);
        let delta = base.map_or(0, |p| v.tick.wrapping_sub(p.tick) as u8);
        write_state(
            &mut b,
            v,
            io,
            delta,
            base.unwrap_or(&self.history.keyframe),
            &next,
            live,
        )?;
        let data = &b.0;
        let mut result = Transmission {
            delta: base.is_some(),
            ..Default::default()
        };
        let mut transmit = |mut packet: Packet| {
            result.packets += 1;
            result.bytes += packet.len();
            send(&mut packet);
        };
        if data.len() <= codec::PAYLOAD {
            transmit(codec::packet(PacketKind::State, token, |b| b.bytes(data))?);
        } else {
            let hash = crc32fast::hash(data);
            for (index, chunk) in data.chunks(PART).enumerate() {
                transmit(codec::packet(PacketKind::Fragment, token, |b| {
                    b.u32(v.tick)?;
                    b.u32(hash)?;
                    b.u16(data.len() as u16)?;
                    b.u8(index as u8)?;
                    b.bytes(chunk)
                })?);
            }
        }
        self.history.save(next);
        Some(result)
    }
}

struct Parts {
    tick: u32,
    hash: u32,
    size: usize,
    arrived: u8,
    data: [u8; MAX_STATE],
}

impl Parts {
    fn new() -> Self {
        Self {
            tick: 0,
            hash: 0,
            size: 0,
            arrived: 0,
            data: [0; MAX_STATE],
        }
    }
    fn add(&mut self, tick: u32, mut r: Reader<'_>) -> Option<&[u8]> {
        let hash = r.u32()?;
        let size = r.u16()? as usize;
        let index = r.u8()? as usize;
        if !(codec::PAYLOAD + 1..=MAX_STATE).contains(&size) || index >= size.div_ceil(PART) {
            return None;
        }
        let start = index * PART;
        let end = (start + PART).min(size);
        if r.0.len() != end - start {
            return None;
        }
        if (self.tick, self.hash, self.size) != (tick, hash, size) {
            self.tick = tick;
            self.hash = hash;
            self.size = size;
            self.arrived = 0;
        }
        self.data[start..end].copy_from_slice(r.0);
        self.arrived |= 1 << index;
        if self.arrived.count_ones() as usize != size.div_ceil(PART) {
            return None;
        }
        // A subsequent Join retry must deliver all its fragments again.
        self.arrived = 0;
        let data = &self.data[..size];
        if crc32fast::hash(data) != hash || !data.starts_with(&tick.to_le_bytes()) {
            return None;
        }
        Some(data)
    }
}

pub struct Receiver {
    token: u64,
    history: History,
    parts: Box<[Parts]>,
    last: Option<u32>,
}

impl Receiver {
    pub fn new(token: u64) -> Self {
        Self {
            token,
            history: History::default(),
            parts: (0..4).map(|_| Parts::new()).collect(),
            last: None,
        }
    }
    pub fn last(&self) -> Option<u32> {
        self.last
    }
    pub fn accept(&mut self, map: &Map, p: &PacketRef<'_>) -> Option<Authoritative> {
        self.accept_or_confirm(map, p, false)
    }

    pub(super) fn accept_or_confirm(
        &mut self,
        map: &Map,
        p: &PacketRef<'_>,
        confirming_join: bool,
    ) -> Option<Authoritative> {
        if p.token != self.token {
            return None;
        }
        let mut r = Reader(p.payload);
        let tick = r.u32()?;
        let repeat = confirming_join && self.last == Some(tick);
        if !repeat && self.last.is_some_and(|last| !after(tick, last)) {
            return None;
        }
        let state = match p.kind {
            PacketKind::State => p.payload,
            PacketKind::Fragment => self.parts[tick as usize % 4].add(tick, r)?,
            _ => return None,
        };
        let value = read_state(map, state, &self.history, repeat)?;
        if !repeat {
            self.history.save(Base::new(&value.view));
            self.last = Some(value.view.tick);
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirming_the_same_snapshot_needs_every_fragment_again() {
        let tick = 37_u32;
        let mut data = [0; codec::PAYLOAD + 1];
        data[..4].copy_from_slice(&tick.to_le_bytes());
        let fragment = |index: u8, payload: &[u8]| {
            let mut bytes = crc32fast::hash(&data).to_le_bytes().to_vec();
            bytes.extend_from_slice(&(data.len() as u16).to_le_bytes());
            bytes.push(index);
            bytes.extend_from_slice(payload);
            bytes
        };
        let first = fragment(0, &data[..PART]);
        let last = fragment(1, &data[PART..]);
        let mut parts = Parts::new();
        assert!(parts.add(tick, Reader(&first)).is_none());
        assert_eq!(parts.add(tick, Reader(&last)), Some(data.as_slice()));
        assert!(parts.add(tick, Reader(&last)).is_none());
        assert_eq!(parts.add(tick, Reader(&first)), Some(data.as_slice()));
    }

    #[test]
    fn target_presence_is_independent_of_value_and_rewind() {
        for target_delta_ms in [None, Some(0), Some(-15)] {
            for target_speed_delta in [None, Some(0), Some(90)] {
                let mut r = Readout {
                    target_delta_ms,
                    target_speed_delta,
                    ..Default::default()
                };
                r.rewind.flags = 0xfe7f;
                let lanes = hud(r);
                assert_eq!(lanes[26] & (1 << 23) != 0, target_delta_ms.is_some());
                assert_eq!(lanes[26] & (1 << 24) != 0, target_speed_delta.is_some());
                assert_eq!(unhud(lanes), Some(r));
            }
        }
    }

    #[test]
    fn noclip_preference_never_repairs_checkpoint() -> anyhow::Result<()> {
        use carve_bsp::{
            Entities,
            collision::{CollisionBuilder, Level},
        };
        let map = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
            models: vec![],
        })?;
        let course = carve_sim::game::CourseRules::compile(
            &map,
            0,
            carve_sim::game::Pose::from_player(&Player::default()),
            false,
            vec![],
        )?;
        assert_eq!(course.digest(), course.wire_digest());
        let history = History::default();
        for ignore in [false, true] {
            let mut view = View::default();
            view.player.mode = carve_sim::MoveMode::Noclip;
            view.hud.noclip_ignore_triggers = !ignore;
            let mut io = MapState::default();
            io.set_noclip_triggers(true, !ignore);
            let mut b = Buffer::default();
            write_state(
                &mut b,
                &view,
                &io,
                0,
                &history.keyframe,
                &Base::new(&view),
                None,
            )
            .unwrap();
            let decoded = read_state(&map, &b.0, &history, true).unwrap();
            assert_eq!(decoded.view.hud, view.hud);
            assert!(io.bit_eq(&decoded.io));
        }
        Ok(())
    }

    #[test]
    fn split_and_observer_bits_round_trip_without_sentinels() {
        for gate in [Gate::Checkpoint(0), Gate::Stage(12), Gate::Finish] {
            for personal in [
                None,
                Some(Delta {
                    millis: 0,
                    speed: None,
                }),
                Some(Delta {
                    millis: -4321,
                    speed: Some(-53445),
                }),
            ] {
                let readout = Readout {
                    hidden: true,
                    noclip_ignore_triggers: true,
                    map_timer: MapTimer {
                        kind: MapTimerKind::Overtime,
                        seconds: 342,
                    },
                    single_stage: true,
                    checkpoint: 2,
                    checkpoints: 5,
                    comparison: Some(Comparison {
                        gate,
                        speed: 32500,
                        personal,
                        world: Some(Delta {
                            millis: 1,
                            speed: Some(0),
                        }),
                    }),
                    watching: Some(Watching {
                        world: false,
                        weapon: carve_sim::Weapon::Scout,
                        eye: 3031,
                        speed: 124812,
                        buttons: 2,
                    }),
                    ..Readout::default()
                };
                assert_eq!(unhud(hud(readout)), Some(readout));
                let mut malformed = hud(readout);
                malformed[0] |= 1 << 8; // A wide phase tag must never truncate to Idle.
                assert_eq!(unhud(malformed), None);
                malformed = hud(readout);
                malformed[22] = 3 | (2 << 16);
                assert_eq!(unhud(malformed), None);
                malformed = hud(readout);
                malformed[14] |= 0x8000;
                assert_eq!(unhud(malformed), None);
                for reserved in (3..=15).map(|bit| 1 << bit).chain([0xfff8]) {
                    let mut future = hud(readout);
                    future[27] |= reserved;
                    assert_eq!(unhud(future), Some(readout));
                }
                malformed = hud(readout);
                malformed[27] = 60 << 16; // seconds without active timer kind
                assert_eq!(unhud(malformed), None);
            }
        }
    }
}
