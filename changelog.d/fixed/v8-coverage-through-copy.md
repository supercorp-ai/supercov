- V8's coverage files that a command keeps (`NODE_V8_COVERAGE`, as c8
  reads them) no longer count Supercov's probes as the author's branches:
  each file a measured process writes is read through the instrumented
  copy once that process exits, before c8 or the next command reads it.
  Each range starts and ends on the author's text, ranges of Supercov's
  own code are dropped, and a range a probe cut short reaches as far as it
  would without the probe.
