//! Offline readback and retention. The catalog points at today's map.
//! Each proof or incident instead selects its own exact simulation revision.
use super::*;
use anyhow::Context;
use incident::Pin;
use rusqlite::OptionalExtension;
use std::path::Path;

pub enum Archive {
    Sqlite(Box<Sqlite>),
    #[cfg(feature = "postgres")]
    Postgres(Box<postgres::Client>, FileBlobStore),
}

#[derive(Clone, Copy)]
pub enum IncidentId {
    Report(i64),
    Flag(i64),
}
pub struct Incident {
    pub pin: Pin,
    pub data: Vec<u8>,
    pub revision: Vec<u8>,
}
/// Complete offline verifier input. No mutable database or blob handles escape.
pub struct Recording {
    pub run: Run,
    pub splits: Vec<Split>,
    pub data: Vec<u8>,
    pub revision: Vec<u8>,
}

pub struct Ranked {
    pub subject: Principal,
    pub run: Run,
    pub splits: Vec<Split>,
    pub data: Vec<u8>,
    pub revision: Vec<u8>,
}

pub(super) const PAYLOADS:&str="SELECT cgh_sha256,CASE WHEN cin_inline IS NULL THEN cin_sha256 END FROM runs WHERE cgh_sha256 IS NOT NULL OR cin_sha256 IS NOT NULL
 UNION ALL SELECT NULL,cin_sha256 FROM reports UNION ALL SELECT NULL,cin_sha256 FROM anticheat_flags";
pub(super) const REVISIONS:&str="SELECT revision_sha256 FROM sim_revisions JOIN runs USING(map_sha256,supplement_sha256)
 WHERE cin_sha256 IS NOT NULL UNION SELECT revision_sha256 FROM sim_revisions JOIN incident_pins USING(map_sha256,supplement_sha256)";
pub(super) const PRUNE:&str="DELETE FROM sim_revisions AS s WHERE NOT EXISTS (SELECT 1 FROM runs r
 WHERE r.map_sha256=s.map_sha256 AND r.supplement_sha256=s.supplement_sha256 AND r.cin_sha256 IS NOT NULL)
 AND NOT EXISTS (SELECT 1 FROM incident_pins i WHERE i.map_sha256=s.map_sha256 AND i.supplement_sha256=s.supplement_sha256)";
const AUTHORIZED:&str="SELECT i.issuer,i.provider,i.subject FROM runs r JOIN identities i ON i.account_id=r.player
 WHERE r.id=$1 AND r.status IN ('active','restored') AND i.issuer NOT LIKE '@%' AND r.cin_sha256 IS NOT NULL LIMIT 2";

fn read(store: &FileBlobStore, kind: Kind, sha256: Hash) -> Result<Vec<u8>> {
    store
        .get(Blob { kind, sha256 })?
        .context("archived object unavailable")
}
impl Archive {
    pub fn sqlite(path: &Path) -> Result<Self> {
        ensure!(path.is_file(), "missing database");
        Ok(Self::Sqlite(Box::new(Sqlite::open(path)?)))
    }
    #[cfg(feature = "postgres")]
    pub fn postgres(dsn: &str, root: &Path) -> Result<Self> {
        let mut sql = pg::connect(&dsn.parse()?, "archive")?;
        pg::migrate(&mut sql, None)?;
        ensure!(root.is_dir(), "missing blob directory");
        Ok(Self::Postgres(Box::new(sql), FileBlobStore::new(root)))
    }
    pub fn incident(&mut self, source: IncidentId) -> Result<Incident> {
        match self {
            Self::Sqlite(db) => Reader::Sqlite(db).incident(source, true),
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store) => Reader::Postgres(sql, store).incident(source, true),
        }
    }

    /// The issuer tuple is resolved at export, so durable input blobs do
    /// not hold a second copy of erasable identity or display information.
    pub fn ranked(&mut self, id: RecordId) -> Result<Ranked> {
        match self {
            Self::Sqlite(db) => {
                let tx = db.db.unchecked_transaction()?;
                let subject = {
                    let mut q = tx.prepare(AUTHORIZED)?;
                    let mut rows = q.query([id.0])?;
                    let r = rows
                        .next()?
                        .context("eligible retained run with verified subject required")?;
                    let p = Principal::new(
                        &r.get::<_, String>(0)?,
                        &r.get::<_, String>(1)?,
                        &r.get::<_, String>(2)?,
                    )?;
                    ensure!(rows.next()?.is_none(), "ambiguous external identity");
                    p
                };
                let (run, splits, data) = db.stored_inputs(id)?;
                let revision = db.stored_revision(run.board.content)?;
                tx.commit()?;
                Ok(Ranked {
                    subject,
                    run,
                    splits,
                    data,
                    revision,
                })
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store) => {
                let mut tx = sql
                    .build_transaction()
                    .read_only(true)
                    .isolation_level(postgres::IsolationLevel::RepeatableRead)
                    .start()?;
                let user = tx
                    .query_one(AUTHORIZED, &[&id.0])
                    .context("eligible retained run with unique verified subject required")?;
                let subject = Principal::new(user.try_get(0)?, user.try_get(1)?, user.try_get(2)?)?;
                let row=tx.query_one("SELECT r.*,p.display_name,s.revision_sha256 FROM runs r
                    JOIN players p ON p.id=r.player JOIN sim_revisions s USING(map_sha256,supplement_sha256)
                    WHERE r.id=$1",&[&id.0])?;
                let run = pg::records::read(&row)?.run;
                let data = blob::retained(
                    store,
                    pg::hash(row.try_get("cin_sha256")?)?,
                    row.try_get("cin_inline")?,
                )?;
                let revision = read(
                    store,
                    Kind::Simulation,
                    pg::hash(row.try_get("revision_sha256")?)?,
                )?;
                let mut splits = vec![];
                for row in tx.query(
                    "SELECT * FROM splits WHERE record=$1 ORDER BY ordinal LIMIT $2",
                    &[&id.0, &(MAX_ZONES as i64 + 1)],
                )? {
                    splits.push(pg::projection::split(&row)?);
                }
                validate_attempt(&run, &splits, None)?;
                tx.commit()?;
                Ok(Ranked {
                    subject,
                    run,
                    splits,
                    data,
                    revision,
                })
            }
        }
    }

    pub fn gc(&mut self, delete: bool) -> Result<(usize, u64)> {
        match self {
            Self::Sqlite(db) => db.gc(delete),
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store) => {
                use postgres::fallible_iterator::FallibleIterator;
                let mut tx = sql.transaction()?;
                tx.batch_execute("LOCK TABLE runs,reports,anticheat_flags,incident_pins,sim_revisions IN SHARE ROW EXCLUSIVE MODE")?;
                let mut keep = std::collections::HashSet::new();
                for (statement, kinds) in [
                    (PAYLOADS, &[Kind::Ghost, Kind::Inputs][..]),
                    (REVISIONS, &[Kind::Simulation][..]),
                ] {
                    let mut rows = tx.query_raw(statement, std::iter::empty::<&i64>())?;
                    while let Some(row) = rows.next()? {
                        for (i, &kind) in kinds.iter().enumerate() {
                            if let Some(b) = row.try_get::<_, Option<&[u8]>>(i)? {
                                keep.insert(Blob {
                                    kind,
                                    sha256: pg::hash(b)?,
                                });
                            }
                        }
                    }
                }
                if delete {
                    tx.execute(PRUNE, &[])?;
                }
                let counts = store.gc(&keep, delete)?;
                tx.commit()?;
                Ok(counts)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaId {
    Record(RecordId),
    Report(i64),
}

pub enum Media {
    Record {
        record: Record,
        splits: Vec<Split>,
        ghost: std::sync::Arc<[u8]>,
        inputs: Option<std::sync::Arc<[u8]>>,
    },
    Report(Pin, Vec<u8>),
}

/// The callback runs on the storage worker. It may validate or index a
/// bounded recording, but must never wait for the real-time consumer.
pub struct Request {
    pub id: MediaId,
    pub done: Box<dyn FnOnce(Result<Media>) + Send>,
}
pub(super) enum Reader<'a> {
    Sqlite(&'a Sqlite),
    #[cfg(feature = "postgres")]
    Postgres(&'a mut postgres::Client, &'a FileBlobStore),
}
impl Reader<'_> {
    pub(super) fn media(&mut self, id: MediaId) -> Result<Media> {
        let id = match id {
            MediaId::Report(n) => {
                let event = self.incident(IncidentId::Report(n), false)?;
                return Ok(Media::Report(event.pin, event.data));
            }
            MediaId::Record(id) => id,
        };
        let (record, splits, ghost, inputs) = match self {
            Self::Sqlite(db) => {
                let (record, cin, cgh, status) = db.archived(id)?;
                ensure!(
                    matches!(status.as_str(), "active" | "restored"),
                    "record unavailable"
                );
                let ghost = match cgh {
                    Some(hash) => read(db.blobs()?, Kind::Ghost, hash)?,
                    None => db.replay(id)?,
                };
                let bytes = cin.and_then(|hash| db.input_bytes(id, hash).ok());
                (record, db.splits(id)?, ghost, bytes)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store) => {
                let row = sql.query_one(
                    "SELECT r.*,p.display_name FROM runs r JOIN players p ON p.id=r.player
                    WHERE r.id=$1 AND r.status IN ('active','restored')",
                    &[&id.0],
                )?;
                let record = pg::records::read(&row)?;
                let ghost = read(store, Kind::Ghost, pg::hash(row.try_get("cgh_sha256")?)?)?;
                let bytes = row
                    .try_get::<_, Option<&[u8]>>("cin_sha256")?
                    .and_then(|b| {
                        blob::retained(store, pg::hash(b).ok()?, row.try_get("cin_inline").ok()?)
                            .ok()
                    });
                let mut splits = vec![];
                for row in sql.query(
                    "SELECT * FROM splits WHERE record=$1 ORDER BY ordinal LIMIT $2",
                    &[&id.0, &(MAX_ZONES as i64 + 1)],
                )? {
                    splits.push(pg::projection::split(&row)?);
                }
                (record, splits, ghost, bytes)
            }
        };
        validate_attempt(&record.run, &splits, None)?;
        Ok(Media::Record {
            record,
            splits,
            ghost: ghost.into(),
            inputs: inputs.and_then(|p| blob::unpack_inputs(&p).ok().map(Into::into)),
        })
    }
    fn incident(&mut self, source: IncidentId, with_revision: bool) -> Result<Incident> {
        let (table, key, id) = match source {
            IncidentId::Report(n) => ("reports", "report", n),
            IncidentId::Flag(n) => ("anticheat_flags", "flag", n),
        };
        let query=format!("SELECT i.map_sha256,i.supplement_sha256,i.rules_sha256,i.sim_version,s.revision_sha256,e.cin_sha256
            FROM incident_pins i JOIN {table} e ON e.id=i.{key} JOIN sim_revisions s USING(map_sha256,supplement_sha256)
            WHERE e.id=$1");
        let (store, (map_sha256, supplement_sha256, rules, version, rev, cin)) = match self {
            Self::Sqlite(db) => {
                let row = db
                    .db
                    .query_row(&query, [id], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get::<_, String>(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    })
                    .optional()?
                    .context("missing incident or unpinned archival evidence")?;
                (db.blobs()?, row)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store) => {
                let r = sql
                    .query_opt(&query, &[&id])?
                    .context("missing incident or unpinned archival evidence")?;
                (
                    *store,
                    (
                        pg::hash(r.try_get(0)?)?,
                        pg::hash(r.try_get(1)?)?,
                        pg::hash(r.try_get(2)?)?,
                        r.try_get::<_, String>(3)?,
                        pg::hash(r.try_get(4)?)?,
                        pg::hash(r.try_get(5)?)?,
                    ),
                )
            }
        };
        Ok(Incident {
            pin: Pin {
                content: ContentIdentity {
                    map_sha256,
                    supplement_sha256,
                },
                rules,
                version: SimVersion::parse(&version).context("invalid simulation profile")?,
            },
            data: read(store, Kind::Inputs, cin)?,
            revision: if with_revision {
                read(store, Kind::Simulation, rev)?
            } else {
                Vec::new()
            },
        })
    }
}
