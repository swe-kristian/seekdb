// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Query execution. Each query node becomes a scorer per segment; top-k hits
//! from every segment are merged by score, then stored documents are fetched
//! and optionally highlighted. Terms are analyzed exactly like indexed text.

use crate::collector::{collect, TopDocs};
use crate::error::{Result, SeekError};
use crate::highlight::Highlighter;
use crate::query::{Bound, QueryKind, QueryNode};
use crate::scorer::{
    BooleanScorer, BoostedScorer, ConjunctionScorer, ConstScorer, DisjunctionScorer,
    MatchAllScorer, PhraseScorer, Scorer, TermScorer,
};
use crate::segment::Segment;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq)]
pub struct SearchOptions {
    pub k: usize,
    pub track_total: bool,
    pub highlight: bool,
    pub highlighter: Highlighter,
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions {
            k: 10,
            track_total: false,
            highlight: false,
            highlighter: Highlighter::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub score: f32,
    pub doc: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchResult {
    pub total: u64,
    pub total_is_exact: bool,
    pub hits: Vec<Hit>,
    pub took_ms: f64,
    pub segments_searched: usize,
    pub matched_terms: Vec<String>,
}

pub struct Searcher<'a> {
    pub segments: &'a [std::sync::Arc<Segment>],
    pub deleted: &'a [crate::bitset::BitSet],
    pub settings: &'a crate::schema::IndexSettings,
}

impl Searcher<'_> {
    pub fn search(&self, query: &QueryNode, opts: &SearchOptions) -> Result<SearchResult> {
        let started = std::time::Instant::now();
        let mut matched_terms = BTreeSet::new();
        let mut merged = TopDocs::default();
        let mut searched = 0;
        for (segment, deleted) in self.segments.iter().zip(self.deleted) {
            let Some(mut scorer) = self.scorer(segment, query, &mut matched_terms, true)? else {
                continue;
            };
            searched += 1;
            let top = collect(scorer.as_mut(), opts.k, deleted, opts.track_total);
            merged = merged.merge(top, opts.k);
        }
        let mut hits = Vec::with_capacity(merged.hits.len());
        for hit in merged.hits {
            let segment = self
                .segments
                .iter()
                .find(|s| s.doc_ids.get(hit.local as usize).is_some())
                .ok_or_else(|| SeekError::corrupt("index", "hit references a missing segment"))?;
            let mut doc = segment.document(hit.local)?;
            if opts.highlight {
                let object = doc
                    .as_object_mut()
                    .ok_or_else(|| SeekError::corrupt("index", "document is not an object"))?;
                let mut highlights = serde_json::Map::new();
                for (fi, field) in self.settings.schema.text_fields.iter().enumerate() {
                    let Some(column) = segment.text_column(&field.name) else {
                        continue;
                    };
                    if let Some(text) = segment.stored_text(hit.local, column)? {
                        let snippet = opts.highlighter.highlight(
                            &text,
                            &matched_terms,
                            &self.settings.tokenizer(),
                        );
                        let _ = fi;
                        highlights.insert(field.name.clone(), Value::String(snippet));
                    }
                }
                if !highlights.is_empty() {
                    object.insert("_highlight".to_string(), Value::Object(highlights));
                }
            }
            hits.push(Hit {
                score: hit.score,
                doc,
            });
        }
        Ok(SearchResult {
            total: merged.total,
            total_is_exact: merged.total_is_exact,
            hits,
            took_ms: started.elapsed().as_secs_f64() * 1000.0,
            segments_searched: searched,
            matched_terms: matched_terms.into_iter().collect(),
        })
    }

    fn field_index(&self, _segment: &Segment, field: &Option<String>) -> Result<usize> {
        let name = field
            .as_deref()
            .unwrap_or_else(|| self.settings.schema.default_field());
        if let Some(n) = self.settings.schema.numeric_index(name) {
            let _ = n;
            return Err(SeekError::InvalidArgument(format!(
                "field {name:?} is numeric; only range queries can target it"
            )));
        }
        self.settings
            .schema
            .text_index(name)
            .ok_or_else(|| SeekError::InvalidArgument(format!("unknown field {name:?}")))
    }

    fn term_scorer<'s>(
        &self,
        segment: &'s Segment,
        field: usize,
        term: &str,
        boost: f32,
        terms_out: &mut BTreeSet<String>,
    ) -> Option<Box<dyn Scorer + 's>> {
        let index = segment.find_term(field, term)?;
        let entry = &segment.text[field].terms[index];
        let max_score = entry.max_score;
        let doc_freq = entry.doc_freq;
        let cursor = segment.postings_at(field, index).ok()?;
        terms_out.insert(term.to_string());
        let scorer = TermScorer::new(cursor, segment, field, doc_freq, max_score)
            .with_bm25(self.settings.bm25);
        Some(if boost != 1.0 {
            Box::new(BoostedScorer {
                inner: Box::new(scorer),
                factor: boost,
            }) as Box<dyn Scorer + 's>
        } else {
            Box::new(scorer)
        })
    }

    fn analyze_term(&self, text: &str) -> Vec<String> {
        self.settings
            .tokenizer()
            .split(text)
            .into_iter()
            .filter_map(|(raw, _, _)| self.settings.tokenizer().analyze_for_query(raw))
            .collect()
    }

    fn scorer<'s>(
        &self,
        segment: &'s Segment,
        node: &QueryNode,
        terms_out: &mut BTreeSet<String>,
        top: bool,
    ) -> Result<Option<Box<dyn Scorer + 's>>> {
        let boost = node.boost;
        let bm25 = self.settings.bm25;
        let made: Option<Box<dyn Scorer + 's>> = match &node.kind {
            QueryKind::MatchAll => Some(Box::new(MatchAllScorer::new(segment.doc_count(), boost))),
            QueryKind::Term { field, text } => {
                let field = self.field_index(segment, field)?;
                let parts = self.analyze_term(text);
                if parts.is_empty() {
                    return Ok(None);
                }
                let mut scorers: Vec<Box<dyn Scorer + 's>> = Vec::new();
                for part in parts {
                    match self.term_scorer(segment, field, &part, boost, terms_out) {
                        Some(s) => scorers.push(s),
                        None => return Ok(None),
                    }
                }
                if scorers.len() == 1 {
                    scorers.pop()
                } else {
                    Some(Box::new(ConjunctionScorer::new(scorers)))
                }
            }
            QueryKind::Phrase { field, text } => {
                let field = self.field_index(segment, field)?;
                let tokens = self.settings.tokenizer().tokenize(text);
                let tokens: Vec<_> = tokens.into_iter().filter(|t| !t.text.is_empty()).collect();
                if tokens.is_empty() {
                    return Ok(None);
                }
                let mut children = Vec::new();
                let mut offsets = Vec::new();
                let base = tokens[0].position;
                for token in &tokens {
                    let index = segment.find_term(field, &token.text);
                    let Some(index) = index else {
                        return Ok(None);
                    };
                    let entry = &segment.text[field].terms[index];
                    let (doc_freq, max_score) = (entry.doc_freq, entry.max_score);
                    let Ok(cursor) = segment.postings_at(field, index) else {
                        return Ok(None);
                    };
                    terms_out.insert(token.text.clone());
                    children.push(
                        TermScorer::new(cursor, segment, field, doc_freq, max_score)
                            .with_bm25(bm25),
                    );
                    offsets.push(token.position - base);
                }
                if children.len() == 1 {
                    let scorer = children.pop().expect("one child");
                    Some(if boost != 1.0 {
                        Box::new(BoostedScorer {
                            inner: Box::new(scorer),
                            factor: boost,
                        }) as Box<dyn Scorer + 's>
                    } else {
                        Box::new(scorer)
                    })
                } else {
                    Some(Box::new(PhraseScorer::new(children, offsets, boost)))
                }
            }
            QueryKind::Prefix { field, prefix } => {
                let field = self.field_index(segment, field)?;
                let prefix = prefix.to_lowercase();
                let range = crate::dictionary::prefix_range(&segment.text[field].terms, &prefix);
                let mut scorers: Vec<Box<dyn Scorer + 's>> = Vec::new();
                for index in range {
                    let term = segment.text[field].terms[index].term.clone();
                    if let Some(s) = self.term_scorer(segment, field, &term, boost, terms_out) {
                        scorers.push(s);
                    }
                }
                if scorers.is_empty() {
                    None
                } else {
                    Some(Box::new(DisjunctionScorer::new(scorers, top)))
                }
            }
            QueryKind::Fuzzy {
                field,
                text,
                max_edits,
            } => {
                let field = self.field_index(segment, field)?;
                let text = text.to_lowercase();
                let matches =
                    crate::dictionary::fuzzy_matches(&segment.text[field].terms, &text, *max_edits);
                let mut scorers: Vec<Box<dyn Scorer + 's>> = Vec::new();
                for (index, _) in matches {
                    let term = segment.text[field].terms[index].term.clone();
                    if let Some(s) = self.term_scorer(segment, field, &term, boost, terms_out) {
                        scorers.push(s);
                    }
                }
                if scorers.is_empty() {
                    None
                } else {
                    Some(Box::new(DisjunctionScorer::new(scorers, top)))
                }
            }
            QueryKind::Range { field, lo, hi } => {
                let Some(ni) = self.settings.schema.numeric_index(field) else {
                    return Err(SeekError::InvalidArgument(format!(
                        "range query field {field:?} is not numeric"
                    )));
                };
                let column = segment
                    .numeric
                    .get(ni)
                    .ok_or_else(|| SeekError::corrupt(&segment.name, "missing numeric column"))?;
                let lo_idx = column.values.partition_point(|v| match lo {
                    Bound::Inclusive(b) => *v < *b,
                    Bound::Exclusive(b) => *v <= *b,
                    Bound::Open => false,
                });
                let hi_idx = column.values.partition_point(|v| match hi {
                    Bound::Inclusive(b) => *v <= *b,
                    Bound::Exclusive(b) => *v < *b,
                    Bound::Open => true,
                });
                let docs = column.docs[lo_idx..hi_idx].to_vec();
                Some(Box::new(ConstScorer::new(docs, boost)))
            }
            QueryKind::Bool {
                must,
                should,
                must_not,
            } => {
                let mut must_scorers: Vec<Box<dyn Scorer + 's>> = Vec::new();
                for clause in must {
                    match self.scorer(segment, clause, terms_out, false)? {
                        Some(s) => must_scorers.push(s),
                        None => return Ok(None),
                    }
                }
                let mut should_scorers: Vec<Box<dyn Scorer + 's>> = Vec::new();
                for clause in should {
                    if let Some(s) =
                        self.scorer(segment, clause, terms_out, top && must_scorers.is_empty())?
                    {
                        should_scorers.push(s);
                    }
                }
                let mut not_scorers: Vec<Box<dyn Scorer + 's>> = Vec::new();
                for clause in must_not {
                    if let Some(s) = self.scorer(segment, clause, terms_out, false)? {
                        not_scorers.push(s);
                    }
                }
                let positive = must_scorers.len() + should_scorers.len();
                if positive == 0 {
                    return Ok(None);
                }
                let must = match must_scorers.len() {
                    0 => None,
                    1 => Some(must_scorers.pop().expect("one")),
                    _ => {
                        Some(Box::new(ConjunctionScorer::new(must_scorers)) as Box<dyn Scorer + 's>)
                    }
                };
                let should = if should_scorers.is_empty() {
                    None
                } else if should_scorers.len() == 1 {
                    Some(should_scorers.pop().expect("one"))
                } else {
                    Some(Box::new(DisjunctionScorer::new(
                        should_scorers,
                        top && must.is_none() && not_scorers.is_empty(),
                    )) as Box<dyn Scorer + 's>)
                };
                Some(Box::new(BooleanScorer::new(
                    must,
                    should,
                    not_scorers,
                    positive,
                )))
            }
        };
        Ok(made)
    }
}

/// Brute-force top-k over a disjunction: identical scoring, no WAND pruning.
/// Used by benchmarks for recall and by tests as the oracle.
pub fn collect_brute_force(
    scorer: &mut dyn Scorer,
    k: usize,
    deleted: &crate::bitset::BitSet,
) -> TopDocs {
    collect(scorer, k, deleted, true)
}
