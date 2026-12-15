use super::*;
use crate::codec::{self, Buffer, Reader};
use carve_sim::{
    MoveMode, Style,
    game::{Comparison, Delta, Gate, Map, MapState, Phase, Readout, Watching},
};

const HISTORY: usize = 64;
const KEY_INTERVAL: u32 = 32;
const MAX_STATE: usize = 4096;
const PART: usize = codec::PAYLOAD - 11;
const _: () = assert!(MapState::MAX_CHECKPOINT + 640 <= MAX_STATE && MAX_STATE.div_ceil(PART) <= 8);

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct View {
    /// Last input consumed (or filled in by the server).
    pub tick: u32,
    pub view_epoch: u32,
    pub line_ack: u32,
    pub queued: u8,
    pub player: Player,
    pub hud: Readout,
    pub ghosts: [Option<Avatar>; 2],
    pub notice: Option<Line>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Authoritative {
    pub view: View,
    pub io: MapState,
}

// Encode changed 32-bit lanes. A sign bit on zero and the last bit of
// each float survive a correction. Only independent display poses use
// quantized angles.
pub(super) fn player(p: Player) -> [u32; 25] {
    let [x, y, z] = p.position.to_array().map(f32::to_bits);
    let [vx, vy, vz] = p.velocity.to_array().map(f32::to_bits);
    let [bx, by, bz] = p.base_velocity.to_array().map(f32::to_bits);
    let [wx, wy, wz] = p.water_jump_velocity.to_array().map(f32::to_bits);
    let [lx, ly, lz] = p.ladder_normal.to_array().map(f32::to_bits);
    let flags = (p.mode as u32)
        | ((p.style as u32) << 2)
        | (u32::from(p.ducked) << 5)
        | (u32::from(p.ducking) << 6)
        | (u32::from(p.water_level) << 7);
    [
        x,
        y,
        z,
        vx,
        vy,
        vz,
        bx,
        by,
        bz,
        p.pitch.to_bits(),
        p.yaw.to_bits(),
        p.old_buttons,
        p.ground.unwrap_or(u32::MAX),
        flags,
        p.gravity.to_bits(),
        p.surface_friction.to_bits(),
        p.duck_ms.to_bits(),
        p.eye_height.to_bits(),
        p.water_jump_ms.to_bits(),
        wx,
        wy,
        wz,
        lx,
        ly,
        lz,
    ]
}

fn unplayer(s: [u32; 25]) -> Option<Player> {
    let f = |i: usize| f32::from_bits(s[i]);
    let v = |i: usize| Vec3::new(f(i), f(i + 1), f(i + 2));
    let flags = s[13];
    let p = Player {
        position: v(0),
        velocity: v(3),
        base_velocity: v(6),
        pitch: f(9),
        yaw: f(10),
        old_buttons: s[11],
        ground: (s[12] != u32::MAX).then_some(s[12]),
        mode: *[MoveMode::Walk, MoveMode::Ladder, MoveMode::Noclip].get((flags & 3) as usize)?,
        style: *Style::ALL.get(((flags >> 2) & 7) as usize)?,
        ducked: flags & 32 != 0,
        ducking: flags & 64 != 0,
        water_level: (flags >> 7) as u8,
        gravity: f(14),
        surface_friction: f(15),
        duck_ms: f(16),
        eye_height: f(17),
        water_jump_ms: f(18),
        water_jump_velocity: v(19),
        ladder_normal: v(22),
    };
    if flags >> 9 != 0 || !p.look().valid() || p.old_buttons & !carve_sim::buttons::ALL != 0 {
        return None;
    }
    for a in [
        p.position,
        p.velocity,
        p.base_velocity,
        p.water_jump_velocity,
        p.ladder_normal,
    ] {
        if !a.is_finite() || a.abs().max_element() > 1e8 {
            return None;
        }
    }
    for a in [
        p.gravity,
        p.surface_friction,
        p.duck_ms,
        p.eye_height,
        p.water_jump_ms,
    ] {
        if !a.is_finite() || a.abs() > 1e6 {
            return None;
        }
    }
    Some(p)
}

fn hud(r: Readout) -> [u32; 22] {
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
        | u16::from(r.watching.is_some_and(|v| v.world)) << 8;
    [
        pair(r.phase as u16, r.track),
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
    ]
}

fn unhud(s: [u32; 22]) -> Option<Readout> {
    let low = |i: usize| s[i] as u16;
    let high = |i: usize| (s[i] >> 16) as u16;
    let long = |i: usize| u64::from(s[i]) | (u64::from(s[i + 1]) << 32);
    let time = |i| {
        let v = long(i);
        (v > 0).then_some(v)
    };
    let phase = *Phase::ALL.get(low(0) as usize)?;
    if low(8) > 10000 || low(9) > high(8) {
        return None;
    }
    let flags = low(14);
    let number = high(14);
    if flags & !0x3ff != 0
        || (high(9) != 0 && (flags & 128 == 0 || !(64..=8192).contains(&high(9))))
        || flags & 12 == 8
        || flags & 48 == 32
        || flags & 384 == 256
        || s[21] & !carve_sim::buttons::ALL != 0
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
        eye: high(9),
        speed: s[20],
        buttons: s[21],
    });
    Some(Readout {
        phase,
        track: high(0),
        stage: low(1),
        stages: high(1),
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
    })
}

#[derive(Clone, Copy, Default)]
struct Base {
    tick: u32,
    player: Player,
    hud: Readout,
    notice_id: Option<u32>,
}
struct History(Box<[Option<Base>]>);
impl Default for History {
    fn default() -> Self {
        Self(vec![None; HISTORY].into_boxed_slice())
    }
}
impl History {
    fn get(&self, tick: u32) -> Option<Base> {
        self.0[tick as usize % HISTORY].filter(|e| e.tick == tick)
    }
    fn save(&mut self, v: &View) {
        self.0[v.tick as usize % HISTORY] = Some(Base {
            tick: v.tick,
            player: v.player,
            hud: v.hud,
            notice_id: v.notice.map(|n| n.id),
        });
    }
}

fn write_state(
    b: &mut Buffer<MAX_STATE>,
    v: &View,
    io: &MapState,
    base: Option<Base>,
) -> Option<()> {
    b.u32(v.tick)?;
    let delta = base.map_or(0, |p| v.tick.wrapping_sub(p.tick) as u8);
    b.u8(delta)?;
    let base = base.unwrap_or_default();
    let mut flags = u8::from(v.view_epoch != 0) | u8::from(v.line_ack != 0) << 1;
    let notice = v.notice.filter(|n| Some(n.id) != base.notice_id);
    flags |= u8::from(notice.is_some()) << 2;
    flags |= u8::from(v.ghosts[0].is_some()) << 3 | u8::from(v.ghosts[1].is_some()) << 4;
    b.u8(flags)?;
    b.u8(v.queued)?;
    if v.view_epoch != 0 {
        b.u32(v.view_epoch)?;
    }
    if v.line_ack != 0 {
        b.u32(v.line_ack)?;
    }
    if let Some(line) = notice {
        b.line(line)?;
    }
    for &pose in v.ghosts.iter().flatten() {
        b.avatar(pose)?;
    }
    b.lanes(player(v.player), player(base.player))?;
    b.lanes(hud(v.hud), hud(base.hud))?;
    io.write_checkpoint(&mut b.0).ok()?;
    Some(())
}

fn read_state(
    map: &Map,
    bytes: &[u8],
    history: &History,
    prior: Option<Line>,
) -> Option<Authoritative> {
    let mut r = Reader(bytes);
    let tick = r.u32()?;
    let delta = r.u8()? as u32;
    if delta >= HISTORY as u32 {
        return None;
    }
    let base = if delta == 0 {
        Base::default()
    } else {
        history.get(tick.wrapping_sub(delta))?
    };
    let flags = r.u8()?;
    if flags >= 32 {
        return None;
    }
    let queued = r.u8()?;
    let view_epoch = if flags & 1 != 0 { r.u32()? } else { 0 };
    let line_ack = if flags & 2 != 0 { r.u32()? } else { 0 };
    let notice = if flags & 4 != 0 {
        Some(r.line()?)
    } else if let Some(id) = base.notice_id {
        Some(prior.filter(|n| n.id == id)?)
    } else {
        None
    };
    let mut ghosts = [None; 2];
    for (i, p) in ghosts.iter_mut().enumerate() {
        if flags & (8 << i) != 0 {
            *p = Some(r.avatar()?);
        }
    }
    let player = unplayer(r.lanes(player(base.player))?)?;
    let hud = unhud(r.lanes(hud(base.hud))?)?;
    let io = map.read_checkpoint(&mut r.0)?;
    if !r.0.is_empty() {
        return None;
    }
    Some(Authoritative {
        view: View {
            tick,
            view_epoch,
            line_ack,
            queued,
            player,
            hud,
            ghosts,
            notice,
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
    /// The notice carried by the exact frame the peer has confirmed.
    /// This also works for delta frames which inherited that notice.
    pub fn notice_at(&self, tick: u32) -> Option<u32> {
        self.history.get(tick)?.notice_id
    }

    /// Delta only against a complete snapshot acknowledged by this peer.
    /// Keyframes are also sent if an ACK is stale, absent, or unknown.
    pub fn send(
        &mut self,
        token: u64,
        v: &View,
        io: &MapState,
        ack: Option<u32>,
        mut send: impl FnMut(&[u8]),
    ) -> Option<Transmission> {
        let base = ack
            .filter(|&tick| {
                !v.tick.is_multiple_of(KEY_INTERVAL)
                    && (1..HISTORY as u32).contains(&v.tick.wrapping_sub(tick))
            })
            .and_then(|tick| self.history.get(tick));
        let mut b = Buffer::default();
        write_state(&mut b, v, io, base)?;
        let data = &b.0;
        let mut result = Transmission {
            delta: base.is_some(),
            ..Default::default()
        };
        let mut transmit = |packet: Packet| {
            result.packets += 1;
            result.bytes += packet.len();
            send(&packet);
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
        self.history.save(v);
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
    notice: Option<Line>,
}

impl Receiver {
    pub fn new(token: u64) -> Self {
        Self {
            token,
            history: History::default(),
            parts: (0..4).map(|_| Parts::new()).collect(),
            last: None,
            notice: None,
        }
    }
    pub fn last(&self) -> Option<u32> {
        self.last
    }
    pub fn accept(&mut self, map: &Map, p: &PacketRef<'_>) -> Option<Authoritative> {
        if p.token != self.token {
            return None;
        }
        let mut r = Reader(p.payload);
        let tick = r.u32()?;
        if self.last.is_some_and(|last| !after(tick, last)) {
            return None;
        }
        let state = match p.kind {
            PacketKind::State => p.payload,
            PacketKind::Fragment => self.parts[tick as usize % 4].add(tick, r)?,
            _ => return None,
        };
        let value = read_state(map, state, &self.history, self.notice)?;
        self.history.save(&value.view);
        self.last = Some(value.view.tick);
        self.notice = value.view.notice;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                    single_stage: true,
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
                        eye: 3031,
                        speed: 124812,
                        buttons: 2,
                    }),
                    ..Readout::default()
                };
                assert_eq!(unhud(hud(readout)), Some(readout));
                let mut malformed = hud(readout);
                malformed[14] |= 0x8000;
                assert_eq!(unhud(malformed), None);
            }
        }
    }
}
