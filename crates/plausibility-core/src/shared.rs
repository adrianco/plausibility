//! Threshold-table publication for multi-threaded hosts (ADR 8).
//!
//! `SharedTable` holds the current table as a raw `Arc` pointer in an
//! `AtomicPtr`. Readers keep their own `Arc` clone (the `Filter` does), so a
//! table cannot be freed while a reader uses it, and its address cannot be
//! reused while cached, which makes the pointer comparison in
//! [`SharedTable::is_current`] ABA-free. That comparison is the only atomic
//! operation a filter does per batch (one acquire load).
//!
//! Reclamation of the slot's own reference uses a reader-quiescence counter:
//! a reader taking a new reference brackets "load pointer, increment strong
//! count" with `active += 1 / -= 1`; a publisher swaps the pointer and then
//! polls `active` until it is 0 before dropping the old slot reference.
//! Readers never wait; publishers wait only for readers inside the bracket.
//!
//! Correctness does not rely on `SeqCst` (which loom models as `AcqRel`): the
//! publisher polls with an RMW (`fetch_add(0, AcqRel)`), so every access to
//! `active` is an RMW and they are totally ordered. If the publisher's poll
//! precedes a reader's increment, the reader acquires the publisher's swap and
//! loads the new pointer. Otherwise the poll can read 0 only after that
//! reader's decrement (release sequence), so the reader's strong-count
//! increment happens before the publisher's drop.

use core::marker::PhantomData;
use core::ptr;

use crate::sync::{Arc, AtomicPtr, AtomicUsize, Ordering, spin};

/// Atomically swappable `Arc<T>` with safe reclamation and no external crates.
pub struct Shared<T> {
    ptr: AtomicPtr<T>,
    active: AtomicUsize,
    _owns: PhantomData<Arc<T>>,
}

/// The threshold table slot shared between a publisher and filters on other threads.
pub type SharedTable = Shared<crate::config::ThresholdTable>;

// SAFETY: `Shared<T>` hands out `Arc<T>` clones across threads, exactly like
// `Arc<T>` itself, which is Send + Sync iff T: Send + Sync.
unsafe impl<T: Send + Sync> Send for Shared<T> {}
// SAFETY: as above.
unsafe impl<T: Send + Sync> Sync for Shared<T> {}

impl<T> Shared<T> {
    pub fn new(value: Arc<T>) -> Self {
        Shared {
            ptr: AtomicPtr::new(Arc::into_raw(value) as *mut T),
            active: AtomicUsize::new(0),
            _owns: PhantomData,
        }
    }

    /// Take a reference to the current value.
    pub fn load(&self) -> Arc<T> {
        self.active.fetch_add(1, Ordering::AcqRel);
        let p = self.ptr.load(Ordering::Acquire);
        // SAFETY: `p` came from `Arc::into_raw` and the slot's reference to it
        // is not dropped while `active > 0` (see `publish`), so the allocation
        // is live and its strong count is at least 1.
        unsafe { Arc::increment_strong_count(p as *const T) };
        self.active.fetch_sub(1, Ordering::Release);
        // SAFETY: we own the strong count incremented above.
        unsafe { Arc::from_raw(p as *const T) }
    }

    /// True if `cached` is the current value (one acquire load).
    #[inline]
    pub fn is_current(&self, cached: &Arc<T>) -> bool {
        ptr::eq(
            self.ptr.load(Ordering::Acquire) as *const T,
            Arc::as_ptr(cached),
        )
    }

    /// Replace the current value. Waits for readers inside `load`'s bracket,
    /// then drops the slot's reference to the old value (readers that cloned
    /// it keep it alive).
    pub fn publish(&self, value: Arc<T>) {
        let new = Arc::into_raw(value) as *mut T;
        let old = self.ptr.swap(new, Ordering::AcqRel);
        while self.active.fetch_add(0, Ordering::AcqRel) != 0 {
            spin();
        }
        // SAFETY: `old` came from `Arc::into_raw` and was owned by the slot;
        // after the swap no new reader can load it, and every reader that did
        // has finished incrementing its own count (active == 0).
        unsafe { drop(Arc::from_raw(old as *const T)) };
    }
}

impl<T> Drop for Shared<T> {
    fn drop(&mut self) {
        let p = self.ptr.load(Ordering::Acquire);
        // SAFETY: the slot owns one strong count of the current pointer and
        // `&mut self` excludes concurrent readers.
        unsafe { drop(Arc::from_raw(p as *const T)) };
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn load_publish_drop() {
        let a = Arc::new(1u32);
        let s = Shared::new(a.clone());
        let r = s.load();
        assert!(s.is_current(&r));
        assert_eq!(Arc::strong_count(&a), 3);
        s.publish(Arc::new(2));
        assert!(!s.is_current(&r));
        assert_eq!(Arc::strong_count(&a), 2);
        assert_eq!(*s.load(), 2);
        drop(s);
        assert_eq!(Arc::strong_count(&a), 2);
    }

    #[test]
    fn threads() {
        let s = std::sync::Arc::new(Shared::new(Arc::new(0u64)));
        let mut hs = std::vec::Vec::new();
        for _ in 0..4 {
            let s = s.clone();
            hs.push(std::thread::spawn(move || {
                let mut last = 0;
                for _ in 0..20_000 {
                    let v = *s.load();
                    assert!(v >= last);
                    last = v;
                }
            }));
        }
        for i in 1..2_000u64 {
            s.publish(Arc::new(i));
        }
        for h in hs {
            h.join().unwrap();
        }
    }
}
