// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Top-k collection over a scorer, skipping tombstoned documents. The
//! threshold fed to `next_candidate` is the current k-th score once the heap
//! is full; with `track_total` the threshold stays at zero so every matching
//! document is visited and the hit count is exact.

use crate::bitset::BitSet;
use crate::scorer::Scorer;
use std::collections::BinaryHeap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub score: f32,
    pub local: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopDocs {
    pub hits: Vec<Hit>,
    pub total: u64,
    pub total_is_exact: bool,
    pub scored: u64,
}

impl TopDocs {
    pub fn merge(mut self, mut other: TopDocs, k: usize) -> TopDocs {
        self.hits.append(&mut other.hits);
        self.hits
            .sort_by(|a, b| b.score.total_cmp(&a.score).then(a.local.cmp(&b.local)));
        self.hits.truncate(k);
        self.total += other.total;
        self.total_is_exact &= other.total_is_exact;
        self.scored += other.scored;
        self
    }
}

#[derive(Clone, Copy)]
struct Entry {
    score: f32,
    local: u32,
}

// The heap's root must be the worst retained hit, so lower scores (and, on
// ties, higher document ids) order as Greater.
impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.score == other.score && self.local == other.local
    }
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Entry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.local.cmp(&other.local))
    }
}

pub fn collect(scorer: &mut dyn Scorer, k: usize, deleted: &BitSet, track_total: bool) -> TopDocs {
    let mut heap: BinaryHeap<Entry> = BinaryHeap::with_capacity(k.min(1024));
    let mut total = 0u64;
    let mut scored = 0u64;
    let capacity = k.max(1);
    loop {
        let threshold = if track_total || heap.len() < capacity {
            f32::NEG_INFINITY
        } else {
            heap.peek().map(|e| e.score).unwrap_or(f32::NEG_INFINITY)
        };
        let Some((doc, bound)) = scorer.next_candidate(threshold) else {
            break;
        };
        let alive = !deleted.get(doc as usize);
        if alive && (track_total || bound > threshold) {
            let score = scorer.score();
            scored += 1;
            if track_total {
                total += 1;
            }
            let entry = Entry { score, local: doc };
            if heap.len() < capacity {
                heap.push(entry);
            } else if heap.peek().map(|worst| entry < *worst).unwrap_or(true) {
                heap.pop();
                heap.push(entry);
            }
        }
        scorer.advance();
    }
    let mut hits: Vec<Hit> = heap
        .into_iter()
        .map(|e| Hit {
            score: e.score,
            local: e.local,
        })
        .collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.local.cmp(&b.local)));
    hits.truncate(k);
    TopDocs {
        hits,
        total: if track_total { total } else { scored },
        total_is_exact: track_total,
        scored,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scorer::ConstScorer;

    #[test]
    fn collector_respects_k_and_deletions() {
        let mut scorer = ConstScorer::new(vec![5, 1, 9, 3, 7], 1.0);
        let mut deleted = BitSet::default();
        deleted.set(9);
        let top = collect(&mut scorer, 2, &deleted, false);
        assert_eq!(top.hits.iter().map(|h| h.local).collect::<Vec<_>>(), [1, 3]);
        let mut scorer = ConstScorer::new(vec![5, 1, 9, 3, 7], 1.0);
        let top = collect(&mut scorer, 10, &deleted, true);
        assert_eq!(top.total, 4);
        assert!(top.total_is_exact);
        let mut scorer = ConstScorer::new(vec![5, 1], 1.0);
        let top = collect(&mut scorer, 0, &BitSet::default(), false);
        assert!(top.hits.is_empty());
    }
}
