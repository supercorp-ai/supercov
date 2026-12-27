- **Java and Kotlin: a file that does not compile with Supercov's probes no
  longer stops the run.** The build runs again with that file as you wrote it,
  the run says which file it was, and its lines are left out of the numbers
  instead of counting as missed. An error of your own still fails the run as it
  fails your build.
