//! One worker, two local connections. LISTEN is a wakeup, never the source
//! of truth. A repeatable-read projection includes the durable commit cursor.
use super::*;
use anyhow::{Context, bail};
use postgres::{Client, Config, Transaction, fallible_iterator::FallibleIterator};
use std::time::{Duration, Instant};
use worker::Engine;
mod persist;
pub(super) mod projection;
pub(super) mod records;
mod tls;

pub(super) struct PgStore {
    sql: Client,
    plan: records::Plan,
    config: Config,
    listener: Option<Client>,
    blobs: Option<FileBlobStore>,
    sanction_key: Option<authority::SanctionKey>,
    pub(super) verify_scope: VerifyScope,
    catalog: Vec<String>,
    reconcile: Instant,
    retry: Instant,
}

pub(super) fn connect(config: &Config, kind: &str) -> Result<Client> {
    let mut c = config.clone();
    c.application_name(&format!("carve-{kind}-{}", std::process::id()))
        .connect_timeout(Duration::from_secs(3))
        .keepalives(true)
        .keepalives_idle(Duration::from_secs(15))
        .keepalives_interval(Duration::from_secs(5))
        .keepalives_retries(3);
    let mut sql = tls::connect(&mut c)?;
    sql.batch_execute("SET search_path=carve,pg_catalog; SET lock_timeout='5s'")?;
    sql.batch_execute(match kind {
        "operator" | "archive" | "preview" => "SET statement_timeout='10min'",
        _ => "SET statement_timeout='10s'",
    })?;
    ensure!(
        sql.query_one(
            "SELECT current_setting('server_version_num')::integer >= 180000",
            &[]
        )?
        .try_get::<_, bool>(0)?,
        "PostgreSQL 18 or newer required"
    );
    if kind == "storage" {
        ensure!(
            sql.query_one("SELECT pg_try_advisory_lock_shared(48355911303213)", &[])?
                .try_get::<_, bool>(0)?,
            "realm is locked for destructive gc"
        );
    }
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
    tx.execute("SELECT epoch FROM meta FOR UPDATE", &[])?;
    Ok(tx)
}
pub(super) fn hash(data: &[u8]) -> Result<Hash> {
    data.try_into().context("corrupt SHA-256")
}
pub(super) fn migrate(sql: &mut Client, blobs: Option<&FileBlobStore>) -> Result<()> {
    migrate_with(sql, blobs, |_| Ok(()))
}

fn migrate_with(
    sql: &mut Client,
    blobs: Option<&FileBlobStore>,
    inspect: impl FnOnce(&mut Transaction<'_>) -> Result<()>,
) -> Result<()> {
    {
        let mut tx = sql.transaction()?;
        tx.batch_execute("SET LOCAL statement_timeout='10min'")?;
        inspect(&mut tx)?;
        tx.execute("SELECT pg_advisory_xact_lock(48355911303211)", &[])?;
        tx.batch_execute("CREATE SCHEMA IF NOT EXISTS carve")?;
        if !tx
            .query_one("SELECT to_regclass('carve.meta') IS NOT NULL", &[])?
            .try_get::<_, bool>(0)?
        {
            tx.batch_execute(include_str!("v5.sql"))?;
        }
        let version = tx
            .query_one("SELECT schema_version FROM meta", &[])?
            .try_get::<_, i32>(0)?;
        ensure!(
            matches!(version, 5..=11),
            "unsupported PostgreSQL schema v{version} (supported v5..=11)"
        );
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
        hub::check_pg(&mut tx, version < 9)?;
        if version < 9 {
            tx.batch_execute(include_str!("009.sql"))?;
            tx.batch_execute(
                "ALTER TABLE runs ADD COLUMN cin_inline BYTEA CHECK(cin_inline IS NULL
                  OR (cin_sha256 IS NOT NULL AND octet_length(cin_inline) BETWEEN 9 AND 4096));
                CREATE TRIGGER entitlement_change AFTER INSERT OR UPDATE OR DELETE
                ON account_entitlements FOR EACH STATEMENT EXECUTE FUNCTION policy_changed();
                UPDATE meta SET schema_version=9;",
            )?;
        }
        if !tx
            .query_one("SELECT to_regclass('carve.publication') IS NOT NULL", &[])?
            .try_get::<_, bool>(0)?
        {
            tx.batch_execute(include_str!("publication.sql"))?;
        }
        if version < 10 {
            tx.batch_execute(
                "LOCK TABLE sim_revisions,runs,incident_pins,maps IN ACCESS EXCLUSIVE MODE",
            )?;
            tx.batch_execute(include_str!("schema.sql"))?;
            for row in tx.query(
                "SELECT map_sha256,supplement_sha256,revision_sha256 FROM sim_revisions",
                &[],
            )? {
                let content = ContentIdentity {
                    map_sha256: hash(row.try_get(0)?)?,
                    supplement_sha256: hash(row.try_get(1)?)?,
                };
                let packed = hash(row.try_get(2)?)?;
                let object = blobs
                    .context("open the map store to migrate simulation objects")?
                    .backfill(content, packed)
                    .with_context(|| format!("migrate simulation {}", blob::hex(packed)))?;
                authority::Tx::Pg(&mut tx).object(object)?;
            }
            tx.batch_execute(include_str!("010.sql"))?;
            authority::Tx::Pg(&mut tx).lineage()?;
        }
        if version < 11 {
            tx.batch_execute(include_str!("011.sql"))?;
        }
        tx.batch_execute(archive::AUDIT_INDEX)?;
        tx.prepare("SELECT issuer,kid,revoked_at,reason FROM revoked_keys LIMIT 0")?;
        tx.prepare("SELECT r.provenance,r.revision_sha256,o.canonical_sha256,p.revision_sha256,
            m.map_sha256,t.token_hmac,a.map_id FROM records r,sim_revision_objects o,incident_pins p,
            maps m,sanction_blocks t,map_packages a LIMIT 0")?;
        // A disabled guard does not protect historical evidence. Check
        // origin/always triggers before accepting even an existing realm.
        if let Some(row) = tx.query_opt(
            "SELECT name FROM (VALUES
             ('runs','invalidation_only'),('runs','keep_run'),('runs','immutable_run'),
             ('runs','insert_run'),('audit_log','immutable_audit'),
             ('sim_revision_objects','immutable_revision'),('incident_pins','immutable_pin'),
             ('revoked_keys','revoked_key_change')
             ) AS required(tbl,name)
             WHERE NOT EXISTS (SELECT FROM pg_catalog.pg_trigger
               WHERE tgrelid=to_regclass('carve.' || tbl) AND tgname=name
               AND tgenabled IN ('O','A')) LIMIT 1",
            &[],
        )? {
            bail!("missing or disabled {} trigger", row.try_get::<_, &str>(0)?);
        }
        tx.commit()?;
    }
    Ok(())
}
impl PgStore {
    pub(super) fn open(
        dsn: String,
        blobs: Option<FileBlobStore>,
        mut catalog: Vec<String>,
        sanction_key: Option<authority::SanctionKey>,
    ) -> Result<Self> {
        ensure!(
            catalog.len() <= 65536 && catalog.iter().all(|n| valid_text(n, 256)),
            "bad map catalog"
        );
        let config: Config = dsn
            .parse()
            .context("invalid PostgreSQL connection configuration")?;
        let mut sql = connect(&config, "storage")?;
        migrate(&mut sql, blobs.as_ref())?;
        catalog.sort_unstable();
        catalog.dedup();
        let listener = Some(listen(&config)?);
        Ok(Self {
            config,
            plan: records::Plan::new(&mut sql)?,
            sql,
            listener,
            blobs,
            sanction_key,
            verify_scope: VerifyScope::Wr,
            catalog,
            reconcile: Instant::now(),
            retry: Instant::now(),
        })
    }
    fn reconnect(&mut self) -> Result<()> {
        let mut sql = connect(&self.config, "storage")?;
        self.plan = records::Plan::new(&mut sql)?;
        self.sql = sql;
        self.reconcile = Instant::now();
        Ok(())
    }
    fn notified(&mut self, cursor: i64) -> Result<bool> {
        let Some(c) = self.listener.as_mut() else {
            return Ok(false);
        };
        let mut notifications = c.notifications();
        // A ready-only iter() never parks the current-thread reactor to service the socket.
        let mut iter = notifications.timeout_iter(Duration::from_micros(100));
        let mut changed = false;
        for _ in 0..256 {
            let Some(note) = iter.next()? else { break };
            changed |= note.payload().parse::<i64>().map_or(true, |v| v > cursor);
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
                &i32::from(z.kind.wire_id()),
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
const NO_ARCHIVE: &str = "catalog connection has no media archive";
impl Engine for PgStore {
    fn pending_proof(&mut self, cursor: &mut i64) -> Result<Option<archive::PendingProof>> {
        archive::Reader::Postgres(&mut self.sql, self.blobs.as_ref().context(NO_ARCHIVE)?)
            .pending(cursor)
    }
    fn finish_verification(
        &mut self,
        id: RecordId,
        proof: Result<ProofReport, &str>,
    ) -> Result<authority::VerificationOutcome> {
        let mut tx = transaction(&mut self.sql)?;
        let outcome = authority::Tx::Pg(&mut tx).finish_verification(id, proof)?;
        tx.commit()?;
        Ok(outcome)
    }
    // Keep serialized work short. Four-row groups increased both concurrent
    // lock wait and the time from lock request through durable acknowledgement.
    const TRANSACTION_ROWS: usize = 2;
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media> {
        archive::Reader::Postgres(&mut self.sql, self.blobs.as_ref().context(NO_ARCHIVE)?).media(id)
    }
    fn mount(&mut self, revision: Revision) -> Result<Option<Hash>> {
        let blobs = self.blobs.as_mut().context(NO_ARCHIVE)?;
        let object = blobs.install(&revision)?;
        let mut tx = self.sql.transaction()?;
        authority::Tx::Pg(&mut tx).revision(object)?;
        tx.commit()?;
        blobs.mounted(object);
        Ok(Some(object.packed))
    }
    fn moderate(&mut self, d: Decision) -> Result<()> {
        admin_sql::apply(self, d)
    }
    fn interval(&self) -> Duration {
        Duration::from_millis(25)
    }
    fn cursor(&mut self) -> Result<i64> {
        Ok(self
            .sql
            .query_one("SELECT epoch FROM meta", &[])?
            .try_get(0)?)
    }
    fn unmount(&mut self, c: ContentIdentity) {
        if let Some(blobs) = &mut self.blobs {
            blobs.unmount(c);
        }
    }
    fn existing_map(&mut self, name: &str, directory: u32) -> Result<Option<MapId>> {
        self.sql
            .query_opt(
                "SELECT map_id FROM map_packages WHERE name=lower($1) AND directory_revision=$2",
                &[&name, &i64::from(directory)],
            )?
            .map(|r| Ok(MapId(r.try_get(0)?)))
            .transpose()
    }
    fn map(&mut self, name: &str, revision: u32, gameplay: Option<Hash>) -> Result<MapId> {
        let mut tx = transaction(&mut self.sql)?;
        let map = authority::Tx::Pg(&mut tx).map(name, revision, gameplay)?;
        tx.commit()?;
        Ok(map)
    }
    fn changes(&mut self, cursor: i64, force: bool) -> Result<Vec<(i32, i64, i64)>> {
        let now = Instant::now();
        if self.sql.is_closed() {
            if now < self.retry {
                return Ok(vec![]);
            }
            self.retry = now + Duration::from_secs(1);
            self.reconnect()?;
            self.reconcile = now;
        }
        let notified = self.notified(cursor);
        if notified.is_err() || self.listener.as_ref().is_some_and(Client::is_closed) {
            self.listener = None;
            self.retry = now + Duration::from_millis(350);
            // Re-establish LISTEN before the catch-up snapshot. A failed
            // reconnect still gets a bounded periodic SQL fallback.
            self.reconcile = self.retry;
            eprintln!("PostgreSQL LISTEN disconnected at cursor {}", cursor);
        }
        let mut restored = false;
        if self.listener.is_none() && now >= self.retry {
            self.retry = now + Duration::from_secs(1);
            if let Ok(c) = listen(&self.config) {
                self.listener = Some(c);
                restored = true;
            }
        }
        if !force && !notified.unwrap_or(false) && !restored && now < self.reconcile {
            return Ok(vec![]);
        }
        let current: i64 = self
            .sql
            .query_one("SELECT epoch FROM meta", &[])?
            .try_get(0)?;
        if restored {
            eprintln!(
                "PostgreSQL LISTEN restored, resync cursor {} -> {current}",
                cursor
            );
        }
        self.reconcile = now + Duration::from_millis(250);
        if current == cursor {
            return Ok(vec![]);
        }
        self.sql
            .query(publication::CHANGES, &[&cursor])?
            .iter()
            .map(|r| Ok((r.try_get(0)?, r.try_get(1)?, r.try_get(2)?)))
            .collect()
    }
    fn refresh(&mut self, view: &mut Projection, scope: Refresh) -> Result<()> {
        let mut tx = self
            .sql
            .build_transaction()
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        projection::load(&mut tx, view, scope, &self.catalog, self.blobs.as_ref())?;
        tx.commit()?;
        Ok(())
    }
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)> {
        let mut tx = self.sql.transaction()?;
        let id = authority::Tx::Pg(&mut tx).resolve(p, self.sanction_key.as_ref())?;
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
        if tx.execute("INSERT INTO players(id,display_name) VALUES($1,$2) ON CONFLICT(id) DO UPDATE SET display_name=excluded.display_name WHERE players.display_name<>excluded.display_name",&[&id.0,&name])?>0{
            authority::Tx::Pg(&mut tx).publish(publication::RENAME,id.0)?;
        }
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
        authority::Tx::Pg(&mut tx).publish(publication::RULES, map.0)?;
        authority::Tx::Pg(&mut tx).publish(publication::CATALOG, 0)?;
        tx.commit()?;
        Ok(())
    }
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        validate_zones(zones)?;
        let mut tx = transaction(&mut self.sql)?;
        write_zones(&mut tx, map, zones)?;
        authority::Tx::Pg(&mut tx).publish(publication::RULES, map.0)?;
        tx.commit()?;
        Ok(())
    }
    fn commit(
        &mut self,
        batch: &[Submission],
        gate: RecordGate<'_>,
        retry: &mut dyn FnMut(&mut Self),
    ) -> Result<Vec<Outcome>> {
        ensure!(self.blobs.is_some(), NO_ARCHIVE);
        gate.check_batch(batch)?;
        self.persist(batch, gate, retry)
    }
    fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        status: authority::Eligibility,
        reason: &str,
    ) -> Result<()> {
        let mut tx = transaction(&mut self.sql)?;
        authority::Tx::Pg(&mut tx).review(id, actor, status, reason, self.verify_scope)?;
        tx.commit()?;
        Ok(())
    }
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>> {
        let r = self
            .sql
            .query_opt(
                "SELECT cgh_sha256,provenance FROM records WHERE id=$1",
                &[&id.0],
            )?
            .context("missing replay")?;
        Provenance::parse(r.try_get(1)?)?.check_media()?;
        let Some(data): Option<&[u8]> = r.try_get(0)? else {
            bail!("missing replay")
        };
        self.blobs
            .as_ref()
            .context(NO_ARCHIVE)?
            .get(Blob {
                kind: Kind::Ghost,
                sha256: hash(data)?,
            })?
            .context("missing ghost blob")
    }
}

#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn postgres_live_and_maintenance_timeouts() -> Result<()> {
    let config = std::env::var("CARVE_TEST_POSTGRES")?.parse()?;
    for (kinds, expected) in [
        (["storage", "listen", "hub"], "10s"),
        (["archive", "operator", "preview"], "10min"),
    ] {
        for kind in kinds {
            let mut client = connect(&config, kind)?;
            let row = client.query_one("SHOW statement_timeout", &[])?;
            let timeout: &str = row.try_get(0)?;
            println!("{kind} {timeout}");
            assert_eq!(timeout, expected);
            if matches!(kind, "storage" | "hub") {
                migrate_with(&mut client, None, |tx| {
                    let row = tx.query_one("SHOW statement_timeout", &[])?;
                    let local: &str = row.try_get(0)?;
                    assert_eq!(local, "10min");
                    Ok(())
                })?;
                let row = client.query_one("SHOW statement_timeout", &[])?;
                let after: &str = row.try_get(0)?;
                assert_eq!(after, "10s");
            }
        }
    }
    Ok(())
}
