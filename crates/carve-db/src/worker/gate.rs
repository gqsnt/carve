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

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Candidate,
    RankedVerified,
}

#[derive(Clone, Copy, Default)]
pub struct RecordGate<'a> {
    rows: &'a [Submission],
    state: State,
}

impl<'a> RecordGate<'a> {
    pub(crate) fn candidates(rows: &'a [Submission], map: MapId) -> Result<Self> {
        for row in rows {
            ensure!(row.run.board.map == map, "wrong world");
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
        })
    }
    pub(super) fn verified(row: &'a Submission) -> Self {
        Self {
            rows: std::slice::from_ref(row),
            state: State::RankedVerified,
        }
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
    pub(crate) fn retention(self, i: usize) -> Retention {
        self.rows.get(i).map(|r| r.retention).unwrap_or_default()
    }
    pub(crate) fn result(
        self,
        i: usize,
        result: Outcome,
        media: &blob::Prepared,
    ) -> Result<Outcome> {
        let keep = self.retention(i);
        if result.saved.is_some() {
            ensure!(
                (!keep.require_cin || media.cin.is_some())
                    && (!keep.require_cgh || media.cgh.is_some())
                    && (!keep.require_revision || media.revision.is_some()),
                "missing certified proof"
            );
        }
        if result.world_record && self.signed(i) && matches!(self.state, State::Candidate) {
            bail!(Replay(i));
        }
        Ok(result)
    }
}
