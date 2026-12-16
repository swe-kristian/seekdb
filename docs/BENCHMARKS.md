# Benchmarks

## Environment

| Item | Value |
| --- | --- |
| CPU | 2 cores, x86-64 |
| RAM | 4 GB |
| Kernel | Linux 5.10.134 |
| OS | Debian container |
| Toolchain | Rust 1.83.0 |

The benchmark host is shared, so absolute numbers are useful for comparing this
project with itself and with the baseline on the same machine.

## Results

| Benchmark | Result |
| --- | --- |
| Index 50,000 documents | 0.90 s, 55,770 docs/sec, 9.6 MiB |
| Term query p50 / p95 | 0.565 ms / 0.583 ms |
| Boolean query p50 / p95 | 0.591 ms / 0.616 ms |
| Range query p50 / p95 | 0.649 ms / 0.741 ms |
| Recall@10 | 0.778 over 9 queries |
| Tests | 45 passed |

## Method

The CLI generates 50,000 synthetic documents with a fixed seed, indexes them, and runs nine query classes 20 times after a 3-iteration warm-up. It reports p50, p95, p99, mean, queries per second, hits, and recall@10 against a brute-force baseline.

## Reproduction

```bash
cargo run --release -- generate --out /tmp/corpus.jsonl --docs 50000 && cargo run --release -- index --dir /tmp/seek-index --corpus /tmp/corpus.jsonl && cargo run --release -- bench --dir /tmp/seek-index --iterations 20 --warmup 3
```

## Caveats

- The host has 2 cores and shared I/O. Treat these results as comparative,
  not as capacity-planning data.
- The benchmark uses the default configuration unless stated.
- External comparisons are noted when they were run; otherwise the gap is
  stated in the limitations.
