//! Runtime send tables. Wire property indices are assigned after exclusions,
//! child-table expansion and the engine's changes-often partition.
use super::{Bits, NetworkPlayer, Vec3};
use anyhow::{Context, Result, bail, ensure};
use std::collections::{HashMap, HashSet};

const UNSIGNED: u32 = 1;
const COORD: u32 = 2;
const NOSCALE: u32 = 4;
const NORMAL: u32 = 32;
const EXCLUDE: u32 = 64;
const INSIDE_ARRAY: u32 = 256;
const FREQUENT: u32 = 1024;
const COLLAPSE: u32 = 4096;
const MP: u32 = 8192;
const LOW: u32 = 16384;
const INTEGRAL: u32 = 32768;

#[derive(Clone, Copy, Debug, Default)]
struct Codec {
    kind: u32,
    flags: u32,
    width: u32,
    lo: f32,
    hi: f32,
}

#[derive(Debug)]
struct Prop {
    name: String,
    relation: String,
    codec: Codec,
    element: Option<Codec>,
}

struct Class {
    name: String,
    props: Vec<usize>,
    baseline: NetworkPlayer,
}

#[derive(Default)]
pub(super) struct Tables {
    lists: HashMap<String, Vec<usize>>,
    fields: Vec<Prop>,
    classes: Vec<Class>,
}

impl Tables {
    pub fn counts(&self) -> (usize, usize) {
        (self.lists.len(), self.classes.len())
    }
    pub fn class_bits(&self) -> u32 {
        usize::BITS - self.classes.len().leading_zeros()
    }

    pub fn read(bytes: &[u8]) -> Result<Self> {
        let mut r = Bits::new(bytes);
        let mut tables = Self::default();
        while r.flag()? {
            r.skip(1)?;
            let name = r.string()?;
            let n = r.read(10)?;
            let mut props = Vec::new();
            let mut element = None;
            for _ in 0..n {
                let mut codec = Codec {
                    kind: r.read(5)?,
                    ..Codec::default()
                };
                let key = r.string()?;
                codec.flags = r.read(16)?;
                ensure!(
                    codec.kind <= 6,
                    "invalid property type {} in {name}.{key}",
                    codec.kind
                );
                let mut relation = String::new();
                if codec.kind == 6 || codec.flags & EXCLUDE != 0 {
                    relation = r.string()?;
                } else if codec.kind == 5 {
                    codec.width = r.read(10)?;
                } else {
                    codec.lo = r.f32()?;
                    codec.hi = r.f32()?;
                    codec.width = r.read(7)?;
                }
                if codec.flags & INSIDE_ARRAY != 0 {
                    ensure!(
                        element.is_none() && codec.kind < 5,
                        "invalid array definition"
                    );
                    element = Some(codec);
                } else {
                    ensure!(
                        (codec.kind == 5) == element.is_some(),
                        "missing array property in {name}"
                    );
                    props.push(tables.fields.len());
                    tables.fields.push(Prop {
                        name: key,
                        codec,
                        relation,
                        element: element.take(),
                    });
                }
            }
            ensure!(
                tables.fields.len() <= 65_536 && tables.lists.len() < 2048,
                "excessive demo schema"
            );
            ensure!(
                tables.lists.insert(name, props).is_none(),
                "duplicate send table"
            );
        }
        let count = r.read(16)? as usize;
        ensure!(
            (1..=1024).contains(&count),
            "invalid server class count {count}"
        );
        let mut total = 0;
        for i in 0..count {
            let id = r.read(16)? as usize;
            ensure!(id == i, "non-sequential class id {id}");
            let name = r.string()?;
            let root = r.string()?;
            let props = tables.flatten(&root)?;
            total += props.len();
            ensure!(total <= 1_000_000, "too many expanded properties");
            if name == "CCSPlayer" && std::env::var_os("CARVE_TRACE_TABLES").is_some() {
                for (i, &f) in props.iter().enumerate() {
                    eprintln!("{id}:{i} {:?}", tables.fields[f]);
                }
            }
            tables.classes.push(Class {
                name,
                props,
                baseline: NetworkPlayer::default(),
            });
        }
        ensure!(r.left() < 8, "{} unparsed table bits", r.left());
        Ok(tables)
    }

    fn flatten(&self, root: &str) -> Result<Vec<usize>> {
        let mut excluded = HashSet::new();
        let mut seen = HashSet::new();
        let mut queue = vec![root];
        while let Some(table) = queue.pop() {
            if !seen.insert(table) {
                continue;
            }
            for &i in self
                .lists
                .get(table)
                .with_context(|| format!("missing table {table}"))?
            {
                let p = &self.fields[i];
                if p.codec.flags & EXCLUDE != 0 {
                    excluded.insert((p.relation.as_str(), p.name.as_str()));
                } else if p.codec.kind == 6 {
                    queue.push(&p.relation);
                }
            }
        }
        let mut expansion = Expansion {
            schema: self,
            excluded,
            output: Vec::new(),
            depth: 0,
            budget: 65_536,
        };
        let mut tail = Vec::new();
        expansion.visit(root, &mut tail)?;
        expansion.output.extend(tail);
        let mut out = expansion.output;
        ensure!(out.len() <= 4096, "class {root} exceeds property limit");
        let mut frequent = 0;
        for i in 0..out.len() {
            if self.fields[out[i]].codec.flags & FREQUENT != 0 {
                out.swap(frequent, i);
                frequent += 1;
            }
        }
        Ok(out)
    }

    pub fn class_name(&self, class: u16) -> Option<&str> {
        self.classes
            .get(usize::from(class))
            .map(|c| c.name.as_str())
    }

    pub fn baseline(&self, class: usize) -> Result<NetworkPlayer> {
        Ok(self
            .classes
            .get(class)
            .context("unknown baseline class")?
            .baseline)
    }

    pub fn set_baseline(&mut self, class: usize, mut b: Bits<'_>) -> Result<()> {
        let mut base = NetworkPlayer::default();
        self.update(class, &mut b, Some(&mut base))?;
        ensure!(
            b.left() < 8,
            "leftover baseline data for class {class} ({} bits)",
            b.left()
        );
        self.classes[class].baseline = base;
        Ok(())
    }

    pub fn update(
        &self,
        class: usize,
        b: &mut Bits<'_>,
        mut player: Option<&mut NetworkPlayer>,
    ) -> Result<()> {
        let class = self
            .classes
            .get(class)
            .with_context(|| format!("unknown class {class}"))?;
        let mut next = 0usize;
        while b.flag()? {
            let index = next
                .checked_add(b.index_delta()?)
                .context("property index overflow")?;
            let &field = class.props.get(index).with_context(|| {
                format!(
                    "{} property {index} outside {}",
                    class.name,
                    class.props.len()
                )
            })?;
            let p = &self.fields[field];
            next = index + 1;
            if let Some(elem) = p.element {
                let count = b.read(32 - p.codec.width.leading_zeros())?;
                ensure!(
                    count <= p.codec.width,
                    "invalid {}.{} count",
                    class.name,
                    p.name
                );
                for _ in 0..count {
                    elem.decode(b)?;
                }
                continue;
            }
            let value = p
                .codec
                .decode(b)
                .with_context(|| format!("{}.{}[{index}]", class.name, p.name))?;
            if let Some(local) = player.as_deref_mut()
                && class.name == "CCSPlayer"
            {
                local.set(&p.name, value, p.codec.quantum());
            }
        }
        Ok(())
    }
}

struct Expansion<'a> {
    schema: &'a Tables,
    excluded: HashSet<(&'a str, &'a str)>,
    output: Vec<usize>,
    depth: usize,
    budget: usize,
}

impl Expansion<'_> {
    fn visit(&mut self, table: &str, tail: &mut Vec<usize>) -> Result<()> {
        ensure!(self.depth < 48, "cyclic or too-deep send table {table}");
        self.depth += 1;
        for &idx in self
            .schema
            .lists
            .get(table)
            .context("unknown child table")?
        {
            self.budget = self
                .budget
                .checked_sub(1)
                .context("excessive table expansion")?;
            let prop = &self.schema.fields[idx];
            if prop.codec.flags & EXCLUDE != 0
                || self.excluded.contains(&(table, prop.name.as_str()))
            {
                continue;
            }
            if prop.codec.kind != 6 {
                tail.push(idx);
            } else if prop.codec.flags & COLLAPSE != 0 {
                self.visit(&prop.relation, tail)?;
            } else {
                let mut separate = Vec::new();
                self.visit(&prop.relation, &mut separate)?;
                self.output.extend(separate);
            }
        }
        self.depth -= 1;
        Ok(())
    }
}

#[derive(Default, Debug)]
struct Value {
    integer: u32,
    vec: Vec3,
}

impl Codec {
    fn decode(self, b: &mut Bits<'_>) -> Result<Value> {
        let mut v = Value::default();
        match self.kind {
            0 => {
                v.integer = if self.flags & NORMAL != 0 {
                    let u = b.var()?;
                    if self.flags & UNSIGNED == 0 {
                        (u >> 1) ^ 0u32.wrapping_sub(u & 1)
                    } else {
                        u
                    }
                } else {
                    let raw = b.read(self.width)?;
                    if self.flags & UNSIGNED == 0 && self.width != 0 && self.width < 32 {
                        let shift = 32 - self.width;
                        (((raw << shift) as i32) >> shift) as u32
                    } else {
                        raw
                    }
                };
            }
            1 => v.vec.x = self.float(b)?,
            2 | 3 => {
                v.vec.x = self.float(b)?;
                v.vec.y = self.float(b)?;
                if self.kind == 2 {
                    v.vec.z = if self.flags & NORMAL != 0 {
                        let sign = if b.flag()? { -1. } else { 1. };
                        sign * (1. - v.vec.length_squared()).max(0.).sqrt()
                    } else {
                        self.float(b)?
                    };
                }
            }
            4 => {
                let len = b.read(9)?;
                b.skip(len as usize * 8)?;
            }
            _ => bail!("unsupported field type {}", self.kind),
        }
        Ok(v)
    }

    fn quantum(self) -> f32 {
        match self.flags {
            f if f & COORD != 0 => 1. / 32.,
            f if f & INTEGRAL != 0 => 1.,
            f if f & LOW != 0 => 1. / 8.,
            f if f & MP != 0 => 1. / 32.,
            f if f & NOSCALE != 0 => 0.,
            f if f & NORMAL != 0 => 1. / 2047.,
            _ if (1..=32).contains(&self.width) => {
                (self.hi - self.lo).abs() / ((1u64 << self.width) - 1) as f32
            }
            _ => 0.,
        }
    }

    fn float(self, b: &mut Bits<'_>) -> Result<f32> {
        let flags = self.flags;
        if flags & COORD != 0 {
            return b.coord();
        }
        if flags & (MP | LOW | INTEGRAL) != 0 {
            return b.multiplayer_coord(flags & INTEGRAL != 0, flags & LOW != 0);
        }
        if flags & NOSCALE != 0 {
            return b.f32();
        }
        if flags & NORMAL != 0 {
            let sign = if b.flag()? { -1. } else { 1. };
            return Ok(sign * b.read(11)? as f32 / 2047.);
        }
        ensure!(
            (1..=32).contains(&self.width),
            "invalid scaled field width {}",
            self.width
        );
        let fraction = b.read(self.width)? as f32 / ((1u64 << self.width) - 1) as f32;
        Ok(self.lo + (self.hi - self.lo) * fraction)
    }
}

impl NetworkPlayer {
    fn set(&mut self, name: &str, v: Value, increment: f32) {
        match name {
            "m_vecOrigin" => self.precision[0..3].fill(increment),
            "m_vecVelocity" => self.precision[3..6].fill(increment),
            "m_vecOrigin[0]" => self.precision[0] = increment,
            "m_vecOrigin[1]" => self.precision[1] = increment,
            "m_vecOrigin[2]" => self.precision[2] = increment,
            "m_vecVelocity[0]" => self.precision[3] = increment,
            "m_vecVelocity[1]" => self.precision[4] = increment,
            "m_vecVelocity[2]" => self.precision[5] = increment,
            "m_vecViewOffset[2]" => self.precision[6] = increment,
            _ => {}
        }
        let x = v.vec.x;
        let i = v.integer;
        match name {
            "m_vecMins" => self.hull_min = v.vec,
            "m_vecMaxs" => self.hull_max = v.vec,
            "m_vecOrigin" => self.origin = v.vec,
            "m_vecOrigin[0]" => self.origin.x = x,
            "m_vecOrigin[1]" => self.origin.y = x,
            "m_vecOrigin[2]" => self.origin.z = x,
            "m_vecVelocity" => self.velocity = v.vec,
            "m_vecVelocity[0]" => self.velocity.x = x,
            "m_vecVelocity[1]" => self.velocity.y = x,
            "m_vecVelocity[2]" => self.velocity.z = x,
            "m_vecBaseVelocity" => self.base_velocity = v.vec,
            "m_vecViewOffset[2]" => self.eye_height = x,
            "m_nTickBase" => self.tick_base = i,
            "m_fFlags" => self.flags = i,
            "m_bDucked" => self.ducked = i != 0,
            "m_bDucking" => self.ducking = i != 0,
            "m_flDucktime" => self.duck_ms = x,
            "m_flGravity" => self.gravity = x,
            "m_flMaxspeed" => self.max_speed = x,
            "m_hActiveWeapon" => self.active_weapon = i,
            "m_flStamina" => self.stamina = x,
            "movetype" => self.move_type = i,
            "m_nWaterLevel" => self.water_level = i as u8,
            "m_hGroundEntity" => self.ground = i,
            "m_flVelocityModifier" => self.velocity_modifier = x,
            "m_lifeState" => self.life_state = i,
            _ => {}
        }
    }
}
