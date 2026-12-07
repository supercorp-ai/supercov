- Three more GitHub Actions beside the coverage one:
  `supercorp-ai/supercov/mutants@v4` tests the mutants on a pull request's
  changed lines and comments with the ones no test caught, marking their
  lines in the diff; `supercorp-ai/supercov/merge@v4` reports a suite split
  across jobs as one run, from the coverage step's new `part` input; and
  `supercorp-ai/supercov/setup@v4` only puts `supercov` on the `PATH`.
