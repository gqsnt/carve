//! CRV14 first verifies return reachability without allocating a slot or
//! performing any public-key operation. An ephemeral X25519 exchange binds
//! the possession proof to this transcript. It authenticates client identity
//! to the server. Hubs sign the transcript. Traffic remains unencrypted.
use super::*;
use crate::codec::{self, Buffer, Reader};
use anyhow::{Context, Result, ensure};
use carve_sim::Hash;
use hmac::{Hmac, Mac};
use ring::{
    agreement::{self, EphemeralPrivateKey, X25519},
    rand::{SecureRandom, SystemRandom},
};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;

mod credential;
mod invite;
mod resume;
pub use credential::{Claim, Issuer, IssuerKey, Policy, Ticket};
pub use invite::Invite;
pub use resume::{Reentry, Resume, ServerKey, session_base};
type Mac256 = Hmac<Sha256>;
pub const OVERHEAD: usize = 24;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| anyhow::anyhow!("system RNG unavailable"))?;
    Ok(b)
}
fn ephemeral() -> Result<(EphemeralPrivateKey, Hash)> {
    let key = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new())
        .ok()
        .context("ephemeral key")?;
    let public = key
        .compute_public_key()
        .ok()
        .context("X25519")?
        .as_ref()
        .try_into()?;
    Ok((key, public))
}
fn mac(key: &[u8]) -> Result<Mac256> {
    Mac256::new_from_slice(key).map_err(|_| anyhow::anyhow!("invalid MAC key"))
}

pub struct Gate {
    secret: Mac256,
}
impl Gate {
    pub fn new() -> Result<Self> {
        Ok(Self {
            secret: mac(&random::<32>()?)?,
        })
    }
    fn tag(&self, addr: SocketAddr, hello: Hello, bucket: u64) -> Option<Mac256> {
        let mut h = self.secret.clone();
        h.update(b"carve/cookie/14");
        h.update(&bucket.to_le_bytes());
        h.update(&addr.port().to_le_bytes());
        match addr {
            SocketAddr::V4(a) => h.update(&a.ip().octets()),
            SocketAddr::V6(a) => {
                h.update(&a.ip().octets());
                h.update(&a.scope_id().to_le_bytes());
            }
        }
        h.update(&encode::hello(0, hello)?);
        Some(h)
    }
    pub fn cookie(&self, addr: SocketAddr, hello: Hello, time: u64) -> Option<Packet> {
        let bucket = time / 5;
        let h = self.tag(addr, hello, bucket)?;
        codec::packet(PacketKind::Cookie, hello.nonce, |b| {
            b.u64(bucket)?;
            b.bytes(&h.finalize().into_bytes())
        })
    }
    pub fn validate(&self, addr: SocketAddr, p: &PacketRef<'_>, time: u64) -> Option<Verified> {
        p.parse(PacketKind::Prove, |r| {
            let bucket = r.u64()?;
            (time / 5 >= bucket && time / 5 - bucket <= 1).then_some(())?;
            let tag = r.take(32)?;
            let key = r.take(32)?.try_into().ok()?;
            let n = r.u16()?;
            let packet = decode(r.take(n as usize)?)?;
            let hello = packet.hello()?;
            (packet.kind == PacketKind::Hello && packet.token == 0 && p.token == hello.nonce)
                .then_some(())?;
            self.tag(addr, hello, bucket)?.verify_slice(tag).ok()?;
            Some(Verified { hello, key })
        })
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Verified {
    pub hello: Hello,
    key: Hash,
}
impl Verified {
    pub fn offer(self, info: ServerInfo) -> Result<(Session, Packet)> {
        self.offer_as(info, None)
    }
    pub fn offer_as(
        self,
        info: ServerInfo,
        signer: Option<&ServerKey>,
    ) -> Result<(Session, Packet)> {
        let token = u64::from_le_bytes(random()?).max(1);
        let (private, key) = ephemeral()?;
        let mut offer = Offer {
            signature: None,
            nonce: self.hello.nonce,
            info,
            key,
            challenge: random()?,
        };
        let mut packet = encode::offer(token, offer).context("offer too long")?;
        if let Some(k) = signer {
            offer.signature = Some(k.sign_offer(self.key, self.hello, &packet)?);
            packet = encode::offer(token, offer).context("signed offer too long")?;
        }
        let session = Session::derive(
            private, self.key, self.key, self.hello, &packet, token, true,
        )?;
        Ok((session, packet))
    }
}
pub struct Initiator {
    pub hello: Hello,
    private: EphemeralPrivateKey,
    key: Hash,
}
impl Initiator {
    pub fn new(hello: Hello) -> Result<Self> {
        let (private, key) = ephemeral()?;
        Ok(Self {
            hello,
            private,
            key,
        })
    }
    pub fn answer(&self, cookie: &PacketRef<'_>) -> Option<Packet> {
        (cookie.kind == PacketKind::Cookie
            && cookie.token == self.hello.nonce
            && cookie.payload.len() == 40)
            .then_some(())?;
        let hello = encode::hello(0, self.hello)?;
        codec::packet(PacketKind::Prove, cookie.token, |b| {
            b.bytes(cookie.payload)?;
            b.bytes(&self.key)?;
            b.u16(hello.len() as u16)?;
            b.bytes(&hello)
        })
    }
    pub fn accept(
        self,
        packet: &[u8],
        ticket: Option<&Ticket>,
    ) -> Result<(ServerInfo, Session, Packet)> {
        let (info, session, p, _) = self.accept_hub(packet, ticket, None)?;
        Ok((info, session, p))
    }
    fn accept_plain(
        self,
        packet: &[u8],
        ticket: Option<&Ticket>,
    ) -> Result<(ServerInfo, Session, Packet)> {
        let p = decode(packet).context("malformed offer")?;
        let offer = p.offer().context("invalid offer")?;
        ensure!(
            p.token != 0
                && offer.nonce == self.hello.nonce
                && offer.info.identity == self.hello.identity,
            "wrong offer"
        );
        let session = Session::derive(
            self.private,
            offer.key,
            self.key,
            self.hello,
            packet,
            p.token,
            false,
        )?;
        let proof = ticket
            .map(|t| t.prove(session.nonce))
            .transpose()?
            .unwrap_or_default();
        let join = codec::packet(PacketKind::Join, p.token, |b| b.bytes(&proof))
            .context("invalid proof")?;
        Ok((offer.info, session, join))
    }
}

/// Authenticated, directional, unordered packet protection with a bounded
/// replay window. Reliable retransmissions always use a fresh counter.
pub struct Session {
    token: u64,
    nonce: Hash,
    write: Mac256,
    read: Mac256,
    sent: u64,
    high: u64,
    seen: u128,
}
impl Session {
    fn derive(
        private: EphemeralPrivateKey,
        peer: Hash,
        client: Hash,
        hello: Hello,
        offer: &[u8],
        token: u64,
        server: bool,
    ) -> Result<Self> {
        let transcript = Sha256::new()
            .chain_update(b"carve/14/x25519")
            .chain_update(encode::hello(0, hello).context("invalid hello")?.as_slice())
            .chain_update(client)
            .chain_update(offer)
            .finalize();
        let mut prk = mac(&transcript)?;
        agreement::agree_ephemeral(
            private,
            &agreement::UnparsedPublicKey::new(&X25519, peer),
            |shared| prk.update(shared),
        )
        .ok()
        .context("invalid exchange key")?;
        let expand = |info: &[u8]| -> Result<Hash> {
            let mut k = mac(&prk.clone().finalize().into_bytes())?;
            k.update(info);
            k.update(&[1]);
            Ok(k.finalize().into_bytes().into())
        };
        let mut write = mac(&expand(b"client to server")?)?;
        let mut read = mac(&expand(b"server to client")?)?;
        if server {
            std::mem::swap(&mut write, &mut read);
        }
        Ok(Self {
            token,
            nonce: expand(b"server nonce")?,
            write,
            read,
            sent: 0,
            high: 0,
            seen: 0,
        })
    }
    pub fn token(&self) -> u64 {
        self.token
    }
    pub fn challenge(&self) -> Hash {
        self.nonce
    }
    pub fn seal(&mut self, bytes: &[u8]) -> Option<Packet> {
        let mut packet = Packet::try_from(bytes).ok()?;
        self.seal_in_place(&mut packet)?;
        Some(packet)
    }

    /// The sender owns this datagram until transmission, so append the
    /// counter and tag directly, without copying a second MTU buffer.
    pub fn seal_in_place(&mut self, packet: &mut Packet) -> Option<()> {
        if packet.remaining_capacity() < OVERHEAD {
            return None;
        }
        self.sent = self.sent.checked_add(1)?;
        packet
            .try_extend_from_slice(&self.sent.to_le_bytes())
            .ok()?;
        let mut h = self.write.clone();
        h.update(packet);
        packet
            .try_extend_from_slice(&h.finalize().into_bytes()[..16])
            .ok()
    }
    pub fn routing(bytes: &[u8]) -> Option<u64> {
        if !(17 + OVERHEAD..=MAX_PACKET).contains(&bytes.len()) {
            return None;
        }
        Some(u64::from_le_bytes(bytes.get(5..13)?.try_into().ok()?))
    }
    pub fn open<'a>(&mut self, bytes: &'a [u8]) -> Option<PacketRef<'a>> {
        (Self::routing(bytes)? == self.token).then_some(())?;
        let (signed, tag) = bytes.split_last_chunk::<16>()?;
        let (data, serial) = signed.split_last_chunk::<8>()?;
        let seq = u64::from_le_bytes(*serial);
        let age = self.high.saturating_sub(seq);
        if seq == 0 || age >= 128 || (seq <= self.high && self.seen & (1 << age) != 0) {
            return None;
        }
        let mut h = self.read.clone();
        h.update(signed);
        h.verify_truncated_left(tag).ok()?;
        let packet = decode(data)?;
        if seq > self.high {
            self.seen = if seq - self.high >= 128 {
                0
            } else {
                self.seen << (seq - self.high)
            };
            self.high = seq;
        }
        self.seen |= 1 << age;
        Some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_and_challenge() {
        let issuer = Issuer::generate().unwrap();
        let mut policy = Policy {
            issuer: issuer.public_key(),
            allow_guest: false,
            ..Policy::default()
        };
        let ticket = issuer
            .mint(42, "issuer", "kite", "dev", "carve", 200)
            .unwrap();
        let linked = issuer
            .mint_claims(
                42,
                "issuer",
                "kite",
                "dev",
                "carve",
                200,
                ("community", Some(76561198000000000)),
            )
            .unwrap()
            .prove([3; 32])
            .unwrap();
        assert!(policy.admit(&linked, "kite", [3; 32], 199).is_err());
        policy.iss = "community".into();
        let claims = policy
            .admit(&linked, "kite", [3; 32], 199)
            .unwrap()
            .unwrap();
        assert_eq!(claims.iss.as_str(), "community");
        assert_eq!(claims.steam_id64, Some(76561198000000000));
        policy.iss = "carve-dev".into();
        let mut proof = ticket.prove([3; 32]).unwrap();
        assert_eq!(
            policy
                .admit(&proof, "kite", [3; 32], 199)
                .unwrap()
                .unwrap()
                .account_id,
            42
        );
        assert!(policy.admit(&[], "kite", [3; 32], 199).is_err());
        assert!(policy.admit(&proof, "wrong", [3; 32], 199).is_err());
        assert!(policy.admit(&proof, "kite", [4; 32], 199).is_err());
        assert!(policy.admit(&proof, "kite", [3; 32], 200).is_err());
        policy.revoked.push(42);
        assert!(policy.admit(&proof, "kite", [3; 32], 199).is_err());
        policy.revoked.clear();
        policy.audience = "elsewhere".into();
        assert!(policy.admit(&proof, "kite", [3; 32], 199).is_err());
        policy.audience = "carve".into();
        policy.issuer = Issuer::generate().unwrap().public_key();
        assert!(policy.admit(&proof, "kite", [3; 32], 199).is_err());
        policy.issuer = issuer.public_key();
        proof[32] ^= 1;
        assert!(policy.admit(&proof, "kite", [3; 32], 199).is_err());
        for len in 0..proof.len() {
            assert!(policy.admit(&proof[..len], "kite", [3; 32], 199).is_err());
        }
        assert!(
            Policy::default()
                .admit(&[], "kite", [3; 32], 199)
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn echo_before_keys_mac_replay_and_reorder() -> Result<()> {
        let gate = Gate::new()?;
        let addr = "127.0.0.1:101".parse()?;
        let hello = Hello {
            nonce: 63,
            name: "guest".try_into()?,
            identity: Identity::default(),
        };
        let init = Initiator::new(hello)?;
        let cookie = gate.cookie(addr, hello, 41).unwrap();
        let reply = init.answer(&decode(&cookie).unwrap()).unwrap();
        let r = decode(&reply).unwrap();
        assert!(gate.validate("127.0.0.1:102".parse()?, &r, 41).is_none());
        assert!(gate.validate(addr, &r, 55).is_none());
        let addr = gate.validate(addr, &r, 41).unwrap();
        let (mut server, offer) = addr.offer(ServerInfo {
            name: "server".try_into()?,
            map: "test".try_into()?,
            identity: hello.identity,
            physics: Physics::SURF,
            mode: Mode::Surf,
            players: 0,
            capacity: 32,
            practice: true,
            zones: true,
            replays: true,
            mapvote: true,
            ssj: true,
            strafetrainer: true,
            fastdl: false,
        })?;
        let (_, mut client, join) = init.accept(&offer, None)?;
        assert_eq!(server.challenge(), client.challenge());
        let a = client.seal(&join).unwrap();
        let b = client.seal(&join).unwrap();
        let mut corrupt = b.clone();
        corrupt[15] ^= 1;
        assert!(server.open(&corrupt).is_none());
        assert!(client.open(&b).is_none());
        assert!(server.open(&b).is_some());
        assert!(server.open(&a).is_some());
        assert!(server.open(&a).is_none());
        let c = client.seal(&join).unwrap();
        for _ in 0..128 {
            assert!(server.open(&client.seal(&join).unwrap()).is_some());
        }
        assert!(server.open(&c).is_none());
        Ok(())
    }
}
