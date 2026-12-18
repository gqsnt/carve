use super::*;
use socket2::SockRef;
use std::{collections::HashMap, net::IpAddr};

/// Requested and observed sizes in bytes. Linux reports twice the request
/// (packet bookkeeping). A clamped endpoint can run but cannot qualify.
#[derive(Clone, Copy, Debug)]
pub struct Buffers {
    pub requested: usize,
    pub receive: usize,
    pub send: usize,
    pub configured: bool,
}
impl Buffers {
    pub(crate) fn configure(socket: &UdpSocket, capacity: usize) -> io::Result<Self> {
        // Eight KiB per player before kernel overhead. A full roster can
        // transmit input, selective ACKs and reliable fragments in one burst.
        let requested = capacity
            .clamp(32, carve_net::MAX_RUNNERS)
            .next_power_of_two()
            * 8192;
        Self::apply(socket, requested, requested)
    }
    fn apply(socket: &UdpSocket, requested: usize, applied: usize) -> io::Result<Self> {
        let sock = SockRef::from(socket);
        let receive_ok = sock.set_recv_buffer_size(applied).is_ok();
        let send_ok = sock.set_send_buffer_size(applied).is_ok();
        let sizes = Self {
            requested,
            receive: sock.recv_buffer_size()?,
            send: sock.send_buffer_size()?,
            configured: receive_ok && send_ok,
        };
        if !sizes.qualified() {
            eprintln!("UDP buffer clamp {sizes:?}  qualification INVALID");
        }
        Ok(sizes)
    }
    pub fn qualified(self) -> bool {
        let required = if cfg!(target_os = "linux") {
            self.requested.saturating_mul(2)
        } else {
            self.requested
        };
        self.configured && self.receive.min(self.send) >= required
    }
}

/// One unexpired exchange per endpoint. Lookups after the cookie do not
/// scan the invite list. Swap removal repairs exactly one index.
#[derive(Default)]
pub(crate) struct Pending {
    entries: Vec<Invite>,
    index: HashMap<SocketAddr, usize>,
    by_ip: HashMap<IpAddr, usize>,
    expires: Option<Instant>,
    cursor: usize,
}
impl Pending {
    pub(crate) fn lookup(&self, addr: SocketAddr, token: u64) -> Option<usize> {
        let i = *self.index.get(&addr)?;
        (self.entries.get(i)?.token == token).then_some(i)
    }
    pub(crate) fn count_for(&self, ip: IpAddr) -> usize {
        self.by_ip.get(&ip).copied().unwrap_or_default()
    }
    pub(crate) fn offered(&self, addr: SocketAddr, now: Instant) -> Option<&Invite> {
        self.entries
            .get(*self.index.get(&addr)?)
            .filter(|v| now.saturating_duration_since(v.issued) < CHALLENGE)
    }
    pub(crate) fn push(&mut self, v: Invite) {
        debug_assert!(!self.index.contains_key(&v.addr));
        let expires = v.issued + CHALLENGE;
        self.expires = Some(self.expires.map_or(expires, |t| t.min(expires)));
        *self.by_ip.entry(v.addr.ip().to_canonical()).or_default() += 1;
        self.index.insert(v.addr, self.entries.len());
        self.entries.push(v);
    }
    pub(crate) fn swap_remove(&mut self, i: usize) -> Invite {
        let old = self.entries.swap_remove(i);
        self.index.remove(&old.addr);
        let ip = old.addr.ip().to_canonical();
        if let Some(count) = self.by_ip.get_mut(&ip) {
            *count -= 1;
            if *count == 0 {
                self.by_ip.remove(&ip);
            }
        }
        if let Some(moved) = self.entries.get(i) {
            self.index.insert(moved.addr, i);
        }
        old
    }
    pub(crate) fn expire(&mut self, now: Instant) {
        if self.expires.is_none_or(|at| now < at) {
            return;
        }
        self.expires = None;
        for i in (0..self.len()).rev() {
            let expires = self.entries[i].issued + CHALLENGE;
            if now >= expires {
                self.swap_remove(i);
            } else {
                self.expires = Some(self.expires.map_or(expires, |t| t.min(expires)));
            }
        }
    }
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
    pub(crate) fn get(&self, i: usize) -> Option<&Invite> {
        self.entries.get(i)
    }
    pub(crate) fn get_mut(&mut self, i: usize) -> Option<&mut Invite> {
        self.entries.get_mut(i)
    }
    pub(crate) fn next(&mut self) -> Option<(usize, SocketAddr)> {
        if self.entries.is_empty() {
            return None;
        }
        self.cursor = (self.cursor + 1) % self.entries.len();
        let p = &self.entries[self.cursor];
        p.login.is_some().then_some((self.cursor, p.addr))
    }
}

/// Count wall-clock deadlines only once across a catch-up burst. Behind
/// a long release we execute every step, preserving commands and fixed dt.
#[derive(Default)]
pub(crate) struct Deadlines {
    already_counted: u64,
    streak: u64,
}
impl Deadlines {
    pub(crate) fn finish(&mut self, t: &mut Traffic, dt: Duration, elapsed: Duration) {
        let expired = (elapsed.as_nanos() / dt.as_nanos()).min(u128::from(u64::MAX)) as u64;
        t.late_resets = t
            .late_resets
            .saturating_add(expired.saturating_sub(self.already_counted));
        self.already_counted = expired.saturating_sub(1);
        if expired > 0 {
            t.over_budget += 1;
            t.max_streak = t.max_streak.max(self.streak.saturating_add(expired));
            self.streak += 1;
        } else {
            self.streak = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readback_rejects_small_kernel_buffer() -> Result<()> {
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        let tiny = Buffers::apply(&socket, 4 << 20, 4096)?;
        ensure!(!tiny.qualified(), "tiny UDP buffer qualified");
        println!("tiny socket {tiny:?} INVALID");
        Ok(())
    }
    #[test]
    fn count_all_expired_slots_once_even_during_catch_up() {
        let mut d = Deadlines::default();
        let mut t = Traffic::default();
        let dt = Duration::from_millis(10);
        for duration in [43, 34, 25, 16, 7, 9, 10, 4] {
            d.finish(&mut t, dt, Duration::from_millis(duration));
        }
        assert_eq!((t.late_resets, t.over_budget, t.max_streak), (5, 5, 4));
    }
}
