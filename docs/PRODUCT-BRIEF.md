# Product brief: seekdb

## Problem

A search engine is a good way to see how postings, compression, ranking, and top-k pruning interact. seekdb keeps the whole pipeline in one Rust crate: tokenizer, dictionary, postings, index, merge, query parser, and HTTP API.

## Target users

- Engineers learning inverted indexes and BM25.
- Developers who need an embedded search engine.
- Students in an information retrieval course.

## Jobs to be done

- Index a corpus and search it with boolean and phrase queries.
- Rank results with BM25 and keep queries under 50ms.
- Incrementally add documents without rebuilding the whole index.

## Scope

Inverted index, postings compression, BM25, block-max WAND, tiered storage, incremental indexing, merge, query language, HTTP API, CLI, and benchmarks.

## Non-goals

Distributed search, real-time replication, learned ranking, and a full Lucene-compatible query language.

## Success metrics

- Index 50,000 documents in under 2 seconds.
- Answer term and boolean queries with p50 under 1ms.
- Recall@10 above 0.7 on the built-in queries.
- 45 tests pass.

## Assumptions

- The index fits on one machine.
- Documents are JSON with text and numeric fields.
- The HTTP API is behind a trusted network.

## Risks

- A large merge can stall ingest.
- WAND pruning can hurt recall if the block upper bound is loose.
- The tokenizer is English-centric.

## Release criteria for 1.0.0

All stories in `docs/STORIES.md` are Done with a passing test. The build,
test, and lint commands in the README pass. The benchmark results are recorded
with the environment. The known limitations are documented.
