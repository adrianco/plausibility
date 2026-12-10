//! [`Topology`] on `ruvector-graph` (`GraphDB`, crates/ruvector-graph/src/graph.rs).
//!
//! Nodes: `s:<series id>` (label `Series`, properties `name`, `instance`) and
//! `c:<instance>` (label `Component`). Edges: `measures` from a series to
//! its instance, and the declared relations between instances.

use crate::traits::{SeriesInfo, Sid, Topology};
use ruvector_graph::{EdgeBuilder, GraphDB, NodeBuilder, PropertyValue};

pub struct GraphTopology {
    db: GraphDB,
}

impl Default for GraphTopology {
    fn default() -> Self {
        GraphTopology { db: GraphDB::new() }
    }
}

fn sid(node: &str) -> Option<Sid> {
    node.strip_prefix("s:").and_then(|s| s.parse().ok())
}

fn comp(instance: &str) -> String {
    format!("c:{instance}")
}

impl GraphTopology {
    fn ensure_component(&self, instance: &str) {
        let id = comp(instance);
        if self.db.get_node(&id).is_none() {
            let n = NodeBuilder::new()
                .id(id)
                .label("Component")
                .property("instance", instance)
                .build();
            let _ = self.db.create_node(n);
        }
    }

    fn instance_of(&self, id: Sid) -> Option<String> {
        self.db
            .with_node(&format!("s:{id}"), |n| match n.get_property("instance") {
                Some(PropertyValue::String(s)) => Some(s.clone()),
                _ => None,
            })?
    }

    fn measured_by(&self, instance: &str) -> Vec<Sid> {
        let mut v: Vec<Sid> = self
            .db
            .get_incoming_edges(&comp(instance))
            .into_iter()
            .filter(|e| e.edge_type == "measures")
            .filter_map(|e| sid(&e.from))
            .collect();
        v.sort_unstable();
        v
    }

    fn related(&self, instance: &str, relation: &str) -> (Vec<String>, Vec<String>) {
        let strip = |s: &str| s.strip_prefix("c:").map(str::to_string);
        let c = comp(instance);
        let out = self
            .db
            .get_outgoing_edges(&c)
            .into_iter()
            .filter(|e| e.edge_type == relation)
            .filter_map(|e| strip(&e.to))
            .collect();
        let inc = self
            .db
            .get_incoming_edges(&c)
            .into_iter()
            .filter(|e| e.edge_type == relation)
            .filter_map(|e| strip(&e.from))
            .collect();
        (out, inc)
    }

    pub fn node_count(&self) -> usize {
        self.db.node_count()
    }
    pub fn edge_count(&self) -> usize {
        self.db.edge_count()
    }
}

impl Topology for GraphTopology {
    fn add_series(&mut self, s: &SeriesInfo) {
        let inst = s.instance();
        self.ensure_component(&inst);
        let id = format!("s:{}", s.id);
        let n = NodeBuilder::new()
            .id(id.clone())
            .label("Series")
            .property("name", s.name.as_str())
            .property("instance", inst.as_str())
            .property("kind", s.kind.as_str())
            .build();
        let _ = self.db.create_node(n);
        let e = EdgeBuilder::new(id.clone(), comp(&inst), "measures")
            .id(format!("m:{}", s.id))
            .build();
        let _ = self.db.create_edge(e);
    }

    fn remove_series(&mut self, id: Sid) {
        let _ = self.db.delete_edge(format!("m:{id}"));
        let _ = self.db.delete_node(format!("s:{id}"));
    }

    fn add_relation(&mut self, from: &str, to: &str, relation: &str) {
        self.ensure_component(from);
        self.ensure_component(to);
        let e = EdgeBuilder::new(comp(from), comp(to), relation)
            .id(format!("r:{from}:{to}:{relation}"))
            .build();
        let _ = self.db.create_edge(e);
    }

    fn colocated(&self, id: Sid) -> Vec<Sid> {
        let Some(inst) = self.instance_of(id) else {
            return Vec::new();
        };
        self.measured_by(&inst)
            .into_iter()
            .filter(|&s| s != id)
            .collect()
    }

    fn adjacent(&self, id: Sid) -> Vec<Sid> {
        let Some(inst) = self.instance_of(id) else {
            return Vec::new();
        };
        let (out, inc) = self.related(&inst, "calls");
        let mut v: Vec<Sid> = out
            .iter()
            .chain(inc.iter())
            .flat_map(|i| self.measured_by(i))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    fn peers(&self, id: Sid) -> Vec<Sid> {
        let Some(name) = self
            .db
            .with_node(&format!("s:{id}"), |n| n.get_property("name").cloned())
        else {
            return Vec::new();
        };
        let Some(name) = name else {
            return Vec::new();
        };
        let mut v: Vec<Sid> = self
            .db
            .get_nodes_by_property("name", &name)
            .into_iter()
            .filter_map(|n| sid(&n.id))
            .filter(|&s| s != id)
            .collect();
        v.sort_unstable();
        v
    }

    fn callers(&self, instance: &str) -> Vec<String> {
        let (_, inc) = self.related(instance, "calls");
        inc
    }

    fn series_of(&self, instance: &str, name: &str) -> Vec<Sid> {
        let want = PropertyValue::String(name.to_string());
        self.measured_by(instance)
            .into_iter()
            .filter(|&s| {
                self.db
                    .with_node(&format!("s:{s}"), |n| n.get_property("name") == Some(&want))
                    .unwrap_or(false)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: Sid, name: &str, zone: &str) -> SeriesInfo {
        let component = name.split('.').next().unwrap().to_string();
        SeriesInfo {
            id,
            name: name.into(),
            component,
            zone: zone.into(),
            kind: "gauge".into(),
            signal: "metric".into(),
            interval_ns: 1_000_000_000,
            attrs: Default::default(),
        }
    }

    #[test]
    fn neighbours_peers_and_callers() {
        let mut t = GraphTopology::default();
        t.add_series(&info(1, "api.throughput_rps", "a"));
        t.add_series(&info(2, "api.cpu_pct", "a"));
        t.add_series(&info(3, "fraud.throughput_rps", "a"));
        t.add_series(&info(4, "api.throughput_rps", "b"));
        t.add_relation("api.a", "fraud.a", "calls");
        assert_eq!(t.colocated(1), vec![2]);
        assert_eq!(t.adjacent(1), vec![3]);
        assert_eq!(t.adjacent(3), vec![1, 2]);
        assert_eq!(t.peers(1), vec![4]);
        assert_eq!(t.callers("fraud.a"), vec!["api.a".to_string()]);
        assert_eq!(t.series_of("api.a", "api.cpu_pct"), vec![2]);
        t.remove_series(2);
        assert!(t.colocated(1).is_empty());
    }
}
