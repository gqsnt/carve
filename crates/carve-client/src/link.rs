//! An OS invitation decodes to one typed action. No shell, console,
//! path, query parameter, redirect or percent decoding is involved.
use anyhow::{Context, Result, bail, ensure};
use arrayvec::ArrayString;
use carve_net::{SessionId, world::Navigate};
use std::{
    fmt,
    net::{SocketAddr, ToSocketAddrs},
};

/// Only explicit host:port forms. No URL parser, search-domain shorthand,
/// legacy numeric IP spellings, implicit ports, userinfo or IDN conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Ip(SocketAddr),
    Dns(ArrayString<120>, u16),
}
impl Endpoint {
    pub fn parse(value: &str) -> Result<Self> {
        if let Ok(ip) = crate::interface::address(value) {
            return Ok(Self::Ip(ip));
        }
        let (host, port) = value.rsplit_once(':').context("missing server port")?;
        ensure!(
            (host.contains('.') || host.eq_ignore_ascii_case("localhost"))
                && host.split('.').all(|label| (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                && host
                    .rsplit('.')
                    .next()
                    .is_some_and(|t| t.bytes().all(|c| c.is_ascii_alphabetic()) && t.len() >= 2),
            "invalid server hostname"
        );
        ensure!(port.bytes().all(|b| b.is_ascii_digit()), "invalid port");
        let port = port.parse()?;
        ensure!(port != 0, "invalid port");
        Ok(Self::Dns(
            ArrayString::from(host).map_err(|_| anyhow::anyhow!("hostname too long"))?,
            port,
        ))
    }
    pub fn literal(&self) -> Option<SocketAddr> {
        if let &Self::Ip(addr) = self {
            Some(addr)
        } else {
            None
        }
    }
    /// Blocking DNS. Only call on a discovery or connection worker.
    pub fn resolve(&self) -> Result<SocketAddr> {
        let Self::Dns(host, port) = self else {
            return self.literal().context("missing address");
        };
        let mut valid = (host.as_str(), *port)
            .to_socket_addrs()?
            .filter(|&address| {
                crate::config::Endpoint {
                    address,
                    name: String::new(),
                }
                .validate()
                .is_ok()
            });
        let first = valid.next().context("no usable server address")?;
        Ok(if first.is_ipv4() {
            first
        } else {
            valid.find(SocketAddr::is_ipv4).unwrap_or(first)
        })
    }
}
impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ip(addr) => addr.fmt(f),
            Self::Dns(name, port) => write!(f, "{name}:{port}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Connect,
    Hub,
    Watch(SessionId),
    Record { id: i64, tick: Option<u32> },
    World(u32),
    Channel(u16),
}
/// Short-lived selectors understood by the serving session. Only the Hub
/// can translate these into a durable record id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
    Finish(u64),
    Row { generation: u32, index: u8 },
    Watch { epoch: u32, tick: u32 },
}

impl fmt::Display for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Finish(serial) => write!(f, "finish {serial}"),
            Self::Row { generation, index } => write!(f, "{generation} {index}"),
            Self::Watch { epoch, .. } => write!(f, "watch {epoch}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub address: Endpoint,
    pub route: Route,
}
impl Link {
    pub const MAX_LEN: usize = 320;
    pub fn parse(raw: &str) -> Result<Self> {
        ensure!(
            raw.len() <= Self::MAX_LEN
                && raw.is_ascii()
                && !raw
                    .bytes()
                    .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
                && !raw.contains(['%', ';', '?', '#', '@', '\\']),
            "invalid invitation"
        );
        let mut parts = raw
            .strip_prefix("carve://v1/")
            .context("unsupported Carve link")?
            .split('/');
        let kind = parts.next().context("missing link action")?;
        let address = Endpoint::parse(parts.next().context("missing server")?)?;
        let mut number = || -> Result<i64> {
            let v = parts.next().context("missing session")?;
            ensure!(v.bytes().all(|n| n.is_ascii_digit()), "invalid session");
            let id = v.parse()?;
            ensure!(id != 0, "invalid session");
            Ok(id)
        };
        let route = match kind {
            "connect" => Route::Connect,
            "hub" => Route::Hub,
            "channel" => Route::Channel(number()?.try_into()?),
            "world" => Route::World(number()?.try_into()?),
            "watch" => Route::Watch(SessionId(number()?.try_into()?)),
            "record" => Route::Record {
                id: number()?,
                tick: parts
                    .next()
                    .map(|value| -> Result<u32> {
                        ensure!(
                            value.bytes().all(|n| n.is_ascii_digit()),
                            "invalid replay tick"
                        );
                        Ok(value.parse()?)
                    })
                    .transpose()?,
            },
            _ => bail!("unknown link action"),
        };
        ensure!(parts.next().is_none(), "unexpected link suffix");
        Ok(Self { address, route })
    }
    pub fn navigation(self) -> Option<Navigate> {
        match self.route {
            Route::Channel(id) => Some(Navigate::Channel(id)),
            Route::World(epoch) => Some(Navigate::World(epoch)),
            Route::Watch(s) => Some(Navigate::Watch(s)),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self.route {
            Route::Channel(_) => "Visit a channel",
            Route::World(_) => "Visit a world",
            Route::Watch(_) => "Watch a runner",
            Route::Record { .. } => "Watch a recorded run",
            Route::Hub => "Visit a Hub",
            Route::Connect => "Connect to a server",
        }
    }
}
impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use Route::*;
        let route = match self.route {
            Connect => "connect",
            Hub => "hub",
            Watch(_) => "watch",
            Record { .. } => "record",
            World(_) => "world",
            Channel(_) => "channel",
        };
        write!(f, "carve://v1/{route}/{}", self.address)?;
        match self.route {
            Watch(s) => write!(f, "/{s}")?,
            Record { id, tick } => {
                write!(f, "/{id}")?;
                if let Some(tick) = tick {
                    write!(f, "/{tick}")?;
                }
            }
            World(epoch) => write!(f, "/{epoch}")?,
            Channel(id) => write!(f, "/{id}")?,
            _ => (),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_roundtrip_and_parser_fuzz() -> Result<()> {
        let url = String::from("carve://v1/channel/hub.example:443/123");
        let link = Link::parse(&url)?;
        assert_eq!(link.to_string(), url);
        assert!(link.address.literal().is_none());
        assert_eq!(link.navigation(), Some(Navigate::Channel(123)));
        let mut state = 12345u32;
        for i in 0..8192 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut s = url.clone();
            let at = state as usize % s.len();
            match i % 4 {
                0 => s.truncate(at),
                1 => s.insert(at, (state >> 24) as u8 as char),
                2 => s.replace_range(at..=at, &format!("{state:x}")),
                _ => s.push_str("/quit"),
            }
            if let Ok(l) = Link::parse(&s) {
                assert_eq!(Link::parse(&l.to_string())?, l)
            }
        }
        Ok(())
    }
    #[test]
    fn typed_urls_only() -> Result<()> {
        for action in [
            "connect/127.0.0.1:42",
            "hub/[::1]:42",
            "watch/[::1]:42/101",
            "world/[::1]:42/4294967295",
            "channel/club.example:4000/65535",
            "watch/hub-1.carve.example:27025/4294967295",
            "record/club.example:4000/2147483648",
            "record/127.0.0.1:42/1/0",
            "record/[::1]:42/9223372036854775807/4294967295",
        ] {
            let url = format!("carve://v1/{action}");
            assert_eq!(Link::parse(&url)?.to_string(), url);
        }
        for action in [
            "",
            "console/quit",
            "join/127.0.0.1:42/100",
            "record/club.example:4000/9223372036854775808",
            "record/club.example:4000/1/4294967296",
            "record/club.example:4000/1/-1",
            "record/club.example:4000/1/+1",
            "record/club.example:4000/1/",
            "record/club.example:4000/1/10/20",
            "record/club.example:4000/1?tick=5",
            "record/club.example:4000/+1",
            "report/[::1]:65535/9223372036854775807",
            "world/[::1]:42/4294967296",
            "channel/club.example:4000/65536",
            "channel/club.example:4000/0",
            "connect/host",
            "connect/host:80",
            "connect/bad-.example:80",
            "record/x..y.com:77/1",
            "invite/hub.example:123/abc",
            "report/hub.example:123/9223372036854775808",
            "connect/127.1:42",
            "connect/0xffffff.0x01:123",
            "hub/127.0.0.1:2/",
            "report/host.example:80/-1",
            "watch/host.example:123/4294967296",
            "join/-my.host:80/0",
            "record/user@a.example:12/1",
            "invite/host.example:443/123?exec=quit",
            "hub/host.example:+80",
            "hub/host.example:0",
            "hub/host.example:65536",
            "record/x.example:123/0",
            "connect/127.0.0.1:0",
            "join/127.0.0.1:2/0",
            "watch/127.0.0.1:3/+1",
            "connect/127.0.0.1:3?quit",
            "watch/127.0.0.1:4/1;quit",
            "join/127.0.0.1:1/1%0a",
            "hub/127.0.0.1:2/exec",
            "hub/127.0.0.1:2\n",
        ] {
            assert!(Link::parse(&format!("carve://v1/{action}")).is_err());
        }
        assert!(Link::parse("carve://v2/connect/127.0.0.1:1").is_err());
        Ok(())
    }
}
