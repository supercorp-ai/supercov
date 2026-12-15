- Node’s built-in test runner now stores local events once in the test
  result. Shared journals, durable writes and late events keep their
  original test attribution.
- Looking up a decision by file and line now reads the run’s decision
  details once. An exact decision ID still takes precedence.
