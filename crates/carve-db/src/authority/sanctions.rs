//! Only this module sees the block key. Never persist an issuer, subject,
//! account ID or operator-supplied free text alongside an erasure token.
use super::*;
use hmac::{Hmac, Mac};
use std::{io::Read, path::Path};

#[derive(Clone)]
pub struct SanctionKey([u8; 32]);

impl SanctionKey {
    pub fn from_bytes(key: [u8; 32]) -> Self {
        Self(key)
    }
    pub fn load(path: &Path) -> Result<Self> {
        let mut bytes = [0; 32];
        let mut file = std::fs::File::open(path)
            .with_context(|| format!("open sanction key {}", path.display()))?;
        file.read_exact(&mut bytes)
            .context("expected 32-byte sanction key")?;
        ensure!(file.read(&mut [0])? == 0, "expected 32-byte sanction key");
        Ok(Self(bytes))
    }
    fn token(&self, issuer: &str, provider: &str, subject: &str) -> Result<Hash> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0)
            .map_err(|_| anyhow::anyhow!("invalid sanction key"))?;
        mac.update(b"carve/sanction-block/v1\0");
        for field in [issuer, provider, subject] {
            mac.update(&u32::try_from(field.len())?.to_le_bytes());
            mac.update(field.as_bytes());
        }
        Ok(mac.finalize().into_bytes().into())
    }
    fn principal(&self, p: &Principal) -> Result<Hash> {
        self.token(&p.issuer, &p.provider, &p.subject)
    }
}

#[derive(Debug)]
pub struct Banned;
impl std::fmt::Display for Banned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Banned")
    }
}
impl std::error::Error for Banned {}

const NEED_KEY: &str = "active sanctions require [auth] sanction_hmac_key_file";

impl Tx<'_, '_> {
    pub(super) fn lock_principals(&mut self) -> Result<()> {
        #[cfg(feature = "postgres")]
        if let Self::Pg(c) = self {
            c.execute("SELECT pg_advisory_xact_lock(48355911303212)", &[])?;
        }
        Ok(())
    }

    pub(crate) fn check_blocks(&mut self, p: &Principal, key: Option<&SanctionKey>) -> Result<()> {
        let now = now()?;
        exec!(self, "DELETE FROM sanction_blocks WHERE expires<=$1", now);
        let Some(key) = key else {
            // An unconfigured operator or server cannot bypass an active block.
            ensure!(
                id!(self, "SELECT count(*) FROM sanction_blocks") == Some(0),
                NEED_KEY
            );
            return Ok(());
        };
        let token = key.principal(p)?;
        if id!(
            self,
            "SELECT count(*) FROM sanction_blocks WHERE token_hmac=$1",
            token.as_slice()
        ) != Some(0)
        {
            bail!(Banned)
        }
        Ok(())
    }

    pub(super) fn retain_blocks(&mut self, id: i64, key: Option<&SanctionKey>) -> Result<()> {
        let now = now()?;
        // HAVING distinguishes no rows from a permanent ban. No finite
        // active expiration can equal the negative permanent sentinel.
        let Some(until) = id!(
            self,
            "SELECT CASE WHEN count(*)=count(expires) THEN max(expires) ELSE -1 END
            FROM bans WHERE account_id=$1 AND revoked IS NULL AND (expires IS NULL OR expires>$2)
            HAVING count(*)>0",
            id,
            now
        ) else {
            return Ok(());
        };
        let key = key.context(NEED_KEY)?;
        let expires = (until >= 0).then_some(until);
        const IDENTITIES: &str =
            "SELECT issuer,provider,subject FROM identities WHERE account_id=$1";
        let mut tokens = Vec::new();
        match self {
            Self::Sqlite(c) => {
                let mut stmt = c.prepare(IDENTITIES)?;
                let mut rows = stmt.query([id])?;
                while let Some(row) = rows.next()? {
                    tokens.push(key.token(
                        row.get_ref(0)?.as_str()?,
                        row.get_ref(1)?.as_str()?,
                        row.get_ref(2)?.as_str()?,
                    )?);
                }
            }
            #[cfg(feature = "postgres")]
            Self::Pg(c) => {
                for row in c.query(IDENTITIES, &[&id])? {
                    tokens.push(key.token(row.try_get(0)?, row.try_get(1)?, row.try_get(2)?)?);
                }
            }
        }
        for token in tokens {
            exec!(self,"INSERT INTO sanction_blocks(token_hmac,expires,reason,created)
                VALUES($1,$2,'active ban',$3) ON CONFLICT(token_hmac) DO UPDATE SET expires=CASE
                WHEN sanction_blocks.expires IS NULL OR excluded.expires IS NULL THEN NULL
                WHEN sanction_blocks.expires>excluded.expires THEN sanction_blocks.expires ELSE excluded.expires END",
                token.as_slice(),expires,now);
        }
        Ok(())
    }

    pub(super) fn unban(
        &mut self,
        p: &Principal,
        key: Option<&SanctionKey>,
    ) -> Result<Option<AccountId>> {
        let id = self.lookup(p)?;
        let mut revoked = 0;
        if let Some(key) = key {
            let token = key.principal(p)?;
            revoked += exec!(
                self,
                "DELETE FROM sanction_blocks WHERE token_hmac=$1",
                token.as_slice()
            );
        } else if id.is_none() {
            ensure!(
                id!(self, "SELECT count(*) FROM sanction_blocks") == Some(0),
                NEED_KEY
            );
        }
        if let Some(id) = id {
            revoked += exec!(
                self,
                "UPDATE bans SET revoked=$1 WHERE account_id=$2 AND revoked IS NULL",
                now()?,
                id.0
            );
        }
        ensure!(revoked > 0, "no active ban");
        self.audit(
            AccountId(0),
            "unban",
            &id.map_or_else(|| "erased principal".into(), |v| format!("account {}", v.0)),
            id,
            "",
        )?;
        Ok(id)
    }
}
