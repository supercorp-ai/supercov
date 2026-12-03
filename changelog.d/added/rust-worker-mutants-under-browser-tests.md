- A Rust Worker that a Playwright suite starts with `wrangler dev` has its
  mutants run by the suite's strong pass. The Worker is built once, in the
  suite's copy, with the mutants switched in, and each request runs the
  mutant its test names. Requests with different mutants take turns in the
  Worker, so the verdicts at two workers match those at one. Before this,
  the pass served the Worker without mutants, and its mutants were called
  survivors.
