- A mutation run with `node --test` can start more test files while slow
  tests leave CPU and memory free. Each file still runs in a fresh process.
  Set `SUPERCOV_STRONG_WORKERS` to keep a fixed limit.
