- Rust coverage now works when you reuse a build and switch from unit tests to
  integration tests that reach code behind `#[cfg(not(test))]`. Previously the
  second run could fail with an unknown obligation.
