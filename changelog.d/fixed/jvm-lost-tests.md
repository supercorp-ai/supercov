- **Java and Kotlin: suites that ran and recorded nothing are measured.**
  - Large suites no longer run out of memory under Supercov: what each test
    reached takes a small part of the heap it did (Commons Lang's 57,450 tests
    stopped after 10,484).
  - Two tests of a class with the same `@DisplayName`, and tests a build runs
    twice, no longer end a finished run with "duplicate frontend phase ID".
    The first are told apart by their methods, the second by a number.
  - JUnit 4 projects that use Kotest's assertions alone.
  - Maven modules with a `module-info.java`: the copy runs their tests on the
    class path, where the listener is found.
