- A Rust Worker or wasm crate in a project under a symlinked path (on macOS,
  any project in the temporary directory) is measured, and its mutants
  switched, again. Cargo names the crate's directory by its resolved path,
  which the copy's own path was compared with as written, so the crate was
  skipped.
