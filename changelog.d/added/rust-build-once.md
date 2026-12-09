- Rust: `supercov -- cargo test … --no-run` builds the instrumented tests
  once, records no run, and prints what to carry: a part of a split suite
  that finds `.supercov/workspaces` and `.supercov/cache/rust-target` at the
  same path reuses the build, skipping the copy and the build, and answers
  exactly as a part that built. `docs/cli.md` (Build a Rust suite once for
  every part) has the GitHub Actions jobs.
