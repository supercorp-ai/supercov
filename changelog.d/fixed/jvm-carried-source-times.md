- Java and Kotlin under Maven or Gradle: a second run compiles only what
  changed again, as the build itself does. A run carries the last run's build
  output into its copy of the project, and two things made Maven compile every
  module anyway: on Linux the copied output got the time it was copied, so a
  generated source (gson's `target/generated-sources`) was newer than its
  class; on macOS the copy kept the old times while each source got a new one.
  Carried files now keep their times, and each unchanged source gets back the
  time it had.
