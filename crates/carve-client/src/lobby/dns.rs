//! Discovery is only a preview. The loader independently resolves and pins
//! the original hostname when the player connects.
use crate::{config::Official, link::Endpoint};
use std::{
    net::SocketAddr,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

type Answers = Vec<(Endpoint, Option<SocketAddr>)>;

/// Keep at most one outstanding resolver even while editing or refreshing.
/// A blocked OS lookup never blocks a frame, a literal probe, or shutdown.
#[derive(Default)]
pub(super) struct Discovery {
    worker: Option<Receiver<Answers>>,
    due: Option<Instant>,
    wanted: Vec<Endpoint>,
    answers: Answers,
}

impl Discovery {
    pub fn request(&mut self, names: Vec<Endpoint>, typing: bool) {
        self.due = (!names.is_empty()).then(|| {
            Instant::now()
                + if typing {
                    Duration::from_millis(200)
                } else {
                    Duration::ZERO
                }
        });
        self.wanted = names;
        self.answers.clear();
    }

    pub fn requested(&self) -> bool {
        !self.wanted.is_empty()
    }

    pub fn pending(&self) -> bool {
        self.due.is_some()
    }

    pub fn first(&self) -> Option<Endpoint> {
        self.wanted.first().copied()
    }

    pub fn direct(&self) -> Option<SocketAddr> {
        self.answers.first()?.1
    }

    pub fn server(&self, addr: SocketAddr) -> Option<SocketAddr> {
        self.answers
            .iter()
            .find(|(e, _)| Official::named(*e).is_some_and(|h| h.address() == addr))?
            .1
    }

    pub fn poll(&mut self) -> bool {
        let Some(due) = self.due else { return false };
        if let Some(worker) = &self.worker {
            let answers = match worker.try_recv() {
                Ok(a) => a,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => Vec::new(),
            };
            self.worker = None;
            if answers.iter().map(|a| a.0).eq(self.wanted.iter().copied()) {
                self.answers = answers;
                self.due = None;
                return true;
            }
        }
        if Instant::now() >= due {
            let (tx, rx) = mpsc::channel();
            let names = self.wanted.clone();
            let start = std::thread::Builder::new()
                .name("carve-discovery".into())
                .spawn(move || {
                    let _ = tx.send(names.into_iter().map(|e| (e, e.resolve().ok())).collect());
                });
            if start.is_err() {
                self.due = None;
                return true;
            }
            self.worker = Some(rx);
        }
        false
    }
}
