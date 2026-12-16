//! A supervisor owns the device. Callbacks only try to access the mixer.
//! A stopped device or missing callback heartbeat reopens the default sink.
use super::driver::Output;
use super::mixer::{Control, Mixer};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

struct Monitor {
    quiet: u8,
}
impl Monitor {
    fn healthy(&mut self, started: bool, beat: bool) -> bool {
        self.quiet = if beat {
            0
        } else {
            self.quiet.saturating_add(1)
        };
        started && self.quiet < 4
    }
}

fn open(
    mixer: Arc<Mutex<Mixer>>,
    beat: Arc<AtomicBool>,
    test_sink: bool,
) -> anyhow::Result<Output> {
    Output::open(test_sink, move |out| {
        if let Ok(mut mixer) = mixer.try_lock() {
            mixer.render(out)
        } else {
            out.fill(0.);
        }
        beat.store(true, Ordering::Release);
    })
}

pub(super) fn run(mixer: Mixer, control: Arc<Control>, test_sink: bool) {
    let mixer = Arc::new(Mutex::new(mixer));
    let beat = Arc::new(AtomicBool::new(false));
    let mut notified = false;
    while !control.stop.load(Ordering::Acquire) {
        match open(mixer.clone(), beat.clone(), test_sink) {
            Ok(mut device) => {
                control.opens.fetch_add(1, Ordering::Release);
                let mut monitor = Monitor { quiet: 0 };
                notified = false;
                while !control.stop.load(Ordering::Acquire)
                    && monitor.healthy(device.is_started(), beat.swap(false, Ordering::AcqRel))
                {
                    thread::park_timeout(Duration::from_millis(500));
                }
                let _ = device.stop();
            }
            Err(e) => {
                if !notified {
                    eprintln!("Audio device unavailable ({e:?}). Retrying in the background.");
                    notified = true;
                }
                thread::park_timeout(Duration::from_secs(2));
            }
        }
    }
}
#[test]
fn reset_after_drop_or_missing_callbacks() {
    let mut m = Monitor { quiet: 0 };
    for _ in 0..3 {
        assert!(m.healthy(true, false));
    }
    assert!(m.healthy(true, true));
    assert!(!m.healthy(false, true));
    for _ in 0..3 {
        assert!(m.healthy(true, false));
    }
    assert!(!m.healthy(true, false));
}

#[test]
fn callback_recovers_on_a_second_device() -> anyhow::Result<()> {
    use super::{Audio, Contacts, TickRate};
    let (a, mixer, _) = Audio::channel(TickRate::Hundred, Default::default(), Contacts::default());
    let mixer = Arc::new(Mutex::new(mixer));
    let beat = Arc::new(AtomicBool::new(false));
    for _ in 0..2 {
        beat.store(false, Ordering::Release);
        let mut device =
            open(mixer.clone(), beat.clone(), true).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let limit = std::time::Instant::now() + Duration::from_secs(2);
        while !beat.load(Ordering::Acquire) && std::time::Instant::now() < limit {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(beat.load(Ordering::Acquire));
        device.stop().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert!(!device.is_started());
    }
    drop(a);
    Ok(())
}
