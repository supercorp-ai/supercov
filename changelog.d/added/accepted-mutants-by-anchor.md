- An entry of `supercov.accepted.json` can carry its mutant's `anchor` (in
  `mutants test --json`'s `gate.failing`), and then finds its mutant wherever
  lines added above its function moved its id. Such entries are listed in
  `gate.movedAccepted`.
