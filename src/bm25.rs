// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Okapi BM25 scoring. Statistics are per segment and per field: document
//! count, average field length, and the term's document frequency. Field
//! boosts and the boolean coordination factor are applied by the scorers, not
//! here, so that block maxima stored in postings stay comparable.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bm25 {
    pub k1: f32,
    pub b: f32,
}

impl Default for Bm25 {
    fn default() -> Self {
        Bm25 { k1: 1.2, b: 0.75 }
    }
}

impl Bm25 {
    /// `idf = ln(1 + (N - n + 0.5) / (n + 0.5))`, the non-negative variant used
    /// by Lucene so that very common terms do not produce negative scores.
    pub fn idf(&self, doc_count: u32, doc_freq: u32) -> f32 {
        let n = doc_count.max(1) as f32;
        let df = doc_freq.min(doc_count) as f32;
        (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
    }

    /// Saturating term frequency normalized by document length relative to the
    /// average: `tf * (k1 + 1) / (tf + k1 * (1 - b + b * dl / avgdl))`.
    pub fn tf_norm(&self, tf: u32, doc_len: u32, avg_len: f32) -> f32 {
        let tf = tf as f32;
        let dl = doc_len as f32;
        let avg = if avg_len > 0.0 { avg_len } else { 1.0 };
        let norm = self.k1 * (1.0 - self.b + self.b * dl / avg);
        tf * (self.k1 + 1.0) / (tf + norm)
    }

    pub fn score(&self, tf: u32, doc_len: u32, avg_len: f32, idf: f32) -> f32 {
        if tf == 0 {
            return 0.0;
        }
        idf * self.tf_norm(tf, doc_len, avg_len)
    }

    /// Upper bound of [`tf_norm`] as tf grows without bound: the limit is k1 + 1
    /// for every document length. Block maxima stored in postings are tighter
    /// because they are computed from actual scores.
    pub fn max_tf_norm(&self) -> f32 {
        self.k1 + 1.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldStats {
    pub doc_count: u32,
    pub avg_len: f32,
}

impl FieldStats {
    pub fn new(doc_count: u32, total_len: u64) -> Self {
        let avg = if doc_count == 0 {
            0.0
        } else {
            total_len as f32 / doc_count as f32
        };
        FieldStats {
            doc_count,
            avg_len: avg,
        }
    }

    pub fn idf(&self, bm25: &Bm25, doc_freq: u32) -> f32 {
        bm25.idf(self.doc_count, doc_freq)
    }

    /// Score for a single term occurrence, used for phrase frequency and for
    /// terms analyzed out of a longer query.
    pub fn score(&self, bm25: &Bm25, tf: u32, doc_len: u32, doc_freq: u32) -> f32 {
        bm25.score(tf, doc_len, self.avg_len, self.idf(bm25, doc_freq))
    }
}

/// Coordination factor: the fraction of positive query clauses that matched.
pub fn coord(matched: usize, total: usize) -> f32 {
    if total == 0 {
        1.0
    } else {
        matched as f32 / total as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn idf_golden() {
        let bm25 = Bm25::default();
        assert!(close(bm25.idf(10, 1), (1.0f32 + 9.5 / 1.5).ln()));
        assert!(close(bm25.idf(10, 10), (1.0f32 + 0.5 / 10.5).ln()));
        assert!(close(bm25.idf(0, 0), (1.0f32 + 1.5 / 0.5).ln()));
        assert!(bm25.idf(1000, 999) > 0.0);
    }

    #[test]
    fn tf_norm_golden_and_saturation() {
        let bm25 = Bm25::default();
        let avg = 100.0;
        assert!(close(bm25.tf_norm(1, 100, avg), 1.0 * 2.2 / (1.0 + 1.2)));
        assert!(close(bm25.tf_norm(10, 100, avg), 10.0 * 2.2 / (10.0 + 1.2)));
        assert!(close(
            bm25.tf_norm(1, 50, avg),
            2.2 / (1.0 + 1.2 * (0.25 + 0.375))
        ));
        let big = bm25.tf_norm(1_000_000, 100, avg);
        assert!(big < 2.2 && big > 2.19);
        assert!(close(bm25.max_tf_norm(), 2.2));
        assert!(bm25.max_tf_norm() >= bm25.tf_norm(1000, 100, avg));
        assert_eq!(bm25.tf_norm(1, 100, 0.0), bm25.tf_norm(1, 100, 1.0));
    }

    #[test]
    fn longer_documents_score_lower_for_same_tf() {
        let bm25 = Bm25::default();
        let idf = bm25.idf(100, 5);
        let short = bm25.score(3, 20, 100.0, idf);
        let long = bm25.score(3, 400, 100.0, idf);
        assert!(short > long);
        assert_eq!(bm25.score(0, 20, 100.0, idf), 0.0);
    }

    #[test]
    fn custom_k_and_b() {
        let strict = Bm25 { k1: 0.0, b: 1.0 };
        assert!(close(strict.tf_norm(5, 100, 100.0), 1.0));
        let flat = Bm25 { k1: 2.0, b: 0.0 };
        assert!(close(
            flat.tf_norm(1, 10, 100.0),
            flat.tf_norm(1, 1000, 100.0)
        ));
    }

    #[test]
    fn field_stats_and_coord() {
        let stats = FieldStats::new(4, 1000);
        assert!(close(stats.avg_len, 250.0));
        assert_eq!(FieldStats::new(0, 0).avg_len, 0.0);
        assert!(close(coord(1, 4), 0.25));
        assert!(close(coord(0, 0), 1.0));
    }
}
