- Rust `cargo test` reports completed and active libtest cases every minute.
  Set `SUPERCOV_DIAGNOSTIC_INTERVAL_MS` to change the interval and
  `SUPERCOV_TEST_TIMEOUT_MS` to fail a slow case and continue the suite.
  On macOS and Linux an interrupted libtest run saves partial coverage.
- Rust mutation testing allows ten minutes of test execution per mutant.
  Set `SUPERCOV_MUTANT_TIMEOUT_MS` to change it. Exhausting the allowance
  leaves a retryable error and keeps progress.
