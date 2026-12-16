//! Capture in 16 KiB pages. No allocator call on a steady write. The
//! producer only allocates empty vectors and never holds any session state.
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, mpsc};

pub const PAGE: usize = 16 * 1024;
// Enough for two simultaneous page boundaries per runner at maximum
// population. Shared across all maps. The producer parks on a full bank.
const BANK: usize = 1024;

static READY: LazyLock<Mutex<mpsc::Receiver<Vec<u8>>>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel(BANK);
    for _ in 0..64 {
        let _ = tx.try_send(Vec::with_capacity(PAGE));
    }
    if let Err(e) = std::thread::Builder::new()
        .name("carve-capture".into())
        .spawn(move || while tx.send(Vec::with_capacity(PAGE)).is_ok() {})
    {
        eprintln!("Capture page supply unavailable {e}");
    }
    Mutex::new(rx)
});

/// A tail stays writable by the existing byte/bit packers. Completed
/// pages are immutable. CIN offsets are absolute even after rolling.
pub(super) struct Pages {
    pub blocks: VecDeque<Vec<u8>>,
    pub base: u64,
    pub used: usize,
    spare: Option<Vec<u8>>,
}
impl Pages {
    pub fn new(max: usize, margin: usize) -> Self {
        LazyLock::force(&READY);
        Self {
            blocks: VecDeque::with_capacity(max / (PAGE - margin) + 2),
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
        let Some(mut page) = self
            .spare
            .take()
            .or_else(|| READY.lock().ok()?.try_recv().ok())
        else {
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
        self.blocks.push_back(block);
        true
    }
    pub fn discard_before(&mut self, at: u64) {
        while self
            .blocks
            .front()
            .is_some_and(|b| self.base + b.len() as u64 <= at)
        {
            if let Some(mut page) = self.blocks.pop_front() {
                self.base += page.len() as u64;
                self.used -= page.len();
                if self.spare.is_none() {
                    page.clear();
                    self.spare = Some(page)
                }
            }
        }
    }
    pub fn clear(&mut self) {
        self.base = 0;
        self.used = 0;
        self.blocks.clear()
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
        *tail = bytes
    }
}
