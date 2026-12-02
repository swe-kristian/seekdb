// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Text analyzer: Unicode-aware tokenization on whitespace and punctuation,
//! lower-casing, stop-word removal, and an optional light English stemmer.
//!
//! Positions are assigned before stop-word removal, so a stop word still
//! advances the position counter. That keeps phrase adjacency identical between
//! indexed text and analyzed queries ("quick the brown" cannot match "quick
//! brown fox") without storing position increments separately.

use std::collections::HashSet;

pub const DEFAULT_STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it",
    "no", "not", "of", "on", "or", "such", "that", "the", "their", "then", "there", "these",
    "they", "this", "to", "was", "will", "with",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    pub position: u32,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone)]
pub struct Tokenizer {
    stop_words: Option<HashSet<String>>,
    stem: bool,
}

impl Default for Tokenizer {
    fn default() -> Self {
        Tokenizer {
            stop_words: Some(DEFAULT_STOP_WORDS.iter().map(|s| s.to_string()).collect()),
            stem: true,
        }
    }
}

impl Tokenizer {
    pub fn new(stop_words: bool, stem: bool) -> Self {
        Tokenizer {
            stop_words: if stop_words {
                Some(DEFAULT_STOP_WORDS.iter().map(|s| s.to_string()).collect())
            } else {
                None
            },
            stem,
        }
    }

    pub fn with_stop_words(words: &[String], stem: bool) -> Self {
        Tokenizer {
            stop_words: Some(words.iter().cloned().collect()),
            stem,
        }
    }

    pub fn uses_stop_words(&self) -> bool {
        self.stop_words.is_some()
    }

    pub fn stems(&self) -> bool {
        self.stem
    }

    /// Splits `text` into raw (not yet analyzed) tokens on any character that is
    /// neither alphabetic nor numeric under Unicode rules.
    pub fn split<'a>(&self, text: &'a str) -> Vec<(&'a str, usize, usize)> {
        let mut out = Vec::new();
        let mut start: Option<usize> = None;
        for (i, c) in text.char_indices() {
            if is_token_char(c) {
                if start.is_none() {
                    start = Some(i);
                }
            } else if let Some(s) = start.take() {
                out.push((&text[s..i], s, i));
            }
        }
        if let Some(s) = start {
            out.push((&text[s..], s, text.len()));
        }
        out
    }

    /// Produces analyzed tokens with positions and byte offsets into `text`.
    pub fn tokenize(&self, text: &str) -> Vec<Token> {
        let mut out = Vec::new();
        let mut position: u32 = 0;
        for (raw, start, end) in self.split(text) {
            let analyzed = self.analyze(raw);
            if let Some(text) = analyzed {
                out.push(Token {
                    text,
                    position,
                    start,
                    end,
                });
            }
            position += 1;
        }
        out
    }

    /// Lower-cases and optionally stems a single token, applying the stop-word
    /// filter. Returns `None` when the token is dropped.
    pub fn analyze(&self, raw: &str) -> Option<String> {
        let lowered = raw.to_lowercase();
        if lowered.is_empty() || lowered.len() > 255 {
            return None;
        }
        if let Some(stop) = &self.stop_words {
            if stop.contains(&lowered) {
                return None;
            }
        }
        let final_text = if self.stem { stem(&lowered) } else { lowered };
        if final_text.is_empty() {
            None
        } else {
            Some(final_text)
        }
    }

    /// Analyzes query text without stop-word removal so a user can search for a
    /// stop word; such a query simply matches nothing because the index skipped it.
    pub fn analyze_for_query(&self, raw: &str) -> Option<String> {
        let lowered = raw.to_lowercase();
        if lowered.is_empty() {
            return None;
        }
        let final_text = if self.stem { stem(&lowered) } else { lowered };
        if final_text.is_empty() {
            None
        } else {
            Some(final_text)
        }
    }
}

fn is_token_char(c: char) -> bool {
    c.is_alphanumeric()
}

fn is_vowel(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u')
}

fn has_vowel(s: &[u8]) -> bool {
    s.iter().any(|&c| is_vowel(c))
}

/// Porter measure: the number of VC sequences in `[C](VC)^m[V]`, with `y`
/// counted as a vowel only when preceded by a consonant.
fn measure(stem: &[u8]) -> usize {
    let mut m = 0;
    let mut prev_vowel = false;
    for (i, &c) in stem.iter().enumerate() {
        let vowel = is_vowel(c) || (c == b'y' && i > 0 && !prev_vowel);
        if prev_vowel && !vowel {
            m += 1;
        }
        prev_vowel = vowel;
    }
    m
}

fn ends_with_double_consonant(s: &[u8]) -> bool {
    s.len() >= 2 && s[s.len() - 1] == s[s.len() - 2] && !is_vowel(s[s.len() - 1])
}

/// Light Porter-style stemmer for ASCII English words. It applies step 1a
/// (plural s, plus -es after x/s/z/ch/sh), step 1b (-ed/-ing with the at/bl/iz,
/// double consonant and final e cleanups), step 1c (y to i), a subset of step 2
/// (-ization, -ational, -fulness, -iveness, -ousness, -biliti, -tional) and
/// a subset of steps 3 and 4 (-ment, -ness, -ful, -ance, -ence, -able, -ible,
/// -ation, -tion, -ion after s/t). Step 5 is deliberately skipped: it rarely
/// changes matching on Web-style text and produces surprising roots.
pub fn stem(word: &str) -> String {
    if word.len() <= 3 || !word.is_ascii() || !word.chars().all(|c| c.is_ascii_alphabetic()) {
        return word.to_string();
    }
    let mut w: Vec<u8> = word.as_bytes().to_vec();
    step1a(&mut w);
    step1b(&mut w);
    step1c(&mut w);
    step2(&mut w);
    step4(&mut w);
    String::from_utf8(w).unwrap_or_else(|_| word.to_string())
}

fn step1a(w: &mut Vec<u8>) {
    if w.ends_with(b"sses") {
        w.truncate(w.len() - 2);
    } else if w.ends_with(b"ies") {
        w.truncate(w.len() - 2);
    } else if w.ends_with(b"ss") {
        return;
    } else if w.ends_with(b"es")
        && (w.ends_with(b"xes")
            || w.ends_with(b"ses")
            || w.ends_with(b"zes")
            || w.ends_with(b"ches")
            || w.ends_with(b"shes"))
    {
        w.truncate(w.len() - 2);
    } else if w.ends_with(b"s") && w.len() > 3 {
        w.pop();
    }
}

fn step1b(w: &mut Vec<u8>) {
    if w.ends_with(b"eed") {
        if measure(&w[..w.len() - 3]) > 0 {
            w.truncate(w.len() - 1);
        }
        return;
    }
    let cut = if w.ends_with(b"ed") && w.len() > 4 && has_vowel(&w[..w.len() - 2]) {
        2
    } else if w.ends_with(b"ing") && w.len() > 5 && has_vowel(&w[..w.len() - 3]) {
        3
    } else {
        return;
    };
    w.truncate(w.len() - cut);
    if w.ends_with(b"at") || w.ends_with(b"bl") || w.ends_with(b"iz") {
        w.push(b'e');
    } else if ends_with_double_consonant(w) && !matches!(w[w.len() - 1], b'l' | b's' | b'z') {
        w.pop();
    } else if measure(w) == 1 && !has_vowel(&w[w.len() - 1..]) {
        w.push(b'e');
    }
}

fn step1c(w: &mut Vec<u8>) {
    if w.len() > 2 && *w.last().unwrap() == b'y' && has_vowel(&w[..w.len() - 1]) {
        let n = w.len();
        w[n - 1] = b'i';
    }
}

fn replace_suffix(w: &mut Vec<u8>, suffix: &[u8], replacement: &[u8], min_stem: usize) -> bool {
    if w.ends_with(suffix) && w.len() > suffix.len() && measure(&w[..w.len() - suffix.len()]) > 0 {
        let keep = w.len() - suffix.len();
        if keep >= min_stem {
            w.truncate(keep);
            w.extend_from_slice(replacement);
            return true;
        }
    }
    false
}

fn step2(w: &mut Vec<u8>) {
    let rules: &[(&[u8], &[u8])] = &[
        (b"ization", b"ize"),
        (b"ational", b"ate"),
        (b"fulness", b"ful"),
        (b"iveness", b"ive"),
        (b"ousness", b"ous"),
        (b"biliti", b"ble"),
        (b"tional", b"tion"),
    ];
    for (suffix, replacement) in rules {
        if replace_suffix(w, suffix, replacement, 3) {
            return;
        }
    }
}

fn step4(w: &mut Vec<u8>) {
    let suffixes: &[&[u8]] = &[
        b"ement", b"ment", b"ness", b"ful", b"ance", b"ence", b"able", b"ible", b"ation", b"tion",
    ];
    for suffix in suffixes {
        if replace_suffix(w, suffix, b"", 3) {
            return;
        }
    }
    if w.ends_with(b"ion") && w.len() > 4 && matches!(w[w.len() - 4], b's' | b't') {
        let stem_part = &w[..w.len() - 3];
        if measure(stem_part) > 0 && stem_part.len() >= 3 {
            w.truncate(w.len() - 3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(tokens: &[Token]) -> Vec<&str> {
        tokens.iter().map(|t| t.text.as_str()).collect()
    }

    fn positions(tokens: &[Token]) -> Vec<u32> {
        tokens.iter().map(|t| t.position).collect()
    }

    #[test]
    fn golden_english_sentence_with_stemming() {
        let tok = Tokenizer::default();
        let tokens = tok.tokenize("The quick-brown foxes are running!");
        assert_eq!(texts(&tokens), ["quick", "brown", "fox", "run"]);
        assert_eq!(positions(&tokens), [1, 2, 3, 5]);
        assert_eq!((tokens[0].start, tokens[0].end), (4, 9));
        assert_eq!((tokens[1].start, tokens[1].end), (10, 15));
        assert_eq!((tokens[3].start, tokens[3].end), (26, 33));
    }

    #[test]
    fn unicode_tokens_and_lower_casing() {
        let tok = Tokenizer::new(false, false);
        let tokens = tok.tokenize("Grüße aus München, 日本語 123 and ÀÉÎ");
        assert_eq!(
            texts(&tokens),
            ["grüße", "aus", "münchen", "日本語", "123", "and", "àéî"]
        );
    }

    #[test]
    fn punctuation_and_whitespace_are_separators() {
        let tok = Tokenizer::new(false, false);
        assert_eq!(
            texts(&tok.tokenize("a.b,c;d:e/f\\g|h_i-j+k=l&m%n(o)p")),
            ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p"]
        );
        assert_eq!(
            texts(&tok.tokenize("one\ttwo\nthree\r\nfour\u{00a0}five")),
            ["one", "two", "three", "four", "five"]
        );
        assert!(tok.tokenize("!!! ... ;;; ").is_empty());
        assert!(tok.tokenize("").is_empty());
    }

    #[test]
    fn stop_words_can_be_disabled() {
        let tok = Tokenizer::new(false, false);
        assert_eq!(
            texts(&tok.tokenize("The cat and the hat")),
            ["the", "cat", "and", "the", "hat"]
        );
        let custom = Tokenizer::with_stop_words(&["cat".to_string()], false);
        assert_eq!(texts(&custom.tokenize("The cat sat")), ["the", "sat"]);
    }

    #[test]
    fn stemmer_golden_table() {
        let cases = [
            ("running", "run"),
            ("runs", "run"),
            ("foxes", "fox"),
            ("happiness", "happi"),
            ("organize", "organize"),
            ("organization", "organize"),
            ("national", "national"),
            ("careful", "care"),
            ("kindness", "kind"),
            ("agreed", "agree"),
            ("feed", "feed"),
            ("hopped", "hop"),
            ("hopeful", "hope"),
            ("skies", "ski"),
            ("gas", "gas"),
            ("is", "is"),
            ("relational", "relate"),
        ];
        for (input, expected) in cases {
            assert_eq!(stem(input), expected, "stem({input})");
        }
    }

    #[test]
    fn stemming_off_preserves_surface_forms() {
        let tok = Tokenizer::new(true, false);
        assert_eq!(
            texts(&tok.tokenize("Foxes are running")),
            ["foxes", "running"]
        );
    }

    #[test]
    fn offsets_point_at_original_bytes() {
        let tok = Tokenizer::new(false, false);
        let text = "Ünïcode Wörter hier";
        for t in tok.tokenize(text) {
            assert_eq!(text[t.start..t.end].to_lowercase(), t.text);
        }
    }
}
