//! An OS invitation decodes to one typed action. No shell, console,
//! path, query parameter, redirect or percent decoding is involved.
use anyhow::{Context, Result, bail, ensure};
use carve_net::{SessionId, world::Navigate};
use std::net::SocketAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Connect,
    Hub,
    Join(SessionId),
    Watch(SessionId),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub address: SocketAddr,
    pub route: Route,
}
impl Link {
    pub fn parse(raw: &str) -> Result<Self> {
        ensure!(
            raw.len() <= 160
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
        let address = crate::interface::address(parts.next().context("missing server")?)?;
        let mut session = || -> Result<SessionId> {
            let v = parts.next().context("missing session")?;
            ensure!(v.bytes().all(|n| n.is_ascii_digit()), "invalid session");
            let id = v.parse()?;
            ensure!(id != 0, "invalid session");
            Ok(SessionId(id))
        };
        let route = match kind {
            "connect" => Route::Connect,
            "hub" => Route::Hub,
            "join" => Route::Join(session()?),
            "watch" => Route::Watch(session()?),
            _ => bail!("unknown link action"),
        };
        ensure!(parts.next().is_none(), "unexpected link suffix");
        Ok(Self { address, route })
    }
    pub fn navigation(self) -> Option<Navigate> {
        match self.route {
            Route::Join(s) => Some(Navigate::Join(s)),
            Route::Watch(s) => Some(Navigate::Watch(s)),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self.route {
            Route::Join(_) => "Join a runner",
            Route::Watch(_) => "Watch a runner",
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
            Join(_) => "join",
            Watch(_) => "watch",
        };
        write!(f, "carve://v1/{route}/{}", self.address)?;
        if let Join(s) | Watch(s) = self.route {
            write!(f, "/{s}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_urls_only() -> Result<()> {
        for action in [
            "connect/127.0.0.1:42",
            "hub/[::1]:42",
            "join/127.0.0.1:42/100",
            "watch/[::1]:42/101",
        ] {
            let url = format!("carve://v1/{action}");
            assert_eq!(Link::parse(&url)?.to_string(), url);
        }
        for action in [
            "",
            "console/quit",
            "connect/host",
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
