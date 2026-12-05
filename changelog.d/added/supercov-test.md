- `supercov test` finds the project's test command and measures it: a
  `package.json` test script (with npm, pnpm, yarn or bun, as the project
  says), `cargo test`, `go test ./...`, Maven, Gradle, pytest (through uv or
  Poetry where they keep the environment), `python -m unittest`, RSpec, Rails
  or Rake. It says which it chose and why; `--plan` prints it and measures
  nothing. Where two languages each name a command, or a language's files
  leave its runner open, it chooses none and lists them. `supercov mutants`
  with no run and no command measures what it finds.
