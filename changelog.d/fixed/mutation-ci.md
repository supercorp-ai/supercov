- A mutation shard can reuse a compatible merge that covers more of its
  tests than a single measured part. Bare `supercov merge` also finds shard
  reports derived from a merged baseline.
- Vitest reports an error when the mutant's candidates all fail without it.
  An all-error pass prints its first error's reason, and a gated pass that
  finds an error before its budget runs out fails the gate and saves what
  it decided.
- For node:test the unmutated control's limit includes measured process
  time through exit. The JavaScript jobs driver retries timed-out baselines
  and runs a file one job at a time if both parallel baselines time out.
- A strong TypeScript build with tsc 5.6 or later emits the switched code
  with `--noCheck`, so inference changes introduced by switches cannot
  block emission. The measured build keeps the project's type-checking
  options.
