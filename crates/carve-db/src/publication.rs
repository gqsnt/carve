//! A cursor describes commits already visible in published views. SQL
//! retains just the newest epoch for each scope. A missed wakeup is safe.
use super::*;

pub(crate) const POLICY: i32 = 0;
pub(crate) const SCORES: i32 = 1;
pub(crate) const RESET: i32 = 2;
pub(crate) const RULES: i32 = 3;
pub(crate) const RENAME: i32 = 4;
pub(crate) const CATALOG: i32 = 5;
pub(super) const CHANGES: &str =
    "SELECT scope,subject,epoch FROM publication WHERE epoch>$1 ORDER BY epoch";
pub(super) const MARK: &str = "INSERT INTO publication(scope,subject,epoch)
 VALUES ($1,$2,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch";
pub(super) fn install(tx: &rusqlite::Connection) -> Result<()> {
    if tx
        .prepare("SELECT 1 FROM sqlite_schema WHERE name='publication' AND type='table'")?
        .exists([])?
    {
        return Ok(());
    }
    tx.execute_batch("CREATE TABLE publication(scope INTEGER NOT NULL,subject INTEGER NOT NULL,epoch INTEGER NOT NULL,PRIMARY KEY(scope,subject)) STRICT, WITHOUT ROWID;
    CREATE INDEX publication_cursor ON publication(epoch);
    CREATE INDEX personal_times ON runs(player,map,track,stage,style,elapsed_ns,id) WHERE status IN ('active','restored','legacy');
    CREATE INDEX map_delta ON runs(map,id);")?;
    for table in ["roles", "bans", "mutes"] {
        policy(tx, table)?;
    }
    Ok(())
}
pub(super) fn policy(tx: &rusqlite::Connection, table: &str) -> Result<()> {
    let mark = MARK.replace("$1", "0").replace("$2", "0");
    for event in ["INSERT", "UPDATE", "DELETE"] {
        tx.execute_batch(&format!(
            "CREATE TRIGGER policy_{table}_{event} AFTER {event} ON {table} BEGIN {mark}; END;"
        ))?;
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
