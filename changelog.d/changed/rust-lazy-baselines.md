- A Rust strong pass runs a test without a mutant the first time a mutant
  needs it, not every reached test before the first mutant. Mutants try their
  tests cheapest first by the measured run's times. Verdicts are reached the
  same way; which test kills a mutant can be another of its candidates.
