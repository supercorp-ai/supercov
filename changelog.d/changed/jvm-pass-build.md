- Mutation testing for Java is faster on Maven projects with short builds. The
  pass leaves the build's own JaCoCo nothing to instrument or report, and keeps
  Maven's JVM to the JIT's first tier where the project has under 1 MB of Java:
  typetools' pass went from 3.56 s to 3.20 s, commons-csv's from 15.6 s to
  15.1 s, with every verdict and killing test the same.
