- Each test in a run's `test-executions.json` carries `durationMs`, how long it
  ran under measurement with its retries summed, so a CI job can deal tests
  into parts of even length. Rust's `cargo test` and nextest now time each
  test's process; node:test, Vitest, Jest, Mocha and Playwright already said.
