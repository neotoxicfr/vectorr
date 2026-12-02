# Contributing

Thanks for your interest in Vectorr.

## Before you start

- For anything larger than a small fix, open an issue first so we can agree on the approach.
- Quality and speed claims need numbers: run `cargo run --release --example bench` before and
  after your change and paste both summaries in the pull request.

## Checks

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace   # or: cargo test --workspace
cargo deny check
```

## Rules

- No code copied from GPL projects (Potrace, Inkscape, libdepixelize…). Implementing a published
  algorithm from its paper is welcome; cite the paper in the module documentation.
- Dependencies must be MIT, Apache-2.0, BSD, ISC, Zlib or similarly permissive (`cargo deny check`).
- Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/), in English.

By contributing you agree that your work is dual-licensed under MIT or Apache-2.0.
