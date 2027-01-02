- Switching from C or C++ coverage to mutation testing could leave an old
  executable in use when Make compared file times in whole seconds. Mutants
  could appear to survive because the executable had no mutation switches.
