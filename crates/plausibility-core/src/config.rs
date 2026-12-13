//! Threshold table: per-series configuration (hot-path.md section 2.3),
//! template clusters (section 2.2b, revision 7) and cold-path flags
//! (section 8). Immutable once built.

use alloc::vec;
use alloc::vec::Vec;

use crate::types::flags;

/// Metric kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Kind {
    #[default]
    Gauge,
    /// Monotonic cumulative.
    Counter,
    Delta,
}

/// Per-series configuration with the defaults of section 2.3.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeriesConfig {
    pub kind: Kind,
    pub min: f64,
    pub max: f64,
    pub max_step: f64,
    pub expected_interval_ns: i64,
    pub stale_factor: u32,
    pub infrequent_factor: u32,
    pub lag_floor_ns: i64,
    pub lag_factor: u32,
    pub future_tolerance_ns: i64,
    pub budget: u32,
    /// Must be > 0.
    pub window_ns: i64,
    /// Must be > 0.
    pub sample_keep: u32,
    pub warmup: u32,
}

impl Default for SeriesConfig {
    fn default() -> Self {
        SeriesConfig {
            kind: Kind::Gauge,
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
            max_step: f64::INFINITY,
            expected_interval_ns: 10_000_000_000,
            stale_factor: 3,
            infrequent_factor: 2,
            lag_floor_ns: 2_000_000_000,
            lag_factor: 4,
            future_tolerance_ns: 1_000_000_000,
            budget: 100,
            window_ns: 1_000_000_000,
            sample_keep: 16,
            warmup: 4,
        }
    }
}

/// Configuration plus cold-path results for one series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeriesEntry {
    pub config: SeriesConfig,
    /// Cold-path hazard bits; only bits in [`flags::COLD_MASK`] are kept.
    pub cold_flags: u16,
    /// Cold flags apply while `now < cold_valid_until_ns`.
    pub cold_valid_until_ns: i64,
}

impl Default for SeriesEntry {
    fn default() -> Self {
        SeriesEntry {
            config: SeriesConfig::default(),
            cold_flags: 0,
            cold_valid_until_ns: i64::MIN,
        }
    }
}

/// Configuration errors rejected at table construction (section 2.3,
/// Validation). The `Option<u64>` names the series (None = default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// `window_ns <= 0`.
    WindowNs(Option<u64>),
    /// `expected_interval_ns <= 0`.
    ExpectedInterval(Option<u64>),
    /// `sample_keep == 0`.
    SampleKeep(Option<u64>),
    /// `budget == 0`.
    Budget(Option<u64>),
    /// `min > max`.
    MinMax(Option<u64>),
    /// `min`, `max` or `max_step` is NaN.
    NanBound(Option<u64>),
    /// `max_series == 0`.
    MaxSeries,
    /// A class entry is invalid (any of the per-series reasons).
    Class(u32),
}

/// Default cardinality cap.
pub const DEFAULT_MAX_SERIES: usize = 1_048_576;

/// Immutable threshold table with a version (section 2.3).
#[derive(Clone, Debug)]
pub struct ThresholdTable {
    version: u16,
    max_series: usize,
    global_budget: u32,
    cold_enabled: bool,
    default: SeriesEntry,
    entries: Vec<(u64, SeriesEntry)>,
    /// Class entries (configuration only), sorted by class.
    classes: Vec<(u32, SeriesConfig)>,
    /// Open-addressing index into `entries` (0 = empty, else entry index + 1).
    slots: Vec<u32>,
    mask: usize,
    /// Template clusters (section 2.2b): `(series, representative)` for every
    /// mapped series whose representative is another series, precomputed at
    /// build so that [`ThresholdTable::rep`] is one probe and allocation-free.
    reps: Vec<(u64, u64)>,
    /// Open-addressing index into `reps` (0 = empty, else index + 1).
    rep_slots: Vec<u32>,
    rep_mask: usize,
}

/// Builder for [`ThresholdTable`].
#[derive(Clone, Debug)]
pub struct TableBuilder {
    version: u16,
    max_series: usize,
    global_budget: u32,
    cold_enabled: bool,
    default: SeriesEntry,
    entries: Vec<(u64, SeriesEntry)>,
    classes: Vec<(u32, SeriesConfig)>,
    clusters: Vec<(u64, u32)>,
}

/// Open-addressing index (linear probing, at most half full) over the keys
/// `ids`: slot value 0 = empty, else key index + 1.
fn build_index(ids: impl Iterator<Item = u64>, n: usize) -> (Vec<u32>, usize) {
    let cap = (n * 2).next_power_of_two().max(2);
    let mut slots = vec![0u32; cap];
    let mask = cap - 1;
    for (i, id) in ids.enumerate() {
        let mut h = mix(id) as usize & mask;
        while slots[h] != 0 {
            h = (h + 1) & mask;
        }
        slots[h] = i as u32 + 1;
    }
    (slots, mask)
}

#[inline]
pub(crate) fn mix(x: u64) -> u64 {
    // splitmix64 finaliser
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn check(c: &SeriesConfig, id: Option<u64>) -> Result<(), ConfigError> {
    if c.window_ns <= 0 {
        return Err(ConfigError::WindowNs(id));
    }
    if c.expected_interval_ns <= 0 {
        return Err(ConfigError::ExpectedInterval(id));
    }
    if c.sample_keep == 0 {
        return Err(ConfigError::SampleKeep(id));
    }
    if c.budget == 0 {
        return Err(ConfigError::Budget(id));
    }
    if c.min.is_nan() || c.max.is_nan() || c.max_step.is_nan() {
        return Err(ConfigError::NanBound(id));
    }
    if c.min > c.max {
        return Err(ConfigError::MinMax(id));
    }
    Ok(())
}

impl TableBuilder {
    pub fn new(version: u16) -> Self {
        TableBuilder {
            version,
            max_series: DEFAULT_MAX_SERIES,
            global_budget: u32::MAX,
            cold_enabled: false,
            default: SeriesEntry::default(),
            entries: Vec::new(),
            classes: Vec::new(),
            clusters: Vec::new(),
        }
    }
    /// Template cluster of a series (section 2.2b, revision 7): every series
    /// mapped to the same cluster id is processed as its representative, the
    /// smallest series id of the cluster. A later call for the same series
    /// replaces the earlier one.
    pub fn cluster(mut self, series: u64, cluster: u32) -> Self {
        self.clusters.push((series, cluster));
        self
    }
    /// Full (already merged over the default) configuration for a class
    /// (section 2.3, revision 6). A later call for the same class replaces it.
    pub fn class(mut self, class: u32, config: SeriesConfig) -> Self {
        self.classes.push((class, config));
        self
    }
    pub fn max_series(mut self, n: usize) -> Self {
        self.max_series = n;
        self
    }
    pub fn global_budget(mut self, b: u32) -> Self {
        self.global_budget = b;
        self
    }
    pub fn cold_enabled(mut self, on: bool) -> Self {
        self.cold_enabled = on;
        self
    }
    pub fn default_config(mut self, c: SeriesConfig) -> Self {
        self.default.config = c;
        self
    }
    /// Cold flags applying to series without their own entry.
    pub fn default_cold(mut self, cold_flags: u16, valid_until_ns: i64) -> Self {
        self.default.cold_flags = cold_flags & flags::COLD_MASK;
        self.default.cold_valid_until_ns = valid_until_ns;
        self
    }
    /// Full (already merged) configuration for one series. A later call for the
    /// same id replaces the earlier one.
    pub fn series(mut self, id: u64, config: SeriesConfig) -> Self {
        self.entries.push((
            id,
            SeriesEntry {
                config,
                cold_flags: 0,
                cold_valid_until_ns: i64::MIN,
            },
        ));
        self
    }
    /// Full configuration and cold-path results for one series.
    pub fn series_entry(mut self, id: u64, mut e: SeriesEntry) -> Self {
        e.cold_flags &= flags::COLD_MASK;
        self.entries.push((id, e));
        self
    }
    pub fn build(mut self) -> Result<ThresholdTable, ConfigError> {
        if self.max_series == 0 {
            return Err(ConfigError::MaxSeries);
        }
        check(&self.default.config, None)?;
        // Last entry per id wins: stable sort by id, keep the last of each run.
        self.entries.reverse();
        self.entries.sort_by_key(|e| e.0);
        self.entries.dedup_by_key(|e| e.0);
        for (id, e) in &self.entries {
            check(&e.config, Some(*id))?;
        }
        self.classes.reverse();
        self.classes.sort_by_key(|e| e.0);
        self.classes.dedup_by_key(|e| e.0);
        for (c, cfg) in &self.classes {
            check(cfg, None).map_err(|_| ConfigError::Class(*c))?;
        }
        let (slots, mask) = build_index(self.entries.iter().map(|e| e.0), self.entries.len());
        // Clusters: last mapping per series wins; then, per cluster, the
        // smallest series id is the representative of every member.
        self.clusters.reverse();
        self.clusters.sort_by_key(|e| e.0);
        self.clusters.dedup_by_key(|e| e.0);
        self.clusters.sort_unstable_by_key(|&(id, c)| (c, id));
        let mut reps: Vec<(u64, u64)> = Vec::new();
        let mut k = 0;
        while k < self.clusters.len() {
            let (rep, c) = self.clusters[k];
            let mut j = k + 1;
            while j < self.clusters.len() && self.clusters[j].1 == c {
                reps.push((self.clusters[j].0, rep));
                j += 1;
            }
            k = j;
        }
        let (rep_slots, rep_mask) = build_index(reps.iter().map(|r| r.0), reps.len());
        Ok(ThresholdTable {
            version: self.version,
            max_series: self.max_series,
            global_budget: self.global_budget,
            cold_enabled: self.cold_enabled,
            default: self.default,
            entries: self.entries,
            classes: self.classes,
            slots,
            mask,
            reps,
            rep_slots,
            rep_mask,
        })
    }
}

impl Default for ThresholdTable {
    fn default() -> Self {
        TableBuilder::new(1)
            .build()
            .expect("default table is valid")
    }
}

impl ThresholdTable {
    pub fn builder(version: u16) -> TableBuilder {
        TableBuilder::new(version)
    }
    #[inline]
    pub fn version(&self) -> u16 {
        self.version
    }
    #[inline]
    pub fn max_series(&self) -> usize {
        self.max_series
    }
    #[inline]
    pub fn global_budget(&self) -> u32 {
        self.global_budget
    }
    #[inline]
    pub fn cold_enabled(&self) -> bool {
        self.cold_enabled
    }
    #[inline]
    pub fn default_entry(&self) -> &SeriesEntry {
        &self.default
    }
    /// Entry for a series, falling back to the default.
    #[inline]
    pub fn lookup(&self, id: u64) -> &SeriesEntry {
        if self.entries.is_empty() {
            return &self.default;
        }
        let mut h = mix(id) as usize & self.mask;
        // The index is at most half full, so an empty slot ends every probe.
        for _ in 0..self.slots.len() {
            let s = self.slots[h];
            if s == 0 {
                break;
            }
            let e = &self.entries[(s - 1) as usize];
            if e.0 == id {
                return &e.1;
            }
            h = (h + 1) & self.mask;
        }
        &self.default
    }
    /// Effective series id (section 2.2b, revision 7): the representative of
    /// `id`'s template cluster, the smallest series id mapped to the same
    /// cluster; `id` itself when the table does not map it (or it is the
    /// smallest). One probe, no allocation; free when the table has no clusters.
    #[inline]
    pub fn rep(&self, id: u64) -> u64 {
        if self.reps.is_empty() {
            return id;
        }
        let mut h = mix(id) as usize & self.rep_mask;
        // The index is at most half full, so an empty slot ends every probe.
        for _ in 0..self.rep_slots.len() {
            let s = self.rep_slots[h];
            if s == 0 {
                break;
            }
            let r = self.reps[(s - 1) as usize];
            if r.0 == id {
                return r.1;
            }
            h = (h + 1) & self.rep_mask;
        }
        id
    }
    /// Configuration for a sample (section 2.3): the per-series entry, else
    /// the class entry, else the default. Cold-path flags always come from
    /// [`ThresholdTable::lookup`] (per series).
    #[inline]
    pub fn resolve(&self, id: u64, class: u32) -> &SeriesConfig {
        let e = self.lookup(id);
        if !core::ptr::eq(e, &self.default) || self.classes.is_empty() {
            return &e.config;
        }
        match self.classes.binary_search_by_key(&class, |c| c.0) {
            Ok(k) => &self.classes[k].1,
            Err(_) => &self.default.config,
        }
    }
    /// Cold-path bits for a verdict of this series at time `now` (section 8).
    #[inline]
    pub fn cold_bits(&self, e: &SeriesEntry, now: i64) -> u16 {
        if now < e.cold_valid_until_ns {
            e.cold_flags
        } else if self.cold_enabled {
            flags::UNCHECKED
        } else {
            0
        }
    }
}

/// Stubs used by the whole-filter Kani harnesses (`filter_kani.rs`); each is
/// justified there and backed by its own harness in `kani_proofs.rs`.
#[cfg(kani)]
pub(crate) mod kani_stubs {
    use super::{SeriesConfig, SeriesEntry, ThresholdTable};

    /// Replaces `mix` (splitmix64) by the identity. The hash index and the
    /// table index use a key only through equality, through `mix(key) & mask`
    /// and (in `flush`) through key order. With the identity, symbolic keys
    /// still reach every combination of ideal slot, equality and order
    /// (the high bits are free), so every control path of the index code is
    /// explored; only the four 64-bit multiplications per hash are avoided.
    /// `mix` itself is straight-line wrapping arithmetic (`mix_total`).
    #[allow(dead_code)] // used only through `kani::stub`
    pub(crate) fn mix_identity(x: u64) -> u64 {
        x
    }

    /// An arbitrary configuration that passes table validation (`check`).
    pub(crate) fn any_valid_config() -> SeriesConfig {
        let c = SeriesConfig {
            kind: kani::any(),
            min: kani::any(),
            max: kani::any(),
            max_step: kani::any(),
            expected_interval_ns: kani::any(),
            stale_factor: kani::any(),
            infrequent_factor: kani::any(),
            lag_floor_ns: kani::any(),
            lag_factor: kani::any(),
            future_tolerance_ns: kani::any(),
            budget: kani::any(),
            window_ns: kani::any(),
            sample_keep: kani::any(),
            warmup: kani::any(),
        };
        kani::assume(super::check(&c, None).is_ok());
        c
    }

    /// Replaces `mix` by the constant 0 in the capacity-1 harnesses. With
    /// capacity 1 the filter's index has two slots and holds at most one
    /// key, and probing is cyclic, so the two choices of ideal slot are
    /// symmetric (rotate the slots); hash 0 explores every control path up
    /// to that renaming, and keeps the probe slot a constant for CBMC.
    #[allow(dead_code)] // used only through `kani::stub`
    pub(crate) fn mix_zero(_x: u64) -> u64 {
        0
    }

    /// Over-approximates `ThresholdTable::lookup`: a fresh, arbitrary entry
    /// (cold flags within `COLD_MASK`, as the builder guarantees). The real
    /// function returns an entry of the table, which is one such entry
    /// (`lookup_resolve_{0,1}`, `lookup_resolve_direct_{2,3}`). The filter reads only an entry's cold-path
    /// fields, so its configuration is left at the default. One fresh object
    /// per call keeps every `entry.field` read a single-object access for
    /// CBMC; pointing into the table instead made each read split three ways
    /// and, with the other stubs, cost more than 8 GB.
    pub(crate) fn lookup_any(_t: &ThresholdTable, _id: u64) -> &SeriesEntry {
        let flags: u16 = kani::any();
        alloc::boxed::Box::leak(alloc::boxed::Box::new(SeriesEntry {
            config: SeriesConfig::default(),
            cold_flags: flags & crate::types::flags::COLD_MASK,
            cold_valid_until_ns: kani::any(),
        }))
    }

    /// Over-approximates `ThresholdTable::rep`: any series id (the real
    /// function returns `id` or a series of the table's clusters). Lets the
    /// `observe` glue harnesses reach the lazy retire of a cluster member
    /// (section 5 step 1a, revision 7).
    #[allow(dead_code)] // used only through `kani::stub`
    pub(crate) fn rep_any(_t: &ThresholdTable, _id: u64) -> u64 {
        kani::any()
    }

    /// Over-approximates `ThresholdTable::resolve`: a fresh, arbitrary valid
    /// configuration (the real function returns a validated configuration of
    /// the table: `lookup_resolve_{0,1}`, `lookup_resolve_direct_{2,3}`).
    pub(crate) fn resolve_any(_t: &ThresholdTable, _id: u64, _class: u32) -> &SeriesConfig {
        alloc::boxed::Box::leak(alloc::boxed::Box::new(any_valid_config()))
    }

    /// What `TableBuilder::build` returns for a table without per-series or
    /// class entries, with every scalar symbolic (version, `max_series > 0`,
    /// global budget, cold-path switch and default cold settings) and a
    /// valid default configuration; built directly, because symbolically
    /// executing the builder's sorts and allocations dominated the harnesses.
    pub(crate) fn any_table() -> ThresholdTable {
        let max_series: usize = kani::any();
        kani::assume(max_series > 0);
        let cold: u16 = kani::any();
        ThresholdTable {
            version: kani::any(),
            max_series,
            global_budget: kani::any(),
            cold_enabled: kani::any(),
            default: SeriesEntry {
                config: any_valid_config(),
                cold_flags: cold & crate::types::flags::COLD_MASK,
                cold_valid_until_ns: kani::any(),
            },
            entries: alloc::vec::Vec::new(),
            classes: alloc::vec::Vec::new(),
            slots: alloc::vec![0; 2],
            mask: 1,
            reps: alloc::vec::Vec::new(),
            rep_slots: alloc::vec![0; 2],
            rep_mask: 1,
        }
    }

    /// What `TableBuilder::build` returns for a table with `N` per-series
    /// entries and `N` classes, built directly (the builder's sorts of
    /// entries over 100 bytes each exceed 8 GB symbolically): per-series ids
    /// and classes symbolic but strictly increasing (the builder's
    /// sort-and-dedup postcondition), every configuration an arbitrary valid
    /// one (the builder validates each), cold flags within `COLD_MASK`, and
    /// the per-series index built by the real `build_index`. Clusters empty.
    pub(crate) fn table_with<const N: usize>() -> ThresholdTable {
        let mut t = any_table();
        let mut entries = alloc::vec::Vec::with_capacity(N);
        let mut classes = alloc::vec::Vec::with_capacity(N);
        let mut prev_id: Option<u64> = None;
        let mut prev_class: Option<u32> = None;
        for _ in 0..N {
            let id: u64 = kani::any();
            let class: u32 = kani::any();
            kani::assume(prev_id.is_none_or(|p| p < id));
            kani::assume(prev_class.is_none_or(|p| p < class));
            prev_id = Some(id);
            prev_class = Some(class);
            let cold: u16 = kani::any();
            entries.push((
                id,
                SeriesEntry {
                    config: any_valid_config(),
                    cold_flags: cold & crate::types::flags::COLD_MASK,
                    cold_valid_until_ns: kani::any(),
                },
            ));
            classes.push((class, any_valid_config()));
        }
        let (slots, mask) = super::build_index(entries.iter().map(|e| e.0), N);
        t.entries = entries;
        t.classes = classes;
        t.slots = slots;
        t.mask = mask;
        t
    }

    /// What `TableBuilder::build` leaves in the cluster structure when `N`
    /// series have a representative other than themselves, built directly:
    /// `reps` holds `(member, rep)` with distinct members, each `rep`
    /// smaller than its member (the representative is the smallest id of the
    /// cluster), and `rep_slots` is built by the real `build_index`.
    pub(crate) fn table_with_reps<const N: usize>() -> ThresholdTable {
        let mut t = any_table();
        let mut reps = alloc::vec::Vec::with_capacity(N);
        for k in 0..N {
            let m: u64 = kani::any();
            let r: u64 = kani::any();
            kani::assume(r < m);
            for &(p, _) in reps.iter().take(k) {
                kani::assume(p != m);
            }
            reps.push((m, r));
        }
        let (rep_slots, rep_mask) = super::build_index(reps.iter().map(|r| r.0), N);
        t.reps = reps;
        t.rep_slots = rep_slots;
        t.rep_mask = rep_mask;
        t
    }

    impl ThresholdTable {
        pub(crate) fn kani_entries(&self) -> &[(u64, SeriesEntry)] {
            &self.entries
        }
        pub(crate) fn kani_classes(&self) -> &[(u32, SeriesConfig)] {
            &self.classes
        }
        pub(crate) fn kani_reps(&self) -> &[(u64, u64)] {
            &self.reps
        }
    }
}
