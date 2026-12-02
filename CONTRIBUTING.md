# Contributing

Thanks for considering a change to seekdb.

## Development setup

```bash
git clone https://github.com/swe-kristian/seekdb.git
cd seekdb
cargo build --release
cargo test
```

## Before opening a pull request

- cargo test passes.
- cargo clippy --all-targets -- -D warnings passes.
- The change has a test or a benchmark that proves it.
- The README and docs are updated when behavior changes.
- New dependencies are listed in THIRD_PARTY.md.

## Commit style

Use Conventional Commits: `feat:`, `fix:`, `docs:`, `test:`, `refactor:`,
`perf:`. Keep the subject under 72 characters.

## Code review

Correctness first, then clarity, then performance. A parser or protocol change
needs a golden test. A storage or concurrency change needs a recovery or race
test. A performance change needs before-and-after numbers from the same
machine.

## Reporting security issues

Do not open a public issue for a vulnerability. See `SECURITY.md`.

## License

By contributing, you agree that your contribution is licensed under the
Apache-2.0 license in `LICENSE`.
