use super::{Bits, Demo, NetworkPlayer, Packet, tables::Tables};
use anyhow::{Context, Result, bail, ensure};

const MAX_EDICTS: usize = 2048;
const WINDOW: usize = 512;

#[derive(Clone)]
struct Frame {
    tick: u32,
    classes: [u16; MAX_EDICTS],
    local: Option<NetworkPlayer>,
}

#[derive(Default)]
pub(super) struct Decoder {
    tables: Tables,
    history: Vec<Option<Frame>>,
    baselines: [Option<NetworkPlayer>; 2],
}

impl Decoder {
    pub fn tables(&mut self, bytes: &[u8], demo: &mut Demo) -> Result<()> {
        self.tables = Tables::read(bytes)?;
        (demo.table_count, demo.class_count) = self.tables.counts();
        self.history.clear();
        self.baselines = [None; 2];
        Ok(())
    }

    pub fn strings(&mut self, bytes: &[u8], demo: &mut Demo) -> Result<()> {
        let mut b = Bits::new(bytes);
        for _ in 0..b.read(8)? {
            let name = b.string()?;
            for client in [false, true] {
                if client && !b.flag()? {
                    break;
                }
                for _ in 0..b.read(16)? {
                    let key = b.string()?;
                    if b.flag()? {
                        let len = b.read(16)? as usize;
                        let payload = b.take(len * 8)?;
                        if !client && name == "instancebaseline" && len > 0 {
                            let class = key.parse().context("invalid baseline id")?;
                            self.tables.set_baseline(class, payload)?;
                            demo.baseline_count += 1;
                        }
                    }
                }
            }
        }
        ensure!(b.left() < 8, "{} unparsed string table bits", b.left());
        Ok(())
    }

    pub fn messages(&mut self, bytes: &[u8], demo: &mut Demo, packet: &mut Packet) -> Result<()> {
        let mut b = Bits::new(bytes);
        while b.left() >= 6 {
            let offset = b.pos;
            let kind = b.read(6)? as usize;
            *demo
                .message_counts
                .get_mut(kind)
                .with_context(|| format!("bad type {kind} bit {offset}"))? += 1;
            self.message(kind, &mut b, demo, packet).with_context(|| {
                format!("message {kind} at bit {offset} of {}", bytes.len() * 8)
            })?;
        }
        Ok(())
    }

    fn message(
        &mut self,
        kind: usize,
        b: &mut Bits<'_>,
        demo: &mut Demo,
        packet: &mut Packet,
    ) -> Result<()> {
        match kind {
            0 => {}
            1 | 4 | 7 => {
                b.string()?;
            }
            2 => {
                b.skip(32)?;
                b.string()?;
                b.skip(1)?;
            }
            3 => {
                packet.server_tick = Some(b.read(32)?);
                b.skip(32)?;
            }
            5 => {
                for _ in 0..b.read(8)? {
                    let name = b.string()?;
                    let value = b.string()?;
                    if matches!(
                        name.as_str(),
                        "sv_enablebunnyhopping"
                            | "sv_gravity"
                            | "sv_airaccelerate"
                            | "sv_accelerate"
                            | "sv_friction"
                            | "sv_maxspeed"
                            | "sv_maxvelocity"
                            | "sv_stopspeed"
                            | "sv_stepsize"
                            | "sv_bounce"
                            | "sv_wateraccelerate"
                            | "sv_noclipaccelerate"
                            | "sv_noclipspeed"
                    ) {
                        demo.cvars.insert(name, value);
                    }
                }
            }
            6 => b.skip(40)?,
            8 => {
                ensure!(b.read(16)? == 24, "server protocol mismatch");
                b.skip(32 + 1)?; // server count, relay
                demo.dedicated = Some(b.flag()?);
                b.skip(32 + 16 + 128)?;
                demo.entity = (b.read(8)? + 1) as u16;
                b.skip(8)?;
                demo.interval = b.f32()?;
                ensure!(
                    demo.interval.is_finite() && demo.interval > 0. && demo.interval < 1.,
                    "bad server interval"
                );
                b.skip(8)?;
                b.string()?;
                let map = b.string()?;
                ensure!(
                    map.eq_ignore_ascii_case(&demo.map),
                    "server/header map mismatch"
                );
                b.string()?;
                b.string()?;
                b.skip(1)?;
            }
            10 => {
                let n = b.read(16)?;
                ensure!(n <= 1024, "bad class info");
                if !b.flag()? {
                    for _ in 0..n {
                        b.skip((32 - n.leading_zeros()) as usize)?;
                        b.string()?;
                        b.string()?;
                    }
                }
            }
            11 => b.skip(1)?,
            12 => {
                b.string()?;
                let max = b.read(16)?;
                b.skip((32 - max.leading_zeros()) as usize)?;
                let len = b.var()?;
                if b.flag()? {
                    b.skip(16)?;
                }
                b.skip(1)?;
                b.skip(len as usize)?;
            }
            13 => {
                b.skip(5)?;
                if b.flag()? {
                    b.skip(16)?;
                }
                b.skip_field(20)?;
            }
            14 => {
                b.string()?;
                if b.read(8)? == 255 {
                    b.skip(16)?;
                }
            }
            15 => {
                b.skip(16)?;
                b.skip_field(16)?;
            }
            17 => {
                if b.flag()? {
                    b.skip_field(8)?;
                } else {
                    b.skip(8)?;
                    b.skip_field(16)?;
                }
            }
            18 => demo.view_entity = b.read(11)? as u16,
            19 => {
                let relative = b.flag()?;
                let mut angle =
                    || Ok::<_, anyhow::Error>(f32::from(b.read(16)? as i16) * (360. / 65536.));
                let angles = carve_sim::Vec3::new(angle()?, angle()?, angle()?);
                packet.fixed = Some(super::FixedView {
                    through: packet.issued.unwrap_or(packet.outgoing),
                    angles,
                    relative,
                });
            }
            20 => b.skip(48)?,
            21 => {
                let present = b.read(3)?;
                for i in 0..3 {
                    if present & (1 << i) != 0 {
                        b.coord()?;
                    }
                }
                b.skip(9)?;
                if b.flag()? {
                    b.skip(24)?;
                }
                b.skip(1)?;
            }
            23 => {
                b.skip(8)?;
                b.skip_field(11)?;
            }
            24 => {
                b.skip(20)?;
                b.skip_field(11)?;
            }
            25 => b.skip_field(11)?,
            26 => self.entities(b, demo, packet)?,
            27 => {
                b.skip(8)?;
                let n = b.var()?;
                b.skip(n as usize)?;
            }
            28 => b.skip(14)?,
            29 => {
                b.skip(16)?;
                let n = b.read(16)?;
                b.skip(n as usize * 8)?;
            }
            30 => {
                b.skip(9)?;
                b.skip_field(20)?;
            }
            31 => {
                b.skip(32)?;
                b.string()?;
            }
            32 => {
                let n = b.read(32)?;
                b.skip((n as usize).checked_mul(8).context("oversized message")?)?;
            }
            _ => bail!("unsupported net message {kind}"),
        }
        Ok(())
    }

    fn entities(&mut self, r: &mut Bits<'_>, demo: &Demo, packet: &mut Packet) -> Result<()> {
        packet_entity_header(r, packet)?;
        let baseline = r.read(1)? as usize;
        let updates = r.read(11)?;
        let len = r.read(20)? as usize;
        let save = r.flag()?;
        let mut b = r.take(len)?;
        let tick = packet.server_tick.context("entity update without tick")?;
        if self.history.is_empty() {
            self.history.resize_with(WINDOW, || None);
        }
        let mut frame = if let Some(prev) = packet.parent_tick {
            self.history[prev as usize % WINDOW]
                .as_ref()
                .filter(|f| f.tick == prev)
                .with_context(|| format!("missing parent frame {prev} at {tick}"))?
                .clone()
        } else {
            self.baselines = [None; 2];
            Frame {
                tick,
                classes: [u16::MAX; MAX_EDICTS],
                local: None,
            }
        };
        frame.tick = tick;
        let mut next = 0usize;
        for _ in 0..updates {
            let entity = next
                .checked_add(b.index_delta()?)
                .context("entity index overflow")?;
            ensure!(
                entity < MAX_EDICTS,
                "invalid entity {entity} at bit {}",
                b.pos
            );
            next = entity + 1;
            let local = entity == demo.entity as usize;
            match b.read(2)? {
                1 | 3 => {
                    frame.classes[entity] = u16::MAX;
                    if local {
                        frame.local = None;
                    }
                    continue;
                }
                2 => {
                    let class = b.read(self.tables.class_bits())? as u16;
                    b.skip(10)?;
                    frame.classes[entity] = class;
                    if local {
                        frame.local = Some(
                            self.baselines[baseline]
                                .unwrap_or(self.tables.baseline(class as usize)?),
                        );
                    }
                }
                _ => {}
            }
            let class = frame.classes[entity] as usize;
            let data = if local { frame.local.as_mut() } else { None };
            self.tables
                .update(class, &mut b, data)
                .with_context(|| format!("entity {entity}, class {class}"))?;
        }
        if packet.parent_tick.is_some() {
            while b.flag()? {
                let entity = b.read(11)? as usize;
                frame.classes[entity] = u16::MAX;
                if entity == demo.entity as usize {
                    frame.local = None;
                }
            }
        }
        ensure!(b.left() == 0, "{} entity bits left over", b.left());
        if save {
            self.baselines[1 - baseline] = frame.local;
        }
        if let Some(p) = &mut frame.local {
            // Resolve the handle only against this packet's entity frame.
            // A closed rollout reads this once, at its seed.
            use carve_sim::Weapon;
            let index = p.active_weapon as usize & (MAX_EDICTS - 1);
            p.weapon = match self.tables.class_name(frame.classes[index]) {
                Some("CKnife") => Weapon::Knife,
                Some("CWeaponUSP") => Weapon::Usp,
                Some("CWeaponGlock") => Weapon::Glock,
                Some("CWeaponScout") => Weapon::Scout,
                _ => Weapon::Empty,
            };
        }
        packet.player = frame.local;
        self.history[tick as usize % WINDOW] = Some(frame);
        Ok(())
    }
}

fn packet_entity_header(b: &mut Bits<'_>, packet: &mut Packet) -> Result<()> {
    b.skip(11)?; // maximum entity index
    if b.flag()? {
        packet.parent_tick = Some(b.read(32)?);
    }
    Ok(())
}
