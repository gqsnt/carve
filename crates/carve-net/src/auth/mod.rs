//! CRV20 first verifies return reachability without allocating a slot or
//! performing any public-key operation. An ephemeral X25519 exchange binds
//! the possession proof to this transcript. It authenticates client identity
//! to the server. Hubs sign the transcript. The first Join and all session traffic use directional AEAD.
use super::*;
use crate::codec::{self, Buffer, Reader};
use anyhow::{Context, Result, ensure};
use carve_sim::Hash;
use hmac::{Hmac, Mac};
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    agreement::{self, EphemeralPrivateKey, X25519},
    rand::{SecureRandom, SystemRandom},
};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;

mod credential;
mod resume;
pub use credential::{
    Claim, ClaimScope, Issuer, IssuerKey, IssuerPin, Policy, SigningKey, Ticket, Validity,
    parse_public_key, state_matches,
};
pub use resume::{
    Credentials, HubTrust, RESUME_TTL, Reentry, Resume, ResumeRoute, ServerKey, session_base,
};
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

#[derive(Clone)]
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
        h.update(b"carve/cookie/20");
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
            (packet.kind == PacketKind::Hello
                && packet.token == 0
                && p.token == hello.nonce
                && key == hello.key)
                .then_some(())?;
            self.tag(addr, hello, bucket)?.verify_slice(tag).ok()?;
            let route = if r.0.is_empty() {
                None
            } else {
                Some(ResumeRoute::read(r, p.payload.get(..40)?, key)?)
            };
            Some(Verified { hello, key, route })
        })
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Verified {
    pub hello: Hello,
    pub route: Option<ResumeRoute>,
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
        let version = self.hello.negotiated().context("no common protocol")?;
        let token = u64::from_le_bytes(random()?).max(1);
        let (private, key) = ephemeral()?;
        let mut offer = Offer {
            version,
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
        let session =
            Session::derive(private, self.key, version, self.hello, &packet, token, true)?;
        Ok((session, packet))
    }
}
pub struct Initiator {
    pub hello: Hello,
    private: EphemeralPrivateKey,
    key: Hash,
}
impl Initiator {
    pub fn new(mut hello: Hello) -> Result<Self> {
        let (private, key) = ephemeral()?;
        hello.key = key;
        Ok(Self {
            hello,
            private,
            key,
        })
    }
    pub fn answer(&self, cookie: &PacketRef<'_>) -> Option<Packet> {
        self.answer_with_resume(cookie, None)
    }
    pub fn answer_with_resume(
        &self,
        cookie: &PacketRef<'_>,
        resume: Option<&Resume>,
    ) -> Option<Packet> {
        (cookie.kind == PacketKind::Cookie
            && cookie.token == self.hello.nonce
            && cookie.payload.len() == 40)
            .then_some(())?;
        let hello = encode::hello(0, self.hello)?;
        codec::packet(PacketKind::Prove, cookie.token, |b| {
            b.bytes(cookie.payload)?;
            b.bytes(&self.key)?;
            b.u16(hello.len() as u16)?;
            b.bytes(&hello)?;
            if let Some(prior) = resume {
                prior.route(b, cookie.payload, self.key)?;
            }
            Some(())
        })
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
                && (self.hello.min_version..=self.hello.max_version).contains(&offer.version)
                && offer.info.identity.same_gameplay(self.hello.identity),
            "wrong offer"
        );
        let session = Session::derive(
            self.private,
            offer.key,
            offer.version,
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
    version: u8,
    nonce: Hash,
    write: LessSafeKey,
    read: LessSafeKey,
    sent: u64,
    high: u64,
    seen: u128,
    world: u32,
}
impl Session {
    fn derive(
        private: EphemeralPrivateKey,
        peer: Hash,
        version: u8,
        hello: Hello,
        offer: &[u8],
        token: u64,
        server: bool,
    ) -> Result<Self> {
        let transcript = Sha256::new()
            .chain_update(b"carve/20/x25519")
            .chain_update(encode::hello(0, hello).context("invalid hello")?.as_slice())
            .chain_update(hello.key)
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
        let cipher = |info: &[u8]| -> Result<LessSafeKey> {
            let secret = expand(info)?;
            let raw = UnboundKey::new(&CHACHA20_POLY1305, &secret)
                .map_err(|_| anyhow::anyhow!("session key"))?;
            Ok(LessSafeKey::new(raw))
        };
        let mut write = cipher(b"client to server")?;
        let mut read = cipher(b"server to client")?;
        if server {
            std::mem::swap(&mut write, &mut read);
        }
        Ok(Self {
            token,
            version,
            nonce: expand(b"server nonce")?,
            write,
            read,
            sent: 0,
            high: 0,
            seen: 0,
            world: 0,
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

    /// Separate authenticated domains reject delayed inputs, snapshots and
    /// reliable ACKs from the previous world, even inside the replay window.
    pub fn enter_world(&mut self, serial: u32) {
        self.world = serial;
    }
    pub fn world(&self) -> u32 {
        self.world
    }

    // Each direction has an independent X25519/HKDF-derived key. This
    // counter never rolls back, even for retries or in-place world changes.
    fn nonce(&self, seq: u64, kind: PacketKind) -> Nonce {
        let mut value = [0; 12];
        // Enter, Stay and a terminal refusal must cross the atomic move
        // even if the two ends temporarily disagree about the world.
        if !matches!(
            kind,
            PacketKind::Enter | PacketKind::Stay | PacketKind::Reject
        ) {
            value[..4].copy_from_slice(&self.world.to_le_bytes());
        }
        value[4..].copy_from_slice(&seq.to_le_bytes());
        Nonce::assume_unique_for_key(value)
    }

    pub fn seal_in_place(&mut self, packet: &mut Packet) -> Option<()> {
        let plain = decode(packet)?;
        (plain.token == self.token && packet.remaining_capacity() >= OVERHEAD).then_some(())?;
        let size = 13 + plain.payload.len();
        let kind = plain.kind;
        // Reject can occur both before and after the key exchange. Drop
        // discovery framing, including its CRC, before encrypting it.
        packet.truncate(size);
        packet[3] = self.version;
        packet[4] |= 0x80;
        self.sent = self.sent.checked_add(1)?;
        let (header, body) = packet.split_at_mut(13);
        let tag = self
            .write
            .seal_in_place_separate_tag(self.nonce(self.sent, kind), Aad::from(&*header), body)
            .ok()?;
        packet.try_extend_from_slice(tag.as_ref()).ok()?;
        packet.try_extend_from_slice(&self.sent.to_le_bytes()).ok()
    }
    pub fn routing(bytes: &[u8]) -> Option<u64> {
        if !(13 + OVERHEAD..=MAX_PACKET).contains(&bytes.len())
            || !bytes.starts_with(b"CRV")
            || !(MIN_SUPPORTED..=VERSION).contains(&bytes[3])
            || bytes[4] & 0x80 == 0
        {
            return None;
        }
        Some(u64::from_le_bytes(bytes[5..13].try_into().ok()?))
    }
    /// Read-only datagram adapter, using caller-provided inline storage.
    pub fn open_into<'a>(
        &mut self,
        bytes: &[u8],
        scratch: &'a mut Packet,
    ) -> Option<PacketRef<'a>> {
        scratch.clear();
        scratch.try_extend_from_slice(bytes).ok()?;
        self.open(scratch)
    }
    pub fn open<'a>(&mut self, bytes: &'a mut [u8]) -> Option<PacketRef<'a>> {
        (Self::routing(bytes)? == self.token && bytes[3] == self.version).then_some(())?;
        let (sealed, counter) = bytes.split_last_chunk_mut::<8>()?;
        let seq = u64::from_le_bytes(*counter);
        let age = self.high.saturating_sub(seq);
        if seq == 0 || age >= 128 || (seq <= self.high && self.seen & (1 << age) != 0) {
            return None;
        }
        let (header, ciphertext) = sealed.split_at_mut(13);
        let kind = PacketKind::parse(header[4] & 0x7f)?;
        let payload = self
            .read
            .open_in_place(self.nonce(seq, kind), Aad::from(&*header), ciphertext)
            .ok()?;
        let packet = PacketRef {
            kind,
            token: self.token,
            payload,
        };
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
        // Non-account test value outside the public Steam universe.
        const TEST_SUBJECT: u64 = 0x4000_face_0bad_cafe;
        let issuer = Issuer::generate().unwrap();
        let mut policy = Policy {
            issuer: issuer.public_key(),
            allow_guest: false,
            ..Policy::default()
        };
        let ticket = issuer
            .mint_at(
                42,
                "issuer",
                "kite",
                "dev",
                "carve",
                Validity {
                    iat: 100,
                    nbf: 100,
                    exp: 200,
                },
                ("carve-dev", None),
            )
            .unwrap();
        let linked = issuer
            .mint_at(
                42,
                "issuer",
                "kite",
                "dev",
                "carve",
                Validity {
                    iat: 100,
                    nbf: 100,
                    exp: 200,
                },
                ("community", Some(TEST_SUBJECT)),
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
        assert_eq!(claims.steam_id64, Some(TEST_SUBJECT));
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
        let hello = Hello::new(63, Identity::default(), "guest".try_into()?);
        let init = Initiator::new(hello)?;
        let cookie = gate.cookie(addr, init.hello, 41).unwrap();
        let reply = init.answer(&decode(&cookie).unwrap()).unwrap();
        let r = decode(&reply).unwrap();
        assert!(gate.validate("127.0.0.1:102".parse()?, &r, 41).is_none());
        assert!(gate.validate(addr, &r, 55).is_none());
        let verified = gate.validate(addr, &r, 41).unwrap();
        let (mut server, offer) = verified.offer(ServerInfo {
            name: "server".try_into()?,
            map: "test".try_into()?,
            identity: hello.identity,
            physics: Physics::SURF,
            mode: Mode::Surf,
            players: 0,
            capacity: 32,
            features: ServerInfo::PRACTICE
                | ServerInfo::ZONES
                | ServerInfo::REPLAYS
                | ServerInfo::MAPVOTE,
        })?;
        let steam = 0x4000_feed_abcd_0042u64;
        let ticket = Issuer::generate()?.mint_claims(
            42,
            "steam",
            "guest",
            "dev",
            "carve",
            now() + 200,
            ("test", Some(steam)),
        )?;
        let (_, mut client, join, _) = init.accept_hub(
            &offer,
            addr,
            Credentials {
                trust: &HubTrust::AllowUnsignedLocalOnly,
                ticket: Some(&ticket),
                resume: None,
            },
        )?;
        let protected_join = client.seal(&join).context("seal Join")?;
        let phrase = "/pm 7 private note";
        let mut input = Inputs {
            line: Some(Line {
                id: 2,
                text: phrase.try_into()?,
            }),
            ..Default::default()
        };
        input.commands.push(Input::default());
        let chat = encode::inputs(client.token(), &input).context("encode")?;
        let protected_chat = client.seal(&chat).context("encrypt chat")?;
        let navigation = world::Navigate::Watch(SessionId(0xabcd1234)).encode();
        let mut channel = reliable::Channel::default();
        channel.publish(reliable::Key::Navigate, Some(navigation.clone()))?;
        let mut sent = vec![];
        channel
            .emit(client.token(), 1, false, |p| {
                sent.push(client.seal(p).unwrap())
            })
            .context("navigation")?;
        assert!(!sent.is_empty());
        assert!(join.windows(8).any(|p| p == steam.to_le_bytes()));
        assert!(chat.windows(phrase.len()).any(|p| p == phrase.as_bytes()));
        let mut capture = vec![cookie, reply, offer, protected_join, protected_chat];
        capture.extend(sent);
        let a = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let b = std::net::UdpSocket::bind("127.0.0.1:0")?;
        b.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        for (i, frame) in capture.iter().enumerate() {
            a.send_to(frame, b.local_addr()?)?;
            let mut raw = [0; MAX_PACKET];
            let n = b.recv(&mut raw)?;
            assert_eq!(frame.as_slice(), &raw[..n]);
            for needle in [
                b"/pm ".as_slice(),
                &steam.to_le_bytes(),
                navigation.as_ref(),
            ] {
                assert!(!raw[..n].windows(needle.len()).any(|p| p == needle))
            }
            if i >= 3 {
                assert!(decode(&raw[..n]).is_none());
                let clear = server.open(&mut raw[..n]).context("recipient")?;
                match i {
                    3 => assert_eq!(clear.payload, decode(&join).unwrap().payload),
                    4 => assert_eq!(clear.inputs(), Some(input.clone())),
                    _ => assert!(
                        clear
                            .payload
                            .windows(navigation.as_ref().len())
                            .any(|p| p == navigation.as_ref())
                    ),
                }
            }
        }
        println!(
            "wire capture packets={} clear_private_fields=0",
            capture.len()
        );
        assert_eq!(server.challenge(), client.challenge());
        let mut a = client.seal(&join).unwrap();
        let mut b = client.seal(&join).unwrap();
        let mut corrupt = b.clone();
        corrupt[15] ^= 1;
        assert!(server.open(&mut corrupt).is_none());
        assert!(client.open(&mut b.clone()).is_none());
        assert!(server.open(&mut b).is_some());
        assert!(server.open(&mut a).is_some());
        assert!(server.open(&mut a).is_none());
        let mut c = client.seal(&join).unwrap();
        for _ in 0..128 {
            assert!(server.open(&mut client.seal(&join).unwrap()).is_some());
        }
        assert!(server.open(&mut c).is_none());

        // Valid packets within the replay window must still be rejected
        // across a world change, including the second in-place move.
        for serial in [1, 2] {
            let dest = world::Destination {
                serial,
                world_epoch: 22 + serial,
            };
            let mut late = client.seal(&chat).context("old input")?;
            let mut old = server.seal(&chat).context("old state")?;
            client.enter_world(serial);
            let mut enter = client.seal(&dest.enter(client.token()).unwrap()).unwrap();
            assert_eq!(
                world::Destination::read_packet(&server.open(&mut enter).unwrap()),
                Some(dest)
            );
            assert!(client.open(&mut old).is_none());
            // A revocation racing Enter is terminal on both sides of the move.
            let reject =
                encode::reject(server.token(), RejectReason::AuthRevoked, "retired").unwrap();
            let mut sealed = server.seal(&reject).unwrap();
            assert_eq!(
                client
                    .open(&mut sealed)
                    .and_then(|p| p.rejection())
                    .unwrap()
                    .reason,
                RejectReason::AuthRevoked
            );
            assert!(client.open(&mut sealed).is_none());
            server.enter_world(serial);
            assert!(server.open(&mut late).is_none());
            assert!(server.open(&mut client.seal(&chat).unwrap()).is_some());
        }
        Ok(())
    }
}
