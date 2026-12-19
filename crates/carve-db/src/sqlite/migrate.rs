//! Open holds the writer reservation across the pre-upgrade snapshot and
//! the entire v9 → v10 → v11 change. A second opener observes one version only.
use super::*;
use rusqlite::{OpenFlags, backup::NO_PROGRESS};
use std::fs;

fn quick_check(db: &Connection) -> Result<()> {
    let report: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    ensure!(report == "ok", "SQLite quick_check: {report}");
    Ok(())
}

fn backup(path: &Path, version: i64) -> Result<()> {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".v{version}.bak"));
    let dest = Path::new(&name);
    if dest.try_exists()? {
        ensure!(
            dest.symlink_metadata()?.is_file(),
            "invalid v{version} backup path"
        );
        return Ok(());
    }

    // Reading through SQLite includes committed WAL pages. The source
    // connection that holds BEGIN IMMEDIATE cannot itself run backup().
    let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let temp = dest.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed()?.as_nanos()
    ));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.write(true).create_new(true).open(&temp)?;
    let result = (|| {
        source.backup("main", &temp, NO_PROGRESS)?;
        file.sync_all()?;
        drop(file);
        // Link rather than overwrite any previous operator recovery copy.
        fs::hard_link(&temp, dest)?;
        blob::sync_dir(dest.parent().context("missing database directory")?)
    })();
    let _ = fs::remove_file(temp);
    result
}

pub(super) fn schema(db: &mut Connection, path: Option<&Path>) -> Result<Option<FileBlobStore>> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let tx = db.transaction_with_behavior(match version {
        0 | 9 | 10 => TransactionBehavior::Immediate,
        _ => TransactionBehavior::Deferred,
    })?;
    let id: i64 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match (id, version) {
        (0, 0) => {
            ensure!(
                !tx.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?,
                "database already contains unrelated tables"
            );
            tx.execute_batch(include_str!("v9.sql"))?;
        }
        (0x43525645, 9 | 10) => {
            hub::check_sqlite(&tx)?;
            publication::check(&tx)?;
            quick_check(&tx)?;
            if let Some(path) = path {
                backup(path, version)
                    .with_context(|| format!("could not save v{version} backup"))?;
            }
        }
        (0x43525645, 11) => {}
        (0x43525645, 1..=8) => {
            anyhow::bail!("schema v{version}: open once with Carve 0.4.11 to upgrade to v9")
        }
        (0x43525645, 12..) => {
            anyhow::bail!("schema v{version}: upgrade Carve (supported through v11)")
        }
        _ => anyhow::bail!("unsupported database identity or version"),
    }
    let blobs = path.map(FileBlobStore::for_db).transpose()?;
    if version < 10 {
        tx.execute_batch(include_str!("v10.sql"))?;
        let mut writer = authority::Tx::Sqlite(&tx);
        let mut revisions =
            tx.prepare("SELECT map_sha256,supplement_sha256,revision_sha256 FROM sim_revisions")?;
        let mut rows = revisions.query([])?;
        while let Some(row) = rows.next()? {
            let content = ContentIdentity {
                map_sha256: row.get(0)?,
                supplement_sha256: row.get(1)?,
            };
            let packed = row.get(2)?;
            let object = blobs
                .as_ref()
                .context("v9 revisions require a blob store")?
                .backfill(content, packed)
                .with_context(|| format!("migrate simulation {}", blob::hex(packed)))?;
            writer.object(object)?;
        }
        writer.lineage()?;
        ensure!(
            !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
            "migration would orphan stored data"
        );
    }
    if version < 11 {
        tx.execute_batch(include_str!("../baseline.sql"))?;
    }
    tx.execute_batch(archive::AUDIT_INDEX)?;
    hub::check_sqlite(&tx)?;
    publication::check(&tx)?;
    tx.prepare("SELECT issuer,kid,revoked_at,reason FROM revoked_keys LIMIT 0")?;
    tx.prepare("SELECT provenance,revision_sha256 FROM records LIMIT 0")?;
    tx.prepare("SELECT packed_sha256,canonical_sha256,map_sha256,supplement_sha256,created FROM sim_revision_objects LIMIT 0")?;
    tx.prepare("SELECT revision_sha256 FROM incident_pins LIMIT 0")?;
    tx.prepare(
        "SELECT name,directory_revision,map_id,map_sha256,first_seen FROM map_packages LIMIT 0",
    )?;
    tx.prepare("SELECT token_hmac,expires,reason,created FROM sanction_blocks LIMIT 0")?;
    tx.prepare(
        "SELECT map_sha256 FROM maps INDEXED BY map_gameplay WHERE map_sha256 IS NOT NULL LIMIT 0",
    )?;
    for (table, triggers) in [
        (
            "runs",
            &[
                "insert_run",
                "immutable_run",
                "immutable_proof",
                "invalidation_only",
                "keep_run",
            ][..],
        ),
        (
            "sim_revision_objects",
            &["insert_revision", "immutable_revision", "keep_revision"][..],
        ),
        (
            "incident_pins",
            &["insert_pin", "immutable_pin", "keep_pin"][..],
        ),
        ("audit_log", &["immutable_audit", "keep_audit"][..]),
        (
            "revoked_keys",
            &[
                "policy_revoked_keys_INSERT",
                "policy_revoked_keys_UPDATE",
                "policy_revoked_keys_DELETE",
            ][..],
        ),
    ] {
        for name in triggers {
            ensure!(
                tx.prepare_cached(
                    "SELECT 1 FROM sqlite_schema WHERE type='trigger' AND tbl_name=? AND name=?"
                )?
                .exists([table, *name])?,
                "missing {name} trigger"
            );
        }
    }
    tx.commit()?;
    Ok(blobs)
}
