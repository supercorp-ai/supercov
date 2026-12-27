- **Java and Kotlin: suites that ran and recorded nothing are measured.**
  - Gradle projects with the configuration cache on: once your own build had
    saved a configuration, the measured copy took it up and ran the tests in
    your project instead, recording nothing. `supercov mutants` was affected
    in the same way.
  - Large suites no longer run out of memory under Supercov: what each test
    reached takes a small part of the heap it did (Commons Lang's 57,450 tests
    stopped after 10,484).
  - Two tests of a class with the same `@DisplayName`, and tests a build runs
    twice, no longer end a finished run with "duplicate frontend phase ID".
    The first are told apart by their methods, the second by a number.
  - JUnit 4 projects that use Kotest's assertions alone.
  - Maven modules with a `module-info.java`: the copy runs their tests on the
    class path, where the listener is found.
  - Gradle builds that lower JUnit to an earlier version than their files
    name: the copy takes the version the build settles on.
  - Gradle builds that fail on any warning of the Java compiler, wherever they
    say so: a warning about Supercov's own code no longer fails the copy.
    Error Prone is switched off there too, as in Maven builds.
