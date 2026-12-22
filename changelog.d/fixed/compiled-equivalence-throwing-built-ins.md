- JavaScript and TypeScript mutation testing: a mutant of code that calls
  `decodeURI`, `Object.keys`, `isNaN` or another built-in that can throw is
  no longer called `equivalent` when the tests kill it. The check that skips
  mutants compiling to the same code as the original used a minifier that
  takes those calls to have no effects, so it dropped them and the `try`
  around them: on hono, all 12 mutants of a `try { decodeURI(path) } catch`
  were skipped as `equivalent`, and StrykerJS's tests killed 11 of them.
  These built-ins are now opaque to the compare, and those mutants run.
