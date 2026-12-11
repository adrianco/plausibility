//! State memory (ADR 14 step 3): windows of multi-signal state embedded by
//! a deterministic feature embedder, stored in a `ruvector-core` HNSW index
//! (crates/ruvector-core/src/vector_db.rs with `DbOptions::hnsw_config`,
//! crates/ruvector-core/src/index/hnsw.rs), and recalled with
//! `ruvector-temporal-coherence` recency gating
//! (crates/ruvector-temporal-coherence/src/decay.rs, `DecayConfig::exponential`
//! and `factor`).
//!
//! The embedding of a path's window is fixed, not learned: for each of lag,
//! interval and value, the median and 90th percentile over the path's series
//! of the standardised deviation from the series' admitted baseline
//! (clipped to `[0, 6]` and divided by 6), then for each hot-path hazard the
//! fraction of the path's series that raised it in the window.

use crate::traits::StateMemory;
use ruvector_core::VectorDB;
use ruvector_core::types::{DbOptions, DistanceMetric, HnswConfig, SearchQuery, VectorEntry};
use ruvector_temporal_coherence::DecayConfig;
use std::collections::HashMap;

pub const DIM: usize = 16;

/// Per-series inputs to one window's embedding.
#[derive(Clone, Copy, Debug, Default)]
pub struct SeriesWindow {
    /// Largest standardised deviation in the window, per metric (lag,
    /// interval, value), `None` without a baseline.
    pub z: [Option<f64>; 3],
    /// Hot-path flags raised in the window.
    pub flags: u16,
}

fn quantile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let i = ((v.len() - 1) as f64 * q).round() as usize;
    v[i]
}

/// Embed one path's window.
pub fn embed(series: &[SeriesWindow]) -> Vec<f32> {
    let mut out = vec![0.0f32; DIM];
    for m in 0..3 {
        let mut zs: Vec<f64> = series
            .iter()
            .filter_map(|s| s.z[m])
            .map(|z| z.clamp(0.0, 6.0) / 6.0)
            .collect();
        out[2 * m] = quantile(&mut zs, 0.5) as f32;
        out[2 * m + 1] = quantile(&mut zs, 0.9) as f32;
    }
    // Hot-path hazard bits 0 to 8 except the cold ones (1, 3 cold part, 8):
    // missing, overflow, corrupt, out_of_order, too_rapid, infrequent, delayed.
    let n = series.len().max(1) as f32;
    for (i, bit) in [0u16, 2, 3, 4, 5, 6, 7].iter().enumerate() {
        let c = series.iter().filter(|s| s.flags & (1 << bit) != 0).count() as f32;
        out[6 + i] = c / n;
    }
    out
}

pub struct HnswStateMemory {
    db: VectorDB,
    labels: HashMap<String, (String, i64)>,
    next: u64,
    /// Half-life of a stored state's weight, in stream time.
    pub half_life_ns: i64,
    pub k: usize,
}

impl HnswStateMemory {
    pub fn new(half_life_ns: i64) -> Self {
        let db = VectorDB::new(DbOptions {
            dimensions: DIM,
            distance_metric: DistanceMetric::Euclidean,
            storage_path: "memory://plausibility-states".into(),
            hnsw_config: Some(HnswConfig {
                m: 16,
                ef_construction: 100,
                ef_search: 64,
                max_elements: 100_000,
            }),
            quantization: None,
        })
        .expect("in-memory HNSW store");
        HnswStateMemory {
            db,
            labels: HashMap::new(),
            next: 0,
            half_life_ns,
            k: 8,
        }
    }
}

impl StateMemory for HnswStateMemory {
    fn remember(&mut self, state: &[f32], label: &str, t_ns: i64) {
        let id = format!("st{}", self.next);
        self.next += 1;
        if self
            .db
            .insert(VectorEntry {
                id: Some(id.clone()),
                vector: state.to_vec(),
                metadata: None,
            })
            .is_ok()
        {
            self.labels.insert(id, (label.to_string(), t_ns));
        }
    }

    fn recall(&self, state: &[f32], now_ns: i64) -> Option<(String, f32)> {
        let hits = self
            .db
            .search(SearchQuery {
                vector: state.to_vec(),
                k: self.k,
                filter: None,
                ef_search: None,
            })
            .ok()?;
        let decay = DecayConfig::exponential(now_ns.max(0) as u64, self.half_life_ns.max(1) as u64);
        hits.iter()
            .filter_map(|h| {
                let (label, t) = self.labels.get(&h.id)?;
                // Similarity from distance, gated by the state's recency.
                // Incident states are labelled prototypes and do not decay.
                let sim = 1.0 / (1.0 + h.score);
                let w = if label == "healthy" {
                    decay.factor(t.max(&0).unsigned_abs())
                } else {
                    1.0
                };
                Some((label.clone(), sim * w))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
    }

    fn len(&self) -> usize {
        self.labels.len()
    }
}

/// Labelled incident prototypes, in embedding space.
pub fn incident_prototypes() -> Vec<(&'static str, Vec<f32>)> {
    let mut v = Vec::new();
    let mut p = |name: &'static str, f: &dyn Fn(&mut [f32])| {
        let mut x = vec![0.0f32; DIM];
        f(&mut x);
        v.push((name, x));
    };
    // The whole path's lag up by several sigmas.
    p("path_lag", &|x| {
        x[0] = 0.6;
        x[1] = 0.9;
        x[12] = 0.3;
    });
    // Samples lost on the path: intervals stretched, some flagged missing.
    p("path_loss", &|x| {
        x[2] = 0.5;
        x[3] = 0.9;
        x[6] = 0.2;
    });
    // Lag and loss together (a degrading agent).
    p("path_degraded", &|x| {
        x[0] = 0.5;
        x[1] = 0.8;
        x[2] = 0.4;
        x[3] = 0.8;
        x[12] = 0.2;
    });
    // Values drifting across the path.
    p("value_drift", &|x| {
        x[4] = 0.5;
        x[5] = 0.9;
    });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recalls_labelled_states() {
        let mut m = HnswStateMemory::new(3_600_000_000_000);
        for (i, w) in [0.0f64, 0.3, 0.5].iter().enumerate() {
            let s = vec![
                SeriesWindow {
                    z: [Some(*w), Some(0.1), Some(0.2)],
                    flags: 0
                };
                10
            ];
            m.remember(&embed(&s), "healthy", i as i64);
        }
        for (name, x) in incident_prototypes() {
            m.remember(&x, name, 0);
        }
        let calm = vec![
            SeriesWindow {
                z: [Some(0.2), Some(0.0), Some(0.3)],
                flags: 0
            };
            10
        ];
        assert_eq!(m.recall(&embed(&calm), 10).unwrap().0, "healthy");
        let slow = vec![
            SeriesWindow {
                z: [Some(5.0), Some(0.2), Some(0.3)],
                flags: 1 << 7
            };
            10
        ];
        assert_eq!(m.recall(&embed(&slow), 10).unwrap().0, "path_lag");
    }
}
