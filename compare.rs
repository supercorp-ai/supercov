use std::{hint::black_box, time::Instant};
use supercov_engine::{
    coverage_analysis::{McdcVector, find_witnesses},
    rust_instrumenter::RustProbeLayout,
    rust_runtime::parse_rust_region,
};
fn main() {
    for n in [0, 1, 2, 3, 4, 5, 16] {
        let v = (0..n)
            .map(|i| McdcVector {
                values: vec![Some(i % 2 == 0), (i % 2 == 0).then_some(i % 3 == 0)],
                outcome: i % 6 == 0,
            })
            .collect::<Vec<_>>();
        let start = Instant::now();
        for _ in 0..250000 {
            black_box(find_witnesses(black_box(&v)).unwrap());
        }
        println!("vectors {n} {:?} {:?}", start.elapsed(), find_witnesses(&v));
    }
    let mut layout = RustProbeLayout::default();
    layout.hits = vec!["p".into(); 65001];
    layout.decisions = vec!["d".into(); 12000];
    for step in [64, 1] {
        let mut region = vec![0u8; 4096 + 65001 * 8 + 12000 * 256];
        region[..8].copy_from_slice(b"SCVRGN01");
        for (i, x) in [
            (8, 1u32),
            (12, 128),
            (16, 65001),
            (24, 12000),
            (28, 8),
            (32, 4096),
        ] {
            region[i..i + 4].copy_from_slice(&x.to_le_bytes());
        }
        for page in (0..(region.len() - 4096).div_ceil(4096)).step_by(step) {
            region[128 + page / 8] |= 1 << (page % 8);
            let pos = 4096 + page * 4096;
            if page < 126 {
                region[pos] = 1;
            } else {
                region[pos + 8] = 2;
                region[pos + 16] = 1;
            }
        }
        let start = Instant::now();
        let mut count = 0;
        for _ in 0..500 {
            count +=
                black_box(parse_rust_region(black_box(&region), None, "", &layout).unwrap()).len();
        }
        println!("page stride {step} {:?} records {count}", start.elapsed());
    }
}
