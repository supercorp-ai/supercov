- Instrumenting JavaScript and TypeScript is faster than in 4.34.0: each
  transformer records the text it adds where it adds it, and the copy is the
  author's text with that text laid in, with no second walk over the
  transformed program. On a 500-file benchmark, instrumenting takes 21 ms
  against 4.34.0's 26.5 ms. Copies are byte for byte what they were, except
  that a comment between an operator's operands now stays where it was
  written.
- A strong pass prints each mutant's branch as Supercov's own text, and
  files whose switched copy did not run before (a conditional `if` test, a
  switch after a `return` with no `;`) now get verdicts.
