//! A cursor describes commits already visible in published views. SQL
//! retains just the newest epoch for each scope. A missed wakeup is safe.
use super::*;

pub(crate) const POLICY: i32 = 0;
pub(crate) const SCORES: i32 = 1;
pub(crate) const RESET: i32 = 2;
pub(crate) const RULES: i32 = 3;
pub(crate) const RENAME: i32 = 4;
pub(crate) const CATALOG: i32 = 5;
pub(super) const UNAVAILABLE: &str =
    "SELECT id FROM runs WHERE map=$1 AND status IN ('pending_review','invalidated')";
pub(super) const CHANGES: &str =
    "SELECT scope,subject,epoch FROM publication WHERE epoch>$1 ORDER BY epoch";
pub(super) const MARK: &str = "INSERT INTO publication(scope,subject,epoch)
 VALUES ($1,$2,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch";
/// A malformed v9 database must fail closed. Repairing the schema
/// during open could silently lose policy publications.
pub(super) fn check(tx: &rusqlite::Connection) -> Result<()> {
    tx.prepare(CHANGES)?;
    tx.prepare("SELECT epoch FROM publication INDEXED BY publication_cursor LIMIT 1")?;
    tx.prepare("SELECT sim_version,cin_inline FROM records LIMIT 1")?;
    let mut trigger =
        tx.prepare("SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name=? AND tbl_name=?")?;
    for table in ["roles", "bans", "mutes", "account_entitlements"] {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            ensure!(
                trigger.exists([&format!("policy_{table}_{event}"), table])?,
                "missing publication trigger for {table} {event}"
            );
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refresh {
    Directory,
    Policy,
    Catalog,
    Name(AccountId),
    Rules(MapId),
    Completed(Option<MapId>),
    Scores(MapId, i64),
}
