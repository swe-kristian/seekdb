// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Scorers produce (local doc id, score) pairs in document order with two
//! upper bounds: `max_score` over everything the scorer can still produce and
//! `block_max` over the postings block it currently sits in. Block-max WAND
//! lives in [`DisjunctionScorer::next_candidate`], which the top-k collector
//! drives with its current k-th score.

use crate::bm25::{coord, Bm25};
use crate::postings::PostingsCursor;
use crate::segment::Segment;

pub trait Scorer {
    fn doc(&self) -> Option<u32>;
    fn advance(&mut self) -> Option<u32>;
    fn seek(&mut self, target: u32) -> Option<u32>;
    fn score(&self) -> f32;
    fn max_score(&self) -> f32;
    fn block_max(&self) -> f32;
    fn block_last(&self) -> Option<u32>;
    fn cost(&self) -> u64;

    /// Returns the next document worth scoring plus an upper bound on its
    /// score. Scorers that cannot prune return every document with an
    /// infinite bound; the disjunction overrides this with WAND.
    fn next_candidate(&mut self, _threshold: f32) -> Option<(u32, f32)> {
        self.doc().map(|d| (d, f32::INFINITY))
    }
}

fn min_doc<'a>(children: impl Iterator<Item = &'a Box<dyn Scorer + 'a>>) -> Option<u32> {
    children.filter_map(|c| c.doc()).min()
}

pub struct TermScorer<'a> {
    cursor: PostingsCursor<'a>,
    lengths: &'a [u32],
    avg_len: f32,
    idf: f32,
    bm25: Bm25,
    boost: f32,
    max: f32,
}

impl<'a> TermScorer<'a> {
    pub fn new(
        cursor: PostingsCursor<'a>,
        segment: &'a Segment,
        field: usize,
        doc_freq: u32,
        term_max: f32,
    ) -> Self {
        let f = &segment.text[field];
        TermScorer {
            idf: f.stats.idf(&Bm25 { k1: 1.2, b: 0.75 }, doc_freq),
            bm25: Bm25 { k1: 1.2, b: 0.75 },
            lengths: &f.lengths,
            avg_len: f.stats.avg_len,
            boost: f.boost,
            max: term_max * f.boost,
            cursor,
        }
    }

    pub fn with_bm25(mut self, bm25: Bm25) -> Self {
        self.bm25 = bm25;
        self
    }

    pub fn cursor(&self) -> &PostingsCursor<'a> {
        &self.cursor
    }
}

impl Scorer for TermScorer<'_> {
    fn doc(&self) -> Option<u32> {
        self.cursor.doc()
    }
    fn advance(&mut self) -> Option<u32> {
        self.cursor.advance()
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        self.cursor.seek(target)
    }
    fn score(&self) -> f32 {
        match self.cursor.doc() {
            Some(d) => {
                let len = self.lengths[d as usize];
                self.boost
                    * self
                        .bm25
                        .score(self.cursor.freq(), len, self.avg_len, self.idf)
            }
            None => 0.0,
        }
    }
    fn max_score(&self) -> f32 {
        if self.cursor.doc().is_some() {
            self.max
        } else {
            0.0
        }
    }
    fn block_max(&self) -> f32 {
        self.boost * self.cursor.block_max()
    }
    fn block_last(&self) -> Option<u32> {
        self.cursor.block_last()
    }
    fn cost(&self) -> u64 {
        u64::from(self.cursor.doc_count())
    }
}

pub struct MatchAllScorer {
    doc_count: u32,
    cur: Option<u32>,
    score: f32,
}

impl MatchAllScorer {
    pub fn new(doc_count: u32, boost: f32) -> Self {
        MatchAllScorer {
            doc_count,
            cur: if doc_count > 0 { Some(0) } else { None },
            score: boost,
        }
    }
}

impl Scorer for MatchAllScorer {
    fn doc(&self) -> Option<u32> {
        self.cur
    }
    fn advance(&mut self) -> Option<u32> {
        self.cur = self
            .cur
            .and_then(|d| (d + 1 < self.doc_count).then_some(d + 1));
        self.cur
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        self.cur = if target < self.doc_count {
            Some(target)
        } else {
            None
        };
        self.cur
    }
    fn score(&self) -> f32 {
        self.score
    }
    fn max_score(&self) -> f32 {
        if self.cur.is_some() {
            self.score
        } else {
            0.0
        }
    }
    fn block_max(&self) -> f32 {
        self.max_score()
    }
    fn block_last(&self) -> Option<u32> {
        self.cur
            .map(|d| ((d / 128) + 1) * 128 - 1)
            .filter(|d| *d != u32::MAX)
    }
    fn cost(&self) -> u64 {
        u64::from(self.doc_count)
    }
}

/// Sorted document list with a constant score (range queries, expansions).
pub struct ConstScorer {
    docs: Vec<u32>,
    idx: usize,
    score: f32,
}

impl ConstScorer {
    pub fn new(mut docs: Vec<u32>, score: f32) -> Self {
        docs.sort_unstable();
        docs.dedup();
        ConstScorer {
            docs,
            idx: 0,
            score,
        }
    }
}

impl Scorer for ConstScorer {
    fn doc(&self) -> Option<u32> {
        self.docs.get(self.idx).copied()
    }
    fn advance(&mut self) -> Option<u32> {
        if self.idx < self.docs.len() {
            self.idx += 1;
        }
        self.doc()
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        self.idx = self.docs.partition_point(|&d| d < target);
        self.doc()
    }
    fn score(&self) -> f32 {
        self.score
    }
    fn max_score(&self) -> f32 {
        if self.doc().is_some() {
            self.score
        } else {
            0.0
        }
    }
    fn block_max(&self) -> f32 {
        self.max_score()
    }
    fn block_last(&self) -> Option<u32> {
        self.doc()?;
        let block_end = (self.idx / 128 + 1) * 128;
        Some(self.docs[block_end.saturating_sub(1).min(self.docs.len() - 1)])
    }
    fn cost(&self) -> u64 {
        (self.docs.len() - self.idx.min(self.docs.len())) as u64
    }
}

/// Scales another scorer by a constant (query `^boost`).
pub struct BoostedScorer<'a> {
    pub inner: Box<dyn Scorer + 'a>,
    pub factor: f32,
}

impl Scorer for BoostedScorer<'_> {
    fn doc(&self) -> Option<u32> {
        self.inner.doc()
    }
    fn advance(&mut self) -> Option<u32> {
        self.inner.advance()
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        self.inner.seek(target)
    }
    fn score(&self) -> f32 {
        self.inner.score() * self.factor
    }
    fn max_score(&self) -> f32 {
        self.inner.max_score() * self.factor
    }
    fn block_max(&self) -> f32 {
        self.inner.block_max() * self.factor
    }
    fn block_last(&self) -> Option<u32> {
        self.inner.block_last()
    }
    fn cost(&self) -> u64 {
        self.inner.cost()
    }
    fn next_candidate(&mut self, threshold: f32) -> Option<(u32, f32)> {
        self.inner.next_candidate(threshold / self.factor)
    }
}

/// Conjunction: every child must match; scores add up.
pub struct ConjunctionScorer<'a> {
    children: Vec<Box<dyn Scorer + 'a>>,
}

impl<'a> ConjunctionScorer<'a> {
    pub fn new(children: Vec<Box<dyn Scorer + 'a>>) -> Self {
        let start = children.iter().filter_map(|c| c.doc()).min().unwrap_or(0);
        let mut scorer = ConjunctionScorer { children };
        scorer.sync(start);
        scorer
    }

    fn sync(&mut self, target: u32) -> Option<u32> {
        let mut target = target;
        loop {
            let mut max = target;
            for child in &mut self.children {
                if child.doc().map_or(true, |d| d < target) {
                    child.seek(target);
                }
                match child.doc() {
                    Some(d) if d > max => max = d,
                    Some(_) => {}
                    None => return None,
                }
            }
            if max == target {
                return Some(target);
            }
            target = max;
        }
    }
}

impl Scorer for ConjunctionScorer<'_> {
    fn doc(&self) -> Option<u32> {
        let first = self.children.first()?.doc()?;
        if self.children.iter().all(|c| c.doc() == Some(first)) {
            Some(first)
        } else {
            None
        }
    }
    fn advance(&mut self) -> Option<u32> {
        let cur = min_doc(self.children.iter())?;
        for child in &mut self.children {
            if child.doc() == Some(cur) {
                child.advance();
            }
        }
        let next = min_doc(self.children.iter())?;
        self.sync(next)
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        self.sync(target)
    }
    fn score(&self) -> f32 {
        self.children.iter().map(|c| c.score()).sum()
    }
    fn max_score(&self) -> f32 {
        if self.children.iter().any(|c| c.doc().is_none()) {
            0.0
        } else {
            self.children.iter().map(|c| c.max_score()).sum()
        }
    }
    fn block_max(&self) -> f32 {
        self.children.iter().map(|c| c.block_max()).sum()
    }
    fn block_last(&self) -> Option<u32> {
        self.children.iter().filter_map(|c| c.block_last()).min()
    }
    fn cost(&self) -> u64 {
        self.children.iter().map(|c| c.cost()).min().unwrap_or(0)
    }
}

/// Disjunction (OR). When `wand` is on, `next_candidate` runs block-max WAND:
/// children are sorted by document, the pivot is the first child whose
/// cumulative global maximum exceeds the threshold, children before the pivot
/// are seeked forward, and the per-document block-max sum decides whether the
/// aligned document is worth scoring.
pub struct DisjunctionScorer<'a> {
    children: Vec<Box<dyn Scorer + 'a>>,
    wand: bool,
}

impl<'a> DisjunctionScorer<'a> {
    pub fn new(children: Vec<Box<dyn Scorer + 'a>>, wand: bool) -> Self {
        DisjunctionScorer { children, wand }
    }

    pub fn children(&self) -> &[Box<dyn Scorer + 'a>] {
        &self.children
    }

    pub fn into_children(self) -> Vec<Box<dyn Scorer + 'a>> {
        self.children
    }

    fn sum_at(&self, doc: u32, f: impl Fn(&Box<dyn Scorer + 'a>) -> f32) -> f32 {
        self.children
            .iter()
            .filter(|c| c.doc() == Some(doc))
            .map(f)
            .sum()
    }
}

impl Scorer for DisjunctionScorer<'_> {
    fn doc(&self) -> Option<u32> {
        min_doc(self.children.iter())
    }
    fn advance(&mut self) -> Option<u32> {
        let cur = min_doc(self.children.iter())?;
        for child in &mut self.children {
            if child.doc() == Some(cur) {
                child.advance();
            }
        }
        min_doc(self.children.iter())
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        for child in &mut self.children {
            if child.doc().map_or(false, |d| d < target) {
                child.seek(target);
            }
        }
        min_doc(self.children.iter())
    }
    fn score(&self) -> f32 {
        match min_doc(self.children.iter()) {
            Some(d) => self.sum_at(d, |c| c.score()),
            None => 0.0,
        }
    }
    fn max_score(&self) -> f32 {
        self.children.iter().map(|c| c.max_score()).sum()
    }
    fn block_max(&self) -> f32 {
        self.children.iter().map(|c| c.block_max()).sum()
    }
    fn block_last(&self) -> Option<u32> {
        self.children.iter().filter_map(|c| c.block_last()).min()
    }
    fn cost(&self) -> u64 {
        self.children.iter().map(|c| c.cost()).sum()
    }
    fn next_candidate(&mut self, threshold: f32) -> Option<(u32, f32)> {
        if !self.wand {
            return self.doc().map(|d| (d, f32::INFINITY));
        }
        loop {
            let mut order: Vec<usize> = (0..self.children.len()).collect();
            order.sort_by_key(|&i| self.children[i].doc().unwrap_or(u32::MAX));
            self.children[order[0]].doc()?;
            let mut bound = 0.0f32;
            let mut pivot = None;
            for &i in &order {
                bound += self.children[i].max_score();
                if bound > threshold {
                    pivot = self.children[i].doc();
                    break;
                }
            }
            let pivot_doc = pivot?;
            if self
                .children
                .iter()
                .any(|c| c.doc().map_or(false, |d| d < pivot_doc))
            {
                for child in &mut self.children {
                    if child.doc().map_or(false, |d| d < pivot_doc) {
                        child.seek(pivot_doc);
                    }
                }
                continue;
            }
            let block_bound = self.sum_at(pivot_doc, |c| c.block_max());
            if block_bound <= threshold {
                for child in &mut self.children {
                    if child.doc() == Some(pivot_doc) {
                        child.advance();
                    }
                }
                continue;
            }
            return Some((pivot_doc, block_bound));
        }
    }
}

/// Phrase: all terms must occur in consecutive positions. The phrase frequency
/// drives BM25 with the sum of the terms' idf values. Documents where the
/// terms co-occur but not adjacently are skipped inside `sync`.
pub struct PhraseScorer<'a> {
    children: Vec<TermScorer<'a>>,
    offsets: Vec<u32>,
    idf_sum: f32,
    bm25: Bm25,
    avg_len: f32,
    boost: f32,
}

impl<'a> PhraseScorer<'a> {
    /// `offsets[i]` is the position of term i relative to the first term;
    /// stop words removed by the analyzer leave gaps larger than one.
    pub fn new(children: Vec<TermScorer<'a>>, offsets: Vec<u32>, boost: f32) -> Self {
        let idf_sum: f32 = children.iter().map(|c| c.idf).sum();
        let bm25 = children.first().map(|c| c.bm25).unwrap_or_default();
        let avg_len = children.first().map(|c| c.avg_len).unwrap_or(0.0);
        let mut scorer = PhraseScorer {
            children,
            offsets,
            idf_sum,
            bm25,
            avg_len,
            boost,
        };
        let start = scorer
            .children
            .iter()
            .filter_map(|c| c.doc())
            .min()
            .unwrap_or(0);
        scorer.sync(start);
        scorer
    }

    fn sync(&mut self, target: u32) -> Option<u32> {
        let mut target = target;
        loop {
            let mut max = target;
            for child in &mut self.children {
                if child.doc().map_or(true, |d| d < target) {
                    child.seek(target);
                }
                match child.doc() {
                    Some(d) if d > max => max = d,
                    Some(_) => {}
                    None => return None,
                }
            }
            if max != target {
                target = max;
                continue;
            }
            if self.count_phrases() > 0 {
                return Some(target);
            }
            for child in &mut self.children {
                child.advance();
            }
            target = self.children.iter().filter_map(|c| c.doc()).min()?;
        }
    }

    pub fn count_phrases(&self) -> u32 {
        let Some(first) = self.children.first() else {
            return 0;
        };
        let mut count = 0u32;
        for &start in first.cursor().positions() {
            let mut ok = true;
            for (i, child) in self.children.iter().enumerate().skip(1) {
                if child
                    .cursor()
                    .positions()
                    .binary_search(&(start + self.offsets[i]))
                    .is_err()
                {
                    ok = false;
                    break;
                }
            }
            if ok {
                count += 1;
            }
        }
        count
    }
}

impl Scorer for PhraseScorer<'_> {
    fn doc(&self) -> Option<u32> {
        let first = self.children.first()?.doc()?;
        if self.children.iter().all(|c| c.doc() == Some(first)) {
            Some(first)
        } else {
            None
        }
    }
    fn advance(&mut self) -> Option<u32> {
        let cur = self.children.iter().filter_map(|c| c.doc()).min()?;
        for child in &mut self.children {
            if child.doc() == Some(cur) {
                child.advance();
            }
        }
        let next = self.children.iter().filter_map(|c| c.doc()).min()?;
        self.sync(next)
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        self.sync(target)
    }
    fn score(&self) -> f32 {
        let Some(doc) = self.doc() else {
            return 0.0;
        };
        let count = self.count_phrases();
        if count == 0 {
            return 0.0;
        }
        let len = self.children[0].lengths[doc as usize];
        self.boost * self.bm25.score(count, len, self.avg_len, self.idf_sum)
    }
    fn max_score(&self) -> f32 {
        if self.children.iter().any(|c| c.doc().is_none()) {
            0.0
        } else {
            self.boost * self.children.iter().map(|c| c.max_score()).sum::<f32>()
        }
    }
    fn block_max(&self) -> f32 {
        self.boost * self.children.iter().map(|c| c.block_max()).sum::<f32>()
    }
    fn block_last(&self) -> Option<u32> {
        self.children.iter().filter_map(|c| c.block_last()).min()
    }
    fn cost(&self) -> u64 {
        self.children.iter().map(|c| c.cost()).min().unwrap_or(0)
    }
}

/// Boolean query: optional must (AND), optional should (OR), and exclusions.
/// Score is the sum of matching positive clauses times the coordination
/// factor `matched / positive_clauses`.
pub struct BooleanScorer<'a> {
    pub must: Option<Box<dyn Scorer + 'a>>,
    pub should: Option<Box<dyn Scorer + 'a>>,
    pub must_not: Vec<Box<dyn Scorer + 'a>>,
    pub positive: usize,
}

impl<'a> BooleanScorer<'a> {
    pub fn new(
        must: Option<Box<dyn Scorer + 'a>>,
        should: Option<Box<dyn Scorer + 'a>>,
        must_not: Vec<Box<dyn Scorer + 'a>>,
        positive: usize,
    ) -> Self {
        let mut scorer = BooleanScorer {
            must,
            should,
            must_not,
            positive,
        };
        scorer.land();
        scorer
    }

    fn primary(&self) -> Option<&Box<dyn Scorer + 'a>> {
        self.must.as_ref().or(self.should.as_ref())
    }

    fn land(&mut self) -> Option<u32> {
        loop {
            let doc = self.primary()?.doc()?;
            if self.must.is_some() {
                if let Some(should) = &mut self.should {
                    if should.doc().map_or(false, |d| d < doc) {
                        should.seek(doc);
                    }
                }
            }
            let excluded = self.must_not.iter_mut().any(|not| {
                if not.doc().map_or(false, |d| d < doc) {
                    not.seek(doc);
                }
                not.doc() == Some(doc)
            });
            if excluded {
                if let Some(m) = &mut self.must {
                    m.advance();
                } else if let Some(s) = &mut self.should {
                    s.advance();
                }
                continue;
            }
            return Some(doc);
        }
    }

    fn matched(&self, doc: u32) -> usize {
        let mut n = 0;
        if self.must.as_ref().map_or(false, |m| m.doc() == Some(doc)) {
            n += 1;
        }
        if self.should.as_ref().map_or(false, |s| s.doc() == Some(doc)) {
            n += 1;
        }
        n
    }
}

impl Scorer for BooleanScorer<'_> {
    fn doc(&self) -> Option<u32> {
        self.primary()?.doc()
    }
    fn advance(&mut self) -> Option<u32> {
        if let Some(m) = &mut self.must {
            m.advance();
        } else if let Some(s) = &mut self.should {
            s.advance();
        }
        self.land()
    }
    fn seek(&mut self, target: u32) -> Option<u32> {
        if let Some(m) = &mut self.must {
            m.seek(target);
        } else if let Some(s) = &mut self.should {
            s.seek(target);
        }
        self.land()
    }
    fn score(&self) -> f32 {
        let Some(doc) = self.doc() else {
            return 0.0;
        };
        let mut sum = 0.0;
        if self.must.as_ref().map_or(false, |m| m.doc() == Some(doc)) {
            sum += self.must.as_ref().map(|m| m.score()).unwrap_or(0.0);
        }
        if self.should.as_ref().map_or(false, |s| s.doc() == Some(doc)) {
            sum += self.should.as_ref().map(|s| s.score()).unwrap_or(0.0);
        }
        sum * coord(self.matched(doc), self.positive)
    }
    fn max_score(&self) -> f32 {
        self.must.as_ref().map(|m| m.max_score()).unwrap_or(0.0)
            + self.should.as_ref().map(|s| s.max_score()).unwrap_or(0.0)
    }
    fn block_max(&self) -> f32 {
        self.must.as_ref().map(|m| m.block_max()).unwrap_or(0.0)
            + self.should.as_ref().map(|s| s.block_max()).unwrap_or(0.0)
    }
    fn block_last(&self) -> Option<u32> {
        self.must
            .as_ref()
            .map(|m| m.block_last())
            .or_else(|| self.should.as_ref().map(|s| s.block_last()))
            .flatten()
    }
    fn cost(&self) -> u64 {
        self.primary().map(|p| p.cost()).unwrap_or(0)
    }
    fn next_candidate(&mut self, threshold: f32) -> Option<(u32, f32)> {
        if self.must.is_none() && self.must_not.is_empty() {
            if let Some(should) = &mut self.should {
                let got = should.next_candidate(threshold)?;
                return Some(got);
            }
        }
        self.doc().map(|d| (d, f32::INFINITY))
    }
}
