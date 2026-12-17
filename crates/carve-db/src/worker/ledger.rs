//! Admission and SQL both enforce the ledger of the world which opened
//! the subscription. A rank-one decision is made under the same lock as
//! the PB update. Drop that lock before replaying a single command.
use super::*;

pub type Verifier = Arc<dyn Fn(&Submission) -> Result<()> + Send + Sync>;
#[derive(Clone)]
pub enum WorldRecords {
    Auto,
    Verify(Verifier),
    Review,
}
#[derive(Clone)]
pub(super) enum Ledger {
    Standard,
    Scratch,
    Ranked(WorldRecords),
}

#[derive(Debug)]
struct Replay(usize);
impl std::fmt::Display for Replay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("world record needs verification")
    }
}
impl std::error::Error for Replay {}

/// Opaque proof of which submissions have been replayed. Only the
/// storage worker can mint it or retry a rolled-back transaction.
#[derive(Clone, Copy, Default)]
pub struct RecordGate<'a> {
    ranked: bool,
    review: bool,
    verified: Option<&'a [bool]>,
}
impl RecordGate<'_> {
    pub(crate) fn ranked(self) -> bool {
        self.ranked
    }
    pub(crate) fn result(
        self,
        i: usize,
        mut result: Outcome,
        media: &blob::Prepared,
    ) -> Result<Outcome> {
        if self.ranked && result.saved.is_some() {
            ensure!(
                media.cin.is_some() && media.cgh.is_some() && media.revision.is_some(),
                "missing certified proof"
            );
        }
        if result.world_record {
            if let Some(done) = self.verified
                && done.get(i) != Some(&true)
            {
                bail!(Replay(i));
            }
            if self.review {
                result.pending_review = true;
                result.saved = None;
                result.world_record = false;
            }
        }
        Ok(result)
    }
}

impl Ledger {
    pub(super) fn scratch(&self) -> bool {
        matches!(self, Self::Scratch)
    }
    pub(super) fn allow(&self, job: &Work) -> Result<()> {
        if self.scratch() {
            ensure!(
                matches!(job, Work::Media(_) | Work::Ghost(_)),
                "Scratch storage is read-only"
            );
        }
        Ok(())
    }
    pub(super) fn commit(
        &self,
        db: &mut impl Backend,
        map: MapId,
        batch: &[Submission],
    ) -> Result<Vec<Outcome>> {
        let Self::Ranked(wr) = self else {
            ensure!(!self.scratch(), "Scratch storage is read-only");
            return db.commit(batch, RecordGate::default());
        };
        for s in batch {
            ensure!(
                s.run.board.map == map
                    && s.run.player.0 > 0
                    && s.inputs.as_ref().is_some_and(|v| !v.is_empty())
                    && s.replay.is_some(),
                "uncertified attempt"
            );
        }
        let mut verified = matches!(wr, WorldRecords::Verify(_)).then(|| vec![false; batch.len()]);
        loop {
            let gate = RecordGate {
                ranked: true,
                review: matches!(wr, WorldRecords::Review),
                verified: verified.as_deref(),
            };
            let error = match db.commit(batch, gate) {
                Ok(results) => return Ok(results),
                Err(e) => e,
            };
            let (Some(&Replay(i)), WorldRecords::Verify(verify), Some(done)) =
                (error.downcast_ref::<Replay>(), wr, verified.as_mut())
            else {
                return Err(error);
            };
            let flag = done.get_mut(i).context("invalid proof request")?;
            ensure!(!*flag, "duplicate proof request");
            verify(&batch[i]).context("world record verification failed")?;
            *flag = true;
            // Another Hub may now have a faster time or an invalidation.
            // Recompute standings from scratch inside a new transaction.
        }
    }
}
