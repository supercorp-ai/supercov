- **Java and Kotlin: one mutant the compiler refuses no longer ends
  `supercov mutants`.** Its error was not recognised as Maven prints Kotlin's,
  as Ant prints Java's, or on Windows, and the run ended without a verdict for
  any mutant. Where the compiler's error is beside a mutant rather than in it,
  that mutant is reported as an error, with the place and the compiler's
  message, and the others run.
