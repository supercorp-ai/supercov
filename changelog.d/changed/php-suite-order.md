- PHP mutation testing reuses test numbers when a restarted suite has exactly
  the same tests in the same order. Adjacent tests in the same suite share
  the work of selecting their parent suites.
