# Changelog

All notable changes to seekdb are documented here. The format follows Keep a
Changelog 1.1 and the project uses Semantic Versioning.

## [1.0.0] - 2026-12-01

### Added

- Inverted index with delta-coded postings, skip lists, and block compression
- Term dictionary with front coding and block-max WAND for top-k
- BM25 with field boosts and coordination
- Tiered storage: in-memory segment, immutable on-disk segment, mmap reader, merge policy
- Incremental indexing with commits, tombstones, and snapshot isolation
- Boolean query language with AND, OR, NOT, parentheses, phrases, fields, ranges, boosts, prefix, and fuzzy
- HTTP API and CLI for index, search, serve, bench, merge, and generate
- 45 unit tests covering codecs, BM25, WAND, query parsing, merges, and persistence

### Known limitations

- The corpus is synthetic; the benchmark is not a Wikipedia dump.
- There is no distributed index or replication.
- The query language is a Lucene-like subset, not full Lucene syntax.
- There is no snapshot backup API; use a filesystem copy.
- Recall@10 is 0.778 on the built-in benchmark, not 1.0.
