//! The supervisor owns the device. Its callback owns the mixer.
//! A stopped device or missing callback heartbeat reopens the default sink.
use super::driver::Output;
use super::mixer::{Control, Mixer};
use std::{
    sync::{
        Arc,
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

// A backend owns its FnMut until device destruction, even on a failed
// start. Return the exclusive consumers to the supervisor only at teardown.
struct Lease {
    mixer: Option<Box<Mixer>>,
    back: rtrb::Producer<Box<Mixer>>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(mixer) = self.mixer.take() {
            let _ = self.back.push(mixer);
        }
    }
}
fn open(
    mixer: Box<Mixer>,
    beat: Arc<AtomicBool>,
    test_sink: bool,
) -> (anyhow::Result<Output>, rtrb::Consumer<Box<Mixer>>) {
    let (back, rx) = rtrb::RingBuffer::new(1);
    let mut lease = Lease {
        mixer: Some(mixer),
        back,
    };
    let device = Output::open(test_sink, move |out| {
        if let Some(m) = lease.mixer.as_mut() {
            m.render(out);
        }
        beat.store(true, Ordering::Release);
    });
    (device, rx)
}

pub(super) fn run(mixer: Mixer, control: Arc<Control>, test_sink: bool) {
    let mut mixer = Box::new(mixer);
    let beat = Arc::new(AtomicBool::new(false));
    let mut notified = false;
    while !control.stop.load(Ordering::Acquire) {
        beat.store(false, Ordering::Release);
        let (device, mut rx) = open(mixer, beat.clone(), test_sink);
        match device {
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
        let Ok(back) = rx.pop() else {
            eprintln!("Audio backend did not release its callback");
            return;
        };
        mixer = back;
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
    let mut mixer = Box::new(mixer);
    let beat = Arc::new(AtomicBool::new(false));
    for _ in 0..2 {
        beat.store(false, Ordering::Release);
        let (result, mut rx) = open(mixer, beat.clone(), true);
        let mut device = result?;
        let limit = std::time::Instant::now() + Duration::from_secs(2);
        while !beat.load(Ordering::Acquire) && std::time::Instant::now() < limit {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(beat.load(Ordering::Acquire));
        device.stop().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert!(!device.is_started());
        drop(device);
        mixer = rx
            .pop()
            .map_err(|_| anyhow::anyhow!("callback ownership lost"))?;
    }
    drop(a);
    Ok(())
}
