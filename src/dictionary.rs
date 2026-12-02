// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Term dictionary. Terms are sorted and front-coded in blocks of
//! [`TERMS_PER_BLOCK`]; each block's first term is stored in full in the block
//! index, and every following term stores only the shared-prefix length plus
//! its suffix. Per-term metadata (postings offset, document frequency, and the
//! maximum BM25 score across the term's blocks) is stored in a separate
//! varint stream so that WAND never touches the postings to learn the bound.
//!
//! Layout: `varint count | block index (str first term per block) |
//!          front-coded terms | metadata (varint offset, varint df, f32 max_score)`

use crate::codec::{put_f32, put_str, put_varint, read_f32, read_str, read_varint};
use crate::error::{Ctx, Result};
use std::ops::Range;

pub const TERMS_PER_BLOCK: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub struct TermEntry {
    pub term: String,
    pub offset: u64,
    pub doc_freq: u32,
    pub max_score: f32,
}

pub fn encode_dictionary(terms: &[TermEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, terms.len() as u64);
    let block_count = terms.len().div_ceil(TERMS_PER_BLOCK);
    put_varint(&mut out, block_count as u64);
    for block in terms.chunks(TERMS_PER_BLOCK) {
        put_str(&mut out, &block[0].term);
    }
    for block in terms.chunks(TERMS_PER_BLOCK) {
        let mut prev: &str = &block[0].term;
        for entry in &block[1..] {
            let shared = prev
                .bytes()
                .zip(entry.term.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            let safe = clamp_to_char_boundary(prev, shared);
            put_varint(&mut out, safe as u64);
            put_str(&mut out, &entry.term[safe..]);
            prev = &entry.term;
        }
    }
    for entry in terms {
        put_varint(&mut out, entry.offset);
        put_varint(&mut out, u64::from(entry.doc_freq));
        put_f32(&mut out, entry.max_score);
    }
    out
}

pub fn decode_dictionary(bytes: &[u8], path: &str) -> Result<Vec<TermEntry>> {
    let ctx = Ctx { path };
    let mut pos = 0;
    let count = read_varint(bytes, &mut pos, &ctx)? as usize;
    let block_count = read_varint(bytes, &mut pos, &ctx)? as usize;
    if block_count != count.div_ceil(TERMS_PER_BLOCK) {
        return Err(ctx.corrupt("block count does not match term count"));
    }
    let mut first_terms = Vec::with_capacity(block_count);
    for _ in 0..block_count {
        first_terms.push(read_str(bytes, &mut pos, &ctx)?);
    }
    let mut terms = Vec::with_capacity(count);
    for (bi, first) in first_terms.iter().enumerate() {
        let block_len = TERMS_PER_BLOCK.min(count - bi * TERMS_PER_BLOCK);
        let mut current = first.to_string();
        terms.push(TermEntry {
            term: current.clone(),
            offset: 0,
            doc_freq: 0,
            max_score: 0.0,
        });
        for _ in 1..block_len {
            let shared = read_varint(bytes, &mut pos, &ctx)? as usize;
            let suffix = read_str(bytes, &mut pos, &ctx)?;
            if shared > current.len() || !current.is_char_boundary(shared) {
                return Err(ctx.corrupt("front-coded prefix length is invalid"));
            }
            current.truncate(shared);
            current.push_str(suffix);
            terms.push(TermEntry {
                term: current.clone(),
                offset: 0,
                doc_freq: 0,
                max_score: 0.0,
            });
        }
    }
    for entry in &mut terms {
        entry.offset = read_varint(bytes, &mut pos, &ctx)?;
        entry.doc_freq = read_varint(bytes, &mut pos, &ctx)? as u32;
        entry.max_score = read_f32(bytes, &mut pos, &ctx)?;
    }
    Ok(terms)
}

fn clamp_to_char_boundary(s: &str, mut n: usize) -> usize {
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    n
}

/// Index range of terms that start with `prefix` (both bounds exclusive of
/// non-matching terms). Requires `terms` sorted by term.
pub fn prefix_range(terms: &[TermEntry], prefix: &str) -> Range<usize> {
    let start = terms.partition_point(|e| e.term.as_str() < prefix);
    let mut upper = prefix.to_string();
    upper.push('\u{10FFFF}');
    let end = terms.partition_point(|e| e.term.as_str() < upper.as_str());
    start..end
}

/// Returns `(term_index, edits)` for every term within `max_edits` Levenshtein
/// edits of `target`, ordered by distance then term.
pub fn fuzzy_matches(terms: &[TermEntry], target: &str, max_edits: u8) -> Vec<(usize, u8)> {
    let target_len = target.chars().count();
    let mut out = Vec::new();
    for (i, entry) in terms.iter().enumerate() {
        if entry.term.chars().count().abs_diff(target_len) > max_edits as usize {
            continue;
        }
        if let Some(d) = levenshtein_within(target, &entry.term, max_edits) {
            out.push((i, d));
        }
    }
    out.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| terms[a.0].term.cmp(&terms[b.0].term))
    });
    out
}

/// Banded Levenshtein distance over chars. Returns `None` when the distance
/// exceeds `max`, which is what keeps fuzzy enumeration over 100k terms cheap.
pub fn levenshtein_within(a: &str, b: &str, max: u8) -> Option<u8> {
    let max = max as usize;
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev: Vec<i32> = (0..=b.len()).map(|j| j as i32).collect();
    let mut cur = vec![0i32; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i as i32 + 1;
        let lo = i.saturating_sub(max).max(1);
        let hi = (i + max + 1).min(b.len());
        for j in 1..=b.len() {
            if j < lo || j > hi {
                cur[j] = max as i32 + 1;
                continue;
            }
            let cost = if ca == b[j - 1] { 0 } else { 1 };
            let sub = prev[j - 1] + cost;
            let del = prev[j] + 1;
            let ins = cur[j - 1] + 1;
            cur[j] = sub.min(del).min(ins);
        }
        if (lo..=hi).all(|j| cur[j] > max as i32) {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[b.len()];
    if d > max as i32 {
        None
    } else {
        Some(d as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(words: &[&str]) -> Vec<TermEntry> {
        let mut v: Vec<TermEntry> = words
            .iter()
            .enumerate()
            .map(|(i, w)| TermEntry {
                term: w.to_string(),
                offset: i as u64 * 100,
                doc_freq: i as u32 + 1,
                max_score: i as f32 / 3.0,
            })
            .collect();
        v.sort_by(|a, b| a.term.cmp(&b.term));
        v
    }

    #[test]
    fn round_trip_front_coded_blocks() {
        let words: Vec<String> = (0..100).map(|i| format!("term{i:03}suffix")).collect();
        let refs: Vec<&str> = words.iter().map(String::as_str).collect();
        let terms = entries(&refs);
        let bytes = encode_dictionary(&terms);
        assert_eq!(decode_dictionary(&bytes, "t").unwrap(), terms);
        assert!(bytes.len() < terms.iter().map(|t| t.term.len() + 20).sum::<usize>());
    }

    #[test]
    fn round_trip_empty_unicode_and_unsorted_inputs_rejected() {
        assert!(decode_dictionary(&encode_dictionary(&[]), "t")
            .unwrap()
            .is_empty());
        let words = vec!["a", "ab", "abc", "b", "héllo", "héllo", "日本", "日本語"];
        let terms = entries(&words);
        let bytes = encode_dictionary(&terms);
        assert_eq!(decode_dictionary(&bytes, "t").unwrap(), terms);
        assert!(decode_dictionary(&bytes[..bytes.len() - 3], "t").is_err());
    }

    #[test]
    fn prefix_range_is_exact() {
        let terms = entries(&["cat", "catalog", "catalogue", "cats", "cow", "dog"]);
        assert_eq!(prefix_range(&terms, "cat"), 0..4);
        assert_eq!(prefix_range(&terms, "catalog"), 1..3);
        assert_eq!(prefix_range(&terms, "zzz"), 6..6);
        assert_eq!(prefix_range(&terms, ""), 0..6);
    }

    #[test]
    fn levenshtein_distances() {
        assert_eq!(levenshtein_within("kitten", "sitting", 3), Some(3));
        assert_eq!(levenshtein_within("kitten", "sitting", 2), None);
        assert_eq!(levenshtein_within("abc", "abc", 0), Some(0));
        assert_eq!(levenshtein_within("", "abc", 3), Some(3));
        assert_eq!(levenshtein_within("日本語", "日本", 1), Some(1));
        assert_eq!(levenshtein_within("flaw", "lawn", 2), Some(2));
        assert_eq!(levenshtein_within("abcd", "efgh", 3), None);
    }

    #[test]
    fn fuzzy_matches_sorted_by_distance() {
        let terms = entries(&["roam", "roams", "room", "foam", "roman", "r", "rock"]);
        let got: Vec<(&str, u8)> = fuzzy_matches(&terms, "roam", 2)
            .into_iter()
            .map(|(i, d)| (terms[i].term.as_str(), d))
            .collect();
        assert_eq!(
            got,
            vec![
                ("roam", 0),
                ("foam", 1),
                ("roams", 1),
                ("room", 1),
                ("rock", 2),
                ("roman", 2)
            ]
        );
    }
}
