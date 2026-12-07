- Jest's and Vitest's own coverage reports no longer count Supercov's probes:
  Jest (babel-jest), Vitest's istanbul provider and Vitest's v8 provider now
  report every parity shape item for item as they do without Supercov.
  Istanbul is handed the author's file beside the instrumented copy, and the
  copy's counters count the author's items; Vitest's v8 provider reads the
  module as Vite would have made it of the author's file, with V8's ranges
  read as c8's are. A run that collects no coverage report does none of this.
