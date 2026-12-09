- `runs check`, `runs gaps` and `runs file` take `--diff <base>`: only the
  lines the change added or modified since the merge base with `<base>`.
  `check --diff origin/main --min-lines 100` gates a pull request on exact
  counts of every kind, from the same run. A line, statement, function or
  branch outcome is on the change when the line it starts on is changed; a
  decision and its MC/DC conditions when any line of its condition is. An
  obligation on a changed line the run left unmeasured fails the floor with
  exit `2`, and changed source the run never measured is named. `gaps --diff`
  and `file --diff` list only the gaps on changed lines, in text, `--json`
  and `--format jsonl`.
- `runs check` says when the run measured only some of the project's tests
  (a command naming test files or a directory the project's own command does
  not): its floors apply to what those tests cover. `--json` gives it as
  `partial`.
