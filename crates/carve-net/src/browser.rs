//! Direct, user-selected endpoints only. No master list, account, or background
//! service. Both forms use the same request and verify its source and nonce.
use super::{MAX_PACKET, PacketKind, ServerInfo, decode, encode};
use anyhow::{Context, Result, bail, ensure};
use std::{
    hash::{BuildHasher, RandomState},
    io::{self, ErrorKind},
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

const EXPIRY: Duration = Duration::from_secs(3);
const MAX_PENDING: usize = 160;

#[derive(Clone, Copy, Debug)]
pub struct Reply {
    pub address: SocketAddr,
    pub info: ServerInfo,
    pub ping: Duration,
}

struct Pending {
    address: SocketAddr,
    nonce: u64,
    sent: Instant,
}
impl Pending {
    fn send(socket: &UdpSocket, address: SocketAddr) -> Result<Self> {
        ensure!(
            address.port() > 0
                && !address.ip().is_unspecified()
                && !address.ip().is_multicast()
                && !matches!(address.ip(),std::net::IpAddr::V4(v) if v.is_broadcast()),
            "expected one server IP and port"
        );
        let nonce = RandomState::new()
            .hash_one((address, socket.local_addr()?, Instant::now()))
            .max(1);
        let request = encode::query(nonce).context("invalid query")?;
        let sent = Instant::now();
        socket.send_to(&request, address)?;
        Ok(Self {
            address,
            nonce,
            sent,
        })
    }
    fn reply(&self, bytes: &[u8], address: SocketAddr) -> Option<Reply> {
        let ping = self.sent.elapsed();
        if self.address != address || ping > EXPIRY {
            return None;
        }
        let p = decode(bytes)?;
        if p.kind != PacketKind::Info || p.token != self.nonce {
            return None;
        }
        Some(Reply {
            address,
            info: p.info()?,
            ping,
        })
    }
}
fn bind(ipv4: bool) -> io::Result<UdpSocket> {
    UdpSocket::bind(if ipv4 { "0.0.0.0:0" } else { "[::]:0" })
}

#[derive(Default)]
pub struct Browser {
    sockets: [Option<UdpSocket>; 2],
    pending: Vec<Pending>,
}
impl Browser {
    /// Refresh one row. Replaces an older unanswered ping to the same server.
    pub fn ping(&mut self, address: SocketAddr) -> Result<()> {
        self.pending
            .retain(|p| p.address != address && p.sent.elapsed() < EXPIRY);
        ensure!(
            self.pending.len() < MAX_PENDING,
            "too many requests in progress"
        );
        let socket = &mut self.sockets[usize::from(address.is_ipv6())];
        if socket.is_none() {
            let sock = bind(address.is_ipv4())?;
            sock.set_nonblocking(true)?;
            *socket = Some(sock);
        }
        let p = Pending::send(socket.as_ref().context("missing socket")?, address)?;
        self.pending.push(p);
        Ok(())
    }
    pub fn poll(&mut self, mut receive: impl FnMut(Reply)) -> io::Result<()> {
        let mut bytes = [0; MAX_PACKET + 1];
        for socket in self.sockets.iter().flatten() {
            for _ in 0..MAX_PENDING {
                let (n, from) = match socket.recv_from(&mut bytes) {
                    Ok(v) => v,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::Interrupted
                                | ErrorKind::ConnectionReset
                                | ErrorKind::ConnectionRefused
                        ) =>
                    {
                        continue;
                    }
                    #[cfg(windows)]
                    Err(e) if e.raw_os_error() == Some(10040) => continue,
                    Err(e) => return Err(e),
                };
                if let Some(i) = self.pending.iter().position(|p| p.address == from)
                    && let Some(reply) = self.pending[i].reply(&bytes[..n], from)
                {
                    self.pending.swap_remove(i);
                    receive(reply);
                }
            }
        }
        self.pending.retain(|p| p.sent.elapsed() < EXPIRY);
        Ok(())
    }
}

/// Blocking lookup for a loading worker. Retransmit while waiting for an
/// answer, with a new nonce so a delayed reply cannot bias the ping.
pub fn query(address: SocketAddr, timeout: Duration) -> Result<Reply> {
    let socket = bind(address.is_ipv4())?;
    let start = Instant::now();
    let mut bytes = [0; MAX_PACKET + 1];
    let mut pending = Vec::new();
    let mut retry = Duration::ZERO;
    while start.elapsed() < timeout {
        let elapsed = start.elapsed();
        if elapsed >= retry {
            pending.retain(|p: &Pending| p.sent.elapsed() < EXPIRY);
            pending.push(Pending::send(&socket, address)?);
            retry = elapsed + Duration::from_millis(300);
        }
        let wait = retry
            .min(timeout)
            .saturating_sub(elapsed)
            .max(Duration::from_millis(1));
        socket.set_read_timeout(Some(wait))?;
        match socket.recv_from(&mut bytes) {
            Ok((n, from)) => {
                if let Some(reply) = pending.iter().find_map(|p| p.reply(&bytes[..n], from)) {
                    return Ok(reply);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(10040) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("No response from {address}")
}
