- JavaScript and TypeScript mutation runs now check tests that rely on
  `filter()` or `slice()` returning a separate array. Removing either call
  could appear to survive when the copy had the same length as the input.
