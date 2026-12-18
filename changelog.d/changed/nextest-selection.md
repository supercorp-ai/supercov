Rust can reuse the verified instrumented workspace when a `cargo nextest run` partition or filterset changes. Each run still asks nextest which tests to run and records their coverage separately.
