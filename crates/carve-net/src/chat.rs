//! Typed display metadata travels with the exact notice being acknowledged.
//! Clients can request a subset of streams. These bits convey no authority.
use super::{
    Name, SessionId, Text,
    codec::{Buffer, Reader},
};
use anyhow::{Result, ensure};
use std::sync::Arc;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use unicode_security::{MixedScript, skeleton};

pub const SYSTEM: u8 = 0;
pub const WORLD: u8 = 1;
pub const HUB: u8 = 2;
// Channel 3 is permanently reserved.
pub const DIRECT: u8 = 4;
pub const STAFF: u8 = 5;
pub const RECORDS: u8 = 6;
pub const EVENTS: u8 = 7;
pub const FIRST_PLUGIN: u8 = 16;
pub const CORE: [(u8, &str); 7] = [
    (SYSTEM, "system"),
    (WORLD, "world"),
    (HUB, "hub"),
    (DIRECT, "direct"),
    (STAFF, "staff"),
    (RECORDS, "records"),
    (EVENTS, "events"),
];

pub const fn bit(channel: u8) -> u64 {
    if channel < 64 { 1u64 << channel } else { 0 }
}
pub const fn mandatory(mask: u64) -> u64 {
    (mask | bit(SYSTEM)) & !bit(3)
}
pub fn subscription(mask: u64) -> Arc<[u8]> {
    mandatory(mask).to_le_bytes().into()
}
pub fn read_subscription(bytes: &[u8]) -> Option<u64> {
    Some(mandatory(u64::from_le_bytes(bytes.try_into().ok()?)))
}

#[derive(Default, Clone, Debug, Eq, PartialEq)]
pub struct Channels {
    plugins: Vec<Name>,
}
impl Channels {
    pub fn all(&self) -> impl Iterator<Item = (u8, &str)> {
        CORE.into_iter().chain(
            self.plugins
                .iter()
                .enumerate()
                .map(|(i, s)| (FIRST_PLUGIN + i as u8, s.as_str())),
        )
    }
    pub fn resolve(&self, name: &str) -> Option<u8> {
        self.all().find(|(_, s)| *s == name).map(|p| p.0)
    }
    pub fn name(&self, id: u8) -> Option<&str> {
        CORE.iter()
            .find_map(|&(tag, name)| (tag == id).then_some(name))
            .or_else(|| {
                self.plugins
                    .get(usize::from(id.checked_sub(FIRST_PLUGIN)?))
                    .map(Name::as_str)
            })
    }
    pub fn lease(&mut self, name: &str) -> Result<u8> {
        ensure!(
            valid_channel(name) && name != "ssj" && !CORE.iter().any(|&(_, n)| n == name),
            "unavailable channel name"
        );
        if let Some(id) = self.resolve(name) {
            return Ok(id);
        }
        ensure!(self.plugins.len() < 48, "plugin channels full");
        let id = self.plugins.len() as u8 + FIRST_PLUGIN;
        self.plugins
            .push(Name::from(name).map_err(|_| anyhow::anyhow!("channel name too long"))?);
        Ok(id)
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<4096>::default();
        b.u8(self.plugins.len() as u8)?;
        for name in &self.plugins {
            b.string(name)?;
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let mut out = Self::default();
        let n = r.u8()?;
        if n > 48 {
            return None;
        }
        for i in 0..n {
            let name: Name = r.string()?;
            if out.lease(&name).ok()? != FIRST_PLUGIN + i {
                return None;
            }
        }
        r.0.is_empty().then_some(out)
    }
    pub fn plugin_count(&self) -> usize {
        self.plugins.len()
    }
}

pub fn valid_channel(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}
fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{ad}'|'\u{34f}'|'\u{61c}'|'\u{115f}'..='\u{1160}'|'\u{17b4}'..='\u{17b5}'|'\u{180b}'..='\u{180f}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{2800}'|'\u{3164}'|'\u{fe00}'..='\u{fe0f}'|'\u{feff}'|'\u{ffa0}'|'\u{fff0}'..='\u{fffb}'|'\u{1bca0}'..='\u{1bca3}'|'\u{e0000}'..='\u{e0fff}')
}
pub fn clean(s: &str) -> bool {
    if s.trim().is_empty() {
        return false;
    }
    let mut marks = 0;
    for c in s.chars() {
        if invisible(c) {
            return false;
        }
        if is_combining_mark(c) {
            marks += 1;
            if marks > 2 {
                return false;
            }
        } else {
            marks = 0
        }
    }
    !s.starts_with(is_combining_mark)
}
/// Use the same key for local and authenticated display-name collisions.
/// Never silently rewrite the name bound to a certificate.
pub fn name_key(name: &str) -> Result<String> {
    ensure!(
        name.len() <= 48 && name.trim() == name && clean(name) && !name.contains('›'),
        "invalid or invisible name"
    );
    let folded = name.nfkc().flat_map(char::to_lowercase).collect::<String>();
    ensure!(
        folded.split_whitespace().all(MixedScript::is_single_script),
        "mixed-script lookalike in name"
    );
    let key = skeleton(&folded)
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>();
    ensure!(!key.is_empty() && key.len() <= 384, "invalid display name");
    Ok(key)
}

/// Trusted notices have no author. The author byte end and separator
/// delimit player text without interpreting markup inside either field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub channel: u8,
    pub author: SessionId,
    pub name_len: u8,
}
pub const SEPARATOR: &str = "  ›  ";
impl Span {
    pub const fn new(channel: u8, author: SessionId, name_len: u8) -> Self {
        Self {
            channel,
            author,
            name_len,
        }
    }
    pub fn parts(self, s: &str) -> Option<(&str, &str)> {
        if self.author.0 == 0 {
            return None;
        }
        let (name, body) = s.split_at_checked(self.name_len as usize)?;
        Some((name, body.strip_prefix(SEPARATOR)?))
    }
    pub(super) fn valid(self, s: &str) -> bool {
        if self.author.0 == 0 {
            return self.name_len == 0
                && matches!(self.channel, SYSTEM | RECORDS | EVENTS | 16..=63);
        }
        matches!(self.channel, WORLD | HUB | DIRECT | STAFF | 16..=63)
            && self
                .parts(s)
                .is_some_and(|(name, body)| name.len() <= 48 && clean(name) && clean(body))
    }
    pub(super) fn write<const N: usize>(self, b: &mut Buffer<N>, line: &Text) -> Option<()> {
        if !self.valid(line) {
            return None;
        }
        b.u8(self.channel)?;
        if self.channel != SYSTEM {
            b.u32(self.author.0)?;
            b.u8(self.name_len)?
        }
        Some(())
    }
    pub(super) fn read(r: &mut Reader<'_>, line: &Text) -> Option<Self> {
        let channel = r.u8()?;
        let span = if channel == SYSTEM {
            Self::default()
        } else {
            Self {
                channel,
                author: SessionId(r.u32()?),
                name_len: r.u8()?,
            }
        };
        span.valid(line).then_some(span)
    }
}
/// Catch ordinary URLs and join links, including full-width variants.
/// A race split such as 12.443 is not a hostname.
pub fn link(text: &str) -> bool {
    let t = text
        .nfkc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .replace(['。', '｡'], ".");
    [
        "http:",
        "https:",
        "www.",
        "://",
        "discord.gg/",
        "mailto:",
        "carve:",
    ]
    .iter()
    .any(|s| t.contains(s))
        || t.split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-'))
            .any(|part| {
                let host = part.trim_matches('.');
                host.parse::<std::net::Ipv4Addr>().is_ok()
                    || host.rsplit_once('.').is_some_and(|(label, tld)| {
                        !label.is_empty()
                            && (2..=63).contains(&tld.len())
                            && tld.chars().all(char::is_alphabetic)
                    })
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_leases_have_stable_names_and_no_privileges() -> Result<()> {
        assert!(Channels::default().lease("ssj").is_err());
        let mut c = Channels::default();
        for n in 16..=63 {
            let name = format!("stream{n}");
            assert_eq!(c.lease(&name)?, n);
            assert_eq!(c.lease(&name)?, n)
        }
        assert!(c.lease("system").is_err() && c.lease("event49").is_err());
        assert_eq!(Channels::decode(&c.encode().unwrap()), Some(c));
        assert_eq!(read_subscription(&[0; 8]), Some(1));
        assert_eq!(
            read_subscription(&subscription(1 << 63)),
            Some((1 << 63) | 1)
        );
        assert!(read_subscription(&[0; 9]).is_none());
        Ok(())
    }
    #[test]
    fn unicode_names_and_typed_boundaries() -> Result<()> {
        assert_eq!(name_key("Rose")?, name_key("Ｒｏｓｅ")?);
        assert_eq!(name_key("coco")?, name_key("сосо")?);
        assert!(name_key("Добрый День").is_ok());
        assert_eq!(name_key("René")?, name_key("Rene\u{301}")?);
        for bad in [
            "\u{202e}admin",
            "a\u{200b}b",
            "bоb",
            "z\u{301}\u{301}\u{301}",
            "a›b",
            "\u{2066}test",
        ] {
            assert!(name_key(bad).is_err(), "{bad:?}")
        }
        let text = Text::from("a  ›  [SYSTEM] pretend").unwrap();
        let ok = Span {
            author: SessionId(9),
            name_len: 1,
            channel: WORLD,
        };
        assert_eq!(ok.parts(&text), Some(("a", "[SYSTEM] pretend")));
        assert!(
            !Span {
                channel: SYSTEM,
                ..ok
            }
            .valid(&text)
        );
        assert!(!Span { name_len: 29, ..ok }.valid(&text));
        Ok(())
    }
}
