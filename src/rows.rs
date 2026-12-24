//! The rows of a big text file. The file is never loaded: a thread notes where one row out of 64 starts,
//! and the rows are read again each time they are shown.
use crate::file::{Bytes, find, text_start};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

const STRIDE: usize = 64;

/// Given the data and where a row starts, says where the next one does.
type Next = Box<dyn Fn(&[u8], usize) -> usize + Send + Sync>;

pub struct Rows {
    pub data: Bytes,
    next: Next,
    /// Where the rows 0, 64, 128... start.
    index: RwLock<Vec<usize>>,
    count: AtomicUsize,
    done: AtomicBool,
}

impl Rows {
    pub fn open(data: Bytes, next: Next) -> Arc<Rows> {
        let rows = Arc::new(Rows { data, next, index: RwLock::default(), count: AtomicUsize::new(0), done: AtomicBool::new(false) });
        let reader = rows.clone();
        // A small file is ready before the first look
        if rows.data.len() < 1 << 20 {
            rows.read()
        } else {
            drop(std::thread::spawn(move || reader.read()))
        }
        rows
    }

    fn read(&self) {
        let (data, mut at) = (&self.data[..], text_start(&self.data));
        let (mut count, mut found, mut ready) = (0, vec![], STRIDE);
        while at < data.len() {
            if count % STRIDE == 0 {
                // Soon the first time, then not too often
                if count >= ready {
                    ready = (count * 2).min(count + (1 << 18));
                    self.index.write().unwrap().append(&mut found);
                    self.count.store(count, Ordering::Release);
                }
                found.push(at);
            }
            at = (self.next)(data, at);
            count += 1;
        }
        self.index.write().unwrap().append(&mut found);
        self.count.store(count, Ordering::Release);
        self.done.store(true, Ordering::Release);
    }

    /// Rows found so far, and if there may be more.
    pub fn count(&self) -> (usize, bool) {
        let done = self.done.load(Ordering::Acquire);
        (self.count.load(Ordering::Acquire), !done)
    }

    fn block(&self, i: usize) -> usize {
        self.index.read().unwrap().get(i).copied().unwrap_or(self.data.len())
    }

    pub fn row(&self, i: usize) -> &[u8] {
        let mut at = self.block(i / STRIDE);
        for _ in 0..i % STRIDE {
            at = (self.next)(&self.data, at);
        }
        let row = &self.data[at..(self.next)(&self.data, at)];
        let row = row.strip_suffix(b"\n").unwrap_or(row);
        row.strip_suffix(b"\r").unwrap_or(row)
    }

    /// First row that has this text from `from` on, or last one before `from`.
    pub fn find(&self, text: &str, from: usize, forward: bool) -> Option<usize> {
        let needle = text.as_bytes();
        // Rows of a block that have the text
        let hits = |block: usize| {
            let (mut at, end) = (self.block(block), self.block(block + 1));
            let mut rows = vec![];
            for i in 0..STRIDE {
                if at >= end || find(&self.data[..end], needle, at).is_none() {
                    break;
                }
                let next = (self.next)(&self.data, at);
                if find(&self.data[at..next], needle, 0).is_some() {
                    rows.push(block * STRIDE + i);
                }
                at = next;
            }
            rows
        };
        let count = self.count().0;
        if !forward {
            return (0..count.min(from).div_ceil(STRIDE)).rev().find_map(|block| hits(block).into_iter().rev().find(|&i| i < from));
        }
        let mut block = from / STRIDE;
        loop {
            if let Some(i) = hits(block).into_iter().find(|&i| i >= from && i < count) {
                return Some(i);
            }
            // Straight to the next place in the file, then back to the block it is in
            let place = find(&self.data, needle, self.block(block + 1))?;
            let next = self.index.read().unwrap().partition_point(|&start| start <= place) - 1;
            // Beyond what has been read so far, or across two rows
            if next <= block {
                return None;
            }
            block = next;
        }
    }
}
