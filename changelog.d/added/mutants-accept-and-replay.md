- `runs <run-id> mutants accept <mutant> --reason <why>` writes a
  `supercov.accepted.json` entry with the mutant's anchor, so lines added
  above its function no longer lose it; `--anchors` gives the entries already
  there theirs, and the gate lists those still without one
  (`gate.unanchoredAccepted`).
- `mutants test --mutant <id>` and `--from <export.jsonl>` run only the
  mutants named, each found by its id or by the anchor its verdict now keeps
  in `mutants --json` and `--format jsonl` (`strong.anchor`): a CI run's
  survivors can be checked again locally after a fix.
