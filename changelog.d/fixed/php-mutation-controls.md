- A PHP test that fails because of the order of the tests can no longer
  count as a kill just because it passed with a different mutant.
  The first run after upgrading measures PHP projects again to avoid
  reusing affected verdicts. Earlier reports remain available.
- If a PHP test fails without having run the changed code directly,
  Supercov checks the same change again. A one-off failure no longer
  counts as a kill.
- When many PHP mutants need the same class to run in full, Supercov
  can reuse the passing run of the original class. It no longer gives
  up after twenty successful checks in the same order.
