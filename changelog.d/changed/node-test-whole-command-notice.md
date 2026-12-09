- A strong pass whose node:test jobs cannot be narrowed to one test file (a
  command that is not `node [options] --test [files]`, or a `sh -c` script
  with `$`, `&&`, `|`, `;` or a redirection) says so once, naming the
  command, instead of quietly running the whole suite in every job.
