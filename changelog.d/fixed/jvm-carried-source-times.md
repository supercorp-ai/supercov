- Java and Kotlin under Maven or Gradle: a second run compiles only what
  changed again, as the build itself does. On macOS every run recompiled
  every module, because the carried classes kept their old times while the
  sources were given a newer one; gson's tests took 7.8 s instead of 3.7.
