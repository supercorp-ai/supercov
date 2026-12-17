- On Node 24 and 25, tests run with `node --test` now see their original
  flags in `process.execArgv`. Supercov's own preloads could change which
  branches ran in programs that inspect or forward those flags.
