- Large Rust documentation suites distribute examples more evenly across
  workers. On Unix, each example in these batches starts through a small
  launcher and still gets its own coverage record.
