- Large `cargo nextest run` suites spend less time starting tests. Each
  attempt gets its own coverage directory without searching through every
  earlier attempt. Retries keep separate coverage records.
