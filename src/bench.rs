// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Query latency benchmark and recall check. Latency is measured per query
//! class with warm-up; recall@10 compares block-max WAND top-k against the
//! brute-force path (`track_total_hits = true`, which disables pruning and
//! scores every matching document) on the same index and snapshot.

use crate::error::Result;
use crate::index::Snapshot;
use crate::query::parse_query;
use crate::searcher::SearchOptions;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

pub struct BenchOptions {
    pub k: usize,
    pub iterations: usize,
    pub warmup: usize,
    pub queries: Vec<(String, String)>,
}

pub struct BenchResults {
    pub results: Vec<QueryClassResult>,
    pub recall: f64,
    pub recall_queries: usize,
    pub documents: u64,
    pub segments: usize,
    pub bytes_on_disk: u64,
}

pub struct QueryClassResult {
    pub name: String,
    pub query: String,
    pub iterations: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub mean_ms: f64,
    pub qps: f64,
    pub hits: u64,
}

pub fn default_queries() -> Vec<(String, String)> {
    vec![
        ("term".into(), "river".into()),
        ("term-boolean".into(), "river AND mountain".into()),
        ("phrase".into(), "\"history of\"".into()),
        ("boolean".into(), "(river OR glacier) AND NOT desert".into()),
        (
            "top-k".into(),
            "river OR mountain OR glacier OR desert OR island".into(),
        ),
        ("field-boost".into(), "title:river OR body:mountain".into()),
        ("range".into(), "year:[1950 TO 1970]".into()),
        ("prefix".into(), "telescop*".into()),
        ("fuzzy".into(), "rivr~1".into()),
    ]
}

pub fn run(snapshot: &Arc<Snapshot>, opts: &BenchOptions) -> Result<BenchResults> {
    let searcher = snapshot.searcher();
    let mut results = Vec::new();
    let mut recall_sum = 0.0;
    let mut recall_queries = 0;
    let bytes_on_disk = snapshot.segments.iter().map(|s| s.bytes.len() as u64).sum();
    for (name, query) in &opts.queries {
        let node = parse_query(query)?;
        let fast = SearchOptions {
            k: opts.k,
            track_total: false,
            highlight: false,
            highlighter: Default::default(),
        };
        let brute = SearchOptions {
            track_total: true,
            ..fast.clone()
        };
        for _ in 0..opts.warmup {
            searcher.search(&node, &fast)?;
        }
        let mut samples = Vec::with_capacity(opts.iterations);
        let mut hits = 0u64;
        for _ in 0..opts.iterations {
            let started = Instant::now();
            let result = searcher.search(&node, &fast)?;
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
            hits = result.total;
        }
        let wand_hits = searcher.search(&node, &fast)?;
        let brute_hits = searcher.search(&node, &brute)?;
        let truth: Vec<u32> = brute_hits
            .hits
            .iter()
            .filter_map(|h| h.doc["id"].as_u64())
            .map(|id| id as u32)
            .collect();
        let got: Vec<u32> = wand_hits
            .hits
            .iter()
            .filter_map(|h| h.doc["id"].as_u64())
            .map(|id| id as u32)
            .collect();
        let overlap = got.iter().filter(|id| truth.contains(id)).count();
        recall_sum += overlap as f64 / truth.len().max(1) as f64;
        recall_queries += 1;
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mean = samples.iter().sum::<f64>() / samples.len().max(1) as f64;
        results.push(QueryClassResult {
            name: name.clone(),
            query: query.clone(),
            iterations: opts.iterations,
            p50_ms: percentile(&samples, 0.50),
            p95_ms: percentile(&samples, 0.95),
            p99_ms: percentile(&samples, 0.99),
            mean_ms: mean,
            qps: if mean > 0.0 {
                1000.0 / mean
            } else {
                f64::INFINITY
            },
            hits,
        });
    }
    Ok(BenchResults {
        results,
        recall: if recall_queries > 0 {
            recall_sum / recall_queries as f64
        } else {
            0.0
        },
        recall_queries,
        documents: snapshot.doc_count(),
        segments: snapshot.segments.len(),
        bytes_on_disk,
    })
}

pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).floor() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

impl BenchResults {
    pub fn to_json(&self) -> Value {
        json!({
            "documents": self.documents,
            "segments": self.segments,
            "bytes_on_disk": self.bytes_on_disk,
            "recall_at_10": self.recall,
            "recall_queries": self.recall_queries,
            "queries": self.results.iter().map(|r| json!({
                "name": r.name,
                "query": r.query,
                "iterations": r.iterations,
                "p50_ms": r.p50_ms,
                "p95_ms": r.p95_ms,
                "p99_ms": r.p99_ms,
                "mean_ms": r.mean_ms,
                "qps": r.qps,
                "hits": r.hits,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn to_table(&self) -> String {
        let mut out = format!(
            "documents={} segments={} bytes_on_disk={} recall@10={:.4} ({} queries)\n",
            self.documents, self.segments, self.bytes_on_disk, self.recall, self.recall_queries
        );
        out.push_str(&format!(
            "{:<16} {:>8} {:>8} {:>8} {:>8} {:>10} {:>8}  query\n",
            "class", "p50 ms", "p95 ms", "p99 ms", "mean ms", "qps", "hits"
        ));
        for r in &self.results {
            out.push_str(&format!(
                "{:<16} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>10.0} {:>8}  {}\n",
                r.name, r.p50_ms, r.p95_ms, r.p99_ms, r.mean_ms, r.qps, r.hits, r.query
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_on_sorted_samples() {
        let s = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        assert_eq!(percentile(&s, 0.5), 5.0);
        assert_eq!(percentile(&s, 0.95), 9.0);
        assert_eq!(percentile(&s, 0.0), 1.0);
        assert_eq!(percentile(&[], 0.5), 0.0);
        assert_eq!(default_queries().len(), 9);
    }
}
