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
    priority: VecDeque<(u64, Message)>,
    dequeued: u64,
    last_change: u64,
    last_policy: u64,
    counters: Arc<Counters>,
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
        Self::push_for(mail, msg, wait, WAIT)
    }
    fn push_for(
        mail: &Mailbox,
        msg: Message,
        wait: bool,
        timeout: Duration,
    ) -> Result<Option<Message>> {
        let (lock, wake) = mail.as_ref();
        let priority = matches!(msg, Message::Resolve(..) | Message::Open { .. });
        let full = |i: &Self| {
            if priority {
                i.priority.len() >= DEPTH
            } else {
                i.tasks.len() >= DEPTH
            }
        };
        let mut inbox = lock.lock().unwrap_or_else(|e| e.into_inner());
        if full(&inbox) && !inbox.closed {
            if !wait {
                return Ok(Some(msg));
            }
            inbox = inbox
                .room
                .clone()
                .wait_timeout_while(inbox, timeout, |i| !i.closed && full(i))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        ensure!(!inbox.closed, "storage worker stopped");
        ensure!(!full(&inbox), "storage queue timeout");
        inbox.counters.queue_depth.fetch_add(1, Ordering::Relaxed);
        if priority {
            // Opening a world fences earlier remounts and configuration
            // changes. A lookup needs only the earlier policy decisions.
            // Neither waits for later changes or a trailing batch backlog.
            let after = if matches!(msg, Message::Resolve(..)) {
                inbox.last_policy
            } else {
                inbox.last_change
            };
            inbox.priority.push_back((after, msg));
        } else {
            if let Message::Job(_, work) = &msg {
                match work {
                    Work::Batch(_) | Work::Media(_) | Work::Ghost(_) => {}
                    _ => {
                        inbox.last_change = inbox.dequeued + inbox.tasks.len() as u64 + 1;
                        if matches!(work, Work::Moderate(..)) {
                            inbox.last_policy = inbox.last_change;
                        }
                    }
                }
            }
            inbox.tasks.push_back(msg);
        }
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
    pub fn admission(mail: &Mailbox, resolve_only: bool) -> Option<Message> {
        let mut i = mail.0.lock().unwrap_or_else(|e| e.into_inner());
        let task = i.take_priority(resolve_only)?;
        i.counters.queue_depth.fetch_sub(1, Ordering::Relaxed);
        i.room.notify_all();
        Some(task)
    }
    fn take_priority(&mut self, resolve_only: bool) -> Option<Message> {
        let index = self.priority.iter().position(|(after, m)| {
            *after <= self.dequeued && (!resolve_only || matches!(m, Message::Resolve(..)))
        })?;
        self.priority.remove(index).map(|(_, m)| m)
    }
    pub fn quiet(mail: &Mailbox) -> bool {
        let i = mail.0.lock().unwrap_or_else(|e| e.into_inner());
        !i.closed && i.tasks.is_empty() && i.priority.is_empty()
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
        let fence_deadline = Instant::now() + WAIT;
        loop {
            if let Some(done) = inbox.verified.pop_front() {
                return Next::Verified(done);
            }
            // A fence or shutdown drains only the already submitted replays.
            let Some(due) = due else {
                let Some(left) = fence_deadline.checked_duration_since(Instant::now()) else {
                    return Next::Timeout;
                };
                inbox = wake
                    .wait_timeout(inbox, left)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                continue;
            };
            if let Some(task) = inbox.take_priority(false).or_else(|| {
                let item = inbox.tasks.pop_front()?;
                inbox.dequeued += 1;
                Some(item)
            }) {
                inbox.counters.queue_depth.fetch_sub(1, Ordering::Relaxed);
                inbox.room.notify_all();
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
pub(super) struct ReceiverGuard(pub Mailbox, pub Arc<Counters>);
impl ReceiverGuard {
    pub fn new(mail: Mailbox) -> Self {
        let counters = mail
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .counters
            .clone();
        counters.alive.store(true, Ordering::Release);
        Self(mail, counters)
    }
}
impl Drop for ReceiverGuard {
    fn drop(&mut self) {
        self.1.alive.store(false, Ordering::Release);
        Inbox::close(&self.0);
        let mut inbox = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        self.1.queue_depth.store(0, Ordering::Relaxed);
        let tasks = (
            std::mem::take(&mut inbox.tasks),
            std::mem::take(&mut inbox.priority),
        );
        drop(inbox);
        drop(tasks);
    }
}

#[test]
fn closed_full_inbox_reports_worker_stop_to_waiting_loader() -> Result<()> {
    let mail = Mailbox::default();
    for _ in 0..DEPTH {
        assert!(Inbox::push(&mail, Message::Close(1), false)?.is_none());
    }
    let other = mail.clone();
    let loader = thread::spawn(move || Inbox::push(&other, Message::Close(2), true));
    // wait_timeout_while holds a clone of room while the mutex is released.
    let start = Instant::now();
    while Arc::strong_count(&mail.0.lock().unwrap().room) == 1 {
        ensure!(start.elapsed() < WAIT, "loader did not block");
        thread::yield_now();
    }
    Inbox::close(&mail);
    assert!(matches!(loader.join().unwrap(), Err(e) if e.to_string() == "storage worker stopped"));
    Ok(())
}

#[test]
fn blocked_push_times_out_without_consuming_an_admission_slot() -> Result<()> {
    let mail = Mailbox::default();
    for _ in 0..DEPTH {
        assert!(Inbox::push(&mail, Message::Close(1), false)?.is_none());
    }
    assert!(
        matches!(Inbox::push_for(&mail,Message::Close(2),true,Duration::from_millis(1)),Err(e) if e.to_string().contains("timeout"))
    );
    let (tx, _) = mpsc::sync_channel(1);
    assert!(
        Inbox::push(
            &mail,
            Message::Resolve(Principal::new("root", "test", "1")?, tx),
            false
        )?
        .is_none()
    );
    assert!(matches!(
        Inbox::next(&mail, Some(Instant::now())),
        Next::Task(Message::Resolve(..))
    ));
    Ok(())
}

#[test]
fn open_fences_prior_mount_changes_without_delaying_other_lookups() -> Result<()> {
    let mail = Mailbox::default();
    let push = |m| -> Result<()> {
        assert!(Inbox::push(&mail, m, false)?.is_none());
        Ok(())
    };
    push(Message::Job(1, Work::Unmount(ContentIdentity::default())))?;
    push(Message::Job(1, Work::Ghost(RecordId(7))))?;
    push(Message::Open {
        id: 2,
        scratch: false,
        name: "trial".into(),
        directory: 42,
        gameplay: None,
        results: mpsc::channel().0,
        output: Delivery::default(),
        ready: mpsc::sync_channel(1).0,
    })?;
    push(Message::Resolve(
        Principal::new("root", "test", "1")?,
        mpsc::sync_channel(1).0,
    ))?;
    assert!(matches!(
        Inbox::admission(&mail, false),
        Some(Message::Resolve(..))
    ));
    assert!(Inbox::admission(&mail, false).is_none());
    let next = || Inbox::next(&mail, Some(Instant::now()));
    assert!(matches!(
        next(),
        Next::Task(Message::Job(_, Work::Unmount(_)))
    ));
    assert!(matches!(next(), Next::Task(Message::Open { .. })));
    assert!(matches!(
        next(),
        Next::Task(Message::Job(_, Work::Ghost(_)))
    ));
    Ok(())
}
