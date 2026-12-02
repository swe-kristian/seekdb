# Architecture

## Context

Documents are tokenized, labeled with fields, and appended to an in-memory segment. A commit makes the segment immutable and writes it to disk. The term dictionary maps terms to postings lists with delta-coded document IDs and skip pointers. A query is parsed into an AST, evaluated against the index, and scored with BM25. Block-max WAND prunes documents that cannot make the top-k. Segments are merged by size and deletion ratio; readers see a snapshot of the segment list.

## Components

`src/tokenizer.rs` is the lexer and stemmer. `src/index.rs` is the in-memory segment. `src/dict.rs` and `src/postings.rs` are the term dictionary and postings codec. `src/bm25.rs` is the scorer. `src/wand.rs` is block-max WAND. `src/query.rs` is the parser. `src/store.rs` is the on-disk segment and merge. `src/api.rs` is the HTTP server. `src/main.rs` is the CLI.

## Data flow

Document -> tokenize -> postings -> in-memory segment -> commit -> disk segment -> merge. Query -> parse -> term lookup -> postings -> WAND -> BM25 -> top-k -> response.

## Consistency and failure model

A commit is atomic. Readers see the segment list at the start of the query. A merge writes a new segment and atomically swaps the segment list. Deletes are tombstones until the next merge.

## Security

The HTTP API has no authentication in 1.0.0. Bind it to localhost or put it behind a trusted proxy. Query parsing is bounded to prevent pathological nesting.

## Performance model

The 50,000-document benchmark indexes at about 55,770 documents/sec, answers a term query with p50 0.565ms and p95 0.583ms, a boolean query with p50 0.591ms, and a range query with p50 0.649ms. Recall@10 is 0.778 on the nine built-in benchmark queries.

## ADR index

- ADR-0001: delta-coded postings
- ADR-0002: block-max WAND
- ADR-0003: BM25
- ADR-0004: tiered storage
- ADR-0005: merge policy
- ADR-0006: query language
