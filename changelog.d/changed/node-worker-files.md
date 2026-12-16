- When code runs while a `node --test` worker loads its modules, Supercov
  can now identify which test file ran it. Mutation runs keep every candidate
  in that file and in any other file with a reason to run. When the evidence
  is ambiguous, Supercov keeps the broader selection.
