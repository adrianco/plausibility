//! The filter: per-sample procedure (hot-path.md section 5), checks (6),
//! spike ladder (7) and verdicts (8).

use alloc::vec;
use alloc::vec::Vec;

use crate::config::{Kind, SeriesConfig, SeriesEntry, ThresholdTable, mix};
use crate::record::{Disposition, MissingRecord, Record, RunRecord, Sink, SummaryRecord, Trace};
use crate::shared::SharedTable;
use crate::sketch::Sketch;
use crate::sync::Arc;
use crate::timer::TimerHeap;
use crate::types::{Action, FORMAT_VERSION, Rung, Sample, Verdict, confidence, flags};

/// EWMA smoothing shift (section 3).
const SHIFT: u32 = 3;

/// `e + floor((x - e) / 2^s)` with saturating subtraction (section 1).
#[inline]
fn ewma(e: i64, x: i64) -> i64 {
    // `>>` on i64 is an arithmetic shift, i.e. floor division by 2^s.
    e.saturating_add(x.saturating_sub(e) >> SHIFT)
}

/// `t` floored to a multiple of `w` (`w > 0`), saturating.
#[inline]
fn floor_to(t: i64, w: i64) -> i64 {
    t.div_euclid(w).saturating_mul(w)
}

#[inline]
fn sat_mul(a: i64, f: u32) -> i64 {
    a.saturating_mul(f as i64)
}

/// `clamp(lag / 1_000_000, 0, u32::MAX)` with floor division.
#[inline]
fn lag_ms(lag: i64) -> u32 {
    if lag <= 0 {
        0
    } else {
        let ms = lag / 1_000_000; // lag > 0: truncation == floor
        if ms > u32::MAX as i64 {
            u32::MAX
        } else {
            ms as u32
        }
    }
}

/// Rung target for window count `c` (section 7.2).
#[inline]
fn target(c: u32, budget: u32) -> Rung {
    if c <= budget {
        Rung::Pass
    } else if c <= budget.saturating_mul(4) {
        Rung::Dedup
    } else if c <= budget.saturating_mul(16) {
        Rung::Summarise
    } else {
        Rung::Sample
    }
}

#[inline]
fn abs(v: f64) -> f64 {
    f64::from_bits(v.to_bits() & !(1u64 << 63))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
enum Pending {
    None,
    Run,
    Summary,
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
struct RunAcc {
    value: f64,
    count: u64,
    first_ns: i64,
    last_ns: i64,
    flags: u16,
    lag_ms: u32,
    /// Rung at which the run was created (section 4, Rung).
    rung: Rung,
}

#[derive(Clone, Copy, Debug)]
struct SummaryAcc {
    count: u64,
    sum: f64,
    min: f64,
    max: f64,
    last: f64,
    first_ns: i64,
    last_ns: i64,
    flags: u16,
    lag_ms: u32,
    rung: Rung,
    sketch: Sketch,
}

/// Per-series state (section 3) plus pending-record bookkeeping.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
struct Series {
    id: u64,
    count: u64,
    last_event_ns: i64,
    last_arrival_ns: i64,
    last_seq: u64,
    /// Last counter epoch (revision 6, 6.1a).
    last_start_ns: i64,
    last_value: f64,
    interval_ewma_ns: i64,
    lag_ewma_ns: i64,
    deadline_ns: i64,
    window_start_ns: i64,
    window_count: u32,
    prev_window_count: u32,
    sample_counter: u32,
    held_suppressed: u32,
    has_value: bool,
    missing_reported: bool,
    rung: Rung,
    pending: Pending,
    /// Index into the summary pool when `pending == Summary`.
    summary: u32,
    run: RunAcc,
    held_flags: u16,
    held_value: f64,
    held_first_ns: i64,
    held_last_ns: i64,
    held_lag_ms: u32,
    /// False once retired; the slot is on the free list.
    live: bool,
}

/// Filter counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub now_ns: i64,
    pub series_count: usize,
    /// Samples passed unchecked because the series table was full.
    pub overflow_series: u64,
    pub global_window_start_ns: i64,
    pub global_window_count: u32,
    /// Series currently armed in the staleness timer.
    pub armed_timers: usize,
    /// Published tables rejected because their version did not increase (section 2.3).
    pub rejected_tables: u64,
}

/// Why [`Filter::publish`] rejected a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishError {
    /// `threshold_version` not greater than the current one.
    StaleVersion { current: u16, offered: u16 },
}

/// Single-threaded hot-path filter. Holds its own `Arc` of the threshold table
/// in force; [`Filter::publish`] or [`Filter::sync`] swaps it.
pub struct Filter {
    table: Arc<ThresholdTable>,
    /// Last table seen in a `SharedTable` (accepted or rejected), so a rejected
    /// table is not re-offered on every `sync`.
    seen: Arc<ThresholdTable>,
    rejected_tables: u64,
    core: Core,
}

struct Core {
    now: i64,
    capacity: usize,
    /// Open-addressing index: `[series id, state index + 1]`, 0 = empty.
    index: Vec<[u64; 2]>,
    mask: usize,
    series: Vec<Series>,
    /// Retired state slots available for reuse.
    free_slots: Vec<u32>,
    /// Live series (`series_count`).
    live: usize,
    summaries: Vec<SummaryAcc>,
    free_summaries: Vec<u32>,
    timers: TimerHeap,
    overflow_series: u64,
    gw_started: bool,
    gw_start: i64,
    gw_count: u32,
    scratch: Vec<u32>,
}

impl Filter {
    /// New filter with capacity for `table.max_series()` series. Tables are
    /// validated when built ([`crate::TableBuilder::build`]), so an invalid
    /// initial table is a construction error there.
    pub fn new(table: Arc<ThresholdTable>) -> Self {
        let cap = table.max_series();
        Self::with_capacity(table, cap)
    }

    /// New filter with capacity for `capacity` series. The effective cap is
    /// `min(capacity, table.max_series())` of the table in force.
    pub fn with_capacity(table: Arc<ThresholdTable>, capacity: usize) -> Self {
        let capacity = capacity.clamp(1, u32::MAX as usize - 1);
        let slots = (capacity * 2).next_power_of_two();
        Filter {
            seen: table.clone(),
            table,
            rejected_tables: 0,
            core: Core {
                now: i64::MIN,
                capacity,
                index: vec![[0u64; 2]; slots],
                mask: slots - 1,
                series: Vec::with_capacity(capacity),
                free_slots: Vec::with_capacity(capacity),
                live: 0,
                summaries: Vec::with_capacity(capacity),
                free_summaries: Vec::with_capacity(capacity),
                timers: TimerHeap::with_capacity(capacity),
                overflow_series: 0,
                gw_started: false,
                gw_start: 0,
                gw_count: 0,
                scratch: Vec::with_capacity(capacity),
            },
        }
    }

    /// Threshold table in force.
    #[inline]
    pub fn table(&self) -> &Arc<ThresholdTable> {
        &self.table
    }

    /// Swap the threshold table (section 2.3). A table whose version is not
    /// greater than the current one is rejected, the current table stays in
    /// force and `rejected_tables` increments. (Invalid tables cannot be
    /// built, so validity is already guaranteed.) State is kept.
    pub fn publish(&mut self, table: Arc<ThresholdTable>) -> Result<(), PublishError> {
        let current = self.table.version();
        if table.version() <= current {
            self.rejected_tables = self.rejected_tables.saturating_add(1);
            return Err(PublishError::StaleVersion {
                current,
                offered: table.version(),
            });
        }
        self.table = table;
        Ok(())
    }

    /// Adopt the shared table if it changed (one acquire load when unchanged).
    /// Returns true if a new table was accepted.
    #[inline]
    pub fn sync(&mut self, shared: &SharedTable) -> bool {
        if shared.is_current(&self.seen) {
            return false;
        }
        self.seen = shared.load();
        self.publish(self.seen.clone()).is_ok()
    }

    pub fn stats(&self) -> Stats {
        Stats {
            now_ns: self.core.now,
            series_count: self.core.live,
            overflow_series: self.core.overflow_series,
            global_window_start_ns: self.core.gw_start,
            global_window_count: self.core.gw_count,
            armed_timers: self.core.timers.len(),
            rejected_tables: self.rejected_tables,
        }
    }

    /// Series capacity fixed at construction.
    pub fn capacity(&self) -> usize {
        self.core.capacity
    }

    /// Process one sample (section 5). A sample of a series the table maps to
    /// a template cluster is processed, and its records keyed, as the
    /// cluster's representative (section 2.2b, revision 7).
    #[inline]
    pub fn observe<S: Sink + ?Sized>(&mut self, s: &Sample, out: &mut S) {
        self.core.observe(&self.table, s, out)
    }

    /// Advance time without a sample and fire staleness (section 2.2).
    pub fn tick<S: Sink + ?Sized>(&mut self, now_ns: i64, out: &mut S) {
        let c = &mut self.core;
        c.now = c.now.max(now_ns);
        c.fire_stale(&self.table, out);
    }

    /// Retire a series (section 2.2a): emit its pending record and held run,
    /// then free its state, index slot and staleness entry. Emits no
    /// `Missing`; unknown ids are ignored. Allocation-free.
    pub fn retire<S: Sink + ?Sized>(&mut self, series: u64, out: &mut S) {
        self.core.retire(&self.table, series, out)
    }

    /// Flush all pending runs and summaries and held runs, in ascending
    /// series order (section 7.5).
    pub fn flush<S: Sink + ?Sized>(&mut self, out: &mut S) {
        self.core.flush(&self.table, out)
    }
}

/// Verdict with cold-path bits applied at emission (section 8).
#[inline]
#[allow(clippy::too_many_arguments)]
fn verdict(
    t: &ThresholdTable,
    e: &SeriesEntry,
    now: i64,
    f: u16,
    action: Action,
    suppressed: u32,
    lag: u32,
    rung: Rung,
) -> Verdict {
    let f = f | t.cold_bits(e, now);
    Verdict {
        confidence: confidence(f),
        action,
        flags: f,
        suppressed,
        lag_ms: lag,
        format_version: FORMAT_VERSION,
        rung,
        threshold_version: t.version(),
    }
}

#[inline]
fn suppressed_of(count: u64) -> u32 {
    let s = count.saturating_sub(1);
    if s > u32::MAX as u64 {
        u32::MAX
    } else {
        s as u32
    }
}

impl Core {
    /// Index of the series, creating it if absent; None if the table is full.
    #[inline]
    fn find_or_create(
        &mut self,
        id: u64,
        arrival: i64,
        cfg: &SeriesConfig,
        max_series: usize,
    ) -> Option<usize> {
        let mut h = mix(id) as usize & self.mask;
        // At most half the slots are used, so an empty slot ends every probe.
        for _ in 0..self.index.len() {
            let [k, v] = self.index[h];
            if v == 0 {
                break;
            }
            if k == id {
                return Some((v - 1) as usize);
            }
            h = (h + 1) & self.mask;
        }
        if self.index[h][1] != 0 {
            return None; // unreachable: the index is never more than half full
        }
        if self.live >= self.capacity.min(max_series) {
            return None;
        }
        let st = Series {
            id,
            count: 0,
            last_event_ns: i64::MIN,
            last_arrival_ns: arrival,
            last_seq: 0,
            last_start_ns: 0,
            last_value: f64::NAN,
            interval_ewma_ns: cfg.expected_interval_ns,
            lag_ewma_ns: 0,
            deadline_ns: arrival
                .saturating_add(sat_mul(cfg.expected_interval_ns, cfg.stale_factor)),
            window_start_ns: floor_to(arrival, cfg.window_ns),
            window_count: 0,
            prev_window_count: 0,
            sample_counter: 0,
            held_suppressed: 0,
            has_value: false,
            missing_reported: false,
            rung: Rung::Pass,
            pending: Pending::None,
            summary: 0,
            run: RunAcc {
                value: 0.0,
                count: 0,
                first_ns: 0,
                last_ns: 0,
                flags: 0,
                lag_ms: 0,
                rung: Rung::Pass,
            },
            held_flags: 0,
            held_value: f64::NAN,
            held_first_ns: 0,
            held_last_ns: 0,
            held_lag_ms: 0,
            live: true,
        };
        let n = match self.free_slots.pop() {
            Some(k) => {
                self.series[k as usize] = st;
                k as usize
            }
            None => {
                // live < capacity and no free slot, so len < capacity: no reallocation.
                self.series.push(st);
                self.series.len() - 1
            }
        };
        self.live += 1;
        self.index[h] = [id, n as u64 + 1];
        Some(n)
    }

    /// Remove `id` from the index by backward-shift deletion (linear probing),
    /// so probe chains stay intact without tombstones.
    fn index_remove(&mut self, id: u64) -> Option<usize> {
        let mask = self.mask;
        let mut h = mix(id) as usize & mask;
        let mut found = None;
        for _ in 0..self.index.len() {
            let [k, v] = self.index[h];
            if v == 0 {
                break;
            }
            if k == id {
                found = Some((v - 1) as usize);
                break;
            }
            h = (h + 1) & mask;
        }
        let idx = found?;
        let mut i = h;
        self.index[i] = [0, 0];
        let mut j = i;
        for _ in 0..self.index.len() {
            j = (j + 1) & mask;
            let [k, v] = self.index[j];
            if v == 0 {
                break;
            }
            let ideal = mix(k) as usize & mask;
            // The entry at j may stay iff its ideal slot lies cyclically in (i, j].
            let stays = if i <= j {
                i < ideal && ideal <= j
            } else {
                i < ideal || ideal <= j
            };
            if !stays {
                self.index[i] = [k, v];
                self.index[j] = [0, 0];
                i = j;
            }
        }
        Some(idx)
    }

    /// Set the rung; entering the sample rung resets `sample_counter` (7.2).
    #[inline]
    fn set_rung(&mut self, i: usize, r: Rung) {
        let sr = &mut self.series[i];
        if r == Rung::Sample && sr.rung != Rung::Sample {
            sr.sample_counter = 0;
        }
        sr.rung = r;
    }

    fn observe<S: Sink + ?Sized>(&mut self, t: &ThresholdTable, s: &Sample, out: &mut S) {
        // Step 1: advance time, fire staleness.
        self.now = self.now.max(s.arrival_ns);
        let now = self.now;
        self.fire_stale(t, out);
        // Step 1a (revision 7, section 2.2b): the sample is processed as its
        // effective series, the representative of its template cluster. State
        // its own id still holds (from before it joined the cluster, or from
        // when it was the representative) is retired first, exactly as `retire`.
        let keyed;
        let s = {
            let e = t.rep(s.series);
            if e != s.series {
                self.retire(t, s.series, out);
                keyed = Sample { series: e, ..*s };
                &keyed
            } else {
                s
            }
        };
        // A decreasing arrival time is treated as equal to the previous one.
        let arrival = now;
        let lag = arrival.saturating_sub(s.event_ns);

        // Step 2: look up or create.
        // Cold-path flags are per series; configuration resolves series > class > default.
        let entry = t.lookup(s.series);
        let cfg = t.resolve(s.series, s.class);
        let i = match self.find_or_create(s.series, arrival, cfg, t.max_series()) {
            Some(i) => i,
            None => {
                self.overflow_series = self.overflow_series.saturating_add(1);
                let f = flags::UNCHECKED;
                out.trace(&Trace {
                    series: s.series,
                    value: s.value,
                    flags: f,
                    disposition: Disposition::Emitted,
                });
                let v = Verdict {
                    confidence: confidence(f),
                    action: Action::Pass,
                    flags: f,
                    suppressed: 0,
                    lag_ms: lag_ms(lag),
                    format_version: FORMAT_VERSION,
                    rung: Rung::Pass,
                    threshold_version: t.version(),
                };
                out.emit(&Record::Sample {
                    sample: *s,
                    verdict: v,
                });
                return;
            }
        };
        let wc = self.window_step(i, t, entry, cfg, arrival, out);
        let (f, lms) = self.check_update(i, t, s, cfg, arrival, lag, wc);
        self.ladder(i, t, entry, cfg, s, f, lms, arrival, now, out);
    }

    /// Sections 7.1 and 7.2 for series `i`: window roll (flushing the pending
    /// record and, on leaving the sample rung, the held run), global window,
    /// window count and escalation. Returns the series' window count.
    /// (Split from `observe` so that Kani can verify each phase separately.)
    #[inline(always)]
    fn window_step<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        t: &ThresholdTable,
        entry: &SeriesEntry,
        cfg: &SeriesConfig,
        arrival: i64,
        out: &mut S,
    ) -> u32 {
        // Section 7.1: window roll, before checks.
        let w = cfg.window_ns;
        let ws = self.series[i].window_start_ns;
        if arrival >= ws.saturating_add(w) {
            let new_start = floor_to(arrival, w);
            {
                let sr = &mut self.series[i];
                sr.prev_window_count = if new_start == ws.saturating_add(w) {
                    sr.window_count
                } else {
                    0
                };
                sr.window_count = 0;
                sr.window_start_ns = new_start;
            }
            self.flush_pending(i, t, entry, out);
            let old = self.series[i].rung;
            let r = target(self.series[i].prev_window_count, cfg.budget).max(old.down());
            self.set_rung(i, r);
            if old == Rung::Sample && r != Rung::Sample {
                self.flush_held(i, t, entry, out);
            }
        }
        let gw = t.default_entry().config.window_ns;
        if !self.gw_started {
            self.gw_started = true;
            self.gw_start = floor_to(arrival, gw);
            self.gw_count = 0;
        } else if arrival >= self.gw_start.saturating_add(gw) {
            self.gw_count = 0;
            self.gw_start = floor_to(arrival, gw);
        }
        self.gw_count = self.gw_count.saturating_add(1);
        let wc = {
            let sr = &mut self.series[i];
            sr.window_count = sr.window_count.saturating_add(1);
            sr.window_count
        };
        // Section 7.2: escalation within a window.
        let tg = target(wc, cfg.budget);
        if tg > self.series[i].rung {
            self.flush_pending(i, t, entry, out);
            self.set_rung(i, tg);
        }
        wc
    }

    /// Steps 3 and 4 for series `i`: flags against the state before the
    /// sample, state update, staleness timer. Returns the hot-path flags and
    /// the lag in milliseconds.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn check_update(
        &mut self,
        i: usize,
        t: &ThresholdTable,
        s: &Sample,
        cfg: &SeriesConfig,
        arrival: i64,
        lag: i64,
        wc: u32,
    ) -> (u16, u32) {
        // Step 3: flags against the state before this sample.
        let sr = &mut self.series[i];
        let v = s.value;
        let missing_before = sr.missing_reported;
        let count_before = sr.count; // 6.5a: `count` in checks is the pre-sample count
        let warm = count_before >= cfg.warmup as u64;
        let future = s.event_ns > arrival.saturating_add(cfg.future_tolerance_ns);
        let mut f: u16 = 0;
        if missing_before {
            f |= flags::MISSING;
        }
        // 6.4 out of order (first: 6.2 depends on it)
        // 6.1a counter epochs
        let epoch_change =
            s.start_ns != 0 && sr.last_start_ns != 0 && s.start_ns > sr.last_start_ns;
        let old_epoch = s.start_ns != 0 && sr.last_start_ns != 0 && s.start_ns < sr.last_start_ns;
        let ooo = (s.seq != 0 && sr.last_seq != 0 && s.seq <= sr.last_seq && !epoch_change)
            || old_epoch
            || s.event_ns < sr.last_event_ns
            || (s.event_ns == sr.last_event_ns
                && sr.has_value
                && v.to_bits() == sr.last_value.to_bits());
        if ooo {
            f |= flags::OUT_OF_ORDER;
        }
        // 6.2 overflowed
        if v > cfg.max
            || (v == f64::INFINITY && cfg.max.is_finite())
            || (v == f64::NEG_INFINITY && cfg.min.is_finite())
            || (cfg.kind == Kind::Counter
                && ((sr.has_value && v < sr.last_value && !ooo && !epoch_change) || v < 0.0))
        {
            f |= flags::OVERFLOW;
        }
        // 6.3 corrupted
        if v.is_nan()
            || (v < cfg.min && cfg.kind != Kind::Counter && !v.is_infinite())
            || (cfg.kind == Kind::Gauge
                && sr.has_value
                && sr.last_value.is_finite()
                && v.is_finite()
                && abs(v - sr.last_value) > cfg.max_step)
            || future
        {
            f |= flags::CORRUPT;
        }
        // 6.5 too rapid
        if wc > cfg.budget || self.gw_count > t.global_budget() {
            f |= flags::TOO_RAPID;
        }
        // 6.7 delayed
        if warm
            && lag
                > cfg
                    .lag_floor_ns
                    .max(sat_mul(sr.lag_ewma_ns, cfg.lag_factor))
        {
            f |= flags::DELAYED;
        }

        // Step 4: state update (6.8).
        let dt = arrival.saturating_sub(sr.last_arrival_ns);
        if count_before > 0 && !missing_before {
            sr.interval_ewma_ns = ewma(sr.interval_ewma_ns, dt);
        }
        if f & flags::DELAYED == 0 {
            sr.lag_ewma_ns = ewma(sr.lag_ewma_ns, lag.max(0));
        }
        if !ooo {
            if !future {
                sr.last_event_ns = s.event_ns;
            }
            if s.seq != 0 || epoch_change {
                sr.last_seq = s.seq;
            }
            if s.start_ns != 0 {
                sr.last_start_ns = s.start_ns;
            }
            if !v.is_nan() {
                sr.last_value = v;
                sr.has_value = true;
            }
        }
        sr.last_arrival_ns = arrival;
        sr.count = count_before.saturating_add(1);
        let deadline = arrival.saturating_add(sat_mul(cfg.expected_interval_ns, cfg.stale_factor));
        sr.deadline_ns = deadline;
        sr.missing_reported = false;
        // 6.6 infrequent, with the updated EWMA and the pre-sample count (6.5a).
        if warm && sr.interval_ewma_ns > sat_mul(cfg.expected_interval_ns, cfg.infrequent_factor) {
            f |= flags::INFREQUENT;
        }
        let lms = lag_ms(lag);
        let id = sr.id;

        // Staleness timer: arm, or move earlier; later deadlines are applied lazily.
        match self.timers.scheduled(i as u32) {
            None => self.timers.push(i as u32, id, deadline),
            Some(d) if deadline < d => self.timers.decrease(i as u32, deadline),
            Some(_) => {}
        }
        (f, lms)
    }

    /// Step 5 for series `i`: the spike ladder (7.3) at the series' rung.
    /// Cold bits are applied at emission (`verdict`).
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn ladder<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        t: &ThresholdTable,
        entry: &SeriesEntry,
        cfg: &SeriesConfig,
        s: &Sample,
        f: u16,
        lms: u32,
        arrival: i64,
        now: i64,
        out: &mut S,
    ) {
        let v = s.value;
        let rung = self.series[i].rung;
        let id = self.series[i].id;
        match rung {
            Rung::Pass => {
                out.trace(&Trace {
                    series: id,
                    value: v,
                    flags: f,
                    disposition: Disposition::Emitted,
                });
                let sr = &mut self.series[i];
                let held = sr.held_suppressed; // zero except at the sample rung
                let hf = sr.held_flags;
                sr.held_suppressed = 0;
                sr.held_flags = 0;
                let vf = f | hf | t.cold_bits(entry, now);
                let action = if vf & flags::HAZARDS != 0 {
                    Action::Annotate
                } else {
                    Action::Pass
                };
                let vd = verdict(t, entry, now, vf, action, held, lms, rung);
                out.emit(&Record::Sample {
                    sample: *s,
                    verdict: vd,
                });
            }
            Rung::Dedup => {
                let sr = &mut self.series[i];
                // Size limit (7.3): a run at u32::MAX samples is flushed before this one.
                if sr.pending == Pending::Run
                    && sr.run.value.to_bits() == v.to_bits()
                    && sr.run.count < u32::MAX as u64
                {
                    out.trace(&Trace {
                        series: id,
                        value: v,
                        flags: f,
                        disposition: Disposition::Pending,
                    });
                    sr.run.count = sr.run.count.saturating_add(1);
                    sr.run.last_ns = arrival;
                    sr.run.flags |= f;
                    sr.run.lag_ms = lms;
                } else {
                    self.flush_pending(i, t, entry, out);
                    out.trace(&Trace {
                        series: id,
                        value: v,
                        flags: f,
                        disposition: Disposition::Pending,
                    });
                    let sr = &mut self.series[i];
                    sr.pending = Pending::Run;
                    sr.run = RunAcc {
                        value: v,
                        count: 1,
                        first_ns: arrival,
                        last_ns: arrival,
                        flags: f,
                        lag_ms: lms,
                        rung,
                    };
                }
            }
            Rung::Summarise => {
                let full = self.series[i].pending == Pending::Summary
                    && self.summaries[self.series[i].summary as usize].count >= u32::MAX as u64;
                if self.series[i].pending == Pending::Run || full {
                    // A run (rung change) or a summary at the size limit (7.3) is flushed first.
                    self.flush_pending(i, t, entry, out);
                }
                out.trace(&Trace {
                    series: id,
                    value: v,
                    flags: f,
                    disposition: Disposition::Pending,
                });
                if self.series[i].pending == Pending::None {
                    let acc = SummaryAcc {
                        count: 0,
                        sum: 0.0,
                        min: f64::NAN,
                        max: f64::NAN,
                        last: f64::NAN,
                        first_ns: arrival,
                        last_ns: arrival,
                        flags: 0,
                        lag_ms: 0,
                        rung,
                        sketch: Sketch::new(),
                    };
                    let slot = match self.free_summaries.pop() {
                        Some(k) => {
                            self.summaries[k as usize] = acc;
                            k
                        }
                        None => {
                            // At most one summary per series, so this stays within capacity.
                            self.summaries.push(acc);
                            (self.summaries.len() - 1) as u32
                        }
                    };
                    let sr = &mut self.series[i];
                    sr.pending = Pending::Summary;
                    sr.summary = slot;
                }
                let k = self.series[i].summary as usize;
                let a = &mut self.summaries[k];
                a.count = a.count.saturating_add(1);
                if !v.is_nan() {
                    a.sum += v;
                    if a.min.is_nan() || v < a.min {
                        a.min = v;
                    }
                    if a.max.is_nan() || v > a.max {
                        a.max = v;
                    }
                }
                a.last = v;
                a.last_ns = arrival;
                a.sketch.insert(v);
                a.flags |= f;
                a.lag_ms = lms;
            }
            Rung::Sample => {
                let sr = &mut self.series[i];
                sr.sample_counter = sr.sample_counter.wrapping_add(1); // wraps modulo 2^32 (7.3)
                let keep = cfg.sample_keep;
                if keep == 1 || sr.sample_counter % keep == 1 {
                    let held = sr.held_suppressed;
                    let hf = sr.held_flags;
                    sr.held_suppressed = 0;
                    sr.held_flags = 0;
                    out.trace(&Trace {
                        series: id,
                        value: v,
                        flags: f,
                        disposition: Disposition::Emitted,
                    });
                    let vd = verdict(t, entry, now, f | hf, Action::Sample, held, lms, rung);
                    out.emit(&Record::Sample {
                        sample: *s,
                        verdict: vd,
                    });
                } else {
                    if sr.held_suppressed == u32::MAX {
                        // Emit the held run early so the count never saturates.
                        self.flush_held(i, t, entry, out);
                    }
                    let sr = &mut self.series[i];
                    if sr.held_suppressed == 0 {
                        sr.held_first_ns = arrival;
                    }
                    sr.held_suppressed = sr.held_suppressed.saturating_add(1);
                    sr.held_flags |= f;
                    sr.held_value = v;
                    sr.held_last_ns = arrival;
                    sr.held_lag_ms = lms;
                    out.trace(&Trace {
                        series: id,
                        value: v,
                        flags: f,
                        disposition: Disposition::Held,
                    });
                }
            }
        }
    }

    /// Emit and clear the pending run or summary of series `i` (section 7.5).
    fn flush_pending<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        t: &ThresholdTable,
        e: &SeriesEntry,
        out: &mut S,
    ) {
        let now = self.now;
        let sr = &mut self.series[i];
        match sr.pending {
            Pending::None => {}
            Pending::Run => {
                sr.pending = Pending::None;
                let r = sr.run;
                let vd = verdict(
                    t,
                    e,
                    now,
                    r.flags | flags::SUMMARISED,
                    Action::Dedup,
                    suppressed_of(r.count),
                    r.lag_ms,
                    r.rung,
                );
                out.emit(&Record::Run(RunRecord {
                    series: sr.id,
                    value: r.value,
                    count: r.count,
                    first_ns: r.first_ns,
                    last_ns: r.last_ns,
                    verdict: vd,
                }));
            }
            Pending::Summary => {
                sr.pending = Pending::None;
                let k = sr.summary;
                let a = &self.summaries[k as usize];
                let vd = verdict(
                    t,
                    e,
                    now,
                    a.flags | flags::SUMMARISED,
                    Action::Summarise,
                    suppressed_of(a.count),
                    a.lag_ms,
                    a.rung,
                );
                out.emit(&Record::Summary(SummaryRecord {
                    series: sr.id,
                    count: a.count,
                    sum: a.sum,
                    min: a.min,
                    max: a.max,
                    last: a.last,
                    first_ns: a.first_ns,
                    last_ns: a.last_ns,
                    sketch: a.sketch,
                    verdict: vd,
                }));
                self.free_summaries.push(k);
            }
        }
    }

    /// Emit the held run of series `i` if `held_suppressed > 0` (section 4, Held run).
    fn flush_held<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        t: &ThresholdTable,
        e: &SeriesEntry,
        out: &mut S,
    ) {
        let now = self.now;
        let sr = &mut self.series[i];
        let n = sr.held_suppressed;
        if n == 0 {
            return;
        }
        let hf = sr.held_flags;
        sr.held_suppressed = 0;
        sr.held_flags = 0;
        let vd = verdict(
            t,
            e,
            now,
            hf | flags::SUMMARISED,
            Action::Sample,
            n - 1,
            sr.held_lag_ms,
            Rung::Sample,
        );
        out.emit(&Record::Run(RunRecord {
            series: sr.id,
            value: sr.held_value,
            count: n as u64,
            first_ns: sr.held_first_ns,
            last_ns: sr.held_last_ns,
            verdict: vd,
        }));
    }

    /// Fire staleness for every armed series with `deadline_ns <= now`, in
    /// ascending `(deadline_ns, series)` order (section 6.1): pending record,
    /// then held run, then `Missing`.
    fn fire_stale<S: Sink + ?Sized>(&mut self, t: &ThresholdTable, out: &mut S) {
        let now = self.now;
        while let Some(top) = self.timers.peek().copied() {
            if top.deadline > now {
                break;
            }
            let i = top.idx as usize;
            let d = self.series[i].deadline_ns;
            if d != top.deadline {
                // Lazily scheduled: the true deadline is later. Re-key and retry.
                debug_assert!(d > top.deadline);
                self.timers.rekey_top(d);
                continue;
            }
            self.timers.pop();
            let e = t.lookup(top.series);
            self.flush_pending(i, t, e, out);
            self.flush_held(i, t, e, out);
            let sr = &mut self.series[i];
            sr.missing_reported = true;
            let vd = verdict(t, e, now, flags::MISSING, Action::Missing, 0, 0, sr.rung);
            out.emit(&Record::Missing(MissingRecord {
                series: sr.id,
                deadline_ns: d,
                verdict: vd,
            }));
        }
    }

    /// Section 2.2a: flush pending and held run, then delete the series'
    /// state, index entry and staleness entry. No `Missing`.
    fn retire<S: Sink + ?Sized>(&mut self, t: &ThresholdTable, id: u64, out: &mut S) {
        let Some(i) = self.index_remove(id) else {
            return;
        };
        let e = t.lookup(id);
        self.flush_pending(i, t, e, out);
        self.flush_held(i, t, e, out);
        self.timers.remove(i as u32);
        self.series[i].live = false;
        self.free_slots.push(i as u32);
        self.live -= 1;
    }

    fn flush<S: Sink + ?Sized>(&mut self, t: &ThresholdTable, out: &mut S) {
        let mut scratch = core::mem::take(&mut self.scratch);
        scratch.clear();
        for (i, sr) in self.series.iter().enumerate() {
            if sr.live && (sr.pending != Pending::None || sr.held_suppressed > 0) {
                scratch.push(i as u32);
            }
        }
        let series = &self.series;
        #[cfg(not(kani))]
        scratch.sort_unstable_by_key(|&i| series[i as usize].id);
        // Kani cannot unroll the standard library sort symbolically; see filter_kani.rs.
        #[cfg(kani)]
        kani_whole::sort_by_key_small(&mut scratch, |&i| series[i as usize].id);
        for &i in scratch.iter() {
            let i = i as usize;
            let e = t.lookup(self.series[i].id);
            self.flush_pending(i, t, e, out);
            self.flush_held(i, t, e, out);
        }
        self.scratch = scratch;
    }
}

#[cfg(kani)]
#[path = "filter_kani.rs"]
mod kani_whole;

/// A read-only copy of one series' hot-path state (feature `inspect`,
/// ADR 17). Taken between calls, never on the hot path.
#[cfg(feature = "inspect")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeriesView {
    pub id: u64,
    /// Samples seen.
    pub count: u64,
    pub last_event_ns: i64,
    pub last_arrival_ns: i64,
    pub last_seq: u64,
    /// Counter epoch of the last sample.
    pub last_start_ns: i64,
    /// `None` until the first sample with a value.
    pub last_value: Option<f64>,
    /// Smoothed event-time interval (EWMA).
    pub interval_ewma_ns: i64,
    /// Smoothed event-to-arrival lag (EWMA).
    pub lag_ewma_ns: i64,
    /// Staleness deadline (`i64::MAX` when not armed).
    pub deadline_ns: i64,
    pub missing_reported: bool,
    /// Spike-ladder window (section 7.2).
    pub window_start_ns: i64,
    pub window_count: u32,
    pub prev_window_count: u32,
    pub rung: Rung,
    /// A run or summary is being accumulated.
    pub pending: &'static str,
    /// Samples held back and not yet reported.
    pub held_suppressed: u32,
}

#[cfg(feature = "inspect")]
impl Filter {
    /// Every live series, ascending by id.
    pub fn inspect(&self) -> Vec<SeriesView> {
        let mut v: Vec<SeriesView> = self
            .core
            .series
            .iter()
            .filter(|s| s.live)
            .map(|s| SeriesView {
                id: s.id,
                count: s.count,
                last_event_ns: s.last_event_ns,
                last_arrival_ns: s.last_arrival_ns,
                last_seq: s.last_seq,
                last_start_ns: s.last_start_ns,
                last_value: s.has_value.then_some(s.last_value),
                interval_ewma_ns: s.interval_ewma_ns,
                lag_ewma_ns: s.lag_ewma_ns,
                deadline_ns: s.deadline_ns,
                missing_reported: s.missing_reported,
                window_start_ns: s.window_start_ns,
                window_count: s.window_count,
                prev_window_count: s.prev_window_count,
                rung: s.rung,
                pending: match s.pending {
                    Pending::None => "none",
                    Pending::Run => "run",
                    Pending::Summary => "summary",
                },
                held_suppressed: s.held_suppressed,
            })
            .collect();
        v.sort_unstable_by_key(|s| s.id);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::CountingSink;
    use alloc::vec::Vec;

    fn filter(budget: u32) -> Filter {
        let c = SeriesConfig {
            budget,
            window_ns: 1_000_000_000_000,
            expected_interval_ns: 1_000_000_000_000,
            ..SeriesConfig::default()
        };
        Filter::new(Arc::new(
            ThresholdTable::builder(1)
                .default_config(c)
                .build()
                .unwrap(),
        ))
    }

    #[test]
    fn run_at_size_limit_is_flushed_before_next_sample() {
        let mut f = filter(1);
        let mut out: Vec<Record> = Vec::new();
        f.observe(&Sample::new(1, 0, 0, 0, 1.0), &mut out);
        f.observe(&Sample::new(1, 1, 1, 0, 1.0), &mut out); // dedup run, count 1
        f.core.series[0].run.count = u32::MAX as u64;
        out.clear();
        f.observe(&Sample::new(1, 2, 2, 0, 1.0), &mut out);
        assert_eq!(out.len(), 1);
        let Record::Run(r) = out[0] else { panic!() };
        assert_eq!(
            (r.count, r.verdict.suppressed),
            (u32::MAX as u64, u32::MAX - 1)
        );
        f.flush(&mut out);
        assert!(matches!(out[1], Record::Run(RunRecord { count: 1, .. })));
    }

    #[test]
    fn summary_at_size_limit_is_flushed_before_next_sample() {
        let mut f = filter(1);
        let mut out: Vec<Record> = Vec::new();
        for k in 0..5 {
            f.observe(&Sample::new(1, k, k, 0, k as f64), &mut out); // 5th: summarise
        }
        let slot = f.core.series[0].summary as usize;
        f.core.summaries[slot].count = u32::MAX as u64;
        out.clear();
        f.observe(&Sample::new(1, 5, 5, 0, 9.0), &mut out);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0], Record::Summary(SummaryRecord { count, .. }) if count == u32::MAX as u64)
        );
    }

    #[test]
    fn held_at_u32_max_emits_held_run_early_and_counter_wraps() {
        let mut f = filter(1);
        let mut sink = CountingSink::default();
        for k in 0..17 {
            f.observe(&Sample::new(1, k, k, 0, 1.0), &mut sink); // 17th enters the sample rung
        }
        let sr = &mut f.core.series[0];
        assert_eq!(sr.rung, Rung::Sample);
        sr.held_suppressed = u32::MAX;
        sr.sample_counter = u32::MAX; // next increment wraps to 0: dropped (keep 16)
        let mut out: Vec<Record> = Vec::new();
        f.observe(&Sample::new(1, 20, 20, 0, 1.0), &mut out);
        assert_eq!(out.len(), 1, "held run emitted before the drop");
        let Record::Run(r) = out[0] else { panic!() };
        assert_eq!(
            (r.count, r.verdict.action),
            (u32::MAX as u64, Action::Sample)
        );
        assert_eq!(f.core.series[0].held_suppressed, 1);
        assert_eq!(f.core.series[0].sample_counter, 0);
    }
}
