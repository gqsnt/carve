//! Offline POV reader for the HL2DEMO 3/24 format in the staged CS:S clips.
//! Commands, demo ticks and packet sequence numbers are distinct clocks.
mod bits;
mod messages;
mod tables;

use anyhow::{Context, Result, bail, ensure};
use bits::Bits;
use carve_sim::{UserCmd, Vec3};
use messages::Decoder;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Command {
    pub tick: i32,
    pub sequence: u32,
    pub number: u32,
    pub client_tick: u32,
    pub input: UserCmd,
    pub mouse: [i16; 2],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NetworkPlayer {
    /// Quantization increments for origin xyz, velocity xyz and eye height,
    /// inherited across delta packets. Zero denotes an unscaled f32.
    pub precision: [f32; 7],
    pub origin: Vec3,
    pub hull_min: Vec3,
    pub hull_max: Vec3,
    pub velocity: Vec3,
    pub base_velocity: Vec3,
    pub tick_base: u32,
    pub flags: u32,
    pub ducked: bool,
    pub ducking: bool,
    pub duck_ms: f32,
    pub eye_height: f32,
    pub gravity: f32,
    pub max_speed: f32,
    pub active_weapon: u32,
    pub weapon: carve_sim::Weapon,
    pub stamina: f32,
    pub move_type: u32,
    pub water_level: u8,
    pub ground: u32,
    pub velocity_modifier: f32,
    pub life_state: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct FixedView {
    /// Last command already issued locally when the view changed.
    pub through: u32,
    pub angles: Vec3,
    pub relative: bool,
}

#[derive(Clone, Debug)]
#[cfg_attr(test, derive(Default))]
pub struct Packet {
    pub tick: i32,
    pub incoming: u32,
    pub outgoing: u32,
    /// Last command written to the POV before this packet was read.
    pub issued: Option<u32>,
    pub fixed: Option<FixedView>,
    pub view: Vec3,
    pub angles: Vec3,
    pub server_tick: Option<u32>,
    pub parent_tick: Option<u32>,
    pub player: Option<NetworkPlayer>,
}

#[derive(Debug, Default)]
pub struct Demo {
    pub map: String,
    pub playback_seconds: f32,
    pub ticks: i32,
    pub frames: i32,
    pub interval: f32,
    pub dedicated: Option<bool>,
    pub entity: u16,
    pub view_entity: u16,
    pub signon_bunnyhopping: Option<String>,
    pub cvars: BTreeMap<String, String>,
    pub commands: Vec<Command>,
    pub packets: Vec<Packet>,
    pub signons: usize,
    pub message_counts: Vec<usize>,
    pub table_count: usize,
    pub class_count: usize,
    pub baseline_count: usize,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (part, rest) = self
            .0
            .split_at_checked(n)
            .context("truncated demo command")?;
        self.0 = rest;
        Ok(part)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn block(&mut self) -> Result<&'a [u8]> {
        let len = self.u32()? as usize;
        ensure!(len <= 32 * 1024 * 1024, "oversized demo block");
        self.take(len)
    }
    fn vector(&mut self) -> Result<Vec3> {
        let p = Vec3::new(
            f32::from_bits(self.u32()?),
            f32::from_bits(self.u32()?),
            f32::from_bits(self.u32()?),
        );
        ensure!(p.is_finite(), "non-finite demo vector");
        Ok(p)
    }
}

impl Demo {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut bytes = Vec::new();
        File::open(path.as_ref())?
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Self::parse(&bytes).with_context(|| path.as_ref().display().to_string())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "demo exceeds 256 MiB budget");
        let mut r = Reader(bytes);
        ensure!(r.take(8)? == b"HL2DEMO\0", "bad demo signature");
        let protocol = r.u32()?;
        let net = r.u32()?;
        ensure!(
            (protocol, net) == (3, 24),
            "unsupported demo {protocol}/{net}"
        );
        r.take(2 * 260)?;
        let name = r.take(260)?;
        let map = std::str::from_utf8(&name[..name.iter().position(|&b| b == 0).unwrap_or(260)])?;
        ensure!(
            !map.is_empty() && !map.contains(['/', '\\', ':']) && !map.contains(".."),
            "invalid map name"
        );
        r.take(260)?;
        let mut demo = Self {
            map: map.to_owned(),
            message_counts: vec![0; 33],
            playback_seconds: f32::from_bits(r.u32()?),
            ticks: r.u32()? as i32,
            frames: r.u32()? as i32,
            ..Self::default()
        };
        ensure!(
            demo.playback_seconds.is_finite() && demo.ticks >= 0 && demo.frames >= 0,
            "invalid demo header"
        );
        r.u32()?; // signon byte count
        let mut decoder = Decoder::default();
        loop {
            let offset = bytes.len() - r.0.len();
            let kind = r.take(1)?[0];
            // These protocol-3 recordings end with a three-byte stop tick.
            if kind == 7 {
                ensure!(r.0.len() >= 3, "truncated stop");
                break;
            }
            let tick = r.u32()? as i32;
            match kind {
                1 | 2 => {
                    let flags = r.u32()?;
                    let view = r.vector()?;
                    let angles = r.vector()?;
                    r.vector()?;
                    let view2 = r.vector()?;
                    let angles2 = r.vector()?;
                    r.vector()?;
                    let mut packet = Packet {
                        tick,
                        incoming: r.u32()?,
                        outgoing: r.u32()?,
                        issued: demo.commands.last().map(|cmd| cmd.number),
                        fixed: None,
                        view: if flags & 1 != 0 { view2 } else { view },
                        angles: if flags & 2 != 0 { angles2 } else { angles },
                        server_tick: None,
                        parent_tick: None,
                        player: None,
                    };
                    let payload = r.block()?;
                    decoder
                        .messages(payload, &mut demo, &mut packet)
                        .with_context(|| format!("packet tick {tick} at byte {offset}"))?;
                    if kind == 2 {
                        ensure!(demo.packets.len() < 1_000_000, "too many packets");
                        demo.packets.push(packet);
                    } else {
                        demo.signon_bunnyhopping = demo.cvars.get("sv_enablebunnyhopping").cloned();
                        demo.signons += 1;
                    }
                }
                3 => {}
                4 => {
                    r.block()?;
                }
                5 => {
                    ensure!(demo.commands.len() < 1_000_000, "too many commands");
                    let seq = r.u32()?;
                    let c = decode_command(tick, seq, r.block()?)
                        .with_context(|| format!("usercmd {seq}"))?;
                    demo.commands.push(c);
                }
                6 => decoder.tables(r.block()?, &mut demo)?,
                8 => decoder.strings(r.block()?, &mut demo)?,
                _ => bail!("unknown command {kind} at {offset}"),
            }
        }
        Ok(demo)
    }
}

fn decode_command(tick: i32, sequence: u32, raw: &[u8]) -> Result<Command> {
    // Each dem_usercmd is serialized against a zero command, independently.
    let mut b = Bits::new(raw);
    let number = if b.flag()? { b.read(32)? } else { 1 };
    let client_tick = if b.flag()? { b.read(32)? } else { 1 };
    let mut axis = || -> Result<f32> { Ok(if b.flag()? { b.f32()? } else { 0. }) };
    let pitch = axis()?;
    let yaw = axis()?;
    let _roll = axis()?;
    let forward = axis()?;
    let side = axis()?;
    let up = axis()?;
    let buttons = if b.flag()? { b.read(32)? } else { 0 };
    if b.flag()? {
        b.skip(8)?;
    }
    if b.flag()? {
        b.skip(11)?;
        if b.flag()? {
            b.skip(6)?;
        }
    }
    let mut mouse = [0; 2];
    for x in &mut mouse {
        if b.flag()? {
            *x = b.read(16)? as i16;
        }
    }
    let input = UserCmd {
        pitch,
        yaw,
        forward,
        side,
        up,
        buttons: buttons & !carve_sim::buttons::EQUIP,
    };
    ensure!(input.valid(), "invalid movement command {input:?}");
    ensure!(b.left() < 8, "{} unparsed command bits", b.left());
    Ok(Command {
        tick,
        sequence,
        number,
        client_tick,
        input,
        mouse,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        bits: usize,
    }
    impl Writer {
        fn put(&mut self, n: usize, value: u32) {
            for i in 0..n {
                if self.bits.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                self.bytes[self.bits / 8] |= (((value >> i) & 1) as u8) << (self.bits % 8);
                self.bits += 1;
            }
        }
        fn text(&mut self, s: &str) {
            for x in s.bytes() {
                self.put(8, u32::from(x));
            }
            self.put(8, 0);
        }
    }

    fn header() -> Vec<u8> {
        let mut h = vec![0; 1072];
        h[..8].copy_from_slice(b"HL2DEMO\0");
        h[8] = 3;
        h[12] = 24;
        h[536..540].copy_from_slice(b"test");
        h
    }

    #[test]
    fn user_commands_preserve_floats_and_signed_mouse() -> Result<()> {
        let mut w = Writer::default();
        for n in [19, 120] {
            w.put(1, 1);
            w.put(32, n);
        }
        for value in [7.25f32, 90., 0., 0., -400., 0.] {
            w.put(1, u32::from(value != 0.));
            if value != 0. {
                w.put(32, value.to_bits());
            }
        }
        w.put(1, 1);
        w.put(32, 514);
        w.put(2, 0);
        w.put(1, 1);
        w.put(16, 0xffd0);
        w.put(1, 0);
        let mut d = header();
        d.push(5);
        for n in [33u32, 19, w.bytes.len() as u32] {
            d.extend(n.to_le_bytes());
        }
        d.extend(w.bytes);
        d.extend([7, 33, 0, 0]);
        let demo = Demo::parse(&d)?;
        let c = &demo.commands[0];
        assert_eq!(
            (c.tick, c.number, c.client_tick, c.mouse),
            (33, 19, 120, [-48, 0])
        );
        assert_eq!(c.input.side, -400.);
        assert_eq!(c.input.yaw, 90.);
        assert_eq!(c.input.buttons, 514);
        for i in 0..d.len() {
            assert!(Demo::parse(&d[..i]).is_err());
        }
        Ok(())
    }

    #[test]
    fn network_entity_fields_are_independent_of_view_origin() -> Result<()> {
        let mut w = Writer::default();
        w.put(2, 3);
        w.text("DT_Player");
        w.put(10, 2);
        for (name, kind) in [("m_vecOrigin", 2), ("m_vecVelocity[2]", 1)] {
            w.put(5, kind);
            w.text(name);
            w.put(16, 4);
            w.put(32, 0);
            w.put(32, 0);
            w.put(7, 0);
        }
        w.put(1, 0);
        w.put(16, 1);
        w.put(16, 0);
        w.text("CCSPlayer");
        w.text("DT_Player");
        let tables = tables::Tables::read(&w.bytes)?;
        let mut p = NetworkPlayer::default();
        let mut u = Writer::default();
        u.put(7, 1);
        for x in [-42.5f32, 5., 12.25] {
            u.put(32, x.to_bits());
        }
        u.put(7, 1);
        u.put(32, (-200.25f32).to_bits());
        u.put(1, 0);
        tables.update(0, &mut Bits::new(&u.bytes), Some(&mut p))?;
        assert_eq!(p.origin, Vec3::new(-42.5, 5., 12.25));
        assert_eq!(p.velocity.z, -200.25);
        assert!(
            tables
                .update(0, &mut Bits::new(&[0xff; 16]), Some(&mut p))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_paths_and_unbounded_blocks() {
        let mut b = header();
        b.extend([7, 0, 0, 0]);
        b[536..540].copy_from_slice(b"../x");
        assert!(Demo::parse(&b).is_err());
        let mut b = header();
        b.extend([6, 0, 0, 0, 0, 255, 255, 255, 255]);
        assert!(Demo::parse(&b).is_err());
    }
}
