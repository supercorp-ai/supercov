- `minimize` rebuilds only the view it reads (all tests, those that passed,
  or those that failed) from a run's evidence, and picks each step of its
  search without sorting every obligation: on a large run it held two whole
  views at once and sorted hundreds of thousands of obligations per state.
  Answers are the same.
