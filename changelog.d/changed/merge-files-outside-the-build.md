- `merge` refusing runs whose only differences are files outside the build (a
  part's test list downloaded into the checkout) says so: "files outside the
  build differ between runs", and to keep them out of the checkout (e.g.
  `$RUNNER_TEMP`) or pass `--allow-changed` if no test reads them.
