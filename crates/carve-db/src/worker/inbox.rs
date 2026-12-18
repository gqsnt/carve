//! One wakeup path for work and completed replays. Only the loader and
//! teardown may wait for space. No I/O or replay runs under this lock.
use super::*;
use std::sync::Condvar;
use std::time::Instant;
use verify::VerifyDone;

pub(super) type Mailbox = Arc<(Mutex<Inbox>, Condvar)>;

#[derive(Default)]
pub(super) struct Inbox {
    tasks: VecDeque<Message>,
    verified: VecDeque<VerifyDone>,
    closed: bool,
    room: Arc<Condvar>,
}

pub(super) enum Next {
    Task(Message),
    Verified(VerifyDone),
    Timeout,
    Closed,
}

impl Inbox {
    pub fn push(mail: &Mailbox, msg: Message, wait: bool) -> Result<Option<Message>> {
        let (lock, wake) = mail.as_ref();
        let mut inbox = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !inbox.closed && inbox.tasks.len() == DEPTH {
            if !wait {
                return Ok(Some(msg));
            }
            inbox = inbox
                .room
                .clone()
                .wait(inbox)
                .unwrap_or_else(|e| e.into_inner());
        }
        ensure!(!inbox.closed, "storage worker stopped");
        inbox.tasks.push_back(msg);
        drop(inbox);
        wake.notify_one();
        Ok(None)
    }
    pub fn verified(mail: &Mailbox, result: VerifyDone) {
        let (lock, wake) = mail.as_ref();
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .verified
            .push_back(result);
        wake.notify_one();
    }
    pub fn completed(mail: &Mailbox) -> Option<VerifyDone> {
        mail.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .verified
            .pop_front()
    }
    pub fn next(mail: &Mailbox, due: Option<Instant>) -> Next {
        let (lock, wake) = mail.as_ref();
        let mut inbox = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(done) = inbox.verified.pop_front() {
                return Next::Verified(done);
            }
            // A fence or shutdown drains only the already submitted replays.
            let Some(due) = due else {
                inbox = wake.wait(inbox).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            if let Some(task) = inbox.tasks.pop_front() {
                inbox.room.notify_one();
                return Next::Task(task);
            }
            if inbox.closed {
                return Next::Closed;
            }
            let Some(left) = due.checked_duration_since(Instant::now()) else {
                return Next::Timeout;
            };
            inbox = wake
                .wait_timeout(inbox, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    pub fn close(mail: &Mailbox) {
        let (lock, wake) = mail.as_ref();
        let mut inbox = lock.lock().unwrap_or_else(|e| e.into_inner());
        inbox.closed = true;
        inbox.room.notify_all();
        wake.notify_one();
    }
}

/// A worker unwind must also release waiting loaders, receipts and credits.
pub(super) struct ReceiverGuard(pub Mailbox);
impl Drop for ReceiverGuard {
    fn drop(&mut self) {
        Inbox::close(&self.0);
        let mut inbox = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        let tasks = std::mem::take(&mut inbox.tasks);
        drop(inbox);
        drop(tasks);
    }
}
