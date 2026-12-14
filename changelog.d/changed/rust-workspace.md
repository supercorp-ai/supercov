- Rust coverage prepares large test files with fewer syntax tree searches.
  Native crates can share a recorder when the workspace also builds a
  WebAssembly Worker.
- Rust coverage analyzes files in parallel and reuses unchanged instrumentation
  after edits when probe positions still match. Every selected test runs again.
- Parallel Cargo tests start longer cases first when a previous successful
  run recorded their durations. Serial tests keep their original order.
