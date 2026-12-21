//! Compact, reversible serialization of mutable map state. IDs refer only
//! to the immutable tables of the same compiled map. The packet version and
//! map identity live in the enclosing transport, outside the simulation.
use super::*;
use std::io::{self, Write};

const IDENT: u16 = 1;
const IMPULSE: u16 = 2;
const CONTACTS: u16 = 4;
const PENDING: u16 = 8;
const COOLDOWNS: u16 = 16;
const SWITCHES: u16 = 32;
const FIRED: u16 = 64;
const BLOCK: u16 = 128;
const HEALTH: u16 = 256;
const OVERFLOWS: u16 = 512;
const SPEED: u16 = 1024;
const MOVING: u16 = 2048;
const START_LAND_LOCK: u16 = 4096;
const NOCLIP_IGNORE_TRIGGERS: u16 = 8192;

impl MapState {
    /// Empty states cost six bytes. The maximum includes all active slots
    /// and preserves same-deadline order, even across a clock wrap.
    pub const MAX_CHECKPOINT: usize =
        6 + 4 + 12 + 65 + 2050 + 385 + 193 + 513 + 7 + 4 + 4 + 8 + 1 + MAX_MOVING * 7;
    pub fn write_checkpoint(&self, w: &mut impl Write) -> io::Result<()> {
        let mut flags = 0_u16;
        for (used, bit) in [
            (self.name != 0 || self.class != PLAYER, IDENT),
            (
                self.impulse.to_array().iter().any(|f| f.to_bits() != 0),
                IMPULSE,
            ),
            (!self.contacts.is_empty(), CONTACTS),
            (!self.pending.is_empty(), PENDING),
            (!self.cooldowns.is_empty(), COOLDOWNS),
            (!self.switches.is_empty(), SWITCHES),
            (!self.moving.is_empty(), MOVING),
            (!self.fired.is_empty(), FIRED),
            (self.block.is_some(), BLOCK),
            (self.health != 100., HEALTH),
            (self.overflows != 0, OVERFLOWS),
            (self.start_land_lock, START_LAND_LOCK),
            (self.noclip_ignore_triggers, NOCLIP_IGNORE_TRIGGERS),
            (self.speed_scale != 1. || self.suppressed != 0, SPEED),
        ] {
            if used {
                flags |= bit;
            }
        }
        w.write_all(&self.clock.to_le_bytes())?;
        w.write_all(&flags.to_le_bytes())?;
        if flags == 0 {
            return Ok(());
        }
        if flags & IDENT != 0 {
            w.write_all(&self.name.to_le_bytes())?;
            w.write_all(&self.class.to_le_bytes())?;
        }
        if flags & IMPULSE != 0 {
            for n in self.impulse.to_array() {
                w.write_all(&n.to_le_bytes())?;
            }
        }
        if flags & CONTACTS != 0 {
            w.write_all(&[self.contacts.len() as u8])?;
            for id in &self.contacts {
                w.write_all(&id.to_le_bytes())?;
            }
        }
        if flags & PENDING != 0 {
            w.write_all(&(self.pending.len() as u16).to_le_bytes())?;
            for entry in &self.pending {
                w.write_all(&entry.due.to_le_bytes())?;
                w.write_all(&entry.action.to_le_bytes())?;
            }
        }
        if flags & COOLDOWNS != 0 {
            w.write_all(&[self.cooldowns.len() as u8])?;
            for (id, until) in &self.cooldowns {
                w.write_all(&id.to_le_bytes())?;
                w.write_all(&until.to_le_bytes())?;
            }
        }
        if flags & SWITCHES != 0 {
            w.write_all(&[self.switches.len() as u8])?;
            for &(id, on) in &self.switches {
                w.write_all(&id.to_le_bytes())?;
                w.write_all(&[u8::from(on)])?;
            }
        }
        if flags & FIRED != 0 {
            w.write_all(&[self.fired.len() as u8])?;
            for (index, count) in &self.fired {
                w.write_all(&index.to_le_bytes())?;
                w.write_all(&count.to_le_bytes())?;
            }
        }
        if let Some(b) = self.block {
            w.write_all(&b.id.to_le_bytes())?;
            w.write_all(&b.since.to_le_bytes())?;
            w.write_all(&[u8::from(b.touching) | (u8::from(b.side) << 1)])?;
        }
        if flags & HEALTH != 0 {
            w.write_all(&self.health.to_le_bytes())?;
        }
        if flags & OVERFLOWS != 0 {
            w.write_all(&self.overflows.to_le_bytes())?;
        }
        if flags & SPEED != 0 {
            w.write_all(&self.speed_scale.to_le_bytes())?;
            w.write_all(&self.suppressed.to_le_bytes())?;
        }
        if flags & MOVING != 0 {
            w.write_all(&[self.moving.len() as u8])?;
            for m in &self.moving {
                w.write_all(&m.index.to_le_bytes())?;
                w.write_all(&m.position.to_le_bytes())?;
                w.write_all(&[u8::from(m.opening) | (u8::from(m.reversed) << 1)])?;
            }
        }
        Ok(())
    }
}

fn take<const N: usize>(r: &mut &[u8]) -> Option<[u8; N]> {
    let (b, rest) = r.split_first_chunk()?;
    *r = rest;
    Some(*b)
}

fn byte(r: &mut &[u8]) -> Option<u8> {
    Some(take::<1>(r)?[0])
}
fn boolean(r: &mut &[u8]) -> Option<bool> {
    match byte(r)? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

impl Map {
    pub fn read_checkpoint(&self, r: &mut &[u8]) -> Option<MapState> {
        let mut state = MapState {
            clock: u32::from_le_bytes(take(r)?),
            ..MapState::default()
        };
        let flags = u16::from_le_bytes(take(r)?);
        state.start_land_lock = flags & START_LAND_LOCK != 0;
        state.noclip_ignore_triggers = flags & NOCLIP_IGNORE_TRIGGERS != 0;
        if flags >= 2 * NOCLIP_IGNORE_TRIGGERS
            || (flags & (START_LAND_LOCK | NOCLIP_IGNORE_TRIGGERS) != 0
                && self.revision == crate::SimRevision::V1)
        {
            return None;
        }
        if flags == 0 {
            return Some(state);
        }
        let id = |r: &mut &[u8]| {
            let i = u16::from_le_bytes(take(r)?);
            self.nodes.get(i as usize).map(|_| i)
        };
        if flags & IDENT != 0 {
            state.name = u16::from_le_bytes(take(r)?);
            state.class = u16::from_le_bytes(take(r)?);
            self.names.get(state.name as usize)?;
            self.names.get(state.class as usize)?;
        }
        if flags & IMPULSE != 0 {
            for i in 0..3 {
                state.impulse[i] = f32::from_le_bytes(take(r)?);
            }
            if !state.impulse.is_finite() || state.impulse.abs().max_element() > 1e8 {
                return None;
            }
        }
        if flags & CONTACTS != 0 {
            for _ in 0..byte(r)? {
                state.contacts.try_push(id(r)?).ok()?;
            }
        }
        if flags & PENDING != 0 {
            let mut last = i32::MAX;
            for _ in 0..u16::from_le_bytes(take(r)?) {
                let due = u32::from_le_bytes(take(r)?);
                let action = u32::from_le_bytes(take(r)?);
                self.outputs.get(action as usize)?;
                let distance = due.wrapping_sub(state.clock) as i32;
                if distance > last {
                    return None;
                }
                last = distance;
                state.pending.try_push(Pending { due, action }).ok()?;
            }
        }
        if flags & COOLDOWNS != 0 {
            for _ in 0..byte(r)? {
                state
                    .cooldowns
                    .try_push((id(r)?, u32::from_le_bytes(take(r)?)))
                    .ok()?;
            }
        }
        if flags & SWITCHES != 0 {
            for _ in 0..byte(r)? {
                state.switches.try_push((id(r)?, boolean(r)?)).ok()?;
            }
        }
        if flags & FIRED != 0 {
            for _ in 0..byte(r)? {
                let index = u32::from_le_bytes(take(r)?);
                let count = i32::from_le_bytes(take(r)?);
                if count < 1 || count > self.outputs.get(index as usize)?.limit {
                    return None;
                }
                state.fired.try_push((index, count)).ok()?;
            }
        }
        if flags & BLOCK != 0 {
            let id = id(r)?;
            if !matches!(self.nodes.get(id as usize)?.kind, Kind::Block(_)) {
                return None;
            }
            let since = u32::from_le_bytes(take(r)?);
            let flags = byte(r)?;
            if flags > 3 || (self.revision == crate::SimRevision::V1 && flags > 1) {
                return None;
            }
            state.block = Some(Block {
                id,
                since,
                touching: flags & 1 != 0,
                side: flags & 2 != 0,
            });
        }
        if flags & HEALTH != 0 {
            state.health = f32::from_le_bytes(take(r)?);
            if !(0.0..=100.).contains(&state.health) {
                return None;
            }
        }
        if flags & OVERFLOWS != 0 {
            state.overflows = u32::from_le_bytes(take(r)?);
        }
        if flags & SPEED != 0 {
            use crate::buttons;
            state.speed_scale = f32::from_le_bytes(take(r)?);
            state.suppressed = u32::from_le_bytes(take(r)?);
            let possible = buttons::JUMP | buttons::DUCK | buttons::USE | buttons::SPEED;
            if !(0.0..=16.).contains(&state.speed_scale) || state.suppressed & !possible != 0 {
                return None;
            }
        }
        if flags & MOVING != 0 {
            for _ in 0..byte(r)? {
                let index = u16::from_le_bytes(take(r)?);
                let position = f32::from_le_bytes(take(r)?);
                let p = self.platforms.get(index as usize)?;
                let flags = byte(r)?;
                let reversed = flags & 2 != 0;
                if flags > 3
                    || !p.valid_position(position, reversed)
                    || state.moving.iter().any(|m| m.index == index)
                {
                    return None;
                }
                state
                    .moving
                    .try_push(Motion {
                        index,
                        position,
                        opening: flags & 1 != 0,
                        reversed,
                    })
                    .ok()?;
            }
        }
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_bsp::{Entities, collision::CollisionBuilder};

    #[test]
    fn v2_flags_are_self_contained_and_payload_free() -> Result<()> {
        let mut map = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
            models: vec![],
        })?;
        for flags in [0u16, 4096, 8192, 12288, 16384, 32768, u16::MAX] {
            let [lo, hi] = flags.to_le_bytes();
            let bytes = [1, 2, 3, 4, lo, hi];
            map.revision = crate::SimRevision::V1;
            assert_eq!(
                map.read_checkpoint(&mut bytes.as_slice()).is_some(),
                flags == 0
            );
            map.revision = crate::SimRevision::V2;
            let mut input = bytes.as_slice();
            let decoded = map.read_checkpoint(&mut input);
            if flags >= 16384 {
                assert!(decoded.is_none());
                continue;
            }
            let state = MapState {
                clock: 0x04030201,
                start_land_lock: flags & 4096 != 0,
                noclip_ignore_triggers: flags & 8192 != 0,
                ..Default::default()
            };
            let mut encoded = vec![];
            state.write_checkpoint(&mut encoded)?;
            assert_eq!(encoded, bytes);
            assert!(input.is_empty());
            assert!(decoded.as_ref().is_some_and(|got| state.bit_eq(got)));
            assert_eq!(decoded, Some(state));
        }
        Ok(())
    }

    #[test]
    fn exact_bound_and_checked_indices() -> Result<()> {
        let mut m = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
            models: vec![],
        })?;
        let mut buf = vec![];
        MapState::default().write_checkpoint(&mut buf)?;
        assert_eq!(buf.len(), 6);
        m.nodes.push(Node {
            brush: 0,
            kind: Kind::Block(0),
            first: 0,
            end: 1,
            filter: NONE,
            enabled: true,
            clients: true,
        });
        m.outputs.push(Output {
            event: Event::Start,
            delay: 0.1,
            op: Op::Gravity(1.),
            limit: 12,
        });
        let mut io = MapState {
            clock: u32::MAX - 5,
            name: 1,
            class: 0,
            impulse: Vec3::new(1., -0., 300.),
            health: 26.,
            speed_scale: 0.999999,
            suppressed: crate::buttons::JUMP,
            overflows: 4,
            start_land_lock: true,
            block: Some(Block {
                id: 0,
                since: u32::MAX - 10,
                touching: true,
                side: true,
            }),
            ..MapState::default()
        };
        for _ in 0..32 {
            io.contacts.push(0);
        }
        for _ in 0..256 {
            io.pending.push(Pending { due: 7, action: 0 });
        }
        for _ in 0..64 {
            io.cooldowns.push((0, 3));
            io.switches.push((0, true));
            io.fired.push((0, 1));
        }
        let fixtures =
            Entities::parse(br#"{ "classname" "func_movelinear" "movedistance" "64" }"#.to_vec())?;
        for i in 0..MAX_MOVING {
            m.platforms
                .push(Platform::read(0, fixtures.get(0).unwrap(), None).unwrap());
            io.moving.push(Motion {
                index: i as u16,
                reversed: false,
                position: 1.75,
                opening: i % 2 == 0,
            });
        }
        buf.clear();
        io.write_checkpoint(&mut buf)?;
        assert_eq!(buf.len(), MapState::MAX_CHECKPOINT);
        assert_eq!(m.read_checkpoint(&mut buf.as_slice()), Some(io));
        for n in 0..buf.len() {
            assert!(m.read_checkpoint(&mut &buf[..n]).is_none());
        }
        buf[6] = 255;
        assert!(m.read_checkpoint(&mut buf.as_slice()).is_none());
        Ok(())
    }
}
