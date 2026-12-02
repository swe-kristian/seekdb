CARGO ?= cargo

.PHONY: build test lint bench

build:
	$(CARGO) build --release

test:
	$(CARGO) test

lint:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets -- -D warnings

bench:
	$(CARGO) run --release -- generate --out /tmp/corpus.jsonl --docs 50000
	$(CARGO) run --release -- index --dir /tmp/seek-index --corpus /tmp/corpus.jsonl
	$(CARGO) run --release -- bench --dir /tmp/seek-index --iterations 20 --warmup 3
