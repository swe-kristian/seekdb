# Stories

Status is Done only when the named test passes.

## E1: Delivered behavior

### Story 1.1: Inverted index with delta-coded postings, skip lists, and block compression

As a user, I want inverted index with delta-coded postings, skip lists, and block compression so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.

### Story 2.1: Term dictionary with front coding and block-max WAND for top-k

As a user, I want term dictionary with front coding and block-max wand for top-k so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.

### Story 3.1: BM25 with field boosts and coordination

As a user, I want bm25 with field boosts and coordination so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.

### Story 4.1: Tiered storage: in-memory segment, immutable on-disk segment, mmap reader, merge policy

As a user, I want tiered storage: in-memory segment, immutable on-disk segment, mmap reader, merge policy so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.

### Story 5.1: Incremental indexing with commits, tombstones, and snapshot isolation

As a user, I want incremental indexing with commits, tombstones, and snapshot isolation so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.

### Story 6.1: Boolean query language with AND, OR, NOT, parentheses, phrases, fields, ranges, boosts, prefix, and fuzzy

As a user, I want boolean query language with and, or, not, parentheses, phrases, fields, ranges, boosts, prefix, and fuzzy so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.

### Story 7.1: HTTP API and CLI for index, search, serve, bench, merge, and generate

As a user, I want http api and cli for index, search, serve, bench, merge, and generate so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.

### Story 8.1: 45 unit tests covering codecs, BM25, WAND, query parsing, merges, and persistence

As a user, I want 45 unit tests covering codecs, bm25, wand, query parsing, merges, and persistence so that the project delivers its promised
behavior.

Acceptance criteria:
- Given the feature's input, when it runs, then its output matches the
  documented contract.
- The named test in `docs/QA-REPORT.md` passes.

Tests: the test binary that covers this feature.


## E2: Verification

### Story 2.1: build and test
As a maintainer, I want one command that builds and one that tests.

Acceptance criteria:
- `cargo build --release` succeeds.
- `cargo test` succeeds.

### Story 2.2: benchmark
As a maintainer, I want a reproducible benchmark.

Acceptance criteria:
- The benchmark command in `docs/BENCHMARKS.md` runs.
- The result is recorded with the environment.
