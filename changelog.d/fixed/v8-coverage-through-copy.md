- V8's coverage files no longer count Supercov's probes as the author's
  branches: c8, v8-to-istanbul and Node's own `--experimental-test-coverage`
  now report every parity shape as they do without Supercov. Each file a
  measured process writes is read through the instrumented copy once that
  process exits, before c8, Node's test runner or the next command reads it.
  Each copy's layout, kept beside the workspace's runtime rather than in the
  copy's own source map, says exactly where the author's text runs in it,
  where Supercov's text stands in place of the author's (an optional call's
  member), and where V8's range after a loop Supercov wraps in a `try` ends
  without Supercov, so each range starts and ends where V8 puts it in the
  author's file. A run whose processes write no V8 coverage loads nothing
  more and parses no larger map.
