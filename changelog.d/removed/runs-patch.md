- `runs patch`: `runs check --diff <base>` answers it, with every metric's
  floor instead of lines alone, and `check --diff --annotate github` marks the
  changed lines no test covered. What each changed line needs is
  `runs gaps --diff <base>`. The GitHub Action reads both.
