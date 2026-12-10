//! [`Clusterer`] on `ruvector-core`'s `VectorDB` (crates/ruvector-core/src/vector_db.rs),
//! in memory, cosine distance.
//!
//! `ruvector-core`'s `HashEmbedding` is a documented placeholder (it sums
//! bytes by position), so templates are embedded here with feature hashing
//! of word unigrams, word bigrams and character trigrams: near-duplicate
//! templates (the same message with an unparameterised host, pod or number)
//! share most features. Each new template is embedded once.

use crate::traits::Clusterer;
use ruvector_core::types::{DbOptions, DistanceMetric, SearchQuery, VectorEntry};
use ruvector_core::VectorDB;
use std::collections::HashMap;

pub const DIM: usize = 256;

fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn add(v: &mut [f32], feature: &str, w: f32) {
    let h = fnv(feature.as_bytes());
    let i = (h % DIM as u64) as usize;
    let sign = if (h >> 63) == 0 { 1.0 } else { -1.0 };
    v[i] += sign * w;
}

/// Embed a template: L2-normalised hashed features.
pub fn embed(template: &str) -> Vec<f32> {
    let lower = template.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '<' || c == '>' || c == '*'))
        .filter(|w| !w.is_empty())
        .collect();
    let mut v = vec![0.0f32; DIM];
    for w in &words {
        // Numbers and mixed hex ids carry little template identity.
        let digits = w.chars().filter(char::is_ascii_digit).count();
        let wt = if digits * 2 >= w.len() { 0.3 } else { 1.0 };
        add(&mut v, &format!("w:{w}"), wt);
    }
    for p in words.windows(2) {
        add(&mut v, &format!("b:{} {}", p[0], p[1]), 0.7);
    }
    let chars: Vec<char> = lower.chars().collect();
    for t in chars.windows(3) {
        let s: String = t.iter().collect();
        add(&mut v, &format!("c:{s}"), 0.25);
    }
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

pub struct VectorClusterer {
    db: VectorDB,
    /// Cosine distance under which a template joins a cluster.
    pub threshold: f32,
    exact: HashMap<String, u32>,
    cluster_of: HashMap<String, u32>,
    clusters: u32,
}

impl VectorClusterer {
    pub fn new(threshold: f32) -> Self {
        let db = VectorDB::new(DbOptions {
            dimensions: DIM,
            distance_metric: DistanceMetric::Cosine,
            storage_path: "memory://plausibility-templates".into(),
            hnsw_config: None,
            quantization: None,
        })
        .expect("in-memory vector store");
        VectorClusterer {
            db,
            threshold,
            exact: HashMap::new(),
            cluster_of: HashMap::new(),
            clusters: 0,
        }
    }
}

impl Default for VectorClusterer {
    fn default() -> Self {
        Self::new(0.25)
    }
}

impl Clusterer for VectorClusterer {
    fn assign(&mut self, template: &str) -> u32 {
        if let Some(&c) = self.exact.get(template) {
            return c;
        }
        let v = embed(template);
        let near = self
            .db
            .search(SearchQuery {
                vector: v.clone(),
                k: 1,
                filter: None,
                ef_search: None,
            })
            .ok()
            .and_then(|r| r.into_iter().next())
            .filter(|r| r.score <= self.threshold)
            .and_then(|r| self.cluster_of.get(&r.id).copied());
        let c = near.unwrap_or_else(|| {
            self.clusters += 1;
            self.clusters
        });
        let id = format!("t{}", self.exact.len());
        if self
            .db
            .insert(VectorEntry {
                id: Some(id.clone()),
                vector: v,
                metadata: None,
            })
            .is_ok()
        {
            self.cluster_of.insert(id, c);
        }
        self.exact.insert(template.to_string(), c);
        c
    }

    fn cluster_count(&self) -> usize {
        self.clusters as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_duplicates_share_a_cluster() {
        let mut c = VectorClusterer::default();
        let a = c.assign("upstream timeout after <*> ms calling payment-a-7f9c2");
        let b = c.assign("upstream timeout after <*> ms calling payment-b-1d2e8");
        let d = c.assign("upstream timeout after 3000 ms calling payment-c-99ab1");
        let e = c.assign("request failed with status <*>");
        let f = c.assign("request failed with status 503");
        let g = c.assign("connection refused to 10.0.3.17:8080");
        let h = c.assign("connection refused to 10.0.4.22:8080");
        assert_eq!(a, b);
        assert_eq!(a, d);
        assert_ne!(a, e);
        assert_eq!(e, f);
        assert_ne!(g, a);
        assert_ne!(g, e);
        assert_eq!(g, h);
        assert_eq!(c.cluster_count(), 3);
        // Repeats are answered without embedding again.
        assert_eq!(c.assign("request failed with status 503"), e);
    }
}
