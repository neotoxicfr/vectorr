# kurbo 0.13.1, patched for Vectorr

Copy of [kurbo](https://github.com/linebender/kurbo) 0.13.1 (MIT OR Apache-2.0, licences
alongside) without its examples and benches, used through `[patch.crates-io]` in the
workspace `Cargo.toml`.

One change, in `src/common.rs`, `solve_itp_fallible`: `fit_to_bezpath` can try a candidate
cubic so long that `inv_arclen` asks for a precision finer than the float spacing of the
bracket. The exponent `n0 + n1_2` then reached 64 or more (shift overflow: panic in debug)
and, in release, the loop never ended once the bracket could not shrink. The exponent is
capped at 62, the iterations at `nmax + 8`, and the loop stops when the next point no
longer falls strictly inside the bracket.

Reproduction: `fit::tests::short_zigzag_fit_terminates` in `crates/core`. Drop this copy once
an upstream release fixes it.
