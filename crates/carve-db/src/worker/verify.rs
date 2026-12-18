//! Bounded replay lane. The original storage credit follows each submission
//! through both queues and its receipt, including abandoned sessions.
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

const VERIFIER_DEPTH: usize = 32;
const VERIFIER_BYTES: usize = 64 * 1024 * 1024;
const BUSY: &str = "WR verifier busy • time not published";

pub(super) struct VerifyJob {
    pub world_id: u64,
    pub mounted: Option<(ContentIdentity, Hash)>,
    pub submission: Submission,
    pub credit: Credit,
    pub verifier: Verifier,
}

pub(super) struct VerifyDone {
    pub job: Box<VerifyJob>,
    pub verdict: Result<()>,
}

pub(super) struct Lane {
    tx: Option<SyncSender<VerifyJob>>,
    thread: Option<JoinHandle<()>>,
    pub in_flight: usize,
    bytes: usize,
}

impl Lane {
    pub fn start(
        mail: Mailbox,
        #[cfg(feature = "test-support")] metrics: Arc<Counters>,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<VerifyJob>(VERIFIER_DEPTH);
        let thread = thread::Builder::new()
            .name("carve-verifier".into())
            .spawn(move || {
                for job in rx {
                    #[cfg(feature = "test-support")]
                    {
                        metrics.verifications.fetch_add(1, Ordering::Release);
                        let ns = metrics.verifier_delay_ns.load(Ordering::Acquire);
                        if ns != 0 {
                            thread::sleep(std::time::Duration::from_nanos(ns));
                        }
                    }
                    let verdict =
                        catch_unwind(AssertUnwindSafe(|| (job.verifier)(&job.submission)))
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("verifier panicked")))
                            .context("world record verification failed");
                    Inbox::verified(
                        &mail,
                        VerifyDone {
                            job: Box::new(job),
                            verdict,
                        },
                    );
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
            in_flight: 0,
            bytes: 0,
        })
    }
    pub fn submit(&mut self, job: VerifyJob, replies: &Replies) -> bool {
        let bytes = job.credit.bytes;
        let rejected = if let Some(tx) = &self.tx
            && bytes <= VERIFIER_BYTES - self.bytes
        {
            match tx.try_send(job) {
                Ok(()) => {
                    self.in_flight += 1;
                    self.bytes += bytes;
                    return true;
                }
                Err(mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job)) => job,
            }
        } else {
            job
        };
        reply(replies, rejected.credit, Err(BUSY.into()));
        false
    }
    pub fn completed(&mut self, credit: &Credit) {
        self.in_flight -= 1;
        self.bytes -= credit.bytes;
    }
    pub fn close(&mut self) {
        self.tx.take();
    }
}
impl Drop for Lane {
    fn drop(&mut self) {
        self.close();
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            eprintln!("verification worker stopped unexpectedly");
        }
    }
}
