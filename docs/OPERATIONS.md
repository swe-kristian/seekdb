# Operations

## Build and install

```bash
cargo build --release
```

## Run

```bash
./target/release/seekdb serve --dir /tmp/seek-index --host 127.0.0.1 --port 8080
```

## Configuration

`--dir` sets the index directory. `--text` and `--numeric` set the document fields. `--default` sets the default field. `--ram-docs` bounds the in-memory segment. `--batch` sets the commit batch size. `--no-merge`, `--no-stop-words`, and `--no-stem` control indexing.

## Backup and recovery

Stop the server and copy the index directory. A commit writes a new segment and an atomic manifest, so a copy that misses an in-progress merge still has the previous manifest. Use a filesystem snapshot for a hot copy.

## Monitoring

The CLI prints index size, document count, segment count, and merge count. The HTTP API exposes `/health` and `/stats`.

## Troubleshooting

If a search returns no hits, check the field names and the analyzer settings. If recall is low, check the top-k and the WAND pruning. If the index is large, run `seekdb merge --dir` and check the segment count.

## Upgrade

Stop the process, replace the binary, and restart. The on-disk format is
versioned; a newer build refuses an incompatible format rather than guessing.
