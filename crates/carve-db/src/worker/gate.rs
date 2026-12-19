//! SQL decides if a run would win under the publication lock. An
//! unverified win aborts that transaction and returns the row index.
//! Only the storage worker can mint a verified retry.
use super::*;

pub type Verifier = Arc<dyn Fn(&Submission) -> Result<()> + Send + Sync>;

#[derive(Debug)]
pub(super) struct Replay(pub usize);
impl std::fmt::Display for Replay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("world record needs verification")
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
    RankedVerified,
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
            state: State::Candidate,
            binding: Binding::Direct,
        })
    }
    pub(super) fn pending(row: &'a Submission) -> Self {
        Self {
            state: State::Pending,
            ..Self::verified(row)
        }
    }
    pub(crate) fn mark(self, tx: &mut authority::Tx<'_, '_>, id: RecordId) -> Result<()> {
        let row = self.rows.first().context("missing pending attempt")?;
        tx.audit(
            AccountId(0),
            "verify_wr",
            &format!("run {}", id.0),
            Some(row.run.player),
            &blob::hex(row.expected_course),
        )
    }
    pub(super) fn verified(row: &'a Submission) -> Self {
        Self {
            rows: std::slice::from_ref(row),
            state: State::RankedVerified,
            binding: Binding::Direct,
        }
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
    ) -> Result<Outcome> {
        let keep = self.retention(i);
        if keep.require_revision && media.revision.is_none()
            || result.saved.is_some()
                && (keep.require_cin && media.cin.is_none()
                    || keep.require_cgh && media.cgh.is_none())
        {
            return Err(anyhow::anyhow!("missing certified proof")).context(Rejected(i));
        }
        if result.world_record && self.signed(i) && matches!(self.state, State::Candidate) {
            bail!(Replay(i));
        }
        if result.world_record && matches!(self.state, State::Pending) {
            result.pending_review = true;
            result.saved = None;
            result.world_record = false;
        }
        Ok(result)
    }
}
