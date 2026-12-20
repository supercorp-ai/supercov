- Rust: each candidate adds twice its baseline to its mutant's allowance, so
  a constant that many slow tests read is judged instead of ending as an
  `error` on every pass (one read by 1,696 tests, whose baselines took 618 s,
  ran out of the 600 s allowance). Verdicts that hung on how busy the machine
  was no longer change between runs of the same code.
- Rust: a test that fails with a mutant kills it only where it passes again
  without it; a test that fails either way no longer counts as a kill.
- Rust: a test that fails or runs past its limit without any mutant runs
  once more before it is set aside.
