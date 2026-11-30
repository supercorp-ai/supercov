- node:test records how long each test took, as Jest and Mocha already did.
  Without this, a strong pass counted every node:test test as 1 s when choosing
  which of a mutant's test files to run first and when setting a job's time
  limit.
