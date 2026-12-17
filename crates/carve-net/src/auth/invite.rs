//! Short-lived, scope-specific navigation. Possession never grants a role,
//! unbans an account, or substitutes for the normal admission handshake.
use super::*;
use crate::{SessionId, world::Navigate};
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use sha2::Digest;
use std::fmt;

const SIZE: usize = 1 + 8 + 8 + 64;
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Invite([u8; SIZE]);
impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Invite(<redacted>)")
    }
}

fn message(body: &[u8]) -> Hash {
    Sha256::new()
        .chain_update(b"carve/invite/v1\0")
        .chain_update(body)
        .finalize()
        .into()
}
impl Invite {
    pub fn from_hex(text: &str) -> Result<Self> {
        ensure!(
            text.len() == 2 * SIZE && text.is_ascii(),
            "invalid invite length"
        );
        let mut bytes = [0; SIZE];
        for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
            ensure!(
                pair.iter().all(u8::is_ascii_hexdigit),
                "invalid invite token"
            );
            *byte = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
        }
        Self::decode(&bytes).context("invalid scope or target")
    }
    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let grant = Self(bytes.try_into().ok()?);
        if grant.0[0] == 4 {
            grant.room()?;
        } else {
            grant.target()?;
        }
        (grant.expiry()? > 0).then_some(grant)
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
    fn expiry(&self) -> Option<u64> {
        Some(u64::from_le_bytes(self.0[9..17].try_into().ok()?))
    }
    fn target(&self) -> Option<Navigate> {
        let id = i64::from_le_bytes(self.0[1..9].try_into().ok()?);
        if id <= 0 {
            return None;
        }
        Some(match self.0[0] {
            0 => Navigate::Join(SessionId(id.try_into().ok()?)),
            1 => Navigate::Watch(SessionId(id.try_into().ok()?)),
            2 => Navigate::Record(id),
            3 => Navigate::Report(id),
            _ => return None,
        })
    }
    fn room(&self) -> Option<(u32, SessionId)> {
        let epoch = u32::from_le_bytes(self.0[1..5].try_into().ok()?);
        let id = u32::from_le_bytes(self.0[5..9].try_into().ok()?);
        (self.0[0] == 4 && epoch != 0 && id != 0).then_some((epoch, SessionId(id)))
    }
    pub fn verify_room(&self, key: Hash, now: u64, viewer: SessionId) -> Result<u32> {
        self.check(key, now)?;
        let (epoch, recipient) = self.room().context("invalid room invite")?;
        ensure!(viewer == recipient, "invalid room invite");
        Ok(epoch)
    }
    pub fn verify(&self, key: Hash, now: u64) -> Result<Navigate> {
        self.check(key, now)?;
        self.target().context("invalid invite scope")
    }
    fn check(&self, key: Hash, now: u64) -> Result<()> {
        let exp = self.expiry().context("missing expiry")?;
        ensure!(now < exp && exp - now <= 86400, "invalid or expired invite");
        VerifyingKey::from_bytes(&key)?
            .verify_strict(
                &message(&self.0[..17]),
                &Signature::from_slice(&self.0[17..])?,
            )
            .context("wrong Hub or invalid invite")
    }
}
impl ServerKey {
    pub fn invite(&self, action: Navigate, now: u64, ttl: u32) -> Result<Invite> {
        let (op, id) = match action {
            Navigate::Join(s) => (0, i64::from(s.0)),
            Navigate::Watch(s) => (1, i64::from(s.0)),
            Navigate::Record(n) => (2, n),
            Navigate::Report(n) => (3, n),
            _ => anyhow::bail!("unsupported invite scope"),
        };
        ensure!(id > 0, "invalid invite target");
        self.sign_invite(op, id.to_le_bytes(), now, ttl)
    }
    pub fn room_invite(
        &self,
        epoch: u32,
        recipient: SessionId,
        now: u64,
        ttl: u32,
    ) -> Result<Invite> {
        ensure!(epoch != 0 && recipient.0 != 0, "invalid room target");
        let mut id = [0; 8];
        id[..4].copy_from_slice(&epoch.to_le_bytes());
        id[4..].copy_from_slice(&recipient.0.to_le_bytes());
        self.sign_invite(4, id, now, ttl)
    }
    fn sign_invite(&self, op: u8, id: [u8; 8], now: u64, ttl: u32) -> Result<Invite> {
        ensure!((1..=86400).contains(&ttl), "invalid invite lifetime");
        let expires = now.checked_add(u64::from(ttl)).context("expiry overflow")?;
        let mut bytes = [0; SIZE];
        bytes[0] = op;
        bytes[1..9].copy_from_slice(&id);
        bytes[9..17].copy_from_slice(&expires.to_le_bytes());
        let sig = self.key().sign(&message(&bytes[..17]));
        bytes[17..].copy_from_slice(&sig.to_bytes());
        Ok(Invite(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invite_scope_tamper_expiry_and_wire() -> Result<()> {
        let signer = ServerKey::generate()?;
        let wrong = ServerKey::generate()?;
        for action in [
            Navigate::Join(SessionId(4)),
            Navigate::Watch(SessionId(u32::MAX)),
            Navigate::Record(i64::MAX),
            Navigate::Report(22),
        ] {
            let token = signer.invite(action, 123, 60)?;
            assert_eq!(token.verify(signer.public(), 182)?, action);
            assert!(token.verify(signer.public(), 183).is_err());
            assert!(token.verify(wrong.public(), 150).is_err());
            assert_eq!(Invite::from_hex(&token.hex())?, token);
            for nav in [action, Navigate::Invite(token)] {
                let wire = nav.encode();
                assert_eq!(Navigate::decode(&wire), Some(nav));
                for len in 0..wire.len() {
                    assert_eq!(Navigate::decode(&wire[..len]), None)
                }
            }
            for i in 0..SIZE {
                let mut copy = token;
                copy.0[i] ^= 1;
                assert!(copy.verify(signer.public(), 150).is_err())
            }
        }
        assert!(signer.invite(Navigate::Record(1), 5, 86401).is_err());
        assert!(signer.invite(Navigate::Report(0), 0, 1).is_err());
        assert!(signer.invite(Navigate::World(1), 5, 1).is_err());
        Ok(())
    }
}
