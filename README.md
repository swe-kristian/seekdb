# seekdb

seekdb is a full-text search engine with an inverted index, BM25, block-max WAND, tiered storage, incremental indexing, and a boolean query language.

Version 1.0.0. Author: Kristian Raymund A. Espedido. License: Apache-2.0.

## Why it exists

A search engine is a good way to see how postings, compression, ranking, and top-k pruning interact. seekdb keeps the whole pipeline in one Rust crate: tokenizer, dictionary, postings, index, merge, query parser, and HTTP API.

## Quick start

```bash
cargo build --release
./target/release/seekdb generate --out /tmp/corpus.jsonl --docs 50000
./target/release/seekdb index --dir /tmp/seek-index --corpus /tmp/corpus.jsonl
./target/release/seekdb search --dir /tmp/seek-index --query 'river AND mountain' --k 10
./target/release/seekdb bench --dir /tmp/seek-index --iterations 20
```

## What is implemented

- Inverted index with delta-coded postings, skip lists, and block compression
- Term dictionary with front coding and block-max WAND for top-k
- BM25 with field boosts and coordination
- Tiered storage: in-memory segment, immutable on-disk segment, mmap reader, merge policy
- Incremental indexing with commits, tombstones, and snapshot isolation
- Boolean query language with AND, OR, NOT, parentheses, phrases, fields, ranges, boosts, prefix, and fuzzy
- HTTP API and CLI for index, search, serve, bench, merge, and generate
- 45 unit tests covering codecs, BM25, WAND, query parsing, merges, and persistence

## How it works

Documents are tokenized, labeled with fields, and appended to an in-memory segment. A commit makes the segment immutable and writes it to disk. The term dictionary maps terms to postings lists with delta-coded document IDs and skip pointers. A query is parsed into an AST, evaluated against the index, and scored with BM25. Block-max WAND prunes documents that cannot make the top-k. Segments are merged by size and deletion ratio; readers see a snapshot of the segment list.

## Measured results

All numbers were measured on the sandbox used to build this release: 2 CPU
cores, 4 GB RAM, Linux 5.10. Raw output and the method are in
`docs/BENCHMARKS.md`.

| Benchmark | Result |
| --- | --- |
| Index 50,000 documents | 0.90 s, 55,770 docs/sec, 9.6 MiB |
| Term query p50 / p95 | 0.565 ms / 0.583 ms |
| Boolean query p50 / p95 | 0.591 ms / 0.616 ms |
| Range query p50 / p95 | 0.649 ms / 0.741 ms |
| Recall@10 | 0.778 over 9 queries |
| Tests | 45 passed |

## Project layout

```
src/tokenizer.rs   lexer and stemmer
src/index.rs       in-memory segment
src/dictionary.rs  term dictionary
src/postings.rs    postings codec
src/bm25.rs        BM25 scorer
src/collector.rs   top-k collection and block-max WAND
src/query.rs       query parser
src/segment.rs     disk segments and persistence
src/http.rs        HTTP API
src/main.rs        CLI
```

## Development

```bash
cargo build --release
cargo test
```

## Known limitations

- The corpus is synthetic; the benchmark is not a Wikipedia dump.
- There is no distributed index or replication.
- The query language is a Lucene-like subset, not full Lucene syntax.
- There is no snapshot backup API; use a filesystem copy.
- Recall@10 is 0.778 on the built-in benchmark, not 1.0.

## License

Apache-2.0. See `LICENSE`. Third-party notices are in `NOTICE` and
`THIRD_PARTY.md`. The project is maintained by Kristian Raymund A. Espedido.
