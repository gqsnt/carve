//! Hub identity is pinned for the lifetime of the client connection,
//! including warm transfers and restart recovery. Resume tickets contain
//! no secret. Each new transport needs a fresh proof from the same client.
use super::*;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use std::{path::Path, sync::Arc};

pub const RESUME_TTL: u64 = 180;
const PREFIX: &[u8; 4] = b"CRR2";
const SIZE: usize = 4 + 8 + 8 + 4 + 32 + 1 + 8 + 8 + 1 + 64 + 1 + 32 + 64;
type Grant = ArrayVec<u8, SIZE>;

pub fn session_base() -> Result<SessionId> {
    Ok(SessionId(u32::from_le_bytes(random()?) & 0x3fff_ffff))
}
#[derive(Clone)]
pub struct ServerKey(Arc<SigningKey>);
impl ServerKey {
    pub fn generate() -> Result<Self> {
        Ok(Self(Arc::new(SigningKey::from_bytes(&random()?))))
    }
    pub fn load(path: &Path) -> Result<Self> {
        let b = credential::read(path)?;
        Ok(Self(Arc::new(SigningKey::from_bytes(
            b.as_slice().try_into().context("invalid Hub key length")?,
        ))))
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
    pub fn issue(
        &self,
        session: SessionId,
        account: i64,
        client: Hash,
        claim: Option<ClaimScope>,
        now: u64,
    ) -> Result<Arc<[u8]>> {
        let mut bytes = Buffer::<SIZE>::default();
        let lease = now.saturating_add(RESUME_TTL);
        let expires = claim.map_or(lease, |c| lease.min(c.exp));
        ensure!(expires > now, RejectReason::AuthExpired);
        (|| {
            bytes.bytes(PREFIX)?;
            bytes.u64(expires)?;
            bytes.bytes(&account.to_le_bytes())?;
            bytes.u32(session.0)?;
            bytes.bytes(&client)?;
            bytes.u8(u8::from(claim.is_some()))?;
            if let Some(c) = claim {
                bytes.u64(c.exp)?;
                bytes.u64(c.account_id.try_into().ok()?)?;
                bytes.string(&c.iss)?;
                bytes.string(&c.kid)?;
            }
            bytes.bytes(&self.0.sign(&bytes.0).to_bytes())
        })()
        .context("invalid lease fields")?;
        Ok(bytes.0.as_slice().into())
    }
    pub fn unpack<'a>(&self, bytes: &'a [u8], nonce: Hash, now: u64) -> Result<Reentry<'a>> {
        let mut r = Reader(bytes);
        ensure!(r.take(4) == Some(PREFIX), "upgrade Carve to join this Hub");
        let n = r.u16().context("admission size")?;
        let proof = r.take(n as usize).context("admission proof")?;
        let client: Hash = r.take(32).context("resume key")?.try_into()?;
        let key = VerifyingKey::from_bytes(&client)?;
        ensure!(!key.is_weak(), "invalid resume key");
        // An optional trailer on a fresh encrypted Join requests a seat
        // in the Hub Lobby. A resume with a ticket remains byte-for-byte
        // the existing possession proof.
        let lobby = r.0 == browse::LOBBY_JOIN;
        let (restored, claim) = if r.0.is_empty() || lobby {
            (None, None)
        } else {
            let (ticket, signature) =
                r.0.split_last_chunk::<64>()
                    .context("missing possession proof")?;
            let (session, account, claim) = validate(&self.public(), ticket, &client, now)?;
            key.verify_strict(
                &possession(nonce, ticket),
                &Signature::from_bytes(signature),
            )?;
            (Some((session, account)), claim)
        };
        Ok(Reentry {
            lobby,
            proof,
            client,
            restored,
            claim,
        })
    }
}
pub struct Reentry<'a> {
    pub lobby: bool,
    pub proof: &'a [u8],
    pub client: Hash,
    pub restored: Option<(SessionId, i64)>,
    pub claim: Option<ClaimScope>,
}
fn offer_digest(client: Hash, hello: Hello, packet: &Packet) -> Result<Hash> {
    let mut h = Sha256::new();
    h.update(b"carve/hub/offer/20");
    h.update(client);
    h.update(encode::hello(0, hello).context("hello length")?);
    h.update(packet);
    Ok(h.finalize().into())
}
fn possession(nonce: Hash, ticket: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update(b"carve/hub/resume/2");
    h.update(nonce);
    h.update(ticket);
    h.finalize().into()
}
fn validate(
    server: &Hash,
    bytes: &[u8],
    client: &Hash,
    now: u64,
) -> Result<(SessionId, i64, Option<ClaimScope>)> {
    ensure!(
        bytes.len() <= SIZE && bytes.starts_with(PREFIX),
        RejectReason::InvalidSession
    );
    let (body, signature) = bytes
        .split_last_chunk::<64>()
        .context(RejectReason::InvalidSession)?;
    VerifyingKey::from_bytes(server)?.verify_strict(body, &Signature::from_bytes(signature))?;
    let (expires, account, session, claim) = (|| {
        let mut r = Reader(body);
        r.take(PREFIX.len())?;
        let expires = r.u64()?;
        let account = i64::from_le_bytes(r.take(8)?.try_into().ok()?);
        let session = SessionId(r.u32()?);
        (session.0 != 0 && r.take(32)? == client).then_some(())?;
        let claim = if r.flag()? {
            Some(ClaimScope {
                exp: r.u64()?,
                account_id: r.u64()?.try_into().ok()?,
                iss: r.string()?,
                kid: r.string()?,
            })
        } else {
            None
        };
        r.0.is_empty().then_some((expires, account, session, claim))
    })()
    .context(RejectReason::InvalidSession)?;
    if let Some(c) = claim {
        ensure!(now < c.exp && expires <= c.exp, RejectReason::AuthExpired);
    }
    ensure!(
        now < expires && expires <= now.saturating_add(RESUME_TTL + 60),
        RejectReason::InvalidSession
    );
    Ok((session, account, claim))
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
    ticket: Option<Arc<Ticket>>,
    name: crate::Name,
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
    /// Fall back to landing discovery while retaining the active Hub session's
    /// pinned signer and immutable login credential.
    pub fn landing(&self) -> Self {
        Self {
            scene: None,
            preview: 0,
            ..self.clone()
        }
    }
    pub fn ticket(&self) -> Option<&Ticket> {
        self.ticket.as_deref()
    }
    pub fn name(&self) -> &str {
        &self.name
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
        self.grant = Some(Grant::try_from(bytes).map_err(|_| RejectReason::InvalidSession)?);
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
/// Out-of-band official pins or a community key learned on first contact.
/// Neither policy permits falling back to an unsigned response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubTrust {
    Pinned(Vec<Hash>),
    Tofu { known: Option<Hash> },
    AllowUnsignedLocalOnly,
}
impl HubTrust {
    pub fn first_contact() -> Self {
        Self::Tofu { known: None }
    }

    fn accepts(&self, server: Hash) -> bool {
        match self {
            Self::Pinned(pins) => match pins.as_slice() {
                [key] => server == *key,
                [old, new] => old != new && (server == *old || server == *new),
                _ => false,
            },
            Self::Tofu { known } => known.is_none_or(|key| key == server),
            Self::AllowUnsignedLocalOnly => true,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Credentials<'a> {
    pub trust: &'a HubTrust,
    pub ticket: Option<&'a Ticket>,
    pub resume: Option<&'a Resume>,
}

impl Initiator {
    #[allow(
        clippy::result_large_err,
        reason = "The bounded display text stays inline in NetError"
    )]
    pub fn accept_hub(
        self,
        packet: &[u8],
        address: SocketAddr,
        credentials: Credentials<'_>,
    ) -> Result<(ServerInfo, Session, Packet, Option<Resume>), NetError> {
        let Credentials {
            trust,
            ticket,
            resume,
        } = credentials;
        let p = decode(packet).context("malformed offer")?;
        let mut o = p.offer().context("invalid offer")?;
        let local = address.ip().to_canonical().is_loopback();
        let next = if let Some((server, sig)) = o.signature.take() {
            if !trust.accepts(server)
                || (matches!(trust, HubTrust::AllowUnsignedLocalOnly) && !local)
                || resume.is_some_and(|prior| prior.server != server)
            {
                return Err(NetError::HubIdentityMismatch);
            }
            let plain = encode::offer(p.token, o).context("offer size")?;
            let digest = offer_digest(self.key, self.hello, &plain)?;
            VerifyingKey::from_bytes(&server)
                .and_then(|key| key.verify_strict(&digest, &Signature::from_bytes(&sig)))
                .map_err(|_| NetError::HubIdentityMismatch)?;
            if let Some(prior) = resume {
                Some(prior.clone())
            } else {
                Some(Resume {
                    server,
                    key: Arc::new(SigningKey::from_bytes(&random()?)),
                    grant: None,
                    scene: None,
                    preview: 0,
                    ticket: ticket.cloned().map(Arc::new),
                    name: self.hello.name,
                })
            }
        } else if local && matches!(trust, HubTrust::AllowUnsignedLocalOnly) && resume.is_none() {
            None
        } else {
            return Err(NetError::UnsignedOffer);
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
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lease_needs_server_and_client_across_restart() -> Result<()> {
        let k = ServerKey::generate()?;
        let key = Arc::new(SigningKey::from_bytes(&random()?));
        let client = key.verifying_key().to_bytes();
        let data = k.issue(SessionId(33), -3, client, None, now())?;
        let mut resume = Resume {
            server: k.public(),
            key,
            grant: None,
            scene: None,
            preview: 0,
            ticket: None,
            name: crate::Name::from("runner").context("name")?,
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

#[test]
fn lease_clamps_to_claim_and_retains_issuer_key_and_subject() -> Result<()> {
    let signer = ServerKey::generate()?;
    let holder = SigningKey::from_bytes(&random()?);
    let public = holder.verifying_key().to_bytes();
    let scope = ClaimScope {
        account_id: 45,
        iss: "east".try_into()?,
        kid: "old".try_into()?,
        exp: 1120,
    };
    let grant = signer.issue(SessionId(7), 99, public, Some(scope), 1000)?;
    assert_eq!(u64::from_le_bytes(grant[4..12].try_into()?), 1120);
    assert_eq!(
        validate(&signer.public(), &grant, &public, 1119)?,
        (SessionId(7), 99, Some(scope))
    );
    let expired = validate(&signer.public(), &grant, &public, 1120).unwrap_err();
    assert_eq!(expired.downcast_ref(), Some(&RejectReason::AuthExpired));
    assert_eq!(
        signer
            .issue(SessionId(7), 99, public, Some(scope), 1120)
            .unwrap_err()
            .downcast_ref(),
        Some(&RejectReason::AuthExpired)
    );
    let again = signer.issue(SessionId(7), 99, public, Some(scope), 1119)?;
    assert_eq!(grant, again);
    for n in 0..grant.len() {
        assert!(validate(&signer.public(), &grant[..n], &public, 1000).is_err());
    }
    let long = ClaimScope {
        exp: 2400,
        iss: "a".repeat(64).as_str().try_into().unwrap(),
        kid: "z".repeat(32).as_str().try_into().unwrap(),
        ..scope
    };
    let grant = signer.issue(SessionId(7), 99, public, Some(long), 1000)?;
    assert_eq!(grant.len(), SIZE);
    assert_eq!(
        u64::from_le_bytes(grant[4..12].try_into()?),
        1000 + RESUME_TTL
    );
    Ok(())
}

#[test]
fn private_room_trailer_never_changes_the_signed_resume_ticket() -> Result<()> {
    use crate::browse::{Place, Status};
    let signer = ServerKey::generate()?;
    let key = SigningKey::from_bytes(&random()?)
        .verifying_key()
        .to_bytes();
    let scope = ClaimScope {
        account_id: 99,
        iss: "a".repeat(64).as_str().try_into().ok().context("scope")?,
        kid: "z".repeat(32).as_str().try_into().ok().context("scope")?,
        exp: 1120,
    };
    for claim in [None, Some(scope)] {
        let lease = signer.issue(SessionId(23), 17, key, claim, 1000)?;
        assert_eq!(Status::split(&lease), Some((&lease[..], None)));
        for place in [Place::Lobby, Place::Channel(1), Place::Solo] {
            let status = Status {
                place,
                is_vip: claim.is_some(),
            };
            if place == Place::Solo && claim.is_none() {
                assert!(status.append(&lease).is_none());
                continue;
            }
            let bytes = status.append(&lease).context("metadata")?;
            let (ticket, decoded) = Status::split(&bytes).context("decode")?;
            assert_eq!(decoded, Some(status));
            assert_eq!(ticket, &*lease);
            assert_eq!(
                validate(&signer.public(), ticket, &key, 1000)?,
                (SessionId(23), 17, claim)
            );
            let mut overlong = bytes.to_vec();
            overlong[lease.len() + 3] = 5;
            overlong.push(0);
            assert!(Status::split(&overlong).is_none());
            overlong[lease.len() + 2] = 2;
            assert_eq!(Status::split(&overlong), Some((&lease[..], None)));
            for n in 0..bytes.len() {
                if n != lease.len() {
                    assert!(Status::split(&bytes[..n]).is_none());
                }
            }
        }
    }
    Ok(())
}
