## What and why

<!-- What changes for users, and the scenario it fixes or enables. -->

## Measurements

<!-- For quality or speed changes: bench summary before and after
     (`cargo run --release --example bench`). -->

## Checks

- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo nextest run --workspace`
- [ ] `cargo deny check`
