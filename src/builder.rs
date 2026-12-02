// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! In-memory segment builder (the first storage tier). Documents accumulate
//! in hash maps keyed by term; `finish` turns them into an immutable
//! [`SegmentData`] with sorted dictionaries and encoded postings. The index
//! flushes a builder to disk once it holds `max_buffer_docs` documents.

use crate::docstore::DocStoreWriter;
use crate::error::Result;
use crate::postings::Posting;
use crate::schema::{FieldValue, IndexSettings, InputDocument, Schema};
use crate::segment::{NumericFieldData, Postings, SegmentData, TermData, TextFieldData};
use crate::tokenizer::Tokenizer;
use std::collections::HashMap;

pub struct SegmentBuilder {
    settings: IndexSettings,
    tokenizer: Tokenizer,
    doc_ids: Vec<u32>,
    lengths: Vec<Vec<u32>>,
    terms: Vec<HashMap<String, Vec<Posting>>>,
    numeric: Vec<Vec<(f64, u32)>>,
    store: DocStoreWriter,
}

impl SegmentBuilder {
    pub fn new(settings: IndexSettings) -> Result<Self> {
        settings.validate()?;
        let schema = &settings.schema;
        let tokenizer = settings.tokenizer();
        Ok(SegmentBuilder {
            lengths: vec![Vec::new(); schema.text_fields.len()],
            terms: vec![HashMap::new(); schema.text_fields.len()],
            numeric: vec![Vec::new(); schema.numeric_fields.len()],
            store: DocStoreWriter::for_schema(schema),
            settings,
            tokenizer,
            doc_ids: Vec::new(),
        })
    }

    pub fn schema(&self) -> &Schema {
        &self.settings.schema
    }

    pub fn len(&self) -> usize {
        self.doc_ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.doc_ids.is_empty()
    }

    pub fn contains_id(&self, id: u32) -> bool {
        self.doc_ids.iter().any(|&d| d == id)
    }

    pub fn approximate_bytes(&self) -> usize {
        let postings: usize = self
            .terms
            .iter()
            .map(|m| m.values().map(|v| v.len() * 12 + 8).sum::<usize>())
            .sum();
        postings + self.doc_ids.len() * 16
    }

    pub fn add(&mut self, doc: &InputDocument) -> Result<()> {
        let schema = &self.settings.schema;
        let local = self.doc_ids.len() as u32;
        self.doc_ids.push(doc.id);
        for (fi, _field) in schema.text_fields.iter().enumerate() {
            let mut length = 0u32;
            if let Some(FieldValue::Text(text)) = &doc.fields[fi] {
                let tokens = self.tokenizer.tokenize(text);
                if let Some(last) = tokens.last() {
                    length = last.position + 1;
                }
                for token in tokens {
                    let list = self.terms[fi].entry(token.text.clone()).or_default();
                    match list.last_mut() {
                        Some(p) if p.doc == local => p.positions.push(token.position),
                        _ => list.push(Posting {
                            doc: local,
                            positions: vec![token.position],
                        }),
                    }
                }
            }
            self.lengths[fi].push(length);
        }
        for (ni, _) in schema.numeric_fields.iter().enumerate() {
            if let Some(FieldValue::Number(v)) = &doc.fields[schema.text_fields.len() + ni] {
                self.numeric[ni].push((*v, local));
            }
        }
        let store = &mut self.store;
        store.rows += 1;
        for (ci, value) in doc.fields.iter().enumerate() {
            match value {
                Some(FieldValue::Text(t)) => store.columns[ci].push_text(Some(t)),
                Some(FieldValue::Number(n)) => store.columns[ci].push_number(Some(*n)),
                None => {
                    if store.columns[ci].kind == crate::docstore::ColumnKind::Number {
                        store.columns[ci].push_number(None)
                    } else {
                        store.columns[ci].push_text(None)
                    }
                }
            }
        }
        store
            .columns
            .last_mut()
            .expect("docstore always has $extra")
            .push_json(&doc.extra);
        Ok(())
    }

    pub fn finish(self) -> SegmentData {
        let SegmentBuilder {
            settings,
            doc_ids,
            lengths,
            terms,
            numeric,
            store,
            ..
        } = self;
        let text = settings
            .schema
            .text_fields
            .iter()
            .zip(lengths)
            .zip(terms)
            .map(|((field, lengths), terms)| {
                let terms = terms
                    .into_iter()
                    .map(|(term, postings)| TermData {
                        term,
                        doc_freq: 0,
                        max_score: 0.0,
                        // Hash map order is arbitrary; postings must be in document order.
                        postings: Postings::Raw(sort_postings(postings)),
                    })
                    .collect();
                TextFieldData {
                    name: field.name.clone(),
                    boost: field.boost,
                    lengths,
                    stats: crate::bm25::FieldStats::new(0, 0),
                    terms,
                }
            })
            .collect();
        let numeric = settings
            .schema
            .numeric_fields
            .iter()
            .zip(numeric)
            .map(|(name, entries)| NumericFieldData {
                name: name.clone(),
                entries,
            })
            .collect();
        SegmentData {
            doc_ids,
            text,
            numeric,
            store,
        }
        .finalize(&settings.bm25)
    }
}

fn sort_postings(mut postings: Vec<Posting>) -> Vec<Posting> {
    postings.sort_by_key(|p| p.doc);
    for p in &mut postings {
        p.positions.sort_unstable();
    }
    postings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segment::Segment;
    use serde_json::json;

    #[test]
    fn builder_indexes_positions_lengths_and_store() {
        let settings = IndexSettings::default();
        let mut builder = SegmentBuilder::new(settings).unwrap();
        let schema = builder.schema().clone();
        for body in ["the quick fox", "foxes run", ""] {
            builder
                .add(
                    &schema
                        .parse_document(&json!({"id": 1, "body": body}))
                        .unwrap(),
                )
                .unwrap();
        }
        let segment = Segment::from_data(&builder.finish()).unwrap();
        assert_eq!(segment.doc_count(), 3);
        let fox = segment.postings(0, "fox").unwrap();
        assert_eq!(fox.doc_count(), 2);
        assert_eq!(segment.text[0].lengths, [3, 2, 0]);
        assert_eq!(segment.text[0].stats.avg_len, 5.0 / 3.0);
        assert!(segment.postings(0, "the").is_none());
        assert!(!segment.postings(0, "run").unwrap().block_max().is_nan());
    }
}
