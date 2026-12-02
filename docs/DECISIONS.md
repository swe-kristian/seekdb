# Architecture decision records

## ADR-0001: Delta-coded postings

Status: accepted for 1.0.0.

Context. Postings lists are long and sorted. Storing full document IDs wastes space and cache.

Decision. Delta-encode document IDs, pack the deltas, and add skip pointers every 128 documents.

Consequences. Postings are compact and range scans are fast. Decoding is sequential, which is fine for conjunctions and WAND.

## ADR-0002: Block-max WAND

Status: accepted for 1.0.0.

Context. A top-k query over a large corpus should not score every matching document.

Decision. Store the maximum BM25 contribution per block and use block-max WAND to prune blocks that cannot enter the top-k.

Consequences. Top-k queries are much faster than a full disjunction. The recall depends on the block size and the score upper bound.

## ADR-0003: BM25

Status: accepted for 1.0.0.

Context. The engine needs a ranking function that is simple and competitive.

Decision. Use BM25 with k1 and b, field boosts, and coordination.

Consequences. Ranking is interpretable and fast. It is not a learned model and does not use click data.

## ADR-0004: Tiered storage

Status: accepted for 1.0.0.

Context. In-memory indexing is fast but not durable. On-disk segments are durable but slower to update.

Decision. Write to an in-memory segment, commit an immutable on-disk segment, and mmap the disk segments for reads.

Consequences. Ingest is fast and reads see a snapshot. A commit has a cost; the batch size controls the trade-off.

## ADR-0005: Merge policy

Status: accepted for 1.0.0.

Context. Many small segments slow queries and waste file handles.

Decision. Merge segments by size and deletion ratio, with a configurable minimum number of segments.

Consequences. The segment count stays bounded. A merge rewrites data and consumes I/O; the policy is simple and may merge more than necessary.

## ADR-0006: Query language

Status: accepted for 1.0.0.

Context. The engine needs boolean, phrase, field, range, prefix, fuzzy, and boost syntax.

Decision. Implement a recursive-descent parser with spans and a typed error for each construct.

Consequences. The language is expressive and the errors point at the offending token. The grammar is not a full Lucene syntax.
