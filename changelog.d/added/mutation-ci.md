- `mutants --plan --json` includes the acceptance anchor on each mutant
  when Supercov can verify the source. It uses the same anchor as the gate.
  `--format markdown --all` prints every row in the mutant tables.
- `supercov docs ci-mutants` gives a GitHub Actions workflow that measures the
  suite once, distributes it to the mutation shards and merges the reports.
- For the JavaScript jobs driver, `SUPERCOV_STRONG_BASELINE_GRACE_MS` and
  `SUPERCOV_STRONG_GRACE_MS` set the baseline and mutant-job grace periods.
