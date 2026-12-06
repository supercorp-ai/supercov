- A Rust statement, match arm or field gated `#[cfg(test)]` inside a
  function that is not a test is test code, as a `#[cfg(test)]` item is.
  It was counted as source where the build compiled tests and left out
  where it did not, so the runs of one project measured different totals
  and would not merge ("Cannot merge runs with different coverage
  denominators").
