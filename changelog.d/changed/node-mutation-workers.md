- Mutation testing with `node --test` uses spare CPU and memory to run more
  files at once, especially when several tests are waiting. Setting
  `SUPERCOV_STRONG_WORKERS` still keeps the limit fixed.
