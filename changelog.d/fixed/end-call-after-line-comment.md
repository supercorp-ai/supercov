- With mutants on (`SUPERCOV_MUTANTS=1`, `supercov mutants`, a strong
  pass), a JavaScript file whose last line is a `//` comment with no line
  break after it no longer has Supercov's end-of-file call commented out
  (`// end __scF7.loaded();`). The call begins a line of its own, so the
  module stops counting as loading where its top level ends.
