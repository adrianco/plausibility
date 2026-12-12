//! loom model checks of the threshold-table swap (ADR 9). Run with
//! `RUSTFLAGS="--cfg loom" cargo test -p plausibility-core --test loom --release`.
#![cfg(loom)]

use std::sync::atomic::{AtomicUsize, Ordering};

use loom::thread;
use plausibility_core::*;

/// Value that records drops and poisons itself, so a read after free is caught.
struct Tracked {
    v: u64,
    live: AtomicUsize,
}

static DROPS: AtomicUsize = AtomicUsize::new(0);

impl Tracked {
    fn new(v: u64) -> Arc<Tracked> {
        Arc::new(Tracked {
            v,
            live: AtomicUsize::new(0xA11CE),
        })
    }
    fn read(&self) -> u64 {
        assert_eq!(
            self.live.load(Ordering::SeqCst),
            0xA11CE,
            "read of a dropped table"
        );
        self.v
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.live.store(0xDEAD, Ordering::SeqCst);
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn reader_never_sees_freed_or_torn_value() {
    loom::model(|| {
        let s = Arc::new(Shared::new(Tracked::new(1)));
        let r = {
            let s = s.clone();
            thread::spawn(move || {
                let a = s.load();
                let x = a.read();
                assert!(x == 1 || x == 2);
                let b = s.load();
                let y = b.read();
                assert!(y >= x, "monotonic");
                // Cached reference stays valid after any publish.
                assert_eq!(a.read(), x);
                s.is_current(&b)
            })
        };
        s.publish(Tracked::new(2));
        let _ = r.join().unwrap();
        assert_eq!(s.load().read(), 2);
    });
}

#[test]
fn two_publishers_one_reader() {
    // The publishers' spin-waits make the unbounded state space explode under
    // two concurrent publishers; bound preemptions (loom recommends 2 to 3; 3
    // exceeds the branch budget in a schedule where both publishers spin).
    // The single-publisher test above is unbounded.
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(2);
    builder.check(|| {
        let s = Arc::new(Shared::new(Tracked::new(0)));
        let p = {
            let s = s.clone();
            thread::spawn(move || s.publish(Tracked::new(10)))
        };
        let r = {
            let s = s.clone();
            thread::spawn(move || {
                let x = s.load().read();
                assert!(x == 0 || x == 10 || x == 20);
            })
        };
        s.publish(Tracked::new(20));
        p.join().unwrap();
        r.join().unwrap();
        let x = s.load().read();
        assert!(x == 10 || x == 20);
    });
}

#[test]
fn filter_sync_across_threads() {
    loom::model(|| {
        let t1 = Arc::new(ThresholdTable::builder(1).max_series(2).build().unwrap());
        let shared = Arc::new(SharedTable::new(t1.clone()));
        let w = {
            let shared = shared.clone();
            thread::spawn(move || {
                shared.publish(Arc::new(
                    ThresholdTable::builder(2).max_series(2).build().unwrap(),
                ));
            })
        };
        let mut f = Filter::new(t1);
        let mut out = Vec::new();
        f.sync(&shared);
        f.observe(&Sample::new(1, 0, 0, 0, 1.0), &mut out);
        w.join().unwrap();
        f.sync(&shared);
        f.observe(&Sample::new(1, 1, 1, 0, 1.0), &mut out);
        let v0 = out[0].verdict().threshold_version;
        assert!(v0 == 1 || v0 == 2);
        assert_eq!(out[1].verdict().threshold_version, 2);
    });
}
