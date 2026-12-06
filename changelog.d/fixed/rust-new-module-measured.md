- A Rust module added since the last run is measured. Under
  `cargo nextest run` and `cargo test --doc`, Supercov judged what the build
  compiled before nextest or rustdoc had built anything, from the record an
  earlier build left, so a new file was excluded as "not compiled by this
  build" (88 of 184 files in one run). It now reads that record after the
  tests have run.
