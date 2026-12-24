- `supercov mutants` runs fewer tests per JavaScript or TypeScript mutant. A
  mutant of a constant its module keeps to itself (`const WORD = /^[a-z]+$/`)
  runs the tests that use the constant, not every test that loaded the module,
  and a test that returned before reaching a mutant's statement no longer runs
  for it.
