use anyhow::{Context, Result, ensure};
use glam::Vec3;
use std::ops::Range;

/// The entity lump remains one allocation. Pairs reference UTF-8 boundaries in
/// this buffer so duplicate outputs can be iterated in Hammer file order.
#[derive(Default, Debug)]
pub struct Entities {
    text: String,
    objects: Vec<Range<u32>>,
    fields: Vec<(Span, Span)>,
}

#[derive(Clone, Copy, Debug)]
struct Span(u32, u32);

#[derive(Clone, Copy, Debug)]
pub struct Entity<'a> {
    pub id: u32,
    text: &'a str,
    fields: &'a [(Span, Span)],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Output<'a> {
    pub target: &'a str,
    pub input: &'a str,
    pub parameter: &'a str,
    pub delay: f32,
    pub fires: i32,
}

impl<'a> Output<'a> {
    pub fn parse(raw: &'a str) -> Option<Self> {
        let sep = if raw.contains('\x1b') { '\x1b' } else { ',' };
        let (target, tail) = raw.split_once(sep)?;
        let (input, tail) = tail.split_once(sep)?;
        let (tail, fires) = tail.rsplit_once(sep)?;
        // Some exporters wrap the complete escaped output in an empty
        // comma-format output. Only accept that exact redundant suffix.
        let fires = if sep == '\x1b' {
            fires.strip_suffix(",,,0,-1").unwrap_or(fires)
        } else {
            fires
        };
        let (parameter, delay) = tail.rsplit_once(sep)?;
        let delay: f32 = delay.trim().parse().ok()?;
        if !delay.is_finite() || !(0.0..=86400.0).contains(&delay) {
            return None;
        }
        Some(Self {
            target: target.trim(),
            input: input.trim(),
            parameter: parameter.trim(),
            delay,
            fires: fires.trim().parse().ok()?,
        })
    }
}

impl Entities {
    pub(crate) fn heap_bytes(&self) -> usize {
        self.text.capacity()
            + self.objects.capacity() * size_of::<Range<u32>>()
            + self.fields.capacity() * size_of::<(Span, Span)>()
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        self.text.as_bytes()
    }
    pub fn parse(mut raw: Vec<u8>) -> Result<Self> {
        ensure!(raw.len() <= 16 * 1024 * 1024, "entity text too long");
        if let Some(end) = raw.iter().position(|&b| b == 0) {
            raw.truncate(end);
        }
        let text = String::from_utf8(raw)
            .unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned());
        let mut data = Self {
            text,
            ..Self::default()
        };
        let mut p = Parser {
            bytes: data.text.as_bytes(),
            pos: 0,
        };
        while let Some(c) = p.peek() {
            ensure!(
                data.objects.len() < 65_536 && c == b'{',
                "expected entity at byte {}",
                p.pos
            );
            p.pos += 1;
            let first = data.fields.len() as u32;
            while p.peek() != Some(b'}') {
                ensure!(data.fields.len() < 1_000_000, "too many entity keys");
                data.fields.push((p.quoted()?, p.quoted()?));
            }
            p.pos += 1;
            data.objects.push(first..data.fields.len() as u32);
        }
        Ok(data)
    }

    pub fn len(&self) -> usize {
        self.objects.len()
    }
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    pub fn get(&self, id: u32) -> Option<Entity<'_>> {
        self.objects
            .get(id as usize)
            .map(|indices| self.entity(id, indices))
    }

    fn entity(&self, id: u32, indices: &Range<u32>) -> Entity<'_> {
        Entity {
            id,
            text: &self.text,
            fields: &self.fields[indices.start as usize..indices.end as usize],
        }
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Entity<'_>> {
        self.objects
            .iter()
            .enumerate()
            .map(|(i, r)| self.entity(i as u32, r))
    }
}

impl<'a> Entity<'a> {
    pub fn pairs(self) -> impl ExactSizeIterator<Item = (&'a str, &'a str)> {
        let slice = move |s: Span| &self.text[s.0 as usize..s.1 as usize];
        self.fields.iter().map(move |&(k, v)| (slice(k), slice(v)))
    }
    pub fn get(self, key: &str) -> Option<&'a str> {
        self.pairs()
            .find_map(|(k, v)| k.eq_ignore_ascii_case(key).then_some(v))
    }
    pub fn string(self, key: &str) -> &'a str {
        self.get(key).unwrap_or_default()
    }
    pub fn class(self) -> &'a str {
        self.string("classname")
    }
    pub fn model(self) -> Option<usize> {
        self.string("model").strip_prefix('*')?.parse().ok()
    }
    pub fn origin(self) -> Vec3 {
        self.vector("origin").unwrap_or_default()
    }
    pub fn angles(self) -> Vec3 {
        self.vector("angles")
            .unwrap_or_else(|| Vec3::new(0.0, self.number("angle", 0.0), 0.0))
    }
    pub fn vector(self, key: &str) -> Option<Vec3> {
        parse_vector(self.get(key)?)
    }
    pub fn int(self, key: &str, default: i32) -> i32 {
        self.string(key).trim().parse().unwrap_or(default)
    }
    pub fn number(self, key: &str, default: f32) -> f32 {
        self.string(key)
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|x| x.is_finite())
            .unwrap_or(default)
    }
    pub fn flags(self) -> u32 {
        self.int("spawnflags", 0) as u32
    }
    pub fn disabled(self) -> bool {
        self.int("StartDisabled", 0) != 0
    }
}

pub fn parse_vector(raw: &str) -> Option<Vec3> {
    let mut parts = raw.split_ascii_whitespace();
    let mut next = || parts.next()?.parse().ok();
    let v = Vec3::new(next()?, next()?, next()?);
    (v.is_finite() && v.abs().max_element() < 1.0e7).then_some(v)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<u8> {
        while let Some(&c) = self.bytes.get(self.pos) {
            if c.is_ascii_whitespace() {
                self.pos += 1;
            } else if self.bytes[self.pos..].starts_with(b"//") {
                self.pos += self.bytes[self.pos..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .unwrap_or(self.bytes.len() - self.pos);
            } else {
                return Some(c);
            }
        }
        None
    }
    fn quoted(&mut self) -> Result<Span> {
        ensure!(
            self.peek() == Some(b'"'),
            "expected quoted field at byte {}",
            self.pos
        );
        self.pos += 1;
        let start = self.pos;
        loop {
            let at = self.bytes[self.pos..]
                .iter()
                .position(|&b| b == b'"')
                .context("unterminated entity string")?;
            self.pos += at + 1;
            if at == 0 || self.bytes[self.pos - 2] != b'\\' {
                break;
            }
        }
        Ok(Span(start as u32, (self.pos - 1) as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_output_order_and_both_delimiters() -> Result<()> {
        let raw = b"// map\n{ \"classname\" \"trigger_multiple\" \"OnTrigger\" \"!activator,AddOutput,targetname hop,0.09,-1\" \"OnTrigger\" \"!activator\x1bAddOutput\x1btargetname default\x1b0.10\x1b1\" }\0";
        let e = Entities::parse(raw.to_vec())?;
        let t = e.get(0).context("trigger")?;
        assert_eq!(t.string("ClassName"), "trigger_multiple");
        let o: Vec<_> = t.pairs().filter_map(|(_, v)| Output::parse(v)).collect();
        assert_eq!(o.len(), 2);
        assert_eq!(o[0].delay, 0.09);
        assert_eq!(o[1].parameter, "targetname default");
        assert_eq!(o[1].fires, 1);
        assert!(Output::parse("a,b,c,NaN,-1").is_none());
        Ok(())
    }

    #[test]
    fn rejects_missing_fields_and_non_finite_coordinates() {
        for s in ["{", "{ \"a\" }", "{ \"a\" \"b\"", "{ \"a\" \"b }"] {
            assert!(Entities::parse(s.as_bytes().to_vec()).is_err());
        }
        assert!(parse_vector("0 1 inf").is_none());
    }
}
