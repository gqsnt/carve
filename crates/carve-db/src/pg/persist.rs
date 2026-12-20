//! Recovery stays on the owning storage thread. PostgreSQL's full XID
//! identifies the one uncertain transaction even when the response to
//! COMMIT never arrives. Never guess about a transaction of unknown status.
use super::*;
#[cfg(feature = "test-support")]
use std::sync::atomic::Ordering;

struct Attempt {
    xid: String,
    outcomes: Vec<Outcome>,
}

fn transient(e: &anyhow::Error) -> bool {
    let Some(db) = e.downcast_ref::<postgres::Error>() else {
        return false;
    };
    db.is_closed()
        || db.code().is_some_and(|s| {
            s.code().starts_with("08")
                || matches!(
                    s.code(),
                    "57P01" | "57P02" | "57P03" | "55P03" | "40001" | "40P01"
                )
        })
}
impl PgStore {
    pub(super) fn persist(
        &mut self,
        rows: &[Submission],
        gate: RecordGate<'_>,
        retry: &mut dyn FnMut(&mut Self),
    ) -> Result<Vec<Outcome>> {
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut uncertain = None;
        let mut delay = Duration::from_millis(25);
        loop {
            let result = self.attempt(rows, &mut uncertain, gate, deadline, retry);
            match result {
                Ok(v) => return Ok(v),
                Err(e)
                    if Instant::now() >= deadline
                        || (!self.sql.is_closed() && !transient(&e) && uncertain.is_none()) =>
                {
                    return Err(e);
                }
                Err(_) => {}
            }
            #[cfg(feature = "test-support")]
            if let Some(probe) = self.blobs.as_ref().and_then(|b| b.probe.as_ref()) {
                probe.retries.fetch_add(1, Ordering::Relaxed);
            }
            // Leave queued admissions in the inbox while the connection
            // (including its prepared statements) cannot be restored.
            if !self.sql.is_closed() || self.reconnect().is_ok() {
                retry(self);
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_millis(500));
        }
    }

    fn attempt(
        &mut self,
        batch: &[Submission],
        uncertain: &mut Option<Attempt>,
        gate: RecordGate<'_>,
        deadline: Instant,
        retry: &mut dyn FnMut(&mut Self),
    ) -> Result<Vec<Outcome>> {
        if let Some(previous) = uncertain {
            let status: Option<String> = self
                .sql
                .query_one("SELECT pg_xact_status($1::text::xid8)", &[&previous.xid])?
                .try_get(0)?;
            match status.as_deref() {
                Some("committed") => {
                    #[cfg(feature = "test-support")]
                    if let Some(probe) = self.blobs.as_ref().and_then(|b| b.probe.as_ref()) {
                        probe.ambiguous_recovered.fetch_add(1, Ordering::Release);
                    }
                    return Ok(std::mem::take(&mut previous.outcomes));
                }
                Some("aborted") => *uncertain = None,
                Some("in progress") => bail!("commit still in progress"),
                _ => bail!("could not establish prior PostgreSQL commit status"),
            }
        }
        blob::staged(|force| {
            let staged = batch
                .iter()
                .map(|v| {
                    blob::Prepared::stage(
                        self.blobs.as_ref(),
                        v.run,
                        v.replay.as_deref(),
                        v.inputs.as_deref(),
                        v.retention,
                        || self.plan.preflight(&mut self.sql, v.run, force),
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            // A competing publisher may have advanced the singleton while
            // this serializable transaction waited for it. In that case no
            // writes have run. Retry with a fresh snapshot and the same
            // staged files. Eligibility is always checked under the lock.
            #[cfg(feature = "test-support")]
            let mut first_lock = None;
            let (mut tx, xid) = loop {
                let mut tx = self
                    .sql
                    .build_transaction()
                    .isolation_level(postgres::IsolationLevel::Serializable)
                    .start()?;
                // These fixed-shape, indexed board queries are reused across
                // thousands of players. Avoid parameter-specific replanning
                // while holding the cursor. Keep admission and reads on auto.
                tx.batch_execute("SET LOCAL plan_cache_mode = force_generic_plan")?;
                #[cfg(feature = "test-support")]
                first_lock.get_or_insert_with(Instant::now);
                match tx.query_one(&self.plan.lock, &[]) {
                    Ok(row) => break (tx, row.try_get::<_, String>(0)?),
                    Err(e)
                        if e.code()
                            == Some(&postgres::error::SqlState::T_R_SERIALIZATION_FAILURE)
                            && Instant::now() < deadline =>
                    {
                        drop(tx);
                        if !self.sql.is_closed() {
                            retry(self);
                        }
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            #[cfg(feature = "test-support")]
            let start = first_lock.context("missing lock sample")?;
            #[cfg(feature = "test-support")]
            let wait = start.elapsed().as_nanos() as u64;
            let mut outcomes = Vec::with_capacity(batch.len());
            let mut changed = std::collections::BTreeSet::new();
            for (i, (attempt, media)) in batch.iter().zip(staged).enumerate() {
                let result = self.plan.insert(&mut tx, media, attempt, gate, i)?;
                if result.saved.is_some() {
                    changed.insert(attempt.run.board.map);
                }
                outcomes.push(result);
            }
            for map in changed {
                tx.execute(&self.plan.publish, &[&publication::SCORES, &map.0])?;
            }
            #[cfg(feature = "test-support")]
            let prepared = start.elapsed().as_nanos() as u64;
            if let Err(e) = tx.commit() {
                *uncertain = Some(Attempt { xid, outcomes });
                return Err(e.into());
            }
            #[cfg(feature = "test-support")]
            if let Some(probe) = self.blobs.as_ref().and_then(|b| b.probe.as_ref()) {
                let upper = start.elapsed().as_nanos() as u64;
                probe
                    .locks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((wait, prepared, upper));
                if probe.lose_next_ack.swap(false, Ordering::AcqRel) {
                    *uncertain = Some(Attempt { xid, outcomes });
                    bail!("injected loss of COMMIT acknowledgement")
                }
            }
            Ok(outcomes)
        })
    }
}
