//! Direct, user-selected endpoints only. No master list, account, or background
//! service. Both forms use the same request and verify its source and nonce.
use super::{MAX_PACKET, MIN_SUPPORTED, PacketKind, ServerInfo, VERSION, decode, encode};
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

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender},
};

/// A query wave has at most one short-lived receiver per address family.
/// Timestamp on the receiving worker so a slow render or a sleeping window
/// cannot be mistaken for network latency. No threads when the page is idle.
#[derive(Default)]
pub struct Browser {
    replies: Option<Receiver<Result<Reply>>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Browser {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Browser {
    pub fn refresh(&mut self, addresses: impl IntoIterator<Item = SocketAddr>) -> Result<()> {
        let mut entries: Vec<_> = addresses.into_iter().take(MAX_PENDING + 1).collect();
        ensure!(
            entries.len() <= MAX_PENDING,
            "too many requests in progress"
        );
        entries.sort_unstable();
        entries.dedup();
        let (tx, rx) = mpsc::channel();
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.replies = Some(rx);
        for ipv4 in [true, false] {
            let peers: Vec<_> = entries
                .iter()
                .copied()
                .filter(|a| a.is_ipv4() == ipv4)
                .collect();
            if peers.is_empty() {
                continue;
            }
            let tx = tx.clone();
            let cancel = self.cancel.clone();
            std::thread::Builder::new()
                .name("carve-ping".into())
                .spawn(move || {
                    if let Err(e) = receive(ipv4, peers, &cancel, &tx) {
                        let _ = tx.send(Err(e));
                    }
                })?;
        }
        Ok(())
    }

    pub fn poll(&mut self, mut callback: impl FnMut(Reply)) -> Result<()> {
        if let Some(rx) = &self.replies {
            for event in rx.try_iter() {
                callback(event?);
            }
        }
        Ok(())
    }
}

fn receive(
    ipv4: bool,
    peers: Vec<SocketAddr>,
    cancel: &AtomicBool,
    tx: &Sender<Result<Reply>>,
) -> Result<()> {
    let socket = bind(ipv4)?;
    socket.set_read_timeout(Some(Duration::from_millis(50)))?;
    let mut pending = Vec::with_capacity(peers.len());
    for address in peers {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        if let Ok(p) = Pending::send(&socket, address) {
            pending.push(p);
        }
    }
    let start = Instant::now();
    let mut bytes = [0; MAX_PACKET + 1];
    let mut retry = true;
    while !pending.is_empty()
        && start.elapsed() < Duration::from_millis(1550)
        && !cancel.load(Ordering::Relaxed)
    {
        if retry && start.elapsed() >= Duration::from_millis(600) {
            retry = false;
            for p in &mut pending {
                if let Ok(fresh) = Pending::send(&socket, p.address) {
                    *p = fresh;
                }
            }
        }
        let (n, from) = match socket.recv_from(&mut bytes) {
            Ok(v) => v,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::Interrupted
                        | ErrorKind::WouldBlock
                        | ErrorKind::TimedOut
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionRefused
                ) =>
            {
                continue;
            }
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(10040) => continue,
            Err(e) => return Err(e.into()),
        };
        if let Some(i) = pending.iter().position(|p| p.address == from)
            && let Some(reply) = pending[i].reply(&bytes[..n], from)
        {
            pending.swap_remove(i);
            if tx.send(Ok(reply)).is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// Blocking lookup for a loading worker. Retransmit while waiting for an
/// answer, with a new nonce so a delayed reply cannot bias the ping.
pub fn query(address: SocketAddr, timeout: Duration) -> Result<Reply> {
    query_while(address, timeout, || true)
}
pub fn query_while(
    address: SocketAddr,
    timeout: Duration,
    running: impl Fn() -> bool,
) -> Result<Reply> {
    let socket = bind(address.is_ipv4())?;
    let start = Instant::now();
    let mut bytes = [0; MAX_PACKET + 1];
    let mut pending = Vec::new();
    let mut retry = Duration::ZERO;
    while start.elapsed() < timeout {
        ensure!(running(), "Query cancelled");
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
                if from == address
                    && let Some(p) = decode(&bytes[..n])
                    && pending.iter().any(|q| q.nonce == p.token)
                {
                    if let Some(reason) = p.rejection() {
                        return Err(crate::NetError::from(reason).into());
                    }
                    if p.kind == PacketKind::Info
                        && !p
                            .payload
                            .first()
                            .is_some_and(|v| (MIN_SUPPORTED..=VERSION).contains(v))
                    {
                        bail!("Upgrade Carve • different server protocol")
                    }
                }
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
    Err(crate::NetError::TimedOut).with_context(|| format!("No response from {address}"))
}
