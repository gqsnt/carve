//! A single latest-value mailbox. No config read, TOML patch, fsync or
//! rename occurs under the mailbox lock or on the event loop.
use super::*;
use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const DEBOUNCE: Duration = Duration::from_millis(250);
#[derive(Default, Debug)]
struct Mail {
    pending: Option<(Instant, ClientConfig)>,
    receipt: Option<std::sync::mpsc::Sender<bool>>,
    stop: bool,
    error: Option<String>,
    #[cfg(test)]
    writes: usize,
}

#[derive(Debug)]
pub(super) struct Writer {
    mail: Arc<Mutex<Mail>>,
    worker: Option<JoinHandle<()>>,
}

impl Writer {
    pub fn spawn(path: PathBuf, mut previous: ClientConfig, mut loaded: bool) -> Result<Self> {
        let mail = Arc::new(Mutex::new(Mail::default()));
        let inbox = mail.clone();
        let worker = thread::Builder::new()
            .name("carve-profile".into())
            .spawn(move || {
                loop {
                    let mut m = inbox.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((due, _)) = &m.pending {
                        let wait = due.saturating_duration_since(Instant::now());
                        if !m.stop && !wait.is_zero() {
                            drop(m);
                            thread::park_timeout(wait);
                            continue;
                        }
                    }
                    let Some((_, data)) = m.pending.take() else {
                        if m.stop {
                            break;
                        }
                        drop(m);
                        thread::park();
                        continue;
                    };
                    let receipt = m.receipt.take();
                    drop(m);
                    let result = persist(&path, loaded, &previous, &data);
                    if let Some(tx) = receipt {
                        let _ = tx.send(result.is_ok());
                    }
                    match result {
                        Ok(()) => {
                            previous = data;
                            loaded = true;
                            #[cfg(test)]
                            {
                                inbox.lock().unwrap().writes += 1;
                            }
                        }
                        Err(e) => {
                            eprintln!("Profile save failed: {e:#}");
                            inbox.lock().unwrap_or_else(|e| e.into_inner()).error =
                                Some(format!("{e:#}"));
                        }
                    }
                }
            })?;
        Ok(Self {
            mail,
            worker: Some(worker),
        })
    }
    pub fn submit(&self, data: ClientConfig, receipt: Option<std::sync::mpsc::Sender<bool>>) {
        let mut m = self.mail.lock().unwrap_or_else(|e| e.into_inner());
        // Ordinary edits can coalesce with an account save. Keep its
        // acknowledgement and do not defer it behind a settings drag.
        if receipt.is_some() {
            m.receipt = receipt;
        }
        let delay = if m.receipt.is_some() {
            Duration::ZERO
        } else {
            DEBOUNCE
        };
        m.pending = Some((Instant::now() + delay, data));
        drop(m);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
    pub fn error(&self) -> Option<String> {
        self.mail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .error
            .take()
    }
    pub fn flush(&self) {
        if let Some((due, _)) = self
            .mail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .as_mut()
        {
            *due = Instant::now();
        }
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.mail.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            if worker.join().is_err() {
                eprintln!("Profile worker stopped unexpectedly");
            }
        }
    }
}

fn persist(path: &Path, loaded: bool, previous: &ClientConfig, data: &ClientConfig) -> Result<()> {
    let (disk, raw) = if loaded || path.try_exists()? {
        read(path)?
    } else {
        (previous.clone(), String::new())
    };
    let text = encode(previous, &raw, data)?;
    ensure!(text.len() <= LIMIT, "profile too large");
    let parsed = toml::from_str::<ClientConfig>(&text)?;
    parsed.validate()?;
    // Preserve independent edits made outside the client during the drag.
    ensure!(
        disk != *previous || parsed == *data,
        "settings did not round-trip"
    );
    replace(path, &text)
}

#[test]
fn coalesce_and_flush_with_comments_and_binds() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!("profile-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let path = dir.join("controls.toml");
    let initial = "# Preserve this\n[mouse]\nsensitivity=2.0 # DPI\n[binds]\nw='+forward'\n";
    fs::write(&path, initial)?;
    let mut p = Profile::load(Some(path.clone()), true)?;
    p.background()?;
    let mail = p.writer.as_ref().unwrap().mail.clone();
    for i in 1..=100 {
        p.update(|c| {
            c.mouse.sensitivity = i as f32 * 0.1;
            Ok(())
        })?;
    }
    assert_eq!(p.data.mouse.sensitivity, 10.);
    assert_eq!(fs::read_to_string(&path)?, initial);
    assert_eq!(mail.lock().unwrap().writes, 0);
    let start = Instant::now();
    while mail.lock().unwrap().writes == 0 && start.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(start.elapsed() >= Duration::from_millis(235));
    assert_eq!(mail.lock().unwrap().writes, 1);
    p.update(|c| {
        c.mouse.cl_yawspeed = 525.;
        Ok(())
    })?;
    drop(p);
    assert_eq!(mail.lock().unwrap().writes, 2);
    let (saved, text) = read(&path)?;
    assert_eq!(saved.mouse.cl_yawspeed, 525.);
    assert_eq!(saved.mouse.sensitivity, 10.);
    assert!(
        text.contains("# Preserve this") && text.contains("# DPI") && text.contains("'+forward'")
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}
