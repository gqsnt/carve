use super::*;
use std::{
    fs,
    io::Write,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{self, SyncSender},
    },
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
    send: Option<SyncSender<String>>,
    writer: Option<JoinHandle<()>>,
    due: Instant,
}

// Only remove our own PID's old single-file and numbered names. An
// interrupted rename must never prevent a later sample from publishing.
fn clean_stale(path: &Path, prefix: &str) {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let Ok(files) = fs::read_dir(parent) else {
        return;
    };
    for file in files.flatten() {
        let name = file.file_name();
        if let Some(tail) = name.to_str().and_then(|n| n.strip_prefix(prefix))
            && (tail == "tmp"
                || tail
                    .strip_suffix(".tmp")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
        {
            let _ = fs::remove_file(file.path());
        }
    }
}

fn emit(path: &Path, prefix: &str, snapshot: &str) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_file_name(format!("{prefix}{}.tmp", NEXT.fetch_add(1, Relaxed)));
    let mut file = fs::File::create_new(&temp)?;
    let result = file.write_all(snapshot.as_bytes());
    drop(file);
    result
        .and_then(|_| fs::rename(&temp, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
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
        let prefix = format!(".{name}.{}.", std::process::id());
        let (send, recv) = mpsc::sync_channel::<String>(1);
        let writer = thread::Builder::new()
            .name("carve-metrics".into())
            .spawn(move || {
                clean_stale(&path, &prefix);
                for snapshot in recv {
                    if let Err(e) = emit(&path, &prefix, &snapshot) {
                        eprintln!("metrics file {}: {e}", path.display());
                    }
                }
            })?;
        Ok(Some(Self {
            send: Some(send),
            writer: Some(writer),
            due: now,
        }))
    }
}

impl Drop for Exporter {
    fn drop(&mut self) {
        drop(self.send.take());
        if self
            .writer
            .take()
            .is_some_and(|writer| writer.join().is_err())
        {
            eprintln!("metrics writer panicked");
        }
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
            if let Some(e) = &mut self.exporter
                && let Some(send) = &e.send
            {
                e.due = next;
                let _ = send.try_send(metrics);
            }
        }
    }
    pub(super) fn operational_metrics(&self, out: &mut String) {
        use std::fmt::Write;
        let service = self.rotation.storage.as_ref();
        let counters = service.map(|s| s.counters());
        let empty = carve_db::Counters::default();
        let c = counters.as_deref().unwrap_or(&empty);
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |v| v.as_secs());
        verifier_metrics(out, c, now);
        for (name, value) in [
            (
                "storage_alive",
                u64::from(service.is_none_or(|s| s.is_alive())),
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

/// Cumulative worker time excludes time waiting on the storage mailbox.
fn verifier_metrics(out: &mut String, c: &carve_db::Counters, now: u64) {
    use std::fmt::Write;
    let since = c.pending_since.load(Relaxed);
    let age = if since == 0 {
        0
    } else {
        now.saturating_sub(since)
    };
    for (name, value) in [
        ("commands_total", c.commands.load(Relaxed)),
        ("deferred_total", c.deferred.load(Relaxed)),
        ("oldest_pending_secs", age),
    ] {
        let _ = writeln!(out, "carve_verifier_{name} {value}");
    }
    for (name, elapsed) in [("live", &c.live_ns), ("backfill", &c.backfill_ns)] {
        let ms = elapsed.load(Relaxed) as f64 / 1e6;
        let _ = writeln!(out, "carve_verifier_{name}_duration_ms {ms:.6}");
    }
    for (scope, value) in [
        ("wr", &c.candidates_wr),
        ("top_n", &c.candidates_top_n),
        ("pb", &c.candidates_pb),
    ] {
        let _ = writeln!(
            out,
            "carve_verifier_candidates_total{{scope=\"{scope}\"}} {}",
            value.load(Relaxed)
        );
    }
}

#[test]
fn verifier_observations_keep_time_units_and_scope_labels() {
    let c = carve_db::Counters::default();
    c.pending_since.store(77, Relaxed);
    c.live_ns.store(1_500_001, Relaxed);
    c.backfill_ns.store(2_000, Relaxed);
    c.commands.store(2050, Relaxed);
    c.candidates_top_n.store(3, Relaxed);
    c.deferred.store(2, Relaxed);
    let mut out = String::new();
    verifier_metrics(&mut out, &c, 89);
    for line in [
        "commands_total 2050",
        "oldest_pending_secs 12",
        "deferred_total 2",
        "live_duration_ms 1.500001",
        "backfill_duration_ms 0.002000",
        "candidates_total{scope=\"wr\"} 0",
        "candidates_total{scope=\"top_n\"} 3",
        "candidates_total{scope=\"pb\"} 0",
    ] {
        assert!(
            out.lines()
                .any(|entry| entry == format!("carve_verifier_{line}")),
            "{out}"
        );
    }
}

#[test]
fn metrics_drop_publishes_last_sample_across_pid_reuse() -> Result<()> {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!(
        "carve-metrics-{pid}-{}",
        std::time::UNIX_EPOCH.elapsed()?.as_nanos()
    ));
    fs::create_dir(&dir)?;
    let path = dir.join("hub.prom");
    let config = Config {
        metrics_file: Some(path.clone()),
        ..Config::default()
    };
    let unrelated = dir.join(format!(".hub.prom.{pid}.operator.tmp"));
    fs::write(&unrelated, "keep")?;
    for value in ["first", "last"] {
        let stale = ["tmp", "0.tmp", "17.tmp"].map(|s| dir.join(format!(".hub.prom.{pid}.{s}")));
        for f in &stale {
            fs::write(f, "partial")?;
        }
        let exporter = Exporter::start(&config, Instant::now())?.context("exporter")?;
        exporter
            .send
            .as_ref()
            .context("sender")?
            .send(value.to_owned())?;
        drop(exporter);
        assert_eq!(fs::read_to_string(&path)?, value);
        assert!(stale.iter().all(|f| !f.exists()));
        assert_eq!(fs::read_to_string(&unrelated)?, "keep");
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}
