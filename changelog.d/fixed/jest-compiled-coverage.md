- Jest's own coverage of TypeScript compiled by ts-jest no longer counts
  Supercov's probes as the project's code (26 statements reported for a file
  of 7): a transformer's map of the instrumented copy is composed with the
  copy's own before Jest reads it, so the report is the one ts-jest gives
  without Supercov.
