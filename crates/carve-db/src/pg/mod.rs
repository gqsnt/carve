//! One worker, two local connections. LISTEN is a wakeup, never the source
//! of truth. A repeatable-read projection includes the durable commit cursor.
use super::*;
use anyhow::{Context, bail};
use postgres::{Client, Config, NoTls, Transaction, fallible_iterator::FallibleIterator};
use std::time::{Duration, Instant};
use worker::Backend;
pub(super) mod projection;
pub(super) mod records;

pub(super) struct Store {
    sql: Client,
    config: Config,
    listener: Option<Client>,
    blobs: FileBlobStore,
    catalog: Vec<String>,
    cursor: i64,
    reconcile: Instant,
    retry: Instant,
}

pub(super) fn connect(config: &Config, kind: &str) -> Result<Client> {
    let mut c = config.clone();
    c.application_name(&format!("carve-{kind}-{}", std::process::id()))
        .connect_timeout(Duration::from_secs(3));
    let mut sql = c.connect(NoTls)?;
    sql.batch_execute(
        "SET search_path=carve,pg_catalog; SET statement_timeout='10s'; SET lock_timeout='5s'",
    )?;
    Ok(sql)
}
fn listen(config: &Config) -> Result<Client> {
    let mut c = connect(config, "listen")?;
    c.batch_execute("LISTEN carve_changed")?;
    Ok(c)
}
fn transaction(sql: &mut Client) -> Result<Transaction<'_>> {
    let mut tx = sql.transaction()?;
    // Serialize writes before the PB/WR read. Sequence allocation alone
    // cannot impose commit order when two servers finish concurrently.
    tx.execute("SELECT changed()", &[])?;
    Ok(tx)
}
pub(super) fn hash(data: &[u8]) -> Result<Hash> {
    data.try_into().context("corrupt SHA-256")
}
pub(super) fn migrate(sql: &mut Client, blobs: Option<&FileBlobStore>) -> Result<()> {
    {
        let mut tx = sql.transaction()?;
        tx.execute("SELECT pg_advisory_xact_lock(48355911303211)", &[])?;
        tx.batch_execute("CREATE SCHEMA IF NOT EXISTS carve")?;
        if !tx
            .query_one("SELECT to_regclass('carve.meta') IS NOT NULL", &[])?
            .try_get::<_, bool>(0)?
        {
            tx.batch_execute(include_str!("schema.sql"))?;
        }
        let version = tx
            .query_one("SELECT schema_version FROM meta", &[])?
            .try_get::<_, i32>(0)?;
        ensure!(matches!(version, 5..=8), "unsupported PostgreSQL schema");
        if version == 5 {
            tx.batch_execute(include_str!("v6.sql"))?;
            // Exclusive DDL lock and transactional trigger restoration.
            tx.batch_execute("ALTER TABLE runs DISABLE TRIGGER invalidation_only")?;
            let mut migrated = std::collections::HashSet::new();
            for row in tx.query(
                "SELECT rules_sha256,cin_sha256 FROM runs WHERE cin_sha256 IS NOT NULL",
                &[],
            )? {
                let rules = hash(row.try_get(0)?)?;
                if !migrated.contains(&rules)
                    && let Some(v) = blobs
                        .context("open the map store to migrate schema 5 proofs")?
                        .legacy_version(hash(row.try_get(1)?)?, rules)
                {
                    tx.execute(
                        "UPDATE runs SET sim_version=$1 WHERE rules_sha256=$2",
                        &[&v.name(), &rules.as_slice()],
                    )?;
                    migrated.insert(rules);
                }
            }
            tx.batch_execute("ALTER TABLE runs ENABLE TRIGGER invalidation_only")?;
        }
        if version < 7 {
            tx.batch_execute(include_str!("v7.sql"))?;
        }
        if version < 8 {
            tx.batch_execute(include_str!("v8.sql"))?;
        }
        hub::check_pg(&mut tx)?;
        tx.commit()?;
    }
    Ok(())
}
impl Store {
    pub(super) fn open(
        dsn: String,
        blobs: FileBlobStore,
        name: &str,
        revision: u32,
        mut catalog: Vec<String>,
    ) -> Result<(Self, MapId)> {
        ensure!(
            valid_text(name, 256)
                && catalog.len() <= 65536
                && catalog.iter().all(|n| valid_text(n, 256)),
            "bad map catalog"
        );
        let config: Config = dsn
            .parse()
            .context("invalid PostgreSQL connection configuration")?;
        let mut sql = connect(&config, "storage")?;
        migrate(&mut sql, Some(&blobs))?;
        let mut tx = transaction(&mut sql)?;
        let map=MapId(tx.query_one("INSERT INTO maps(name,revision) VALUES($1,$2) ON CONFLICT(name,revision) DO UPDATE SET name=excluded.name RETURNING id",&[&name,&i64::from(revision)])?.try_get(0)?);
        tx.execute("INSERT INTO catalog(name,current_id) VALUES($1,$2) ON CONFLICT(name) DO UPDATE SET current_id=excluded.current_id",&[&name,&map.0])?;
        tx.commit()?;
        catalog.sort_unstable();
        catalog.dedup();
        let listener = Some(listen(&config)?);
        Ok((
            Self {
                config,
                sql,
                listener,
                blobs,
                catalog,
                cursor: 0,
                reconcile: Instant::now(),
                retry: Instant::now(),
            },
            map,
        ))
    }
    fn notified(&mut self) -> Result<bool> {
        let Some(c) = self.listener.as_mut() else {
            return Ok(false);
        };
        let mut notifications = c.notifications();
        // A ready-only iter() never parks the current-thread reactor to service the socket.
        let mut iter = notifications.timeout_iter(Duration::from_micros(100));
        let mut changed = false;
        for _ in 0..256 {
            let Some(note) = iter.next()? else { break };
            changed |= note
                .payload()
                .parse::<i64>()
                .map_or(true, |v| v > self.cursor);
        }
        Ok(changed)
    }
}
fn write_zones(tx: &mut Transaction<'_>, map: MapId, zones: &[Zone]) -> Result<()> {
    tx.execute("DELETE FROM zones WHERE map=$1", &[&map.0])?;
    let add = tx.prepare("INSERT INTO zones VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")?;
    for z in zones {
        let mut coords = z.bounds.min.to_array().to_vec();
        coords.extend(z.bounds.max.to_array());
        if let Some(s) = z.spawn {
            coords.extend(s.position.to_array());
            coords.extend([s.pitch, s.yaw]);
        }
        tx.execute(
            &add,
            &[
                &map.0,
                &i32::from(z.track),
                &(z.kind as i32),
                &i32::from(z.number),
                &i32::from(z.branch),
                &i32::from(z.brush),
                &coords,
                &z.speed_limit,
                &z.meta.phys_clamp,
                &i64::from(z.meta.source_id),
                &z.meta.target.as_str(),
            ],
        )?;
    }
    Ok(())
}
mod admin_sql;
impl Backend for Store {
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media> {
        archive::Reader::Postgres(&mut self.sql, &self.blobs).media(id)
    }
    fn mount(&mut self, revision: Revision) -> Result<()> {
        let c = revision.content();
        self.blobs.mount(revision);
        if self.sql.query_opt("SELECT 1 FROM runs WHERE map_sha256=$1 AND supplement_sha256=$2 AND cin_sha256 IS NOT NULL LIMIT 1",&[&c.map_sha256.as_slice(),&c.supplement_sha256.as_slice()])?.is_some() {
            let hash=self.blobs.pin(c)?.context("missing mounted revision")?;
            let mut tx=self.sql.transaction()?;
            authority::Tx::Pg(&mut tx).revision(c,hash)?;
            tx.commit()?;
        }
        Ok(())
    }
    fn moderate(&mut self, d: Decision) -> Result<()> {
        admin_sql::apply(self, d)
    }
    fn interval(&self) -> Option<Duration> {
        Some(Duration::from_millis(25))
    }
    fn changed(&mut self) -> Result<bool> {
        let now = Instant::now();
        if self.sql.is_closed() {
            if now < self.retry {
                return Ok(false);
            }
            self.retry = now + Duration::from_secs(1);
            self.sql = connect(&self.config, "storage")?;
            self.reconcile = now;
        }
        let notified = self.notified();
        if notified.is_err() || self.listener.as_ref().is_some_and(Client::is_closed) {
            self.listener = None;
            self.retry = now + Duration::from_millis(350);
            eprintln!("PostgreSQL LISTEN disconnected at cursor {}", self.cursor);
        }
        let mut restored = false;
        if self.listener.is_none() && now >= self.retry {
            self.retry = now + Duration::from_secs(1);
            if let Ok(c) = listen(&self.config) {
                self.listener = Some(c);
                restored = true;
            }
        }
        if !notified.unwrap_or(false) && !restored && now < self.reconcile {
            return Ok(false);
        }
        let current: i64 = self
            .sql
            .query_one("SELECT epoch FROM meta", &[])?
            .try_get(0)?;
        if restored {
            eprintln!(
                "PostgreSQL LISTEN restored, resync cursor {} -> {current}",
                self.cursor
            );
        }
        self.reconcile = now + Duration::from_secs(2);
        Ok(current != self.cursor)
    }
    fn project(&mut self, map: MapId) -> Result<Projection> {
        let mut tx = self
            .sql
            .build_transaction()
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        let cursor = tx.query_one("SELECT epoch FROM meta", &[])?.try_get(0)?;
        let view = projection::load(&mut tx, map, &self.catalog, &self.blobs)?;
        tx.commit()?;
        self.cursor = cursor;
        Ok(view)
    }
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)> {
        let mut tx = self.sql.transaction()?;
        let id = authority::Tx::Pg(&mut tx).resolve(p)?;
        let access = admin_sql::read(&mut tx)?;
        tx.commit()?;
        Ok((id, access))
    }
    fn account(&mut self, id: AccountId, provider: &str, name: &str) -> Result<()> {
        validate_account(id, provider, name)?;
        let mut tx = transaction(&mut self.sql)?;
        ensure!(
            tx.query_opt(
                "SELECT 1 FROM erased_accounts WHERE account_id=$1",
                &[&id.0]
            )?
            .is_none(),
            "account erased"
        );
        tx.execute("INSERT INTO players(id,display_name) VALUES($1,$2) ON CONFLICT(id) DO UPDATE SET display_name=excluded.display_name",&[&id.0,&name])?;
        tx.execute(
            "INSERT INTO identities SELECT '@device',$1,$2,$3 WHERE NOT EXISTS (SELECT 1 FROM identities WHERE account_id=$3)",
            &[&provider, &id.0.to_string(), &id.0],
        )?;
        ensure!(
            tx.query_one(
                "SELECT provider FROM identities WHERE account_id=$1",
                &[&id.0]
            )?
            .try_get::<_, &str>(0)?
                == provider,
            "account already bound to another provider"
        );
        tx.commit()?;
        Ok(())
    }
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()> {
        tier.validate()?;
        let mut tx = transaction(&mut self.sql)?;
        tx.execute("INSERT INTO map_tiers VALUES($1,$2,$3) ON CONFLICT(map) DO UPDATE SET tier=excluded.tier, provenance=excluded.provenance",&[&map.0,&tier.tier.map(i32::from),&tier.provenance])?;
        tx.commit()?;
        Ok(())
    }
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        validate_zones(zones)?;
        let mut tx = transaction(&mut self.sql)?;
        write_zones(&mut tx, map, zones)?;
        tx.commit()?;
        Ok(())
    }
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>> {
        ensure!(!batch.is_empty(), "empty record batch");
        blob::staged(|force| {
            let staged = batch
                .iter()
                .map(|v| {
                    blob::Prepared::stage(
                        Some(&self.blobs),
                        v.run,
                        &v.splits,
                        v.replay.as_deref(),
                        v.inputs.as_deref(),
                        || records::preflight(&mut self.sql, v.run, force),
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            let mut tx = transaction(&mut self.sql)?;
            let mut answers = Vec::with_capacity(batch.len());
            for (attempt, media) in batch.iter().zip(staged) {
                answers.push(records::insert(&mut tx, media, attempt)?);
            }
            tx.commit()?;
            Ok(answers)
        })
    }
    fn invalidate(&mut self, id: RecordId, actor: AccountId, reason: &str) -> Result<()> {
        let mut tx = transaction(&mut self.sql)?;
        authority::Tx::Pg(&mut tx).review(
            id,
            actor,
            authority::Eligibility::Invalidated,
            reason,
        )?;
        tx.commit()?;
        Ok(())
    }
    fn timeline(&mut self, id: RecordId) -> Option<std::sync::Arc<[u8]>> {
        let row = self
            .sql
            .query_opt("SELECT cin_sha256 FROM runs WHERE id=$1", &[&id.0])
            .ok()??;
        let sha256 = hash(row.try_get(0).ok()?).ok()?;
        let data = self
            .blobs
            .get(Blob {
                kind: Kind::Inputs,
                sha256,
            })
            .ok()??;
        blob::unpack_inputs(&data).ok().map(Into::into)
    }
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>> {
        let r = self
            .sql
            .query_opt("SELECT cgh_sha256 FROM records WHERE id=$1", &[&id.0])?
            .context("missing replay")?;
        let Some(data): Option<&[u8]> = r.try_get(0)? else {
            bail!("missing replay")
        };
        self.blobs
            .get(Blob {
                kind: Kind::Ghost,
                sha256: hash(data)?,
            })?
            .context("missing ghost blob")
    }
}
