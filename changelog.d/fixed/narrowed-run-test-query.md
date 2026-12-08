- `runs <id> test` no longer stops with an internal error on a run that left
  MC/DC out (`--metric lines` or `--metric branches`) while a probe recorded a
  decision anyway, as one that lists its mutants does: a test and a phase list
  no decision, and a test's hits no branch outcome, of a kind the run did not
  measure.
