- Node.js workers load HTTP support on demand. Tests using `node:test` spend
  less time recording coverage when they are the only writer for an attempt.
- Repeated `cargo test --doc` runs reuse the instrumented workspace when its
  inputs match. Cargo still builds and runs the documentation tests each time.
