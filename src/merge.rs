// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Merge policy and segment merger. The policy groups segments into size
//! tiers (powers of two above `base_tier_docs`); a tier with at least
//! `max_segments_per_tier` segments is merged, and any segment whose deleted
//! share reaches `deletion_threshold` is rewritten on its own to expunge
//! tombstones. The merger streams postings term by term so memory stays
//! proportional to the longest postings list, not to the segments.

use crate::bitset::BitSet;
use crate::bm25::Bm25;
use crate::docstore::DocStoreWriter;
use crate::error::Result;
use crate::postings::Posting;
use crate::schema::Schema;
use crate::segment::{NumericFieldData, Postings, Segment, SegmentData, TermData, TextFieldData};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentInfo {
    pub id: u64,
    pub docs: u32,
    pub deletes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MergePolicy {
    pub max_segments_per_tier: usize,
    pub base_tier_docs: u32,
    pub deletion_threshold: f32,
}

impl Default for MergePolicy {
    fn default() -> Self {
        MergePolicy {
            max_segments_per_tier: 4,
            base_tier_docs: 1_000,
            deletion_threshold: 0.2,
        }
    }
}

impl MergePolicy {
    pub fn tier(&self, docs: u32) -> u32 {
        let ratio = (docs.max(1) as f64 / self.base_tier_docs.max(1) as f64).max(1.0);
        ratio.log2().floor() as u32
    }

    /// Returns disjoint groups of segment ids to merge. Smaller tiers are
    /// planned first; a segment appears in at most one group.
    pub fn plan(&self, segments: &[SegmentInfo]) -> Vec<Vec<u64>> {
        let mut tiers: BTreeMap<u32, Vec<SegmentInfo>> = BTreeMap::new();
        for s in segments {
            tiers.entry(self.tier(s.docs)).or_default().push(*s);
        }
        let mut merges = Vec::new();
        let mut planned = std::collections::HashSet::new();
        for (_, tier) in tiers {
            if tier.len() >= self.max_segments_per_tier {
                let mut ids: Vec<u64> = tier.iter().map(|s| s.id).collect();
                ids.sort_unstable();
                for id in &ids {
                    planned.insert(*id);
                }
                merges.push(ids);
            }
        }
        let mut singles: Vec<u64> = segments
            .iter()
            .filter(|s| {
                !planned.contains(&s.id)
                    && s.deletes > 0
                    && s.docs >= self.base_tier_docs
                    && s.deletes as f32 / s.docs.max(1) as f32 >= self.deletion_threshold
            })
            .map(|s| s.id)
            .collect();
        singles.sort_unstable();
        merges.extend(singles.into_iter().map(|id| vec![id]));
        merges
    }
}

struct Source<'a> {
    segment: &'a Segment,
    alive: &'a BitSet,
    remap: Vec<u32>,
}

/// Merges segments into one, dropping deleted documents. Global document ids
/// are preserved; only segment-local ids change.
pub fn merge_segments(
    sources: &[(&Segment, &BitSet)],
    schema: &Schema,
    bm25: &Bm25,
) -> Result<SegmentData> {
    let mut doc_ids = Vec::new();
    let mut srcs: Vec<Source<'_>> = Vec::with_capacity(sources.len());
    for &(segment, alive) in sources {
        let mut remap = vec![u32::MAX; segment.doc_count() as usize];
        for local in 0..segment.doc_count() {
            if !alive.get(local as usize) {
                continue;
            }
            remap[local as usize] = doc_ids.len() as u32;
            doc_ids.push(segment.id(local));
        }
        srcs.push(Source {
            segment,
            alive,
            remap,
        });
    }
    let total = doc_ids.len() as u32;
    let mut text: Vec<TextFieldData> = schema
        .text_fields
        .iter()
        .map(|f| TextFieldData {
            name: f.name.clone(),
            boost: f.boost,
            lengths: Vec::with_capacity(total as usize),
            stats: crate::bm25::FieldStats::new(0, 0),
            terms: Vec::new(),
        })
        .collect();
    for (fi, field) in text.iter_mut().enumerate() {
        for source in &srcs {
            let lengths = &source.segment.text[fi].lengths;
            for local in 0..source.segment.doc_count() {
                if source.alive.get(local as usize) {
                    field.lengths.push(lengths[local as usize]);
                }
            }
        }
        field.terms = merge_field_terms(&srcs, fi, total);
    }
    let mut numeric: Vec<NumericFieldData> = schema
        .numeric_fields
        .iter()
        .map(|n| NumericFieldData {
            name: n.clone(),
            entries: Vec::new(),
        })
        .collect();
    for (ni, column) in numeric.iter_mut().enumerate() {
        for source in &srcs {
            let seg_col = &source.segment.numeric[ni];
            for (value, local) in seg_col.values.iter().zip(&seg_col.docs) {
                let new_local = source.remap[*local as usize];
                if new_local != u32::MAX {
                    column.entries.push((*value, new_local));
                }
            }
        }
    }
    let mut store = DocStoreWriter::for_schema(schema);
    let ctx = crate::error::Ctx { path: "merge" };
    for ci in 0..store.columns.len() {
        for source in &srcs {
            let records = source
                .segment
                .store
                .column_records(&source.segment.bytes, ci, &ctx)?;
            for (local, record) in records.into_iter().enumerate() {
                if source.alive.get(local) {
                    store.columns[ci].push_raw(record);
                }
            }
        }
    }
    store.rows = total;
    Ok(SegmentData {
        doc_ids,
        text,
        numeric,
        store,
    }
    .finalize(bm25))
}

fn merge_field_terms(sources: &[Source<'_>], field: usize, total: u32) -> Vec<TermData> {
    let mut terms = Vec::new();
    let mut cursors: Vec<(usize, usize)> = (0..sources.len()).map(|i| (i, 0)).collect();
    let _ = total;
    loop {
        let mut min_term: Option<&str> = None;
        for &(si, ti) in &cursors {
            if let Some(entry) = sources[si].segment.text[field].terms.get(ti) {
                match min_term {
                    None => min_term = Some(&entry.term),
                    Some(t) if entry.term.as_str() < t => min_term = Some(&entry.term),
                    _ => {}
                }
            }
        }
        let Some(term) = min_term else {
            break;
        };
        let mut postings: Vec<Posting> = Vec::new();
        for &(si, ti) in &cursors {
            let source = &sources[si];
            if source.segment.text[field]
                .terms
                .get(ti)
                .map(|e| e.term.as_str())
                != Some(term)
            {
                continue;
            }
            if let Ok(mut cursor) = source.segment.postings_at(field, ti) {
                while let Some(local) = cursor.doc() {
                    let new_local = source.remap[local as usize];
                    if new_local != u32::MAX {
                        postings.push(Posting {
                            doc: new_local,
                            positions: cursor.positions().to_vec(),
                        });
                    }
                    cursor.advance();
                }
            }
        }
        terms.push(TermData {
            term: term.to_string(),
            doc_freq: 0,
            max_score: 0.0,
            postings: Postings::Raw(postings),
        });
        for cursor in &mut cursors {
            let (si, ti) = *cursor;
            if sources[si].segment.text[field]
                .terms
                .get(ti)
                .map(|e| e.term.as_str())
                == Some(term)
            {
                cursor.1 += 1;
            }
        }
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: u64, docs: u32, deletes: u32) -> SegmentInfo {
        SegmentInfo { id, docs, deletes }
    }

    #[test]
    fn policy_merges_full_tiers_and_heavily_deleted_segments() {
        let policy = MergePolicy::default();
        assert_eq!(policy.tier(0), 0);
        assert_eq!(policy.tier(999), 0);
        assert_eq!(policy.tier(1000), 0);
        assert_eq!(policy.tier(2500), 1);
        assert_eq!(policy.tier(9000), 3);
        let plan = policy.plan(&[
            info(1, 500, 0),
            info(2, 800, 0),
            info(3, 900, 0),
            info(4, 700, 0),
            info(5, 3000, 0),
            info(6, 10000, 3000),
            info(7, 2000000, 100),
        ]);
        assert_eq!(plan, vec![vec![1, 2, 3, 4], vec![6]]);
        assert!(policy.plan(&[info(1, 500, 0), info(2, 800, 0)]).is_empty());
    }
}
