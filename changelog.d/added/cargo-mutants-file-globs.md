- A Rust project's `.cargo/mutants.toml` `exclude_globs` and `examine_globs`
  leave files out of its mutants as they leave them out of cargo-mutants':
  a test helper crate excluded there gets no mutants.
