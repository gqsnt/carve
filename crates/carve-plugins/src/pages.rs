//! Capture in 16 KiB pages. The refill thread only allocates empty
//! vectors and never holds any session state. Reuse the most recently
//! returned buffers first: a FIFO dirties its entire reserve on churn.
use std::sync::{Arc, Condvar, LazyLock, Mutex};

pub(super) const PAGE: usize = 16 * 1024;
// Main, section and input can all reach page boundaries together
// at maximum population. Refill in batches, outside the bank lock.
const FILL: usize = 3 * 500;
const LOW: usize = FILL - 32;
struct Bank {
    ready: Mutex<Vec<Vec<u8>>>,
    wake: Condvar,
}
impl Bank {
    fn refill(&self) {
        while let Ok(ready) = self.ready.lock() {
            let Ok(ready) = self.wake.wait_while(ready, |v| v.len() >= LOW) else {
                break;
            };
            let count = (FILL - ready.len()).min(32);
            drop(ready);
            let mut fresh = (0..count)
                .map(|_| Vec::with_capacity(PAGE))
                .collect::<Vec<_>>();
            let Ok(mut ready) = self.ready.lock() else {
                break;
            };
            let n = (FILL - ready.len()).min(count);
            ready.extend(fresh.drain(..n));
            drop(ready);
        }
    }

    fn take(&self) -> Option<Vec<u8>> {
        let mut ready = self.ready.lock().ok()?;
        let page = ready.pop();
        if ready.len() + 1 == LOW {
            self.wake.notify_one();
        }
        page
    }
    fn put(&self, mut page: Vec<u8>) {
        if page.capacity() == PAGE
            && let Ok(mut ready) = self.ready.lock()
            && ready.len() < FILL
        {
            page.clear();
            ready.push(page)
        }
    }
}

static BANK: LazyLock<Arc<Bank>> = LazyLock::new(|| {
    let mut pages = Vec::with_capacity(FILL);
    pages.extend((0..FILL).map(|_| Vec::with_capacity(PAGE)));
    let bank = Arc::new(Bank {
        ready: Mutex::new(pages),
        wake: Condvar::new(),
    });
    let worker = bank.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("carve-capture".into())
        .spawn(move || worker.refill())
    {
        eprintln!("Capture page supply unavailable {e}");
    }
    bank
});

pub(super) fn warmup() {
    LazyLock::force(&BANK);
}

// Only the initial tail (join) and its replacement at seal may allocate
// directly. Steady recording uses room(), which never goes to the heap.
pub(super) fn initial() -> Vec<u8> {
    BANK.take().unwrap_or_else(|| Vec::with_capacity(PAGE))
}
pub(super) fn release(bytes: &mut Vec<u8>) {
    BANK.put(std::mem::take(bytes));
}

/// A tail stays writable by the existing byte/bit packers. Completed
/// pages are immutable until the next reset.
pub(super) struct Pages {
    blocks: Vec<Vec<u8>>,
    used: usize,
}
impl Pages {
    pub(super) fn blocks(&self) -> &[Vec<u8>] {
        &self.blocks
    }
    pub(super) fn used(&self) -> usize {
        self.used
    }
    pub(super) fn new(max: usize, margin: usize) -> Self {
        warmup();
        Self {
            blocks: Vec::with_capacity(max / (PAGE - margin) + 2),
            used: 0,
        }
    }
    // A CGH page repeats its small header and keeps the last byte
    // writable, since a bit-packed frame may end in the middle of a byte.
    pub(super) fn room(&mut self, tail: &mut Vec<u8>, needed: usize, header: usize) -> bool {
        if tail.capacity() - tail.len() >= needed {
            return true;
        }
        if self.blocks.len() == self.blocks.capacity() {
            return false;
        }
        let Some(mut page) = BANK.take() else {
            return false;
        };
        if header > 0 {
            page.extend_from_slice(&tail[..header]);
            if let Some(byte) = tail.pop() {
                page.push(byte);
            }
        }
        let block = std::mem::replace(tail, page);
        self.used += block.len() - header;
        self.blocks.push(block);
        true
    }
    pub(super) fn clear(&mut self) {
        self.used = 0;
        while let Some(page) = self.blocks.pop() {
            BANK.put(page)
        }
    }
    pub(super) fn flatten(&mut self, tail: &mut Vec<u8>, header: usize) {
        if self.blocks.is_empty() {
            return;
        }
        let mut bytes = Vec::with_capacity(self.used + tail.len() + 4);
        bytes.extend_from_slice(&tail[..header]);
        for page in &self.blocks {
            bytes.extend_from_slice(&page[header..]);
        }
        bytes.extend_from_slice(&tail[header..]);
        self.clear();
        release(tail);
        *tail = bytes
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        self.clear();
    }
}
