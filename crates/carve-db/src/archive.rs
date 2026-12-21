//! Offline readback and retention. The catalog points at today's map.
//! Each proof or incident instead selects its own exact simulation revision.
use super::*;
use anyhow::Context;
use incident::Pin;
use rusqlite::OptionalExtension;
use std::path::Path;

mod backup;
pub(super) mod maintenance;
#[cfg(feature = "postgres")]
pub use maintenance::preview_postgres;
pub use maintenance::{Check, preview_sqlite};

pub enum Archive {
    Sqlite(Box<Sqlite>),
    #[cfg(feature = "postgres")]
    Postgres(Box<postgres::Client>, FileBlobStore, Box<postgres::Config>),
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

pub(super) const PAYLOADS:&str="SELECT cgh_sha256,CASE WHEN cin_inline IS NULL THEN cin_sha256 END FROM runs r WHERE (cgh_sha256 IS NOT NULL OR cin_sha256 IS NOT NULL)
 AND NOT (r.status='invalidated' AND EXISTS (SELECT 1 FROM audit_log a
 WHERE a.detail='run ' || CAST(r.id AS text) AND a.actor=0 AND a.action='release_erased_proof'))
 UNION ALL SELECT NULL,cin_sha256 FROM reports UNION ALL SELECT NULL,cin_sha256 FROM anticheat_flags";
// The immutable ledger is itself a backup reference. An object without
// a remaining PB is not a failed installation and must pass check later.
pub(super) const REVISIONS:&str="SELECT revision_sha256 FROM runs WHERE revision_sha256 IS NOT NULL
 UNION SELECT revision_sha256 FROM incident_pins WHERE revision_sha256 IS NOT NULL
 UNION SELECT revision_sha256 FROM sim_revisions UNION SELECT packed_sha256 FROM sim_revision_objects";
const AUTHORIZED:&str="SELECT i.issuer,i.provider,i.subject FROM runs r JOIN identities i ON i.account_id=r.player
 WHERE r.id=$1 AND r.status IN ('active','restored') AND i.issuer NOT LIKE '@%' AND r.cin_sha256 IS NOT NULL LIMIT 2";

fn read(store: &FileBlobStore, kind: Kind, sha256: Hash) -> Result<Vec<u8>> {
    store
        .get(Blob { kind, sha256 })?
        .context("archived object unavailable")
}
impl Archive {
    pub fn sqlite(path: &Path) -> Result<Self> {
        ensure!(
            path.is_file() && path.metadata()?.len() > 0,
            "missing or empty database"
        );
        Ok(Self::Sqlite(Box::new(Sqlite::open(path)?)))
    }
    #[cfg(feature = "postgres")]
    pub fn postgres(dsn: &str, root: &Path) -> Result<Self> {
        let config = Box::new(dsn.parse()?);
        let mut sql = pg::connect(&config, "archive")?;
        ensure!(
            sql.query_one("SELECT to_regclass('carve.meta') IS NOT NULL", &[])?
                .try_get::<_, bool>(0)?,
            "missing PostgreSQL authority"
        );
        // An entire shard tree may need restoration from a donor.
        let store = FileBlobStore::new(root)?;
        pg::migrate(&mut sql, Some(&store))?;
        Ok(Self::Postgres(Box::new(sql), store, config))
    }
    /// Import already qualified historical evidence. Install both immutable
    /// files first, then commit the event and its exact pin together.
    pub fn retain_incident(
        &mut self,
        event: incident::Event<'_>,
        pin: Pin,
        revision: &Revision,
        data: &[u8],
    ) -> Result<IncidentId> {
        ensure!(
            blob::unpack_inputs(data)?.starts_with(b"EVD1"),
            "not an EVD1 clip"
        );
        let store = match &*self {
            Self::Sqlite(db) => db.blobs()?,
            #[cfg(feature = "postgres")]
            Self::Postgres(_, store, _) => store,
        };
        let obj = store.install(revision)?;
        let cin = store.put(Kind::Inputs, data)?.sha256;
        match self {
            Self::Sqlite(db) => {
                let tx = db
                    .db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let id = authority::Tx::Sqlite(&tx).incident(event, pin, obj, cin)?;
                tx.commit()?;
                Ok(id)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, _, _) => {
                let mut tx = sql.transaction()?;
                let id = authority::Tx::Pg(&mut tx).incident(event, pin, obj, cin)?;
                tx.commit()?;
                Ok(id)
            }
        }
    }

    pub fn incident(&mut self, source: IncidentId) -> Result<Incident> {
        match self {
            Self::Sqlite(db) => Reader::Sqlite(db).incident(source, true),
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store, _) => Reader::Postgres(sql, store).incident(source, true),
        }
    }

    /// The issuer tuple is resolved at export, so durable input blobs do
    /// not hold a second copy of erasable identity or display information.
    pub fn ranked(&mut self, id: RecordId) -> Result<Ranked> {
        match self {
            Self::Sqlite(db) => {
                let tx = db.db.unchecked_transaction()?;
                db.provenance(id)?.check_media()?;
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
                let revision = db.run_revision(id)?;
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
            Self::Postgres(sql, store, _) => {
                let mut tx = sql
                    .build_transaction()
                    .read_only(true)
                    .isolation_level(postgres::IsolationLevel::RepeatableRead)
                    .start()?;
                Provenance::parse(
                    tx.query_one("SELECT provenance FROM runs WHERE id=$1", &[&id.0])?
                        .try_get(0)?,
                )?
                .check_media()?;
                let user = tx
                    .query_one(AUTHORIZED, &[&id.0])
                    .context("eligible retained run with unique verified subject required")?;
                let subject = Principal::new(user.try_get(0)?, user.try_get(1)?, user.try_get(2)?)?;
                let Recording {
                    run,
                    splits,
                    data,
                    revision,
                } = pg_recording(&mut tx, store, id)?;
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
            Self::Postgres(sql, store, _) => store.with_gc(delete, |store| {
                let mut tx = sql.transaction()?;
                if delete {
                    ensure!(tx.query_one("SELECT pg_try_advisory_xact_lock(48355911303213)", &[])?.try_get::<_,bool>(0)?, blob::ACTIVE);
                    tx.batch_execute("LOCK TABLE runs,reports,anticheat_flags,incident_pins,sim_revisions,sim_revision_objects IN SHARE ROW EXCLUSIVE MODE NOWAIT")?;
                }
                let keep=maintenance::references(&mut authority::Tx::Pg(&mut tx),10)?;
                let counts = store.sweep(&keep, delete)?;
                tx.commit()?;
                Ok(counts)
            })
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
                record.provenance.check_media()?;
                ensure!(
                    matches!(status.as_str(), "active" | "restored"),
                    "record unavailable"
                );
                let ghost = match cgh {
                    Some(hash) => read(db.blobs()?, Kind::Ghost, hash)?,
                    None => db.inline_replay(id)?,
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
                record.provenance.check_media()?;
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
        let query=format!("SELECT i.map_sha256,i.supplement_sha256,i.rules_sha256,i.sim_version,i.revision_sha256,e.cin_sha256
            FROM incident_pins i JOIN {table} e ON e.id=i.{key} JOIN sim_revision_objects o ON o.packed_sha256=i.revision_sha256
            AND o.map_sha256=i.map_sha256 AND o.supplement_sha256=i.supplement_sha256 WHERE e.id=$1");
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

#[cfg(feature = "postgres")]
fn pg_recording(
    tx: &mut impl postgres::GenericClient,
    store: &FileBlobStore,
    id: RecordId,
) -> Result<Recording> {
    let row=tx.query_one("SELECT r.*,p.display_name FROM runs r
                    JOIN players p ON p.id=r.player JOIN sim_revision_objects o
                    ON o.packed_sha256=r.revision_sha256 AND o.map_sha256=r.map_sha256 AND o.supplement_sha256=r.supplement_sha256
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

    Ok(Recording {
        run,
        splits,
        data,
        revision,
    })
}

pub(crate) const AUDIT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS audit_by_detail ON audit_log(detail)";

// A manual review has no automatic verification marker. Once a moderator
// intervenes the original marker is spent, even if they later reopen review.
pub(crate) const PENDING: &str = "SELECT r.id,
 CASE WHEN a.action='verify_run' AND d.body='promoted' THEN NULL ELSE d.body END,
 COUNT(*) OVER (),MIN(a.created) OVER () FROM audit_log a
 JOIN audit_detail d ON d.event=a.id
 JOIN runs r ON r.id=CAST(CASE WHEN a.action IN ('verify_wr','verify_run') THEN substr(a.detail,5) END AS BIGINT)
 WHERE a.actor=0 AND a.action IN ('verify_wr','verify_run') AND r.status='pending_review'
 AND r.provenance='verified_carve' AND r.cin_sha256 IS NOT NULL
 AND NOT EXISTS(SELECT 1 FROM audit_log m WHERE m.id>a.id AND m.detail=a.detail
 AND m.action IN ('pending_review','active','invalidate','restored'))
 ORDER BY CASE WHEN r.id>$1 THEN 0 ELSE 1 END,r.id LIMIT 1";
pub struct PendingProof {
    pub id: RecordId,
    pub pin: ProofPin,
    pub count: u64,
    pub oldest: u64,
    pub recording: Recording,
}
impl Reader<'_> {
    pub(super) fn pending(&mut self, cursor: &mut i64) -> Result<Option<PendingProof>> {
        let (id, hash, count, oldest, recording) = match self {
            Self::Sqlite(db) => {
                let Some((id, hash, count, oldest)) = db
                    .db
                    .query_row(PENDING, [*cursor], |r| {
                        Ok((
                            RecordId(r.get(0)?),
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                        ))
                    })
                    .optional()?
                else {
                    return Ok(None);
                };
                *cursor = id.0;
                let (run, splits, data) = db.stored_inputs(id)?;
                let revision = db.run_revision(id)?;
                (
                    id,
                    hash,
                    count,
                    oldest,
                    Recording {
                        run,
                        splits,
                        data,
                        revision,
                    },
                )
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(sql, store) => {
                let Some(row) = sql.query_opt(PENDING, &[&*cursor])? else {
                    return Ok(None);
                };
                let id = RecordId(row.try_get(0)?);
                *cursor = id.0;
                (
                    id,
                    row.try_get::<_, Option<String>>(1)?,
                    row.try_get::<_, i64>(2)?,
                    row.try_get::<_, i64>(3)?,
                    pg_recording(*sql, store, id)?,
                )
            }
        };
        let pin = match hash {
            None => ProofPin::Promoted,
            Some(hash) => ProofPin::Course(blob::parse_hash(&hash)?),
        };
        Ok(Some(PendingProof {
            id,
            pin,
            count: count.try_into()?,
            oldest: oldest.try_into()?,
            recording,
        }))
    }
}
