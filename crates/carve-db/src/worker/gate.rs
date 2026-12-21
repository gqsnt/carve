//! SQL classifies PBs under the publication lock. A required replay
//! aborts that transaction and returns the row index and its standing.
//! Only the storage worker can mint a verified retry.
use super::*;

pub type Verifier = Arc<dyn Fn(&Submission) -> Result<ProofReport> + Send + Sync>;

#[derive(Debug, Clone, Copy)]
pub(super) enum Candidate {
    Wr,
    TopN,
    Pb,
}

#[derive(Debug)]
pub(super) struct Replay(pub usize, pub Candidate);
impl std::fmt::Display for Replay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("record needs verification")
    }
}
impl std::error::Error for Replay {}

/// A domain decision identifies the offending row in a rolled-back batch.
/// SQL, blob I/O and worker errors deliberately carry no such marker.
#[derive(Debug)]
pub(super) struct Rejected(pub usize);
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("record rejected")
    }
}

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Candidate,
    RankedVerified(ProofReport),
    Pending,
}

/// Only direct single-world writers can inherit the store's local mount.
/// A worker can host several worlds with the same content and different
/// cooks. Missing the world pin must never adopt another world's object.
#[derive(Clone, Copy, Default)]
enum Binding {
    #[default]
    Direct,
    World(Option<(ContentIdentity, Hash)>),
}

#[derive(Clone, Copy, Default)]
pub struct RecordGate<'a> {
    rows: &'a [Submission],
    state: State,
    binding: Binding,
    scope: VerifyScope,
}

impl<'a> RecordGate<'a> {
    pub(crate) fn candidates(rows: &'a [Submission], map: MapId) -> Result<Self> {
        for (i, row) in rows.iter().enumerate() {
            Limits::default().check(row).context(Rejected(i))?;
            ensure!(row.run.board.map == map, "wrong world");
            validate_attempt(&row.run, &row.splits, row.replay.as_deref()).context(Rejected(i))?;
            if row.verifier.is_some() {
                ensure!(
                    row.run.player.0 > 0
                        && row.retention.require_cin
                        && row.retention.require_revision,
                    "uncertified attempt"
                );
            }
        }
        Ok(Self {
            rows,
            ..Self::default()
        })
    }
    pub(super) fn scoped(mut self, scope: VerifyScope) -> Self {
        self.scope = scope;
        self
    }
    pub(super) fn pending(row: &'a Submission) -> Self {
        Self {
            rows: std::slice::from_ref(row),
            state: State::Pending,
            ..Self::default()
        }
    }
    pub(super) fn verified(row: &'a Submission, report: ProofReport) -> Self {
        Self {
            rows: std::slice::from_ref(row),
            state: State::RankedVerified(report),
            ..Self::default()
        }
    }
    /// Keep the media retention threshold (ten) independent from the
    /// configured replay threshold. Both use the same in-transaction count.
    pub(crate) fn count_limit(self) -> i64 {
        match self.scope {
            VerifyScope::TopN(n) => i64::from(n).max(10),
            _ => 10,
        }
    }
    pub(crate) fn needs_rank(self, i: usize) -> bool {
        self.signed(i)
            && matches!(self.scope, VerifyScope::TopN(_))
            && !matches!(self.state, State::RankedVerified(_))
    }
    pub(crate) fn mark(
        self,
        tx: &mut authority::Tx<'_, '_>,
        id: RecordId,
        outcome: &Outcome,
    ) -> Result<()> {
        if let State::RankedVerified(report) = self.state {
            tx.verified(id, report)?;
        } else if outcome.pending_review {
            let row = self.rows.first().context("missing pending attempt")?;
            let wr = outcome
                .previous_world_ns
                .is_none_or(|t| row.run.elapsed_ns < t);
            tx.audit(
                AccountId(0),
                if wr { "verify_wr" } else { "verify_run" },
                &format!("run {}", id.0),
                None,
                &blob::hex(row.expected_course),
            )?;
        }
        Ok(())
    }
    pub(super) fn mounted(mut self, revision: Option<(ContentIdentity, Hash)>) -> Self {
        self.binding = Binding::World(revision);
        self
    }
    pub(crate) fn pin(self, run: Run, media: &mut blob::Prepared) -> Result<()> {
        match self.binding {
            Binding::Direct => {}
            Binding::World(None) => media.revision = None,
            Binding::World(Some((content, packed))) => {
                ensure!(run.board.content == content, "revision differs from run");
                media.revision = Some(packed);
            }
        }
        Ok(())
    }
    pub(crate) fn check_batch(self, batch: &[Submission]) -> Result<()> {
        ensure!(
            !batch.is_empty() && std::ptr::eq(self.rows, batch),
            "invalid record gate"
        );
        Ok(())
    }
    pub(crate) fn ranked(self) -> bool {
        self.rows.iter().any(|r| r.retention.require_cin)
    }
    pub(crate) fn signed(self, i: usize) -> bool {
        self.rows.get(i).is_some_and(|r| r.verifier.is_some())
    }
    pub(crate) fn eligible(i: usize, eligible: bool) -> Result<()> {
        if !eligible {
            return Err(anyhow::anyhow!("account banned or erased")).context(Rejected(i));
        }
        Ok(())
    }
    pub(crate) fn retention(self, i: usize) -> Retention {
        self.rows.get(i).map(|r| r.retention).unwrap_or_default()
    }
    pub(crate) fn result(
        self,
        i: usize,
        mut result: Outcome,
        media: &blob::Prepared,
        ahead: Option<i64>,
    ) -> Result<Outcome> {
        let keep = self.retention(i);
        if keep.require_revision && media.revision.is_none()
            || result.saved.is_some()
                && (keep.require_cin && media.cin.is_none()
                    || keep.require_cgh && media.cgh.is_none())
        {
            return Err(anyhow::anyhow!("missing certified proof")).context(Rejected(i));
        }
        if result.saved.is_none()
            || !self.signed(i)
            || matches!(self.state, State::RankedVerified(_))
        {
            return Ok(result);
        }
        let candidate = match self.scope {
            _ if result.world_record => Candidate::Wr,
            VerifyScope::TopN(n)
                if ahead.context("missing serialized standing")? < i64::from(n) =>
            {
                Candidate::TopN
            }
            VerifyScope::AllPbs => Candidate::Pb,
            _ => return Ok(result),
        };
        if matches!(self.state, State::Candidate) {
            bail!(Replay(i, candidate));
        }
        // Overflow and infrastructure deferral keep the complete proof
        // without replacing the standing PB until backfill succeeds.
        result.pending_review = true;
        result.saved = None;
        result.world_record = false;
        Ok(result)
    }
}
