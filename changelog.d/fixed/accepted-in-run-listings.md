- `runs <run-id> mutants` reads `supercov.accepted.json`, so acceptance
  survives `supercov merge`: `--json` gives an accepted verdict its reason
  (`strong.accepted`), `--format markdown` folds the accepted survivors apart
  from those the tests leave alive, and the text names it. The gate's stale
  entries now say which name no mutant of the run at all (`goneAccepted`),
  such as an id written against other source, apart from those killed now.
