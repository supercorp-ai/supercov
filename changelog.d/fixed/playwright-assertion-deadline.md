- Playwright mutation runs give a failed assertion time to report its
  result even when its own timeout falls just before the mutant's limit.
  This prevents a killed mutant from being reported as a timeout.
