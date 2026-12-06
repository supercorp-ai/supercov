- Jest's own coverage report places a statement or branch that ends at its
  line's end where it does without Supercov: Jest gets a source map of the
  instrumented copy with each line's end, which Vitest, Node and c8, reading
  the copy's own map, do not.
