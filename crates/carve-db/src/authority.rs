//! Issuers assert external identities. Only the local database allocates
//! account numbers. Operator edits run on a trusted console or a DB worker.
use super::*;
use admin::Role;
use anyhow::{Context, bail};
use rusqlite::OptionalExtension;
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerificationOutcome {
    Verified,
    Invalidated,
    Unchanged,
}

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
    RevokeKey {
        issuer: String,
        kid: String,
        reason: String,
    },
    UnrevokeKey {
        issuer: String,
        kid: String,
    },
    EraseLocal(AccountId),
    Review(RecordId, Eligibility),
    /// Trusted operator import onto a specifically identified board.
    ImportLegacyRun(Run),
}

// Shared by the administrative path and the per-connection finish plan.
#[cfg(feature = "postgres")]
pub(super) const PG_PUBLISH: &str = "SELECT publish_change($1,$2)";
pub(super) fn now() -> Result<i64> {
    Ok(std::time::UNIX_EPOCH.elapsed()?.as_secs().try_into()?)
}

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

mod sanctions;
pub use sanctions::{Banned, SanctionKey};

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
    pub(crate) fn resolve(
        &mut self,
        p: &Principal,
        key: Option<&SanctionKey>,
    ) -> Result<AccountId> {
        p.validate()?;
        self.lock_principals()?;
        self.check_blocks(p, key)?;
        if let Some(id) = self.lookup(p)? {
            return Ok(id);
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
    pub(super) fn object(&mut self, obj: blob::Object) -> Result<()> {
        let c = obj.content;
        exec!(
            self,
            "INSERT INTO sim_revision_objects
            (packed_sha256,canonical_sha256,map_sha256,supplement_sha256,created)
            VALUES($1,$2,$3,$4,$5) ON CONFLICT(packed_sha256) DO NOTHING",
            obj.packed.as_slice(),
            obj.canonical.as_slice(),
            c.map_sha256.as_slice(),
            c.supplement_sha256.as_slice(),
            now()?
        );
        ensure!(
            id!(
                self,
                "SELECT count(*) FROM sim_revision_objects WHERE packed_sha256=$1
            AND canonical_sha256=$2 AND map_sha256=$3 AND supplement_sha256=$4",
                obj.packed.as_slice(),
                obj.canonical.as_slice(),
                c.map_sha256.as_slice(),
                c.supplement_sha256.as_slice()
            ) == Some(1),
            "conflicting revision object"
        );
        Ok(())
    }
    pub(super) fn revision(&mut self, obj: blob::Object) -> Result<()> {
        self.object(obj)?;
        let c = obj.content;
        exec!(self, "INSERT INTO sim_revisions VALUES($1,$2,$3)
            ON CONFLICT(map_sha256,supplement_sha256) DO UPDATE SET revision_sha256=excluded.revision_sha256
            WHERE sim_revisions.revision_sha256<>excluded.revision_sha256",
            c.map_sha256.as_slice(), c.supplement_sha256.as_slice(), obj.packed.as_slice());
        Ok(())
    }
    pub(super) fn incident(
        &mut self,
        event: incident::Event<'_>,
        pin: incident::Pin,
        obj: blob::Object,
        cin: Hash,
    ) -> Result<archive::IncidentId> {
        use archive::IncidentId;
        let c = pin.content;
        ensure!(c == obj.content, "incident and revision disagree");
        self.object(obj)?;
        // An imported clip can predate today's mount.
        exec!(
            self,
            "INSERT INTO sim_revisions VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
            c.map_sha256.as_slice(),
            c.supplement_sha256.as_slice(),
            obj.packed.as_slice()
        );
        let (report, flag, source) = match event {
            incident::Event::Report {
                reporter,
                target,
                reason,
                chat,
            } => {
                ensure!(
                    valid_text(reason, 512) && chat.len() <= 8192 && !chat.contains('\0'),
                    "invalid report"
                );
                let id = id!(
                    self,
                    "INSERT INTO reports(reporter,account_id,reason,cin_sha256,chat_context)
                    VALUES($1,$2,$3,$4,$5) RETURNING id",
                    reporter.0,
                    target.0,
                    reason,
                    cin.as_slice(),
                    chat
                )
                .context("missing report")?;
                (Some(id), None, IncidentId::Report(id))
            }
            incident::Event::Flag { target, kind, tick } => {
                ensure!(valid_text(kind, 128), "invalid flag");
                let id = id!(
                    self,
                    "INSERT INTO anticheat_flags(account_id,kind,tick,cin_sha256)
                    VALUES($1,$2,$3,$4) RETURNING id",
                    target.0,
                    kind,
                    i64::from(tick),
                    cin.as_slice()
                )
                .context("missing flag")?;
                (None, Some(id), IncidentId::Flag(id))
            }
        };
        exec!(self,"INSERT INTO incident_pins(report,flag,map_sha256,supplement_sha256,rules_sha256,sim_version,revision_sha256)
            VALUES($1,$2,$3,$4,$5,$6,$7)",report,flag,c.map_sha256.as_slice(),c.supplement_sha256.as_slice(),
            pin.rules.as_slice(),pin.version.name(),obj.packed.as_slice());
        Ok(source)
    }
    pub(super) fn lineage(&mut self) -> Result<()> {
        exec!(self, include_str!("lineage.sql"), now()?);
        exec!(self, include_str!("lineage_current.sql"));
        Ok(())
    }
    /// The caller holds BEGIN IMMEDIATE or the PostgreSQL publisher row.
    /// A known directory may establish a missing digest, never change one.
    pub(super) fn map(
        &mut self,
        name: &str,
        directory: u32,
        gameplay: Option<Hash>,
    ) -> Result<MapId> {
        ensure!(valid_text(name, 256), "invalid map name");
        let directory = i64::from(directory);
        let package = id!(
            self,
            "SELECT map_id FROM map_packages WHERE name=lower($1) AND directory_revision=$2",
            name,
            directory
        );
        let lineage = if let Some(hash) = gameplay {
            id!(
                self,
                "SELECT id FROM maps WHERE lower(name)=lower($1) AND map_sha256=$2",
                name,
                hash.as_slice()
            )
        } else {
            None
        };
        let map = match (package, lineage) {
            (Some(id), _) => {
                if let Some(hash) = gameplay {
                    let sha = hash.as_slice();
                    ensure!(id!(self, "SELECT id FROM maps WHERE id=$1 AND (map_sha256 IS NULL OR map_sha256=$2)", id,sha).is_some()
                        && id!(self, "SELECT map_id FROM map_packages WHERE name=lower($1) AND directory_revision=$2
                            AND (map_sha256 IS NULL OR map_sha256=$3)", name,directory,sha) == Some(id),
                        "map package gameplay digest changed");
                    if lineage.is_none() {
                        exec!(
                            self,
                            "UPDATE maps SET map_sha256=$1 WHERE id=$2 AND map_sha256 IS NULL",
                            sha,
                            id
                        );
                    }
                    exec!(
                        self,
                        "UPDATE map_packages SET map_sha256=$1 WHERE map_id=$2 AND map_sha256 IS NULL",
                        sha,
                        id
                    );
                }
                id
            }
            (None, Some(id)) => id,
            (None, None) => id!(
                self,
                "INSERT INTO maps(name,revision,map_sha256) VALUES($1,$2,$3) RETURNING id",
                name,
                directory,
                gameplay.as_ref().map(Hash::as_slice)
            )
            .context("map allocation failed")?,
        };
        if package.is_none() {
            exec!(
                self,
                "INSERT INTO map_packages(name,directory_revision,map_id,map_sha256,first_seen)
                VALUES(lower($1),$2,$3,$4,$5)",
                name,
                directory,
                map,
                gameplay.as_ref().map(Hash::as_slice),
                now()?
            );
        }
        if exec!(self, "INSERT INTO catalog(name,current_id)
                VALUES(coalesce((SELECT name FROM catalog WHERE lower(name)=lower($1) ORDER BY name LIMIT 1),$1),$2)
                ON CONFLICT(name) DO UPDATE SET current_id=excluded.current_id
                WHERE catalog.current_id IS DISTINCT FROM excluded.current_id",name,map) > 0 {
            self.publish(publication::CATALOG,0)?;
        }
        Ok(MapId(map))
    }
    /// One policy implementation for standalone worlds, operator requests
    /// and durable Hub commands. Callers authorize before entering SQL.
    pub(crate) fn sanction(&mut self, d: &Decision) -> Result<()> {
        if let Action::Ban { target, .. } | Action::Mute { target, .. } = d.action {
            ensure!(
                id!(
                    self,
                    "SELECT account_id FROM erased_accounts WHERE account_id=$1",
                    target.0
                )
                .is_none(),
                "account erased"
            );
        }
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
            _ => target
                .map(|p| format!("account {}", p.0))
                .unwrap_or_default(),
        };
        self.audit(d.actor, action, &reference, target, &body)
    }
    pub(crate) fn verified(&mut self, id: RecordId, report: ProofReport) -> Result<()> {
        // This marker also prevents moderation from requeuing a completed proof.
        // Signals are review data only. They never affect eligibility.
        let mut detail = format!("commands={}", report.commands);
        if report.cadence | report.reversals | report.yaw_snap != 0 {
            use std::fmt::Write;
            write!(
                detail,
                " cadence={} reversals={} yaw_snap={}",
                report.cadence, report.reversals, report.yaw_snap
            )?;
        }
        self.audit(
            AccountId(0),
            "verified_run",
            &format!("run {}", id.0),
            None,
            &detail,
        )
    }
    pub(crate) fn finish_verification(
        &mut self,
        id: RecordId,
        proof: Result<ProofReport, &str>,
    ) -> Result<VerificationOutcome> {
        // Serialized with other publishers. Another Hub or a staff review
        // may already have decided this exact pending row.
        let current = id!(
            self,
            "SELECT a.id FROM runs r JOIN audit_log a ON a.detail=$1
            WHERE r.id=$2 AND r.status='pending_review' AND a.actor=0 AND a.action IN ('verify_wr','verify_run')
            AND NOT EXISTS(SELECT 1 FROM audit_log m WHERE m.id>a.id AND m.detail=a.detail
            AND m.action IN ('pending_review','active','invalidate','restored'))",
            format!("run {}", id.0),
            id.0
        );
        let Some(current) = current else {
            return Ok(VerificationOutcome::Unchanged);
        };
        let banned = id!(
            self,
            "SELECT r.id FROM runs r WHERE r.id=$1 AND (
            EXISTS(SELECT 1 FROM erased_accounts e WHERE e.account_id=r.player) OR
            EXISTS(SELECT 1 FROM bans b WHERE b.account_id=r.player AND revoked IS NULL
            AND (expires IS NULL OR expires>$2)))",
            id.0,
            i64::try_from(std::time::UNIX_EPOCH.elapsed()?.as_secs())?
        )
        .is_some();
        if let Ok(report) = proof {
            self.verified(id, report)?;
        }
        let failure = proof.err().or(banned.then_some("account banned or erased"));
        let reason: String = failure
            .unwrap_or("Replay verified")
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        if banned && id!(self, "SELECT r.id FROM runs r JOIN erased_accounts e ON e.account_id=r.player WHERE r.id=$1
            AND NOT EXISTS(SELECT 1 FROM audit_detail WHERE event=$2 AND body='promoted')", id.0, current).is_some() {
            // Only a never-published, erased candidate can release its own
            // payload pins. Shared objects and incident pins remain live.
            self.audit(AccountId(0), "release_erased_proof", &format!("run {}", id.0), None, "")?;
        }
        let outcome = if failure.is_some() {
            VerificationOutcome::Invalidated
        } else {
            VerificationOutcome::Verified
        };
        self.review(
            id,
            AccountId(0),
            if failure.is_some() {
                Eligibility::Invalidated
            } else {
                Eligibility::Active
            },
            if reason.trim().is_empty() {
                "invalid proof"
            } else {
                reason.trim()
            },
            // Finishing a pending row cannot withdraw an existing PB.
            VerifyScope::Wr,
        )?;
        Ok(outcome)
    }
    pub(crate) fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        state: Eligibility,
        reason: &str,
        scope: VerifyScope,
    ) -> Result<()> {
        ensure!(
            valid_text(reason, 512) && state != Eligibility::Legacy,
            "invalid review"
        );
        if state != Eligibility::Invalidated {
            ensure!(
                id!(
                    self,
                    "SELECT id FROM audit_log WHERE action='release_erased_proof' AND detail=$1",
                    format!("run {}", id.0)
                )
                .is_none(),
                "erased proof released"
            );
        }
        let withdrawing = matches!(state, Eligibility::PendingReview | Eligibility::Invalidated)
            && id!(self, "SELECT id FROM personal_bests WHERE id=$1", id.0).is_some();
        let player = id!(
            self,
            "UPDATE runs SET status=$1 WHERE id=$2 RETURNING player",
            state.as_str(),
            id.0
        )
        .context("unknown attempt")?;
        self.rebuild(id)?;
        if withdrawing {
            self.hold_promotions(id, scope)?;
        }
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
    fn rebuild(&mut self, id: RecordId) -> Result<()> {
        self.reselect(id)?;
        let map = id!(self, "SELECT map FROM runs WHERE id=$1", id.0).context("unknown record")?;
        self.publish(publication::RESET, map)?;
        Ok(())
    }

    fn reselect(&mut self, id: RecordId) -> Result<()> {
        exec!(self,"DELETE FROM personal_bests WHERE id IN (
          SELECT r.id FROM runs r JOIN runs changed USING(map,map_sha256,supplement_sha256,rules_sha256,sim_version,track,stage,style,player)
          WHERE changed.id=$1)",id.0);
        exec!(self,"INSERT INTO personal_bests(id)
          SELECT r.id FROM runs r JOIN runs changed USING(map,map_sha256,supplement_sha256,rules_sha256,sim_version,track,stage,style,player)
          WHERE changed.id=$1 AND r.status IN ('active','restored','legacy') ORDER BY r.elapsed_ns,r.id LIMIT 1",id.0);
        Ok(())
    }

    // Only the replacement PB and runners between the withdrawn time and
    // its replacement moved up. A hold can expose another PB, so repeat
    // under the same publication lock until all visible promotions are safe.
    fn hold_promotions(&mut self, withdrawn: RecordId, scope: VerifyScope) -> Result<()> {
        let limit = match scope {
            VerifyScope::TopN(n) => i64::from(n),
            VerifyScope::Wr | VerifyScope::AllPbs => 1,
        };
        let all = scope == VerifyScope::AllPbs;
        const PROMOTED: &str = "WITH lost AS (SELECT * FROM runs WHERE id=$1),
        band AS (SELECT r.id FROM records r JOIN lost
          USING(map,map_sha256,supplement_sha256,rules_sha256,sim_version,track,stage,style)
          ORDER BY r.elapsed_ns,r.id LIMIT $2),
        candidates AS (SELECT id FROM band UNION SELECT r.id FROM records r JOIN lost
          USING(map,map_sha256,supplement_sha256,rules_sha256,sim_version,track,stage,style,player)
          WHERE $3)
        SELECT r.id FROM candidates c JOIN runs r ON r.id=c.id CROSS JOIN lost l
        WHERE r.player>0 AND r.provenance='verified_carve' AND r.cin_sha256 IS NOT NULL
          AND r.status IN ('active','restored')
          AND (r.player=l.player OR ((r.elapsed_ns,r.id)>(l.elapsed_ns,l.id) AND NOT EXISTS (
            SELECT 1 FROM band b JOIN runs p ON p.id=b.id
            WHERE p.player=l.player AND (p.elapsed_ns,p.id)<(r.elapsed_ns,r.id))))
          AND NOT EXISTS (SELECT 1 FROM audit_log a LEFT JOIN audit_detail d ON d.event=a.id
            WHERE a.actor=0 AND a.detail='run '||cast(r.id as text)
            AND (a.action='verified_run' OR (a.action='active' AND d.body='WR replay verified')))";
        let mut removed = vec![withdrawn];
        while let Some(id) = removed.pop() {
            let promoted: Vec<RecordId> = match self {
                Self::Sqlite(c) => c
                    .prepare(PROMOTED)?
                    .query_map(rusqlite::params![id.0, limit, all], |r| {
                        Ok(RecordId(r.get(0)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?,
                #[cfg(feature = "postgres")]
                Self::Pg(c) => c
                    .query(PROMOTED, &[&id.0, &limit, &all])?
                    .iter()
                    .map(|r| r.try_get(0).map(RecordId))
                    .collect::<Result<_, _>>()?,
            };
            for candidate in promoted {
                exec!(
                    self,
                    "UPDATE runs SET status='pending_review' WHERE id=$1",
                    candidate.0
                );
                self.audit(
                    AccountId(0),
                    "verify_run",
                    &format!("run {}", candidate.0),
                    None,
                    "promoted",
                )?;
                self.reselect(candidate)?;
                removed.push(candidate);
            }
        }
        Ok(())
    }

    fn import(&mut self, run: Run) -> Result<()> {
        run.validate()?;
        let b = run.board;
        ensure!(
            b.sim_version != SimVersion::Legacy,
            "specify a known target board for import"
        );
        ensure!(
            id!(
                self,
                "SELECT id FROM maps WHERE id=$1 AND map_sha256=$2",
                b.map.0,
                b.content.map_sha256.as_slice()
            ) == Some(b.map.0),
            "legacy import needs a matching gameplay map"
        );
        ensure!(
            id!(
                self,
                "SELECT id FROM players WHERE id=$1 AND NOT EXISTS
            (SELECT 1 FROM erased_accounts WHERE account_id=$1)",
                run.player.0
            ) == Some(run.player.0),
            "unknown or erased account"
        );
        let id = id!(self, "INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,
                ticks,elapsed_ns,jumps,strafes,sync,finish_speed,sim_version,provenance)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,'legacy_imported') RETURNING id",
            b.map.0,b.content.map_sha256.as_slice(),b.content.supplement_sha256.as_slice(),b.rules.as_slice(),
            i32::from(b.track),i32::from(b.stage),i32::from(b.style.wire_id()),run.player.0,
            i64::try_from(run.rate.interval().as_nanos())?,i64::from(run.ticks),i64::try_from(run.elapsed_ns)?,
            i64::from(run.jumps),i64::from(run.strafes),i32::from(run.sync),run.finish_speed.map(i64::from),b.sim_version.name())
            .context("legacy run import failed")?;
        self.rebuild(RecordId(id))?;
        self.audit(
            AccountId(0),
            "import_legacy",
            &format!("run {id}"),
            Some(run.player),
            "",
        )
    }
    fn erase(&mut self, id: i64, key: Option<&SanctionKey>) -> Result<()> {
        self.retain_blocks(id, key)?;
        exec!(
            self,
            "INSERT INTO erased_accounts(account_id) VALUES($1)",
            id
        );
        // Preserve the non-personal course digest of candidates admitted by
        // earlier v11 writers, before redacting targeted audit details.
        exec!(
            self,
            "UPDATE audit_detail SET target=NULL WHERE target=$1 AND event IN
            (SELECT id FROM audit_log WHERE actor=0 AND action IN ('verify_wr','verify_run'))",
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
        exec!(self, "DELETE FROM roles WHERE account_id=$1", id);
        exec!(self, "DELETE FROM mutes WHERE account_id=$1", id);
        exec!(
            self,
            "DELETE FROM account_entitlements WHERE account_id=$1",
            id
        );
        exec!(self, "DELETE FROM identities WHERE account_id=$1", id);
        exec!(
            self,
            "UPDATE players SET display_name='[erased]' WHERE id=$1",
            id
        );
        self.publish(publication::RENAME, id)?;
        self.publish(publication::POLICY, 0)
    }
    fn set_revocation(&mut self, issuer: &str, kid: &str, reason: Option<&str>) -> Result<()> {
        ensure!(
            valid_text(issuer, 64) && !issuer.starts_with('@') && valid_text(kid, 32),
            "invalid issuer or key id"
        );
        let action = if let Some(reason) = reason {
            ensure!(valid_text(reason, 512), "provide a valid revocation reason");
            exec!(self,"INSERT INTO revoked_keys(issuer,kid,revoked_at,reason) VALUES($1,$2,$3,$4)
                ON CONFLICT(issuer,kid) DO UPDATE SET revoked_at=excluded.revoked_at,reason=excluded.reason",
                issuer,kid,now()?,reason);
            "revoke-key"
        } else {
            ensure!(
                exec!(
                    self,
                    "DELETE FROM revoked_keys WHERE issuer=$1 AND kid=$2",
                    issuer,
                    kid
                ) == 1,
                "key is not revoked"
            );
            "unrevoke-key"
        };
        // The policy trigger and audit event commit atomically.
        self.audit(
            AccountId(0),
            action,
            &format!("issuer {issuer:?} kid {kid:?}"),
            None,
            reason.unwrap_or_default(),
        )
    }
    fn apply(
        &mut self,
        op: Operation,
        key: Option<&SanctionKey>,
        scope: VerifyScope,
    ) -> Result<Option<AccountId>> {
        let console = AccountId(0);
        let (p, action) = match op {
            Operation::RevokeKey {
                issuer,
                kid,
                reason,
            } => {
                self.set_revocation(&issuer, &kid, Some(&reason))?;
                return Ok(None);
            }
            Operation::UnrevokeKey { issuer, kid } => {
                self.set_revocation(&issuer, &kid, None)?;
                return Ok(None);
            }
            Operation::ImportLegacyRun(run) => {
                self.import(run)?;
                return Ok(None);
            }
            Operation::EraseLocal(id) => {
                self.lock_principals()?;
                self.erase(id.0, key)?;
                self.audit(console, "erase", &format!("account {}", id.0), Some(id), "")?;
                return Ok(Some(id));
            }
            Operation::Review(id, state) => {
                self.review(id, console, state, "operator review", scope)?;
                return Ok(None);
            }
            Operation::Account(p, action) => (p, action),
        };
        let (id, label) = match action {
            Provision::Reserve => return Ok(Some(self.resolve(&p, key)?)),
            Provision::Unban => {
                self.lock_principals()?;
                return self.unban(&p, key);
            }
            Provision::Ban => {
                let id = self.resolve(&p, key)?;
                exec!(
                    self,
                    "INSERT INTO bans(account_id,reason) VALUES($1,'operator')",
                    id.0
                );
                (id, "ban")
            }
            Provision::Mute => {
                let id = self.resolve(&p, key)?;
                exec!(self,"INSERT INTO mutes(account_id,reason) VALUES($1,'operator') ON CONFLICT(account_id)
                     DO UPDATE SET expires=NULL,reason=excluded.reason",id.0);
                (id, "mute")
            }
            Provision::Role(role) => {
                let id = self.resolve(&p, key)?;
                exec!(self, "DELETE FROM roles WHERE account_id=$1", id.0);
                if role != Role::Player {
                    exec!(
                        self,
                        "INSERT INTO roles(account_id,role) VALUES($1,$2)",
                        id.0,
                        format!("{role:?}")
                    );
                }
                (id, "role")
            }
            Provision::Erase => {
                self.lock_principals()?;
                let id = self.lookup(&p)?.context("unknown identity")?;
                self.erase(id.0, key)?;
                (id, "erase")
            }
        };
        self.audit(console, label, &format!("account {}", id.0), Some(id), "")?;
        Ok(Some(id))
    }
}

/// Blocking, privileged maintenance entry point. Never called on the tick
/// thread. Uses the same migrations, restrictions and PB transaction as play.
pub fn manage(source: hub::Source, op: Operation) -> Result<Option<AccountId>> {
    manage_with_key(source, op, None)
}

pub fn manage_with_key(
    source: hub::Source,
    op: Operation,
    key: Option<&SanctionKey>,
) -> Result<Option<AccountId>> {
    manage_in(source, op, key, None)
}

/// Operators managing a deployed PG realm can supply its blob root to
/// verify and backfill existing revisions during the first v10 command.
pub fn manage_in(
    source: hub::Source,
    op: Operation,
    key: Option<&SanctionKey>,
    blob_dir: Option<&std::path::Path>,
) -> Result<Option<AccountId>> {
    manage_scoped(source, op, key, blob_dir, VerifyScope::Wr)
}

/// Console reviews must use the same promotion policy as the live realm.
pub fn manage_scoped(
    source: hub::Source,
    op: Operation,
    key: Option<&SanctionKey>,
    blob_dir: Option<&std::path::Path>,
    scope: VerifyScope,
) -> Result<Option<AccountId>> {
    VerifierLimits {
        scope,
        ..Default::default()
    }
    .validate()?;
    match source {
        hub::Source::Sqlite(path) => {
            ensure!(
                blob_dir.is_none(),
                "SQLite uses its database's blob directory"
            );
            let mut store = Sqlite::open(path)?;
            let tx = store
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let id = Tx::Sqlite(&tx).apply(op, key, scope)?;
            tx.commit()?;
            Ok(id)
        }
        #[cfg(feature = "postgres")]
        hub::Source::Postgres(dsn) => {
            let mut sql = pg::connect(&dsn.parse()?, "operator")?;
            let blobs = blob_dir.map(FileBlobStore::new).transpose()?;
            pg::migrate(&mut sql, blobs.as_ref())?;
            let mut tx = sql.transaction()?;
            tx.execute("SELECT epoch FROM meta FOR UPDATE", &[])?;
            let id = Tx::Pg(&mut tx).apply(op, key, scope)?;
            tx.commit()?;
            Ok(id)
        }
    }
}
