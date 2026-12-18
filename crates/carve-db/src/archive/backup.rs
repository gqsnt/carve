//! Publish a manifest only after the database and every referenced file
//! are durable. A backup without MANIFEST.sha256 is incomplete.
use super::{maintenance::Inventory, *};
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
};

fn file_hash(path: &Path) -> Result<Hash> {
    let mut sha = Sha256::new();
    let mut file = File::options().read(true).write(true).open(path)?;
    ensure!(
        std::io::copy(&mut file, &mut sha)? > 0,
        "empty database backup"
    );
    file.sync_all()?;
    Ok(sha.finalize().into())
}

fn directory(dest: &Path) -> Result<()> {
    if !dest.try_exists()? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(dest)?;
    }
    ensure!(
        dest.symlink_metadata()?.is_dir() && fs::read_dir(dest)?.next().is_none(),
        "backup destination must be a new or empty directory"
    );
    Ok(())
}

impl Archive {
    pub fn backup(&mut self, dest: &Path) -> Result<Check> {
        directory(dest)?;
        let tmp = dest.join(".manifest.tmp");
        let mut manifest = BufWriter::new(File::create_new(&tmp)?);
        let (store, db_file, inventory) = match self {
            Self::Sqlite(db) => {
                use rusqlite::{Connection, OpenFlags, limits::Limit};
                let path = dest.join("carve.sqlite");
                // VACUUM INTO needs one temporary attachment. Never leave
                // ATTACH enabled when returning to the operator.
                let name = path.to_str().context("expected UTF-8 destination")?;
                let prior = db.db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 1)?;
                let result = db.db.execute("VACUUM INTO ?1", [name]);
                db.db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, prior)?;
                result?;
                // Concurrent commits after VACUUM must not enter this list.
                let copy = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                copy.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON")?;
                (db.blobs()?, "carve.sqlite", Inventory::sqlite(&copy)?)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store, config) => {
                let mut tx = maintenance::snapshot(sql)?;
                let inventory = Inventory::postgres(&mut tx)?;
                dump(config, &mut tx, &dest.join("carve.dump"))?;
                tx.commit()?;
                (&*store, "carve.dump", inventory)
            }
        };
        writeln!(
            manifest,
            "{}  {db_file}",
            blob::hex(file_hash(&dest.join(db_file))?)
        )?;
        let copy = FileBlobStore::new(dest.join("blobs"))?;
        let check = inventory.walk(store, None, |id, bytes| {
            ensure!(
                copy.put(id.kind, bytes)? == id && copy.get(id)?.is_some(),
                "backup readback failed"
            );
            let hash = blob::hex(id.sha256);
            writeln!(
                manifest,
                "{hash}  blobs/{}/{}.{}",
                &hash[..2],
                hash,
                id.kind.ext()
            )?;
            Ok(())
        })?;
        blob::sync_dir(&copy.root)?;
        manifest.flush()?;
        manifest.get_ref().sync_all()?;
        drop(manifest);
        fs::rename(tmp, dest.join("MANIFEST.sha256"))?;
        blob::sync_dir(dest)?;
        if let Some(parent) = dest.parent() {
            blob::sync_dir(parent)?;
        }
        Ok(check)
    }
}

#[cfg(feature = "postgres")]
fn dump(config: &postgres::Config, tx: &mut postgres::Transaction<'_>, dest: &Path) -> Result<()> {
    use postgres::config::Host;
    use std::{env, process::Command};

    let row=tx.query_one("SELECT pg_export_snapshot(),current_database(),session_user,host(inet_server_addr()),inet_server_port()",&[])?;
    let snapshot = row.try_get::<_, &str>(0)?;
    let db = row.try_get::<_, &str>(1)?;
    let user = row.try_get::<_, &str>(2)?;
    // pg_dump must import the snapshot on the very same instance. Pass
    // individual libpq fields, without putting a password or URI in argv.
    let mut cmd = Command::new("pg_dump");
    for (name, _) in env::vars_os() {
        let key = name.to_string_lossy().to_ascii_uppercase();
        if key.starts_with("PG") || key.starts_with("CARVE_") {
            cmd.env_remove(name);
        }
    }
    cmd.env("PGDATABASE", db)
        .env("PGUSER", user)
        .env("PGCONNECT_TIMEOUT", "3")
        .env("PGGSSENCMODE", "disable");
    if let Some(password) = config.get_password() {
        cmd.env(
            "PGPASSWORD",
            std::str::from_utf8(password).context("pg_dump needs a UTF-8 password")?,
        );
    }
    match config.get_hosts() {
        #[cfg(unix)]
        [Host::Unix(path)] => {
            ensure!(
                config.get_hostaddrs().is_empty() && path.is_absolute(),
                "expected absolute PostgreSQL socket directory"
            );
            cmd.env("PGHOST", path)
                .env(
                    "PGPORT",
                    config
                        .get_ports()
                        .first()
                        .copied()
                        .unwrap_or(5432)
                        .to_string(),
                )
                .env("PGSSLMODE", "disable");
        }
        [Host::Tcp(host)] => {
            let ca = env::var_os("CARVE_PG_SSLROOTCERT").unwrap_or_else(|| "system".into());
            cmd.env("PGHOST", host)
                .env("PGHOSTADDR", row.try_get::<_, &str>(3)?)
                .env("PGPORT", row.try_get::<_, i32>(4)?.to_string())
                .env("PGSSLMODE", "verify-full")
                .env("PGSSLROOTCERT", ca);
        }
        _ => anyhow::bail!("pg_dump requires a single PostgreSQL host"),
    }
    let status = cmd
        .args([
            "--format=custom",
            "--no-owner",
            "--no-acl",
            "--schema=carve",
            "--no-password",
            "--lock-wait-timeout=5s",
            "--snapshot",
            snapshot,
            "--file",
        ])
        .arg(dest)
        .status()
        .context("start PostgreSQL 18 pg_dump")?;
    ensure!(status.success(), "pg_dump failed ({status})");
    Ok(())
}
