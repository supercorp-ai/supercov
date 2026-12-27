- **Java: `supercov mutants` works on code that matches patterns.** The copy
  that holds the mutants did not compile where a condition binds a name
  (`if (value instanceof String s && s.length() > 2)`, Java 16 and newer), and
  the whole pass ended without a verdict.
