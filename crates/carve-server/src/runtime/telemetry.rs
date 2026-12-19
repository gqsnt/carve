use super::*;
use std::sync::{
    atomic::Ordering::Relaxed,
    mpsc::{self, SyncSender},
};

/// Mean body cost per release, independent of scheduler and sibling delay.
#[derive(Default)]
pub(super) struct Utilization {
    window: [u64; 32],
    count: usize,
    next: usize,
    sum: u64,
}
impl Utilization {
    pub fn record(&mut self, body: Duration, period: Duration) {
        let cost = (body.as_nanos() * 1000 / period.as_nanos()).min(u128::from(u32::MAX)) as u64;
        self.sum = self.sum - self.window[self.next] + cost;
        self.window[self.next] = cost;
        self.next = (self.next + 1) % self.window.len();
        self.count = (self.count + 1).min(self.window.len());
    }
    fn mean(&self) -> u64 {
        self.sum / self.count.max(1) as u64
    }
}

pub(super) struct Exporter {
    send: SyncSender<String>,
    due: Instant,
}
impl Exporter {
    pub fn start(config: &Config, now: Instant) -> Result<Option<Self>> {
        let Some(path) = config.metrics_file.clone() else {
            return Ok(None);
        };
        let name = path
            .file_name()
            .context("missing metrics filename")?
            .to_string_lossy();
        let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
        let (send, recv) = mpsc::sync_channel::<String>(1);
        thread::Builder::new()
            .name("carve-metrics".into())
            .spawn(move || {
                for snapshot in recv {
                    let emit = || -> io::Result<()> {
                        use std::io::Write;
                        let mut file = std::fs::File::create_new(&temp)?;
                        let result = file.write_all(snapshot.as_bytes());
                        drop(file);
                        result
                            .and_then(|_| std::fs::rename(&temp, &path))
                            .inspect_err(|_| {
                                let _ = std::fs::remove_file(&temp);
                            })
                    };
                    if let Err(e) = emit() {
                        eprintln!("metrics file {}: {e}", path.display());
                    }
                }
            })?;
        Ok(Some(Self { send, due: now }))
    }
}

impl ServerRuntime {
    pub(super) fn sample(&mut self, now: Instant) {
        self.utilization = self
            .worlds
            .iter()
            .filter(|w| !w.quarantined && w.population() != 0)
            .map(|w| w.utilization.mean())
            .sum();
        if self.utilization > 850 {
            for w in &mut self.worlds {
                if w.population() != 0 && !w.quarantined {
                    w.game.shed(2);
                }
            }
        }
        if self.exporter.as_ref().is_some_and(|e| now >= e.due) {
            let next = now + seconds(self.config().metrics_interval_seconds);
            let metrics = self.metrics();
            if let Some(e) = &mut self.exporter {
                e.due = next;
                let _ = e.send.try_send(metrics);
            }
        }
    }
    pub(super) fn operational_metrics(&self, out: &mut String) {
        use std::fmt::Write;
        let service = self.rotation.storage.as_ref();
        let counters = service.map(|s| s.counters());
        let empty = carve_db::Counters::default();
        let c = counters.as_deref().unwrap_or(&empty);
        for (name, value) in [
            (
                "storage_alive",
                u64::from(service.is_some_and(|s| s.is_alive())),
            ),
            ("storage_queue_depth", c.queue_depth.load(Relaxed)),
            (
                "storage_bytes_charged",
                service.map_or(0, |s| s.bytes_charged() as u64),
            ),
            ("storage_errors_total", c.errors.load(Relaxed)),
            ("storage_retries_total", c.retries.load(Relaxed)),
            ("storage_publications_total", c.publications.load(Relaxed)),
            ("verifier_in_flight", c.in_flight.load(Relaxed)),
            ("verifier_queued", c.queued.load(Relaxed)),
            (
                "verifier_pending_backfill",
                c.pending_backfill.load(Relaxed),
            ),
            ("verifier_verified_total", c.verified.load(Relaxed)),
            ("verifier_rejected_total", c.rejected.load(Relaxed)),
            ("hub_utilization_permille", self.utilization),
            (
                "hub_worlds_quarantined_total",
                self.quarantined_total
                    + self.worlds.iter().filter(|w| w.quarantined).count() as u64,
            ),
        ] {
            let _ = writeln!(out, "carve_{name} {value}");
        }
    }
}
