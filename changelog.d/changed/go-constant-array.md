- Go: a run after an edit compiles faster. A probe is a store into an array of a
  constant size, with no bounds check to compile, and an `if` with one condition
  is stored by the arm it takes instead of through a call around the condition.
