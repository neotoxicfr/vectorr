//! `cargo run --release --example classify -- <image>…`: engine chosen by the automatic mode,
//! the measures behind it and the time taken.

use std::time::Instant;
use vectorr_core::{classify, decode};

fn main() {
    for path in std::env::args().skip(1) {
        let src = decode(&std::fs::read(&path).expect("read"), None).expect("decode");
        let t = Instant::now();
        let st = classify::stats(&src);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{path}: {:?} in {ms:.1} ms\n  {st:?}",
            classify::decide(&st)
        );
    }
}
