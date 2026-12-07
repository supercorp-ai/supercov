- Rust: a run with `--metric lines` places no match-arm, short-circuit, loop,
  `?` or decision probe, only statements and functions, which each test
  reaches exactly as in a run of every kind; it builds apart from a run of
  every kind. Measured on GitHub Actions, five rounds each: dtolnay/semver
  1.0.23 went from 5.57x of plain to 3.86x (0.88–0.89 s to 0.61–0.62 s),
  serde-rs/json 1.0.128 from 2.50x to 2.19x (6.88–6.93 s to 6.06–6.49 s).
