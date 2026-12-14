- A Node test with thousands of assertions could pass with no recorded
  coverage when its events exceeded JavaScript's string limit. Supercov
  now writes them in batches and reports a failed journal write.
