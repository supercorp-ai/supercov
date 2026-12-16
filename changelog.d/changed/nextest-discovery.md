- Native `cargo nextest run` coverage reuses the test binaries built during
  discovery. On Unix, a smaller launcher starts each test in its own process
  when the project has no custom runner.
