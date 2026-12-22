- Go runs start their tests sooner. Each copied file is named for the
  project's own path by finding its `package` clause, which only comments and
  blank space can precede, instead of parsing the whole file again. Test files
  are also instrumented side by side. On gin, preparing the workspace went
  from 162 ms to 97 ms, and every file written is byte for byte the same.
