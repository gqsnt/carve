//! Issuers assert external identities. Only the local database allocates
//! account numbers. Operator edits run on a trusted console or a DB worker.
use super::*;
use admin::Role;
use anyhow::{Context, bail};
use rusqlite::OptionalExtension;
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct Principal {
    pub issuer: String,
    pub provider: String,
    pub subject: String,
}
impl Principal {
    pub fn new(issuer: &str, provider: &str, subject: &str) -> Result<Self> {
        let p = Self {
            issuer: issuer.into(),
            provider: provider.into(),
            subject: subject.into(),
        };
        p.validate()?;
        Ok(p)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_text(&self.issuer, 64)
                && !self.issuer.starts_with('@')
                && valid_text(&self.provider, 32)
                && !matches!(
                    self.provider.as_str(),
                    "guest" | "legacy" | "fixture" | "local"
                )
                && valid_text(&self.subject, 128),
            "invalid external identity"
        );
        if self.provider == "steam" {
            let id = self.subject.parse::<u64>()?;
            ensure!(
                id != 0 && id.to_string() == self.subject,
                "noncanonical Steam subject"
            );
        }
        Ok(())
    }
}

pub struct Admission {
    pub id: AccountId,
    pub access: std::sync::Arc<Access>,
}
pub struct Lookup(pub(crate) Receiver<Result<Admission>>);
impl Lookup {
    pub fn poll(&self) -> Result<Option<Admission>> {
        match self.0.try_recv() {
            Ok(answer) => answer.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => bail!("identity store unavailable"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Eligibility {
    Active,
    PendingReview,
    Invalidated,
    Restored,
    Legacy,
}
impl Eligibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::PendingReview => "pending_review",
            Self::Invalidated => "invalidated",
            Self::Restored => "restored",
            Self::Legacy => "legacy",
        }
    }
}

pub enum Provision {
    Reserve,
    Ban,
    Unban,
    Mute,
    Role(Role),
    Erase,
}
pub enum Operation {
    Account(Principal, Provision),
    EraseLocal(AccountId),
    Entitle(AccountId, String, Option<i64>),
    Revoke(AccountId, String),
    Review(RecordId, Eligibility),
}

// Shared by the administrative path and the per-connection finish plan.
#[cfg(feature = "postgres")]
pub(super) const PG_PUBLISH: &str = "SELECT publish_change($1,$2)";
pub(super) const REVISION: &str = "INSERT INTO sim_revisions VALUES($1,$2,$3)
    ON CONFLICT(map_sha256,supplement_sha256) DO UPDATE SET revision_sha256=excluded.revision_sha256
    WHERE sim_revisions.revision_sha256<>excluded.revision_sha256";

// The same statements and transition order apply to both drivers.
// Numbered parameters occur in ascending order for SQLite's binding rules.
pub(crate) enum Tx<'a, 'b> {
    Sqlite(&'a rusqlite::Transaction<'b>),
    #[cfg(feature = "postgres")]
    Pg(&'a mut postgres::Transaction<'b>),
}
macro_rules! exec {
    ($tx:expr,$sql:expr $(,$arg:expr)* $(,)?) => {{
        match $tx {
            Tx::Sqlite(c)=>c.execute($sql,rusqlite::params![$($arg),*])? as u64,
            #[cfg(feature="postgres")]
            Tx::Pg(c)=>c.execute($sql,&[$(&$arg),*])?,
        }
    }}
}
macro_rules! id {
    ($tx:expr,$sql:expr $(,$arg:expr)* $(,)?) => {{
        match $tx {
            Tx::Sqlite(c)=>c.query_row($sql,rusqlite::params![$($arg),*],|r|r.get::<_,i64>(0)).optional()?,
            #[cfg(feature="postgres")]
            Tx::Pg(c)=>c.query_opt($sql,&[$(&$arg),*])?.map(|r|r.try_get::<_,i64>(0)).transpose()?,
        }
    }}
}

impl Tx<'_, '_> {
    pub(crate) fn publish(&mut self, scope: i32, id: i64) -> Result<()> {
        match self {
            Self::Sqlite(c) => {
                c.execute(publication::MARK, rusqlite::params![scope, id])?;
            }
            #[cfg(feature = "postgres")]
            Self::Pg(c) => {
                c.execute(PG_PUBLISH, &[&scope, &id])?;
            }
        }
        Ok(())
    }
    fn lookup(&mut self, p: &Principal) -> Result<Option<AccountId>> {
        p.validate()?;
        Ok(id!(
            self,
            "SELECT account_id FROM identities WHERE issuer=$1 AND provider=$2 AND subject=$3",
            p.issuer,
            p.provider,
            p.subject
        )
        .map(AccountId))
    }
    // Called with BEGIN IMMEDIATE or the PostgreSQL account allocator lock.
    // The high-water mark cannot decrease. Erased players retain a tombstone.
    pub(crate) fn resolve(&mut self, p: &Principal) -> Result<AccountId> {
        if let Some(id) = self.lookup(p)? {
            return Ok(id);
        }
        #[cfg(feature = "postgres")]
        if let Self::Pg(c) = self {
            c.execute("SELECT pg_advisory_xact_lock(48355911303212)", &[])?;
            if let Some(id) = self.lookup(p)? {
                return Ok(id);
            }
        }
        let id = id!(
            self,
            "INSERT INTO players(id,display_name)
            SELECT coalesce(max(id),0)+1,'unclaimed' FROM players WHERE id>0 RETURNING id"
        )
        .context("account allocation failed")?;
        ensure!(id > 0, "account namespace exhausted");
        exec!(
            self,
            "INSERT INTO identities(issuer,provider,subject,account_id) VALUES($1,$2,$3,$4)",
            p.issuer,
            p.provider,
            p.subject,
            id
        );
        Ok(AccountId(id))
    }
    pub(crate) fn audit(
        &mut self,
        actor: AccountId,
        action: &str,
        reference: &str,
        target: Option<AccountId>,
        detail: &str,
    ) -> Result<()> {
        let event = id!(
            self,
            "INSERT INTO audit_log(actor,action,detail) VALUES($1,$2,$3) RETURNING id",
            actor.0,
            action,
            reference
        )
        .context("missing audit event")?;
        if !detail.is_empty() {
            exec!(
                self,
                "INSERT INTO audit_detail(event,target,body) VALUES($1,$2,$3)",
                event,
                target.map(|p| p.0),
                detail
            );
        }
        Ok(())
    }
    pub(crate) fn revision(&mut self, c: ContentIdentity, digest: Hash) -> Result<()> {
        exec!(
            self,
            REVISION,
            c.map_sha256.as_slice(),
            c.supplement_sha256.as_slice(),
            digest.as_slice()
        );
        Ok(())
    }
    pub(crate) fn pin(
        &mut self,
        data: &incident::Prepared,
        report: Option<i64>,
        flag: Option<i64>,
    ) -> Result<()> {
        let c = data.pin.content;
        self.revision(c, data.revision)?;
        exec!(
            self,
            "INSERT INTO incident_pins(report,flag,map_sha256,supplement_sha256,rules_sha256,sim_version) VALUES($1,$2,$3,$4,$5,$6)",
            report,
            flag,
            c.map_sha256.as_slice(),
            c.supplement_sha256.as_slice(),
            data.pin.rules.as_slice(),
            data.pin.version.name()
        );
        Ok(())
    }
    /// One policy implementation for standalone worlds, operator requests
    /// and durable Hub commands. Callers authorize before entering SQL.
    pub(crate) fn sanction(&mut self, d: &Decision) -> Result<()> {
        match d.action {
            Action::Ban {
                target,
                network,
                until,
            } => {
                exec!(
                    self,
                    "INSERT INTO bans(account_id,network,expires,reason) VALUES($1,$2,$3,$4)",
                    target.0,
                    network.map(|n| n.to_string()),
                    until,
                    d.reason
                );
            }
            Action::Mute { target, until } => {
                if target.unranked() {
                    exec!(
                        self,
                        "INSERT INTO players(id,display_name) VALUES($1,'guest') ON CONFLICT DO NOTHING",
                        target.0
                    );
                }
                exec!(
                    self,
                    "INSERT INTO mutes VALUES($1,$2,$3) ON CONFLICT(account_id) DO UPDATE SET expires=excluded.expires,reason=excluded.reason",
                    target.0,
                    until,
                    d.reason
                );
            }
            _ => bail!("not a Hub sanction"),
        }
        Ok(())
    }

    /// The request key survives ambiguous commit/reconnect. For SQL-only
    /// commands the mutation, audit and acknowledgement share this transaction.
    /// No second copy of names, reasons or IPs is left in the outbox.
    pub(crate) fn enqueue(
        &mut self,
        hub: &str,
        key: &str,
        channel: &str,
        map: &str,
        now: i64,
        policy: Option<&Decision>,
    ) -> Result<(i64, bool)> {
        let verb = match policy.map(|d| &d.action) {
            None => "rotate",
            Some(Action::Ban { .. }) => "ban",
            Some(Action::Mute { .. }) => "mute",
            _ => bail!("unsupported control request"),
        };
        let seq = id!(
            self,
            "INSERT INTO hub_commands(hub,request_key,map,submitted,verb,channel)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(hub,request_key) DO NOTHING RETURNING seq",
            hub,
            key,
            map,
            now,
            verb,
            channel
        );
        let Some(seq) = seq else {
            let existing=id!(self,"SELECT seq FROM hub_commands WHERE hub=$1 AND request_key=$2 AND map=$3 AND verb=$4 AND channel=$5",hub,key,map,verb,channel)
                .context("conflicting control request")?;
            return Ok((existing, false));
        };
        if let Some(d) = policy {
            self.sanction(d)?;
            self.decision(d)?;
            ensure!(
                exec!(
                    self,
                    "UPDATE hub_commands SET completed=$1,outcome='applied' WHERE seq=$2 AND completed IS NULL",
                    now,
                    seq
                ) == 1,
                "control claim lost"
            );
        }
        Ok((seq, true))
    }
    pub(crate) fn decision(&mut self, d: &Decision) -> Result<()> {
        let (action, body) = d.audit();
        let target = match d.action {
            Action::Kick { target }
            | Action::Ban { target, .. }
            | Action::Unban { target }
            | Action::Mute { target, .. }
            | Action::Report { target, .. } => Some(target),
            _ => None,
        };
        let reference = match &d.action {
            Action::Tier { map, .. } | Action::Edit { map, .. } => format!("map {}", map.0),
            Action::Flag { tick, .. } => format!("tick {tick}"),
            _ => target
                .map(|p| format!("account {}", p.0))
                .unwrap_or_default(),
        };
        self.audit(d.actor, action, &reference, target, &body)
    }
    pub(crate) fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        state: Eligibility,
        reason: &str,
    ) -> Result<()> {
        ensure!(
            valid_text(reason, 512) && state != Eligibility::Legacy,
            "invalid review"
        );
        let player = id!(
            self,
            "UPDATE runs SET status=$1 WHERE id=$2 RETURNING player",
            state.as_str(),
            id.0
        )
        .context("unknown attempt")?;
        exec!(self,"DELETE FROM personal_bests WHERE id IN (
          SELECT r.id FROM runs r JOIN runs changed USING(map,map_sha256,supplement_sha256,rules_sha256,sim_version,track,stage,style,player)
          WHERE changed.id=$1)",id.0);
        exec!(self,"INSERT INTO personal_bests(id)
          SELECT r.id FROM runs r JOIN runs changed USING(map,map_sha256,supplement_sha256,rules_sha256,sim_version,track,stage,style,player)
          WHERE changed.id=$1 AND r.status IN ('active','restored','legacy') ORDER BY r.elapsed_ns,r.id LIMIT 1",id.0);
        let map = id!(self, "SELECT map FROM runs WHERE id=$1", id.0).context("unknown record")?;
        self.publish(publication::RESET, map)?;
        let label = if state == Eligibility::Invalidated {
            "invalidate"
        } else {
            state.as_str()
        };
        self.audit(
            actor,
            label,
            &format!("run {}", id.0),
            Some(AccountId(player)),
            reason,
        )
    }
    fn erase(&mut self, id: i64) -> Result<()> {
        exec!(
            self,
            "INSERT INTO erased_accounts(account_id) VALUES($1)",
            id
        );
        exec!(
            self,
            "DELETE FROM audit_detail WHERE target=$1 OR event IN
            (SELECT id FROM audit_log WHERE actor=$1 OR
             (detail='pre-v8' AND action IN ('ban','unban','mute','report','kick')
              AND audit_detail.body LIKE (cast($1 as text) || ' %')))",
            id
        );
        exec!(
            self,
            "UPDATE reports SET reason='[erased]',chat_context='' WHERE account_id=$1 OR reporter=$1",
            id
        );
        exec!(
            self,
            "UPDATE bans SET network=NULL,reason='[erased]',revoked=coalesce(revoked,0) WHERE account_id=$1",
            id
        );
        exec!(
            self,
            "DELETE FROM account_entitlements WHERE account_id=$1",
            id
        );
        exec!(self, "DELETE FROM roles WHERE account_id=$1", id);
        exec!(self, "DELETE FROM mutes WHERE account_id=$1", id);
        exec!(self, "DELETE FROM identities WHERE account_id=$1", id);
        exec!(
            self,
            "UPDATE players SET display_name='[erased]' WHERE id=$1",
            id
        );
        self.publish(publication::RENAME, id)
    }
    fn apply(&mut self, op: Operation) -> Result<Option<AccountId>> {
        let console = AccountId(0);
        let (p, action) = match op {
            Operation::Entitle(id, tag, expires) => {
                ensure!(
                    id.0 > 0 && admin::valid_tag(&tag) && expires.is_none_or(|t| t > 0),
                    "invalid account, tag or Unix expiry"
                );
                ensure!(exec!(self, "INSERT INTO account_entitlements(account_id,tag,expires_at,source)
                    SELECT id,$1,$2,'operator' FROM players WHERE id=$3 AND NOT EXISTS
                    (SELECT 1 FROM erased_accounts WHERE account_id=$3)
                    ON CONFLICT(account_id,tag) DO UPDATE SET expires_at=excluded.expires_at,source=excluded.source",
                    tag,expires,id.0) == 1, "unknown account");
                self.audit(
                    console,
                    "entitle",
                    &format!("account {}", id.0),
                    Some(id),
                    &tag,
                )?;
                return Ok(Some(id));
            }
            Operation::Revoke(id, tag) => {
                ensure!(id.0 > 0 && admin::valid_tag(&tag), "invalid account or tag");
                ensure!(
                    exec!(
                        self,
                        "DELETE FROM account_entitlements WHERE account_id=$1 AND tag=$2",
                        id.0,
                        tag
                    ) == 1,
                    "unknown entitlement"
                );
                self.audit(
                    console,
                    "revoke",
                    &format!("account {}", id.0),
                    Some(id),
                    &tag,
                )?;
                return Ok(Some(id));
            }
            Operation::EraseLocal(id) => {
                self.erase(id.0)?;
                self.audit(console, "erase", &format!("account {}", id.0), Some(id), "")?;
                return Ok(Some(id));
            }
            Operation::Review(id, state) => {
                self.review(id, console, state, "operator review")?;
                return Ok(None);
            }
            Operation::Account(p, action) => (p, action),
        };
        let id = match action {
            Provision::Erase | Provision::Unban => self.lookup(&p)?.context("unknown identity")?,
            _ => self.resolve(&p)?,
        };
        let label = match action {
            Provision::Reserve => return Ok(Some(id)),
            Provision::Ban => {
                exec!(
                    self,
                    "INSERT INTO bans(account_id,reason) VALUES($1,'operator')",
                    id.0
                );
                "ban"
            }
            Provision::Unban => {
                ensure!(
                    exec!(
                        self,
                        "UPDATE bans SET revoked=0 WHERE account_id=$1 AND revoked IS NULL",
                        id.0
                    ) > 0,
                    "no active ban"
                );
                "unban"
            }
            Provision::Mute => {
                exec!(self,"INSERT INTO mutes(account_id,reason) VALUES($1,'operator') ON CONFLICT(account_id)
                     DO UPDATE SET expires=NULL,reason=excluded.reason",id.0);
                "mute"
            }
            Provision::Role(role) => {
                exec!(self, "DELETE FROM roles WHERE account_id=$1", id.0);
                if role != Role::Player {
                    exec!(
                        self,
                        "INSERT INTO roles(account_id,role) VALUES($1,$2)",
                        id.0,
                        format!("{role:?}")
                    );
                }
                "role"
            }
            Provision::Erase => {
                self.erase(id.0)?;
                "erase"
            }
        };
        self.audit(console, label, &format!("account {}", id.0), Some(id), "")?;
        Ok(Some(id))
    }
}

/// Blocking, privileged maintenance entry point. Never called on the tick
/// thread. Uses the same migrations, restrictions and PB transaction as play.
pub fn manage(source: hub::Source, op: Operation) -> Result<Option<AccountId>> {
    match source {
        hub::Source::Sqlite(path) => {
            let mut store = Sqlite::open(path)?;
            let tx = store
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let id = Tx::Sqlite(&tx).apply(op)?;
            tx.commit()?;
            Ok(id)
        }
        #[cfg(feature = "postgres")]
        hub::Source::Postgres(dsn) => {
            let mut sql = pg::connect(&dsn.parse()?, "operator")?;
            pg::migrate(&mut sql, None)?;
            let mut tx = sql.transaction()?;
            if matches!(op, Operation::Review(..)) {
                tx.execute("SELECT epoch FROM meta FOR UPDATE", &[])?;
            }
            let id = Tx::Pg(&mut tx).apply(op)?;
            tx.commit()?;
            Ok(id)
        }
    }
}
