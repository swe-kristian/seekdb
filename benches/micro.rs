// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Micro-benchmarks for the hot components: tokenizer, postings decode, and
//! dictionary lookups. Run with `cargo bench --offline`.

use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use seekdb::dictionary::{decode_dictionary, encode_dictionary, prefix_range, TermEntry};
use seekdb::postings::{decode_all, encode_postings, Posting, PostingsCursor};
use seekdb::tokenizer::Tokenizer;

fn sample_text() -> &'static str {
    "The quick brown fox jumps over the lazy dog. Search engines rank documents \
     with BM25 and prune the candidate set using block-max WAND skip pointers."
}

fn bench_tokenizer(c: &mut Criterion) {
    let tok = Tokenizer::default();
    c.bench_function("tokenize/sentence", |b| {
        b.iter(|| tok.tokenize(sample_text()).len())
    });
}

fn sample_postings() -> Vec<Posting> {
    (0..20_000u32)
        .step_by(3)
        .map(|doc| Posting {
            doc,
            positions: vec![doc % 97, doc % 97 + 1],
        })
        .collect()
}

fn bench_postings(c: &mut Criterion) {
    let postings = sample_postings();
    let scores = vec![1.0f32; postings.len()];
    let bytes = encode_postings(&postings, &scores);
    c.bench_function("postings/decode_all", |b| {
        b.iter(|| decode_all(&bytes, "bench").map(|p| p.len()))
    });
    c.bench_function("postings/seek/sequential", |b| {
        b.iter(|| {
            let mut cursor = PostingsCursor::new(&bytes, "bench").unwrap();
            let mut hits = 0u32;
            for target in (0..20_000u32).step_by(128 * 7) {
                if cursor.seek(target).is_some() {
                    hits += 1;
                }
            }
            hits
        })
    });
}

fn bench_dictionary(c: &mut Criterion) {
    let terms: Vec<TermEntry> = (0..50_000)
        .map(|i| TermEntry {
            term: format!("term{i:05}word"),
            offset: i as u64 * 64,
            doc_freq: (i % 100) as u32 + 1,
            max_score: 1.0,
        })
        .collect();
    let bytes = encode_dictionary(&terms);
    c.bench_function("dictionary/decode", |b| {
        b.iter_batched(
            || bytes.clone(),
            |b| decode_dictionary(&b, "bench").map(|t| t.len()),
            BatchSize::LargeInput,
        )
    });
    c.bench_function("dictionary/prefix_range", |b| {
        b.iter(|| prefix_range(&terms, "term042").len())
    });
}

criterion_group!(benches, bench_tokenizer, bench_postings, bench_dictionary);
criterion_main!(benches);
