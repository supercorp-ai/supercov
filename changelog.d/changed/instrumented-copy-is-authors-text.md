- A JavaScript or TypeScript file's instrumented copy is the author's text
  with Supercov's code inserted on the lines it belongs to, instead of the
  file printed again: every character the author wrote keeps its line, its
  column and its own place in the source map, which a project's own coverage
  tools read. A file the copy cannot be made of is a bug of
  Supercov's, kept to that file: it runs as written, unmeasured, and the run
  says so.
