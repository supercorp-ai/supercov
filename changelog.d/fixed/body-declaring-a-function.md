- A strong pass of JavaScript or TypeScript now runs the mutant that empties
  a function body declaring a function of its own (a server's start function
  with a nested `stop`): its switch goes ahead of the body's statements.
  Before, it had no switch and was an `error`, which failed a gate on
  `--fail-on error`.
