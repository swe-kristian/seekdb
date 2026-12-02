// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Snippet highlighting. Stored text is re-tokenized with the index analyzer
//! so that stemmed, lower-cased query terms match the original surface forms.

use crate::tokenizer::Tokenizer;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq)]
pub struct Highlighter {
    pub pre: String,
    pub post: String,
    pub fragment_size: usize,
}

impl Default for Highlighter {
    fn default() -> Self {
        Highlighter {
            pre: "<b>".to_string(),
            post: "</b>".to_string(),
            fragment_size: 200,
        }
    }
}

impl Highlighter {
    pub fn highlight(&self, text: &str, terms: &BTreeSet<String>, tokenizer: &Tokenizer) -> String {
        let tokens = tokenizer.split(text);
        let matched: Vec<(usize, usize)> = tokens
            .iter()
            .filter(|(raw, _, _)| {
                tokenizer
                    .analyze(raw)
                    .map(|a| terms.contains(&a))
                    .unwrap_or(false)
            })
            .map(|(_, s, e)| (*s, *e))
            .collect();
        let (window_start, window_end) = self.window(text, &matched);
        let mut out = String::new();
        if window_start > 0 {
            out.push_str("...");
        }
        let mut cursor = window_start;
        for (s, e) in matched
            .iter()
            .filter(|(s, e)| *s >= window_start && *e <= window_end)
        {
            out.push_str(&text[cursor..*s]);
            out.push_str(&self.pre);
            out.push_str(&text[*s..*e]);
            out.push_str(&self.post);
            cursor = *e;
        }
        out.push_str(&text[cursor..window_end]);
        if window_end < text.len() {
            out.push_str("...");
        }
        out
    }

    fn window(&self, text: &str, matched: &[(usize, usize)]) -> (usize, usize) {
        if text.len() <= self.fragment_size {
            return (0, text.len());
        }
        let anchor = matched
            .first()
            .map(|m| m.0)
            .unwrap_or(0)
            .min(text.len() - self.fragment_size);
        let start = floor_boundary(text, anchor.saturating_sub(self.fragment_size / 4));
        let end = floor_boundary(text, (start + self.fragment_size).min(text.len()));
        (start, end.max(start))
    }
}

fn floor_boundary(text: &str, mut n: usize) -> usize {
    while n > 0 && n < text.len() && !text.is_char_boundary(n) {
        n -= 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_stemmed_and_cased_terms_in_a_snippet() {
        let tok = Tokenizer::default();
        let hl = Highlighter::default();
        let terms: BTreeSet<String> = ["fox", "run"].into_iter().map(String::from).collect();
        let out = hl.highlight("The Foxes are running fast today", &terms, &tok);
        assert_eq!(out, "The <b>Foxes</b> are <b>running</b> fast today");
        let none = hl.highlight("nothing here", &terms, &tok);
        assert_eq!(none, "nothing here");
    }

    #[test]
    fn long_text_is_cut_to_a_fragment_around_the_first_match() {
        let tok = Tokenizer::default();
        let hl = Highlighter {
            fragment_size: 60,
            ..Highlighter::default()
        };
        let terms: BTreeSet<String> = ["needle"].into_iter().map(String::from).collect();
        let text = format!("{} needle {}", "word ".repeat(60), "tail ".repeat(60));
        let out = hl.highlight(&text, &terms, &tok);
        assert!(out.starts_with("...") && out.ends_with("..."));
        assert!(out.contains("<b>needle</b>"));
        assert!(out.len() < text.len() / 2);
        let uncut = hl.highlight("short needle text", &terms, &tok);
        assert_eq!(uncut, "short <b>needle</b> text");
    }
}
