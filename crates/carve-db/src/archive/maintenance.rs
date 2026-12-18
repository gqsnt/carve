//! All reference walks share the same inventory, including old non-PBs
//! and failed reviews. Keep only digests in memory between database rows.
use super::*;
use anyhow::{bail, ensure};
use authority::Tx;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub struct Check {
    pub files: usize,
    pub inline: usize,
    pub repaired: usize,
}

// Stream byte columns through the same validator on both engines. In
// particular, do not collect a whole realm's inline media into one Vec.
fn binary_rows<const N: usize>(
    tx: &mut Tx<'_, '_>,
    query: &str,
    mut visit: impl FnMut([Option<&[u8]>; N]) -> Result<()>,
) -> Result<()> {
    match tx {
        Tx::Sqlite(c) => {
            let mut statement = c.prepare(query)?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let mut values = [None; N];
                for (i, v) in values.iter_mut().enumerate() {
                    *v = match row.get_ref(i)? {
                        ValueRef::Null => None,
                        ValueRef::Blob(b) => Some(b),
                        _ => bail!("expected a binary database column"),
                    };
                }
                visit(values)?;
            }
        }
        #[cfg(feature = "postgres")]
        Tx::Pg(c) => {
            use postgres::fallible_iterator::FallibleIterator;
            let mut rows = c.query_raw(query, std::iter::empty::<&i64>())?;
            while let Some(row) = rows.next()? {
                let mut values = [None; N];
                for (i, v) in values.iter_mut().enumerate() {
                    *v = row.try_get(i)?;
                }
                visit(values)?;
            }
        }
    }
    Ok(())
}

fn digest(bytes: Option<&[u8]>) -> Result<Hash> {
    bytes
        .context("missing SHA-256")?
        .try_into()
        .context("corrupt SHA-256")
}

pub(crate) fn references(tx: &mut Tx<'_, '_>, version: i64) -> Result<HashSet<Blob>> {
    ensure!(
        matches!(version, 9..=11),
        "unsupported GC schema v{version}"
    );
    let mut keep = HashSet::new();
    binary_rows(tx, PAYLOADS, |[cgh, cin]| {
        for (kind, b) in [(Kind::Ghost, cgh), (Kind::Inputs, cin)] {
            if b.is_some() {
                keep.insert(Blob {
                    kind,
                    sha256: digest(b)?,
                });
            }
        }
        Ok(())
    })?;
    let revisions = if version == 9 {
        "SELECT revision_sha256 FROM sim_revisions"
    } else {
        REVISIONS
    };
    binary_rows(tx, revisions, |[sha]| {
        keep.insert(Blob {
            kind: Kind::Simulation,
            sha256: digest(sha)?,
        });
        Ok(())
    })?;
    Ok(keep)
}

/// Read-only even on a v9 deployment. Do not initialize a realm, take
/// a writer reservation or run a migration to estimate reclaimable bytes.
pub fn preview_sqlite(path: &Path) -> Result<(usize, u64)> {
    let store = FileBlobStore::snapshot(FileBlobStore::db_root(path))?;
    // A read-only WAL connection can still *create* -wal and -shm.
    // Join an existing live WAL, otherwise require a closed snapshot.
    let sidecar = |suffix: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        Path::new(&p).is_file()
    };
    let mut db = if sidecar("-wal") && sidecar("-shm") {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch(
            "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY",
        )?;
        db
    } else {
        Sqlite::immutable_db(path)?
    };
    let tx = db.transaction()?;
    ensure!(
        tx.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0))? == 0x43525645,
        "unexpected database"
    );
    let version = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let keep = references(&mut Tx::Sqlite(&tx), version)?;
    tx.commit()?;
    store.sweep(&keep, false)
}

#[cfg(feature = "postgres")]
pub fn preview_postgres(dsn: &str, root: &Path) -> Result<(usize, u64)> {
    let store = FileBlobStore::snapshot(root.into())?;
    let mut db = pg::connect(&dsn.parse()?, "preview")?;
    let mut tx = snapshot(&mut db)?;
    let version = tx
        .query_one("SELECT schema_version FROM meta", &[])?
        .try_get::<_, i32>(0)?;
    let keep = references(&mut Tx::Pg(&mut tx), i64::from(version))?;
    tx.commit()?;
    store.sweep(&keep, false)
}

#[cfg(feature = "postgres")]
pub(super) fn snapshot(db: &mut postgres::Client) -> Result<postgres::Transaction<'_>> {
    Ok(db
        .build_transaction()
        .read_only(true)
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .start()?)
}

#[derive(Default)]
pub(super) struct Inventory {
    files: Vec<Blob>,
    objects: HashMap<Hash, blob::Object>,
    inline: usize,
    errors: Vec<String>,
}

impl Inventory {
    pub(super) fn sqlite(db: &Connection) -> Result<Self> {
        let tx = db.unchecked_transaction()?;
        let mut inventory = Self::default();
        for row in tx
            .prepare("PRAGMA integrity_check")?
            .query_map([], |r| r.get::<_, String>(0))?
        {
            let detail = row?;
            if detail != "ok" {
                inventory.errors.push(detail);
            }
        }
        for row in tx
            .prepare("PRAGMA foreign_key_check")?
            .query_map([], |r| r.get::<_, String>(0))?
        {
            inventory
                .errors
                .push(format!("broken foreign key on {}", row?));
        }
        inventory.collect(&mut Tx::Sqlite(&tx))?;
        tx.commit()?;
        Ok(inventory)
    }

    #[cfg(feature = "postgres")]
    pub(super) fn postgres(tx: &mut postgres::Transaction<'_>) -> Result<Self> {
        let mut inventory = Self::default();
        // Validate existing data too. An enabled FK only guards new writes.
        // pg_catalog.format quotes each identifier, including composite keys.
        for row in tx.query(include_str!("foreign_keys.sql"), &[])? {
            let name = row.try_get::<_, &str>(0)?;
            if !row.try_get::<_, bool>(1)?
                || tx
                    .query_one(row.try_get::<_, &str>(2)?, &[])?
                    .try_get::<_, bool>(0)?
            {
                inventory.errors.push(format!("broken foreign key {name}"));
            }
        }
        inventory.collect(&mut Tx::Pg(tx))?;
        Ok(inventory)
    }

    fn collect(&mut self, tx: &mut Tx<'_, '_>) -> Result<()> {
        self.files = references(tx, 10)?.into_iter().collect();
        self.files.sort_unstable();
        binary_rows(
            tx,
            "SELECT packed_sha256,canonical_sha256,map_sha256,supplement_sha256 FROM sim_revision_objects",
            |[packed, canonical, map, supplement]| {
                let packed = digest(packed)?;
                self.objects.insert(
                    packed,
                    blob::Object {
                        packed,
                        canonical: digest(canonical)?,
                        content: ContentIdentity {
                            map_sha256: digest(map)?,
                            supplement_sha256: digest(supplement)?,
                        },
                    },
                );
                Ok(())
            },
        )?;
        binary_rows(
            tx,
            "SELECT cin_sha256,cin_inline FROM runs WHERE cin_inline IS NOT NULL",
            |[cin, data]| {
                let sha = digest(cin)?;
                let bytes = data.context("missing inline CIN")?;
                self.inline += 1;
                if !(9..=4096).contains(&bytes.len()) || Hash::from(Sha256::digest(bytes)) != sha {
                    self.errors
                        .push(format!("{} inline CIN digest mismatch", blob::hex(sha)));
                }
                Ok(())
            },
        )?;
        let checks = include_str!("consistency.sql");
        match tx {
            Tx::Sqlite(c) => {
                for row in c
                    .prepare(checks)?
                    .query_map([], |row| row.get::<_, String>(0))?
                {
                    self.errors.push(row?);
                }
            }
            #[cfg(feature = "postgres")]
            Tx::Pg(c) => {
                for row in c.query(checks, &[])? {
                    self.errors.push(row.try_get(0)?);
                }
            }
        }
        Ok(())
    }
    fn verified(&self, store: &FileBlobStore, id: Blob) -> Result<Vec<u8>> {
        let bytes = store.get(id)?.context("missing blob")?;
        if id.kind == Kind::Simulation {
            let object = self
                .objects
                .get(&id.sha256)
                .context("missing simulation object row")?;
            let actual = blob::Object::verify(&bytes, object.packed, object.content)?;
            ensure!(
                actual.canonical == object.canonical,
                "canonical simulation digest mismatch"
            );
        }
        Ok(bytes)
    }
    /// Report all failed objects in one pass. Repairs reuse the durable
    /// install path, and must pass a new read of the destination.
    pub(super) fn walk(
        mut self,
        store: &FileBlobStore,
        donor: Option<&FileBlobStore>,
        mut visit: impl FnMut(Blob, &[u8]) -> Result<()>,
    ) -> Result<Check> {
        let mut check = Check {
            files: self.files.len(),
            inline: self.inline,
            repaired: 0,
        };
        for &id in &self.files {
            let result = self.verified(store, id).or_else(|error| {
                let Some(donor) = donor else {
                    return Err(error);
                };
                let bytes = self
                    .verified(donor, id)
                    .with_context(|| format!("{error:#}, donor rejected"))?;
                store.repair(id, &bytes)?;
                drop(bytes);
                let bytes = self.verified(store, id)?;
                check.repaired += 1;
                Ok(bytes)
            });
            match result {
                Ok(data) => visit(id, &data)?,
                Err(err) => self
                    .errors
                    .push(format!("{}: {err:#}", store.path(id).display())),
            }
        }
        ensure!(
            self.errors.is_empty(),
            "archive check failed\n{}",
            self.errors.join("\n")
        );
        Ok(check)
    }
}

impl Archive {
    pub fn check(&mut self, repair_from: Option<&Path>) -> Result<Check> {
        let donor = repair_from
            .map(|p| FileBlobStore::snapshot(p.to_owned()))
            .transpose()?;
        let (store, inventory) = match self {
            Self::Sqlite(db) => (db.blobs()?, Inventory::sqlite(&db.db)?),
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store, _) => {
                let mut tx = snapshot(sql)?;
                let inventory = Inventory::postgres(&mut tx)?;
                tx.commit()?;
                (&*store, inventory)
            }
        };
        inventory.walk(store, donor.as_ref(), |_, _| Ok(()))
    }
}
