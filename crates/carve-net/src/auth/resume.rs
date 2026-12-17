//! Hub identity is pinned for the lifetime of the client connection,
//! including warm transfers and restart recovery. Resume tickets contain
//! no secret. Each new transport needs a fresh proof from the same client.
use super::*;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use std::{path::Path, sync::Arc};

const LEASE: u64 = 180;
const PREFIX: &[u8; 4] = b"CRR1";
const SIZE: usize = 4 + 8 + 8 + 4 + 32 + 64;
type Grant = [u8; SIZE];

pub fn session_base() -> Result<SessionId> {
    Ok(SessionId(u32::from_le_bytes(random()?) & 0x3fff_ffff))
}
#[derive(Clone)]
pub struct ServerKey(Arc<SigningKey>);
impl ServerKey {
    pub(super) fn key(&self) -> &SigningKey {
        &self.0
    }
    pub fn generate() -> Result<Self> {
        Ok(Self(Arc::new(SigningKey::from_bytes(&random()?))))
    }
    pub fn load(path: &Path) -> Result<Self> {
        let b = credential::read(path)?;
        Ok(Self(Arc::new(SigningKey::from_bytes(
            b.as_slice().try_into().context("invalid Hub key length")?,
        ))))
    }
    /// Sign a domain-separated digest, never an arbitrary network message.
    pub fn sign_proof(&self, body: &[u8]) -> [u8; 64] {
        self.0.sign(&proof_digest(body)).to_bytes()
    }
    pub fn verify_proof(trusted: Hash, body: &[u8], signature: &[u8; 64]) -> Result<()> {
        VerifyingKey::from_bytes(&trusted)?
            .verify_strict(&proof_digest(body), &Signature::from_bytes(signature))
            .context("invalid ranked proof signature")
    }
    pub fn open_or_create(path: &Path) -> Result<Self> {
        if path.try_exists()? {
            return Self::load(path);
        }
        let k = Self::generate()?;
        credential::write(path, &k.0.to_bytes())?;
        Ok(k)
    }
    pub fn public(&self) -> Hash {
        self.0.verifying_key().to_bytes()
    }
    pub(super) fn sign_offer(
        &self,
        client: Hash,
        hello: Hello,
        plain: &Packet,
    ) -> Result<(Hash, [u8; 64])> {
        Ok((
            self.public(),
            self.0.sign(&offer_digest(client, hello, plain)?).to_bytes(),
        ))
    }
    pub fn issue(&self, session: SessionId, account: i64, client: Hash, now: u64) -> Arc<[u8]> {
        let mut bytes = [0u8; SIZE];
        bytes[..4].copy_from_slice(PREFIX);
        bytes[4..12].copy_from_slice(&now.saturating_add(LEASE).to_le_bytes());
        bytes[12..20].copy_from_slice(&account.to_le_bytes());
        bytes[20..24].copy_from_slice(&session.0.to_le_bytes());
        bytes[24..56].copy_from_slice(&client);
        let sig = self.0.sign(&bytes[..56]).to_bytes();
        bytes[56..].copy_from_slice(&sig);
        bytes.into()
    }
    pub fn unpack<'a>(&self, bytes: &'a [u8], nonce: Hash, now: u64) -> Result<Reentry<'a>> {
        let mut r = Reader(bytes);
        ensure!(r.take(4) == Some(PREFIX), "upgrade Carve to join this Hub");
        let n = r.u16().context("admission size")?;
        let proof = r.take(n as usize).context("admission proof")?;
        let client: Hash = r.take(32).context("resume key")?.try_into()?;
        let key = VerifyingKey::from_bytes(&client)?;
        ensure!(!key.is_weak(), "invalid resume key");
        let restored = if r.0.is_empty() {
            None
        } else {
            let ticket = r.take(SIZE).context("invalid resume ticket")?;
            let signature = r.take(64).context("missing possession proof")?;
            ensure!(r.0.is_empty(), "unexpected resume bytes");
            let (session, account) = validate(&self.public(), ticket, &client, now)?;
            key.verify_strict(
                &possession(nonce, ticket),
                &Signature::from_slice(signature)?,
            )?;
            Some((session, account))
        };
        Ok(Reentry {
            proof,
            client,
            restored,
        })
    }
}
pub struct Reentry<'a> {
    pub proof: &'a [u8],
    pub client: Hash,
    pub restored: Option<(SessionId, i64)>,
}
fn offer_digest(client: Hash, hello: Hello, packet: &Packet) -> Result<Hash> {
    let mut h = Sha256::new();
    h.update(b"carve/hub/offer/1");
    h.update(client);
    h.update(encode::hello(0, hello).context("hello length")?);
    h.update(packet);
    Ok(h.finalize().into())
}
fn possession(nonce: Hash, ticket: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update(b"carve/hub/resume/1");
    h.update(nonce);
    h.update(ticket);
    h.finalize().into()
}
fn validate(server: &Hash, bytes: &[u8], client: &Hash, now: u64) -> Result<(SessionId, i64)> {
    ensure!(
        bytes.len() == SIZE && bytes.starts_with(PREFIX),
        "invalid resume grant"
    );
    let expires = u64::from_le_bytes(bytes[4..12].try_into()?);
    ensure!(
        expires >= now && expires <= now.saturating_add(LEASE + 60),
        "expired session, reconnect to play"
    );
    ensure!(bytes[24..56] == *client, "different client");
    VerifyingKey::from_bytes(server)?
        .verify_strict(&bytes[..56], &Signature::from_slice(&bytes[56..])?)?;
    let id = SessionId(u32::from_le_bytes(bytes[20..24].try_into()?));
    ensure!(id.0 != 0, "invalid session id");
    Ok((id, i64::from_le_bytes(bytes[12..20].try_into()?)))
}

/// Only a session, transfer serial and cookie-bound possession proof travel
/// before AEAD. The account, server ticket and desired epoch stay private.
/// This chooses an offer, never a slot. Join still checks the full ticket.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ResumeRoute {
    pub session: SessionId,
    /// A nonzero value is a request for the offered manifest only.
    pub preview: u32,
    digest: Hash,
    signature: [u8; 64],
}
fn route_digest(session: SessionId, preview: u32, cookie: &[u8], key: Hash) -> Hash {
    Sha256::new()
        .chain_update(b"carve/route/v1\0")
        .chain_update(session.0.to_le_bytes())
        .chain_update(preview.to_le_bytes())
        .chain_update(cookie)
        .chain_update(key)
        .finalize()
        .into()
}
impl ResumeRoute {
    pub(super) fn read(r: &mut Reader<'_>, cookie: &[u8], key: Hash) -> Option<Self> {
        let session = SessionId(r.u32()?);
        let preview = r.u32()?;
        Some(Self {
            session,
            preview,
            digest: route_digest(session, preview, cookie, key),
            signature: r.take(64)?.try_into().ok()?,
        })
    }
    pub fn valid(&self, holder: Hash) -> bool {
        VerifyingKey::from_bytes(&holder).is_ok_and(|key| {
            key.verify_strict(&self.digest, &Signature::from_bytes(&self.signature))
                .is_ok()
        })
    }
}

#[derive(Clone)]
pub struct Resume {
    server: Hash,
    key: Arc<SigningKey>,
    grant: Option<Grant>,
    pub(crate) scene: Option<ServerInfo>,
    preview: u32,
}
impl Resume {
    /// Bind an auxiliary catalog handshake to the live Prepare. Never
    /// replace the live connection's resume lease with this scoped copy.
    pub fn preflight(&self, offer: crate::WorldTransition) -> Self {
        Self {
            scene: Some(offer.info),
            preview: offer.destination.serial,
            ..self.clone()
        }
    }
    pub fn scene(&self) -> Option<ServerInfo> {
        self.scene
    }
    pub(super) fn route(&self, b: &mut Buffer<MAX_PACKET>, cookie: &[u8], key: Hash) -> Option<()> {
        let id = self.session_id()?;
        b.u32(id.0)?;
        b.u32(self.preview)?;
        b.bytes(
            &self
                .key
                .sign(&route_digest(id, self.preview, cookie, key))
                .to_bytes(),
        )
    }
    pub fn server(&self) -> Hash {
        self.server
    }
    pub fn session_id(&self) -> Option<SessionId> {
        Some(SessionId(u32::from_le_bytes(
            self.grant.as_ref()?[20..24].try_into().ok()?,
        )))
    }
    pub fn available(&self) -> bool {
        self.grant.is_some()
    }
    pub(crate) fn update(&mut self, bytes: &[u8]) -> Result<()> {
        validate(
            &self.server,
            bytes,
            self.key.verifying_key().as_bytes(),
            now(),
        )?;
        self.grant = Some(bytes.try_into()?);
        Ok(())
    }
    fn encode(&self, b: &mut Buffer<MAX_PACKET>, nonce: Hash, proof: &[u8]) -> Option<()> {
        b.bytes(PREFIX)?;
        b.u16(proof.len().try_into().ok()?)?;
        b.bytes(proof)?;
        b.bytes(self.key.verifying_key().as_bytes())?;
        if let Some(grant) = &self.grant {
            b.bytes(grant)?;
            b.bytes(&self.key.sign(&possession(nonce, grant)).to_bytes())?;
        }
        Some(())
    }
}
impl Initiator {
    pub fn accept_hub(
        self,
        packet: &[u8],
        ticket: Option<&Ticket>,
        resume: Option<&Resume>,
    ) -> Result<(ServerInfo, Session, Packet, Option<Resume>)> {
        let p = decode(packet).context("malformed offer")?;
        let mut o = p.offer().context("invalid offer")?;
        let next = if let Some((server, sig)) = o.signature.take() {
            let plain = encode::offer(p.token, o).context("offer size")?;
            VerifyingKey::from_bytes(&server)?.verify_strict(
                &offer_digest(self.key, self.hello, &plain)?,
                &Signature::from_bytes(&sig),
            )?;
            if let Some(prior) = resume {
                ensure!(prior.server == server, "Hub identity changed");
                Some(prior.clone())
            } else {
                Some(Resume {
                    server,
                    key: Arc::new(SigningKey::from_bytes(&random()?)),
                    grant: None,
                    scene: None,
                    preview: 0,
                })
            }
        } else {
            ensure!(resume.is_none(), "missing Hub identity");
            None
        };
        let (info, session, mut join) = self.accept_plain(packet, ticket)?;
        if let Some(sender) = &next {
            let proof = decode(&join).context("proof size")?.payload;
            join = codec::packet(PacketKind::Join, p.token, |b| {
                sender.encode(b, session.challenge(), proof)
            })
            .context("admission too large")?;
        }
        Ok((info, session, join, next))
    }
}
fn proof_digest(body: &[u8]) -> Hash {
    use sha2::Digest;
    Sha256::new()
        .chain_update(b"carve/portable/VFY3\0")
        .chain_update(body)
        .finalize()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lease_needs_server_and_client_across_restart() -> Result<()> {
        let k = ServerKey::generate()?;
        let key = Arc::new(SigningKey::from_bytes(&random()?));
        let client = key.verifying_key().to_bytes();
        let data = k.issue(SessionId(33), -3, client, now());
        let mut resume = Resume {
            server: k.public(),
            key,
            grant: None,
            scene: None,
            preview: 0,
        };
        resume.update(&data)?;
        let mut route = Buffer::<MAX_PACKET>::default();
        resume
            .route(&mut route, b"cookie", [3; 32])
            .context("route")?;
        assert_eq!(route.0.len(), 4 + 4 + 64);
        let read =
            |bytes: &[u8], cookie: &[u8], key| ResumeRoute::read(&mut Reader(bytes), cookie, key);
        let valid = read(&route.0, b"cookie", [3; 32]).context("proof")?;
        assert_eq!(valid.session, SessionId(33));
        assert!(valid.valid(client));
        assert!(!valid.valid(k.public()));
        assert!(!read(&route.0, b"other", [3; 32]).unwrap().valid(client));
        assert!(!read(&route.0, b"cookie", [4; 32]).unwrap().valid(client));
        for n in 0..route.0.len() {
            assert!(read(&route.0[..n], b"cookie", [3; 32]).is_none());
            route.0[n] ^= 1;
            assert!(!read(&route.0, b"cookie", [3; 32]).unwrap().valid(client));
            route.0[n] ^= 1;
        }
        let mut b = Buffer::<MAX_PACKET>::default();
        resume.encode(&mut b, [1; 32], b"cert").context("encode")?;
        let lease = k.unpack(&b.0, [1; 32], now() + 120)?;
        assert_eq!(lease.proof, b"cert");
        assert_eq!(lease.restored, Some((SessionId(33), -3)));
        assert!(k.unpack(&b.0, [2; 32], now()).is_err());
        assert!(k.unpack(&b.0, [1; 32], now() + 181).is_err());
        assert!(ServerKey::generate()?.unpack(&b.0, [1; 32], now()).is_err());
        b.0[88] ^= 1;
        assert!(k.unpack(&b.0, [1; 32], now()).is_err());
        Ok(())
    }
}
