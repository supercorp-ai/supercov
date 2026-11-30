- A test that reads a measured file as text sees it as written. Tests of a
  browser script that check what the file says, or run it in a `vm` sandbox
  of their own, failed on the instrumented copy: its first line was
  Supercov's, and a fresh sandbox had no runtime ("Cannot read properties of
  undefined (reading 'mcdcBegin')"). Code Supercov does not measure now reads
  the file as its author wrote it, while measured code and tools under
  `node_modules` still read the copy. The file's text run in a `vm` context
  runs as the copy with the run's runtime, so it is still measured.
- `node --check` on a measured file no longer fails with "WeakRef: invalid
  target": Node fails a syntax check of any file with an inline source map
  while source maps are on, and Supercov now turns them off for a check.
