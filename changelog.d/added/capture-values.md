- `supercov --capture-values -- <test command>` records every call of a named
  JavaScript or TypeScript function: `this` and the arguments at entry, the
  result or thrown value at exit (an async function's once it settles), and the
  calls it made to imported packages and globals, each under the test that
  made it. `supercov runs <run> values` prints them as JSON lines. Recording
  runs none of the program's code (getters, `toJSON` and proxies are marked,
  not read), keeps the first 20 distinct calls per function per test, and never
  writes a credential.
