//! Indexed binary min-heap of staleness deadlines keyed by `(deadline_ns, series)`.
//!
//! One entry per armed series. Deadlines move later on almost every sample; the
//! heap is updated lazily: an entry keeps its scheduled key while the series'
//! true deadline is later, and is re-keyed when it reaches the top (see
//! `Filter::fire_stale`). A deadline that moves earlier (a table swap that
//! shortens the interval) is applied eagerly with `decrease`. The invariant is
//! `scheduled key <= true deadline`, which makes popping in heap order produce
//! exactly ascending `(deadline_ns, series)` among the series that fire.

use alloc::vec;
use alloc::vec::Vec;

pub(crate) const NO_POS: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub deadline: i64,
    pub series: u64,
    pub idx: u32,
}

impl Entry {
    #[inline]
    fn lt(&self, o: &Entry) -> bool {
        (self.deadline, self.series) < (o.deadline, o.series)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TimerHeap {
    heap: Vec<Entry>,
    /// Position in `heap` per series index, or `NO_POS`.
    pos: Vec<u32>,
}

impl TimerHeap {
    pub fn with_capacity(n: usize) -> Self {
        TimerHeap {
            heap: Vec::with_capacity(n),
            pos: vec![NO_POS; n],
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    #[inline]
    pub fn peek(&self) -> Option<&Entry> {
        self.heap.first()
    }

    /// Scheduled deadline of series `idx`, if armed.
    #[inline]
    pub fn scheduled(&self, idx: u32) -> Option<i64> {
        let p = self.pos[idx as usize];
        if p == NO_POS {
            None
        } else {
            Some(self.heap[p as usize].deadline)
        }
    }

    #[inline]
    fn place(&mut self, i: usize, e: Entry) {
        self.pos[e.idx as usize] = i as u32;
        self.heap[i] = e;
    }

    fn sift_up(&mut self, mut i: usize) {
        let e = self.heap[i];
        while i > 0 {
            let parent = (i - 1) / 2;
            let p = self.heap[parent];
            if !e.lt(&p) {
                break;
            }
            self.place(i, p);
            i = parent;
        }
        self.place(i, e);
    }

    fn sift_down(&mut self, mut i: usize) {
        let n = self.heap.len();
        let e = self.heap[i];
        loop {
            let l = 2 * i + 1;
            if l >= n {
                break;
            }
            let r = l + 1;
            let c = if r < n && self.heap[r].lt(&self.heap[l]) {
                r
            } else {
                l
            };
            if !self.heap[c].lt(&e) {
                break;
            }
            let ce = self.heap[c];
            self.place(i, ce);
            i = c;
        }
        self.place(i, e);
    }

    /// Arm series `idx` (must not be armed). Never reallocates: capacity is the series cap.
    pub fn push(&mut self, idx: u32, series: u64, deadline: i64) {
        debug_assert_eq!(self.pos[idx as usize], NO_POS);
        let i = self.heap.len();
        self.heap.push(Entry {
            deadline,
            series,
            idx,
        });
        self.pos[idx as usize] = i as u32;
        self.sift_up(i);
    }

    /// Lower the scheduled deadline of an armed series.
    pub fn decrease(&mut self, idx: u32, deadline: i64) {
        let p = self.pos[idx as usize] as usize;
        self.heap[p].deadline = deadline;
        self.sift_up(p);
    }

    /// Re-key the top entry to a later deadline.
    pub fn rekey_top(&mut self, deadline: i64) {
        self.heap[0].deadline = deadline;
        self.sift_down(0);
    }

    /// Disarm series `idx` if armed.
    pub fn remove(&mut self, idx: u32) {
        let p = self.pos[idx as usize];
        if p == NO_POS {
            return;
        }
        self.pos[idx as usize] = NO_POS;
        let p = p as usize;
        let Some(last) = self.heap.pop() else { return };
        if p < self.heap.len() {
            self.place(p, last);
            self.sift_up(p);
            let q = self.pos[last.idx as usize] as usize;
            self.sift_down(q);
        }
    }

    /// Remove the top entry.
    pub fn pop(&mut self) -> Option<Entry> {
        let top = *self.heap.first()?;
        let last = self.heap.pop()?;
        self.pos[top.idx as usize] = NO_POS;
        if !self.heap.is_empty() {
            self.place(0, last);
            self.sift_down(0);
        }
        Some(top)
    }
}

#[cfg(kani)]
impl TimerHeap {
    /// Heap order and position-index consistency.
    pub fn kani_check(&self, n_series: usize) {
        assert!(self.kani_ok(n_series));
    }

    /// Heap order and position-index consistency, as a predicate (so the
    /// same condition can be assumed of a generated state and asserted after
    /// an operation).
    pub fn kani_ok(&self, n_series: usize) -> bool {
        let n = self.heap.len();
        if n > n_series || n_series > self.pos.len() {
            return false;
        }
        for k in 0..n {
            let e = self.heap[k];
            if e.idx as usize >= n_series || self.pos[e.idx as usize] as usize != k {
                return false;
            }
            if k > 0 && e.lt(&self.heap[(k - 1) / 2]) {
                return false;
            }
        }
        for i in 0..self.pos.len() {
            let p = self.pos[i];
            if p != NO_POS
                && (i >= n_series || p as usize >= n || self.heap[p as usize].idx as usize != i)
            {
                return false;
            }
        }
        true
    }

    /// Replace the heap by `entries` in this order (positions recorded, no
    /// sifting): lets a harness fix which series is on top, so heap
    /// positions are constants for CBMC. Heap order is the caller's to
    /// assume (`Core::kani_inv` checks it).
    pub fn kani_set(&mut self, entries: &[Entry]) {
        self.heap.clear();
        for (k, e) in entries.iter().enumerate() {
            self.heap.push(*e);
            self.pos[e.idx as usize] = k as u32;
        }
    }

    pub fn kani_entries(&self) -> &[Entry] {
        &self.heap
    }

    pub fn kani_pos(&self, i: usize) -> u32 {
        self.pos[i]
    }

    pub fn kani_pos_len(&self) -> usize {
        self.pos.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pops_in_key_order() {
        let mut h = TimerHeap::with_capacity(8);
        let keys = [(5, 3), (1, 9), (5, 1), (3, 3), (1, 2), (7, 0)];
        for (i, (d, s)) in keys.iter().enumerate() {
            h.push(i as u32, *s, *d);
        }
        h.decrease(5, 0); // (7,0) -> (0,0)
        let mut out = std::vec::Vec::new();
        while let Some(e) = h.pop() {
            out.push((e.deadline, e.series));
        }
        assert_eq!(
            out,
            std::vec![(0, 0), (1, 2), (1, 9), (3, 3), (5, 1), (5, 3)]
        );
    }
}
