//! Small dev issuer format. The local ticket contains a secret seed.
//! Only the signed certificate and a fresh possession proof cross the wire.
use super::*;
pub use ed25519_dalek::SigningKey;
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use std::{
    io::{Read, Write},
    path::Path,
};

const CERT: &[u8] = b"carve/issuer/v3\0";
const PROOF: &[u8] = b"carve/proof/v3\0";
const TICKET: &[u8] = b"CET3";

/// A key is selected by the exact (issuer, kid) pair. Rotating keys
/// within an issuer preserves the subject namespace.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssuerKey {
    pub iss: String,
    pub kid: String,
    pub issuer: String,
    #[serde(default)]
    pub revoked: Vec<i64>,
}

/// Public client trust only. Revocations and account admission stay in
/// the server's Policy.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssuerPin {
    pub iss: String,
    pub kid: String,
    pub pubkey_hex: String,
}

impl IssuerPin {
    pub fn new(iss: &str, kid: &str, key: &str) -> Self {
        Self {
            iss: iss.to_owned(),
            kid: kid.to_owned(),
            pubkey_hex: key.to_owned(),
        }
    }

    pub fn validate_set(keys: &[Self]) -> Result<()> {
        ensure!(
            (1..=64).contains(&keys.len()),
            "expected 1 to 64 issuer keys"
        );
        validate_keys(
            keys.iter()
                .map(|k| (k.iss.as_str(), k.kid.as_str(), k.pubkey_hex.as_str())),
        )
    }
}

fn validate_keys<'a>(keys: impl Iterator<Item = (&'a str, &'a str, &'a str)>) -> Result<()> {
    let mut pairs = std::collections::BTreeSet::new();
    for (iss, kid, key) in keys {
        ensure!(
            label(iss, 64) && !iss.starts_with('@') && label(kid, 32) && pairs.insert((iss, kid)),
            "invalid or duplicate (issuer,kid)"
        );
        verifier(key)?;
    }
    Ok(())
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub keys: Vec<IssuerKey>,
    pub allow_guest: bool,
    pub issuer: String,
    pub iss: String,
    pub kid: String,
    pub audience: String,
    pub revoked: Vec<i64>,
    pub min_assurance: u8,
    pub max_ttl_seconds: u64,
    pub clock_skew_seconds: u64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            keys: vec![],
            allow_guest: true,
            issuer: String::new(),
            iss: "carve-dev".into(),
            kid: "dev".into(),
            audience: "carve".into(),
            revoked: vec![],
            min_assurance: 1,
            max_ttl_seconds: 7 * 86_400,
            clock_skew_seconds: 60,
        }
    }
}
fn verifier(key: &str) -> Result<VerifyingKey> {
    ensure!(
        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected 32-byte Ed25519 public key hex"
    );
    let mut bytes = [0; 32];
    for (i, pair) in key.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        bytes[i] = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
    }
    let k = VerifyingKey::from_bytes(&bytes)?;
    ensure!(!k.is_weak(), "invalid Ed25519 public key");
    Ok(k)
}
/// Parse an operator-provided Ed25519 verification key, including weak-key rejection.
pub fn parse_public_key(hex: &str) -> Result<Hash> {
    Ok(verifier(hex)?.to_bytes())
}
impl Policy {
    pub fn has_trusted_issuer(&self) -> bool {
        !self.issuer.is_empty() || !self.keys.is_empty()
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.allow_guest || self.has_trusted_issuer(),
            "set an issuer or allow guests"
        );
        ensure!(
            label(&self.iss, 64)
                && label(&self.kid, 32)
                && label(&self.audience, 80)
                && self.min_assurance > 0,
            "invalid issuer policy"
        );
        ensure!(self.max_ttl_seconds > 0, "max_ttl_seconds must be positive");
        ensure!(self.keys.len() <= 64, "too many issuer keys");
        validate_keys(self.trusted().map(|(iss, kid, key, _)| (iss, kid, key)))
    }
    fn trusted(&self) -> impl Iterator<Item = (&str, &str, &str, &[i64])> {
        (!self.issuer.is_empty())
            .then_some((
                self.iss.as_str(),
                self.kid.as_str(),
                self.issuer.as_str(),
                self.revoked.as_slice(),
            ))
            .into_iter()
            .chain(self.keys.iter().map(|k| {
                (
                    k.iss.as_str(),
                    k.kid.as_str(),
                    k.issuer.as_str(),
                    k.revoked.as_slice(),
                )
            }))
    }
    pub fn admit(
        &self,
        bytes: &[u8],
        name: &str,
        challenge: Hash,
        now: u64,
    ) -> Result<Option<Claim>> {
        if bytes.is_empty() {
            ensure!(self.allow_guest, RejectReason::AuthRequired);
            return Ok(None);
        }
        let (certificate, proof) = bytes.split_last_chunk::<64>().context("missing proof")?;
        let (payload, signature) = certificate
            .split_last_chunk::<64>()
            .context("missing issuer signature")?;
        let claim = Claim::read(payload).context("invalid certificate")?;
        ensure!(
            claim.aud.as_str() == self.audience.as_str()
                && claim.assurance >= self.min_assurance
                && claim.display_name.as_str() == name,
            "wrong issuer, name, audience or assurance"
        );
        let (_, _, key, _) = self
            .trusted()
            .find(|&(iss, kid, _, _)| iss == claim.iss.as_str() && kid == claim.kid.as_str())
            .context("untrusted issuer or key id")?;
        let ahead = now.saturating_add(self.clock_skew_seconds);
        ensure!(
            claim.exp != u64::MAX
                && claim.exp > claim.iat
                && claim.exp >= claim.nbf
                && claim.exp - claim.iat <= self.max_ttl_seconds
                && ahead >= claim.nbf
                && ahead >= claim.iat
                && now < claim.exp,
            RejectReason::AuthExpired
        );
        ensure!(
            !self.trusted().any(|(iss, _, _, revoked)| {
                iss == claim.iss.as_str() && revoked.contains(&claim.account_id)
            }),
            RejectReason::AuthRevoked
        );
        verifier(key)?
            .verify_strict(payload, &Signature::from_bytes(signature))
            .context("invalid issuer signature")?;
        let client = VerifyingKey::from_bytes(&claim.client_pubkey)?;
        client
            .verify_strict(
                &message(challenge, certificate),
                &Signature::from_bytes(proof),
            )
            .context("invalid possession proof")?;
        Ok(Some(claim))
    }
}
fn label(s: &str, n: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= n && !s.chars().any(char::is_control)
}
fn message(challenge: Hash, certificate: &[u8]) -> Hash {
    Sha256::new()
        .chain_update(PROOF)
        .chain_update(challenge)
        .chain_update(certificate)
        .finalize()
        .into()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claim {
    pub account_id: i64,
    pub iss: ArrayString<64>,
    pub steam_id64: Option<u64>,
    pub provider: ArrayString<32>,
    pub display_name: Name,
    pub kid: ArrayString<32>,
    pub aud: ArrayString<80>,
    pub assurance: u8,
    pub iat: u64,
    pub nbf: u64,
    pub exp: u64,
    pub client_pubkey: Hash,
}
impl Claim {
    fn read(b: &[u8]) -> Option<Self> {
        let mut r = Reader(b);
        (r.take(CERT.len())? == CERT).then_some(())?;
        let account_id = i64::try_from(r.u64()?).ok()?;
        let iss = r.string()?;
        let steam_id64 = if r.flag()? {
            let id = r.u64()?;
            (id != 0).then_some(())?;
            Some(id)
        } else {
            None
        };
        let provider = r.string()?;
        let display_name = r.string()?;
        let kid = r.string()?;
        let aud = r.string()?;
        let assurance = r.u8()?;
        let iat = r.u64()?;
        let nbf = r.u64()?;
        let exp = r.u64()?;
        let client_pubkey = r.take(32)?.try_into().ok()?;
        (r.0.is_empty()
            && account_id > 0
            && assurance > 0
            && label(&iss, 64)
            && label(&provider, 32)
            && !matches!(provider.as_str(), "guest" | "legacy" | "local" | "fixture")
            && label(&display_name, 48)
            && label(&kid, 32)
            && label(&aud, 80))
        .then_some(Self {
            account_id,
            iss,
            steam_id64,
            provider,
            display_name,
            kid,
            aud,
            assurance,
            iat,
            nbf,
            exp,
            client_pubkey,
        })
    }
}
/// Only the authenticated issuer scope and hard deadline are retained
/// after admission. The subject ID is distinct from the DB account ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimScope {
    pub iss: ArrayString<64>,
    pub kid: ArrayString<32>,
    pub account_id: i64,
    pub exp: u64,
}
impl From<Claim> for ClaimScope {
    fn from(c: Claim) -> Self {
        Self {
            iss: c.iss,
            kid: c.kid,
            account_id: c.account_id,
            exp: c.exp,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Validity {
    pub iat: u64,
    pub nbf: u64,
    pub exp: u64,
}

pub struct Issuer(SigningKey);
impl Issuer {
    pub fn generate() -> Result<Self> {
        Ok(Self(SigningKey::from_bytes(&random()?)))
    }
    pub fn open_or_create(path: &Path) -> Result<Self> {
        if path.try_exists()? {
            let b = read(path)?;
            return Ok(Self(SigningKey::from_bytes(
                b.as_slice().try_into().context("invalid issuer seed")?,
            )));
        }
        let issuer = Self::generate()?;
        write(path, &issuer.0.to_bytes())?;
        Ok(issuer)
    }
    pub fn public_key(&self) -> String {
        self.0
            .verifying_key()
            .as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
    pub fn mint(
        &self,
        account: i64,
        provider: &str,
        name: &str,
        kid: &str,
        aud: &str,
        expiry: u64,
    ) -> Result<Ticket> {
        self.mint_claims(
            account,
            provider,
            name,
            kid,
            aud,
            expiry,
            ("carve-dev", None),
        )
    }
    #[allow(
        clippy::too_many_arguments,
        reason = "Explicit issuer context alongside the legacy mint interface"
    )]
    pub fn mint_claims(
        &self,
        account: i64,
        provider: &str,
        name: &str,
        kid: &str,
        aud: &str,
        expiry: u64,
        (iss, steam_id64): (&str, Option<u64>),
    ) -> Result<Ticket> {
        let iat = now();
        self.mint_at(
            account,
            provider,
            name,
            kid,
            aud,
            Validity {
                iat,
                nbf: iat,
                exp: expiry,
            },
            (iss, steam_id64),
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The explicit timestamp variant of mint_claims"
    )]
    pub fn mint_at(
        &self,
        account: i64,
        provider: &str,
        name: &str,
        kid: &str,
        aud: &str,
        validity: Validity,
        (iss, steam_id64): (&str, Option<u64>),
    ) -> Result<Ticket> {
        let key = SigningKey::from_bytes(&random()?);
        let cert = self.issue(&Claim {
            account_id: account,
            steam_id64,
            iss: iss.try_into().ok().context("certificate field too long")?,
            kid: kid.try_into().ok().context("certificate field too long")?,
            display_name: name.try_into().ok().context("certificate field too long")?,
            provider: provider
                .try_into()
                .ok()
                .context("certificate field too long")?,
            aud: aud.try_into().ok().context("certificate field too long")?,
            assurance: 1,
            iat: validity.iat,
            nbf: validity.nbf,
            exp: validity.exp,
            client_pubkey: key.verifying_key().to_bytes(),
        })?;
        Ok(Ticket { key, cert })
    }

    /// Issue only the public portion for a client holding its own key.
    pub fn issue(&self, claim: &Claim) -> Result<ArrayVec<u8, 512>> {
        let mut out = Buffer::<512>::default();
        (|| {
            out.bytes(CERT)?;
            out.u64(claim.account_id.try_into().ok()?)?;
            out.string(&claim.iss)?;
            out.u8(u8::from(claim.steam_id64.is_some()))?;
            if let Some(id) = claim.steam_id64 {
                out.u64(id)?;
            }
            for v in [
                claim.provider.as_str(),
                &claim.display_name,
                &claim.kid,
                &claim.aud,
            ] {
                out.string(v)?;
            }
            out.u8(claim.assurance)?;
            out.u64(claim.iat)?;
            out.u64(claim.nbf)?;
            out.u64(claim.exp)?;
            out.bytes(&claim.client_pubkey)
        })()
        .context("certificate too long")?;
        Claim::read(&out.0).context("invalid certificate fields")?;
        let signature = self.0.sign(&out.0);
        out.bytes(&signature.to_bytes())
            .context("certificate too long")?;
        Ok(out.0)
    }
}
pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    std::fs::File::open(path)?.take(1025).read_to_end(&mut b)?;
    ensure!(b.len() <= 1024, "ticket exceeds size limit");
    Ok(b)
}
pub(super) fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        file.mode(0o600);
    }
    let mut f = file.open(path)?;
    if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = std::fs::remove_file(path);
        return Err(e.into());
    }
    Ok(())
}
#[derive(Clone)]
pub struct Ticket {
    key: SigningKey,
    cert: ArrayVec<u8, 512>,
}
/// The state is a fixed-length, unpredictable token. Compare all its bytes.
#[expect(
    deprecated,
    reason = "The locked ring dependency provides this constant-time comparison"
)]
pub fn state_matches(expected: &str, received: &str) -> bool {
    ring::constant_time::verify_slices_are_equal(expected.as_bytes(), received.as_bytes()).is_ok()
}

impl Ticket {
    pub fn login_key() -> Result<(SigningKey, Hash)> {
        Ok((SigningKey::from_bytes(&random()?), random()?))
    }

    /// Verify a detached Steam certificate before pairing it with the
    /// private signing key. The issuer never receives the private key.
    pub fn from_issued(
        key: SigningKey,
        cert: &[u8],
        trusted_issuer_hex: &str,
        expected_iss: &str,
        expected_kid: &str,
        expected_aud: &str,
        now: u64,
    ) -> Result<(Self, Claim)> {
        Self::from_issued_keys(
            key,
            cert,
            &[IssuerPin::new(
                expected_iss,
                expected_kid,
                trusted_issuer_hex,
            )],
            expected_aud,
            now,
        )
    }

    pub fn from_issued_keys(
        key: SigningKey,
        cert: &[u8],
        keys: &[IssuerPin],
        expected_aud: &str,
        now: u64,
    ) -> Result<(Self, Claim)> {
        let cert = ArrayVec::try_from(cert).map_err(|_| anyhow::anyhow!("certificate too long"))?;
        let ticket = Self { key, cert };
        let claim = ticket.verify_issued_keys(keys, expected_aud, now)?;
        Ok((ticket, claim))
    }

    pub fn verify_issued(
        &self,
        trusted_issuer_hex: &str,
        expected_iss: &str,
        expected_kid: &str,
        expected_aud: &str,
        now: u64,
    ) -> Result<Claim> {
        self.verify_issued_keys(
            &[IssuerPin::new(
                expected_iss,
                expected_kid,
                trusted_issuer_hex,
            )],
            expected_aud,
            now,
        )
    }

    /// The unverified labels only select the pin. A failed verification
    /// never retries another key, including another key of the same issuer.
    pub fn verify_issued_keys(
        &self,
        keys: &[IssuerPin],
        expected_aud: &str,
        now: u64,
    ) -> Result<Claim> {
        IssuerPin::validate_set(keys)?;
        let claim = self.claim()?;
        let pin = keys
            .iter()
            .find(|k| k.iss == claim.iss.as_str() && k.kid == claim.kid.as_str())
            .context("untrusted issuer or key id")?;
        let (body, signature) = self
            .cert
            .split_last_chunk::<64>()
            .context("missing signature")?;
        verifier(&pin.pubkey_hex)?
            .verify_strict(body, &Signature::from_bytes(signature))
            .context("invalid issuer signature")?;
        ensure!(
            claim.aud.as_str() == expected_aud
                && claim.provider.as_str() == "steam"
                && claim.assurance >= 1,
            "unexpected Steam certificate claims"
        );
        let ahead = now.saturating_add(60);
        ensure!(
            claim.nbf <= ahead
                && claim.iat <= ahead
                && now < claim.exp
                && claim.exp > claim.iat
                && claim.exp >= claim.nbf,
            RejectReason::AuthExpired
        );
        Ok(claim)
    }

    /// Parse and check key ownership. Trust and expiry are checked separately.
    pub fn claim(&self) -> Result<Claim> {
        let (body, _) = self
            .cert
            .split_last_chunk::<64>()
            .context("missing signature")?;
        let claim = Claim::read(body).context("invalid claims")?;
        ensure!(
            claim.client_pubkey == self.key.verifying_key().to_bytes(),
            "ticket key mismatch"
        );
        Ok(claim)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write(path, &[TICKET, &self.key.to_bytes(), &self.cert].concat())
    }
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = read(path)?;
        let (seed, cert) = bytes
            .strip_prefix(TICKET)
            .and_then(|b| b.split_first_chunk::<32>())
            .context("invalid ticket")?;
        let key = SigningKey::from_bytes(seed);
        let ticket = Self {
            key,
            cert: ArrayVec::try_from(cert).map_err(|_| anyhow::anyhow!("certificate too long"))?,
        };
        ticket.claim()?;
        Ok(ticket)
    }
    pub fn prove(&self, challenge: Hash) -> Result<Packet> {
        let mut data = Packet::new();
        data.try_extend_from_slice(&self.cert)
            .map_err(|_| anyhow::anyhow!("certificate too long"))?;
        let signature = self.key.sign(&message(challenge, &self.cert));
        data.try_extend_from_slice(&signature.to_bytes())
            .map_err(|_| anyhow::anyhow!("proof too long"))?;
        Ok(data)
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    #[test]
    fn exact_key_selection_rotation_and_issuer_scoped_revocation() -> Result<()> {
        let a = Issuer::generate()?;
        let b = Issuer::generate()?;
        let rotated = Issuer::generate()?;
        let mut policy = Policy {
            allow_guest: false,
            keys: vec![],
            ..Default::default()
        };
        for (iss, kid, issuer) in [("A", "k", &a), ("B", "k", &b), ("A", "next", &rotated)] {
            policy.keys.push(IssuerKey {
                iss: iss.into(),
                kid: kid.into(),
                issuer: issuer.public_key(),
                revoked: vec![],
            });
        }
        policy.validate()?;
        let verify = |policy: &Policy, issuer: &Issuer, iss: &str, kid: &str| -> Result<()> {
            let proof = issuer
                .mint_at(
                    42,
                    "runner",
                    "Zed",
                    kid,
                    "carve",
                    Validity {
                        iat: 50,
                        nbf: 50,
                        exp: 200,
                    },
                    (iss, None),
                )?
                .prove([7; 32])?;
            let claim = policy
                .admit(&proof, "Zed", [7; 32], 99)?
                .context("no claim")?;
            ensure!(
                claim.iss.as_str() == iss && claim.account_id == 42,
                "wrong subject"
            );
            Ok(())
        };
        verify(&policy, &a, "A", "k")?;
        verify(&policy, &b, "B", "k")?;
        verify(&policy, &rotated, "A", "next")?;
        assert!(verify(&policy, &a, "B", "k").is_err());
        assert!(verify(&policy, &a, "A", "next").is_err());
        policy.keys[0].revoked.push(42);
        assert!(verify(&policy, &rotated, "A", "next").is_err());
        verify(&policy, &b, "B", "k")?;
        policy.keys.push(policy.keys[0].clone());
        assert!(policy.validate().is_err());
        Ok(())
    }
}

#[cfg(test)]
mod validity_tests {
    use super::*;

    #[test]
    fn cet3_signed_time_bounds_and_exclusive_expiry() -> Result<()> {
        let issuer = Issuer::generate()?;
        let mut policy = Policy {
            issuer: issuer.public_key(),
            allow_guest: false,
            ..Default::default()
        };
        assert_eq!(
            (policy.clock_skew_seconds, policy.max_ttl_seconds),
            (60, 604_800)
        );
        policy.max_ttl_seconds = 0;
        assert!(policy.validate().is_err());
        policy.max_ttl_seconds = 600;
        policy.validate()?;
        let proof = |iat, nbf, exp| {
            issuer
                .mint_at(
                    7,
                    "test",
                    "runner",
                    "dev",
                    "carve",
                    Validity { iat, nbf, exp },
                    ("carve-dev", None),
                )?
                .prove([1; 32])
        };
        let good = proof(1060, 1060, 1660)?;
        let admit = |bytes: &[u8], time| policy.admit(bytes, "runner", [1; 32], time);
        let claim = admit(&good, 1000)?.context("missing certificate")?;
        assert_eq!((claim.iat, claim.nbf, claim.exp), (1060, 1060, 1660));
        assert!(admit(&good, 1659).is_ok());
        for (iat, nbf, exp) in [
            (1000, 1000, u64::MAX),
            (1000, 1000, 1601),
            (1001, 999, 1001),
            (1002, 999, 1001),
            (1000, 1002, 1001),
            (1061, 1000, 1200),
            (1000, 1061, 1200),
            (999, 999, 1000),
        ] {
            let error = admit(&proof(iat, nbf, exp)?, 1000).unwrap_err();
            assert_eq!(error.downcast_ref(), Some(&RejectReason::AuthExpired));
        }
        let edge = proof(u64::MAX - 10, u64::MAX - 5, u64::MAX - 1)?;
        assert!(admit(&edge, u64::MAX - 6).is_ok());
        assert!(admit(&edge, u64::MAX).is_err());
        assert_eq!(
            admit(&good, 1660).unwrap_err().downcast_ref(),
            Some(&RejectReason::AuthExpired)
        );
        Ok(())
    }

    #[test]
    fn only_cet3_tickets_are_accepted() -> Result<()> {
        let ticket = Issuer::generate()?.mint(2, "test", "runner", "dev", "carve", now() + 120)?;
        let path = std::env::temp_dir().join(format!(
            "carve-ticket-{}-{:x}",
            std::process::id(),
            u64::from_le_bytes(random()?)
        ));
        ticket.save(&path)?;
        let mut bytes = std::fs::read(&path)?;
        assert_eq!(&bytes[..4], b"CET3");
        assert_eq!(Ticket::load(&path)?.prove([2; 32])?, ticket.prove([2; 32])?);
        bytes[..4].copy_from_slice(b"CET2");
        std::fs::write(&path, bytes)?;
        let rejected = Ticket::load(&path).is_err();
        std::fs::remove_file(path)?;
        assert!(rejected);
        Ok(())
    }
}

#[test]
fn issued_certificate_binds_the_client_and_all_pinned_fields() -> Result<()> {
    let issuer = Issuer::generate()?;
    let (key, _) = Ticket::login_key()?;
    let claim = Claim {
        account_id: 7,
        steam_id64: Some(12),
        provider: "steam".try_into()?,
        display_name: "Test".try_into()?,
        iss: "issuer".try_into()?,
        kid: "k1".try_into()?,
        aud: "carve".try_into()?,
        assurance: 1,
        iat: 100,
        nbf: 100,
        exp: 300,
        client_pubkey: key.verifying_key().to_bytes(),
    };
    let verify = |bytes: &[u8]| {
        Ticket::from_issued(
            key.clone(),
            bytes,
            &issuer.public_key(),
            "issuer",
            "k1",
            "carve",
            100,
        )
    };
    let mut cert = issuer.issue(&claim)?;
    let (ticket, c) = verify(&cert)?;
    assert_eq!(ticket.claim()?, c);
    assert_eq!(c, claim);
    for bad in [
        Claim {
            provider: "other".try_into()?,
            ..claim
        },
        Claim {
            aud: "other".try_into()?,
            ..claim
        },
        Claim {
            iss: "other".try_into()?,
            ..claim
        },
        Claim {
            kid: "other".try_into()?,
            ..claim
        },
        Claim { iat: 161, ..claim },
        Claim { nbf: 161, ..claim },
        Claim { exp: 100, ..claim },
        Claim {
            iat: 150,
            exp: 149,
            ..claim
        },
        Claim {
            client_pubkey: [42; 32],
            ..claim
        },
    ] {
        assert!(verify(&issuer.issue(&bad)?).is_err());
    }
    assert!(verify(&[0; 513]).is_err());
    for i in [0, cert.len() - 1] {
        cert[i] ^= 1;
        assert!(verify(&cert).is_err());
        cert[i] ^= 1;
    }
    Ok(())
}
