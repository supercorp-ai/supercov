- On Linux x64 with glibc, the prebuilt CLI reserves less address space
  at startup. This speeds up `cargo nextest run` suites with many short tests.
