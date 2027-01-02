- Switching from C or C++ coverage to mutation testing could leave an old
  executable in use when Make compared file times in whole seconds. Mutants
  could appear to survive because the executable had no mutation switches.
  Supercov measures C and C++ projects again on the first run after upgrading
  so it won't reuse affected verdicts. Earlier reports remain available.
