- `runs <id> patch` says what a test still needs on each changed line, as
  `file` says it: a line no test ran, and a line a test ran without all of
  it, with the branch outcomes, conditions and functions no test reached.
  `--json` gives them as `needs`, under the same test filter.
