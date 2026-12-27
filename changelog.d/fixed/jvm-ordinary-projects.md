- **Java and Kotlin: more projects build in the measured copy.** Of 31 public
  projects tried, 7 stopped before their first test in a coverage run, and 13
  with `supercov mutants`, because the copy did not compile or was set up for
  the wrong build. Fixed:
  - Kotlin conditions that narrow a type by an equality or a safe call
    (`if (name == "a") name.length`), in every Kotlin from 1.8.
  - Java conditions that assign a variable (`while (open && (n = read()) > 0)`).
  - Kotlin statements written under an annotation (`@OptIn(...)` on the line
    before), which now count as covered or not like any other, lines that start
    with `+"text"`, loops on one line, and contracts named in full.
  - A `pom.xml` beside a Gradle build: the build your command starts is the one
    measured.
  - Kotlin modules without Java that compile for another JVM version than the
    build's Java would ("Inconsistent JVM Target Compatibility").
  - Maven modules whose parent has a parent of its own, and JUnit dependencies
    declared on one line in a Gradle script.
  - Kotlin calls with one type argument (`listOf<String>("a")`), which were read as two comparisons, and `else if … ->` in a `when`.
  - Kotlin `when` branches that start with `!i…` (`!initialized ->`), and `!a!!.b()`, whose mutants did not compile.
  - Gradle builds whose version catalog names JUnit's BOM and whose modules do not all use it.
  - `supercov mutants`: tests that are part of a named Java module.
  - Maven builds that turn on Kotlin's incremental compiler.
  - Kotlin loops whose body is one statement on the next line (`for (x in xs)`
    without braces): the copy ran the statement once, after the loop.
  - A `pom.xml` that names its source directory (`src/main/kotlin`, as Kotlin's
    own template does), builds that run Error Prone on every source, Kotlin
    modules that set an older target for Java alone, `mockito-junit-jupiter`
    taken for JUnit's version, and a linter's test texts taken for TestNG tests.
  - Files left out because they could not be read: Java's `T @NonNull ... x`,
    and in Kotlin `override`, `internal`, `inline`, `public` and `private` as
    names, `[]`, `as String?` before a comment, a comma after what `catch`
    names, and a class that delegates (`class A(b: B) : B by b {`).
  - `supercov mutants`: values returned to a written type (`fun size(): Long =
    5`), functions that never return, divisions, `return` before a comment or a
    parenthesis, and assignments in a lambda.
- **Kotlin Multiplatform modules are measured** in their JVM target, with the
  code the targets share where the command builds it for the JVM alone
  (`./gradlew jvmTest`).
- **Kotlin tests that use only `kotlin.test`'s annotations are recorded.** On
  JUnit 4, the default until a build calls `useJUnitPlatform()`, such a module
  ended with "the test run wrote no coverage evidence".
