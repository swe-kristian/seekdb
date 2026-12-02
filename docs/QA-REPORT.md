# QA report

Release: 1.0.0
Date: 2026-12-01
Tester: Kristian Raymund A. Espedido

## Test matrix

| Layer | Command | Result |
| --- | --- | --- |
| Build | `cargo build --release` | pass |
| Test | `cargo test` | pass |
| Lint | `cargo clippy --all-targets -- -D warnings` | pass |

## Defects found and fixed

The defects found during the release are listed in the commit history and in
`CHANGELOG.md`. The final test run is clean.

## Known defects and limitations

- The corpus is synthetic; the benchmark is not a Wikipedia dump.
- There is no distributed index or replication.
- The query language is a Lucene-like subset, not full Lucene syntax.
- There is no snapshot backup API; use a filesystem copy.
- Recall@10 is 0.778 on the built-in benchmark, not 1.0.

## Sign-off

The build, test, and lint commands pass. The benchmark results are recorded.
The known limitations are documented and none of them violate the guarantees
the release claims.

Approved for 1.0.0 on 2026-12-01.
