//! Capture in 16 KiB pages. The refill thread only allocates empty
//! vectors and never holds any session state. Reuse the most recently
//! returned buffers first: a FIFO dirties its entire reserve on churn.
use std::sync::{Arc, Condvar, LazyLock, Mutex};

pub const PAGE: usize = 16 * 1024;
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
/// pages are immutable. CIN offsets are absolute even after rolling.
pub(super) struct Pages {
    pub blocks: Vec<Vec<u8>>,
    pub base: u64,
    pub used: usize,
    spare: Option<Vec<u8>>,
}
impl Pages {
    pub fn new(max: usize, margin: usize) -> Self {
        warmup();
        Self {
            blocks: Vec::with_capacity(max / (PAGE - margin) + 2),
            base: 0,
            used: 0,
            spare: None,
        }
    }
    pub fn end(&self, tail: &[u8]) -> u64 {
        self.base + (self.used + tail.len()) as u64
    }
    // A CGH page repeats its small header and keeps the last byte
    // writable, since a bit-packed frame may end in the middle of a byte.
    pub fn room(&mut self, tail: &mut Vec<u8>, needed: usize, header: usize) -> bool {
        if tail.capacity() - tail.len() >= needed {
            return true;
        }
        if self.blocks.len() == self.blocks.capacity() {
            return false;
        }
        let Some(mut page) = self.spare.take().or_else(|| BANK.take()) else {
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
    pub fn discard_before(&mut self, at: u64) {
        let mut n = 0;
        for page in &self.blocks {
            let end = self.base + page.len() as u64;
            if end > at {
                break;
            }
            self.base = end;
            self.used -= page.len();
            n += 1;
        }
        // Move at most the descriptor list of the retained evidence
        // window once per page rotation. Never copy command bytes.
        if n > 0 {
            for mut page in self.blocks.drain(..n) {
                if self.spare.is_none() {
                    page.clear();
                    self.spare = Some(page)
                } else {
                    BANK.put(page);
                }
            }
        }
    }
    pub fn clear(&mut self) {
        self.base = 0;
        self.used = 0;
        while let Some(page) = self.blocks.pop() {
            BANK.put(page)
        }
    }
    pub fn flatten(&mut self, tail: &mut Vec<u8>, header: usize) {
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
        if let Some(page) = self.spare.take() {
            BANK.put(page)
        }
    }
}
