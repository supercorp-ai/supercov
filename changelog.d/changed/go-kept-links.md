- A Go run with nothing changed since the last one is faster than `go test`
  itself. `go test -count=1` links every test binary again each time and, up to
  Go 1.25, vets every package again; Supercov gives it the binary and the vet
  result of the last run where the tool, its flags, its environment and every
  file it reads are the same. cobra's run went from 197 ms to 118 ms (plain
  `go test` 124 ms, with `-cover` 130 ms) and gin's from 486 ms to 328 ms (387 and
  405), with the same coverage. The first run in a checkout keeps nothing, so a CI
  job that starts from a fresh one pays nothing. What vet finds is still printed each time. The
  outputs are kept in `.supercov/cache/go-tools`, at most 1 GB.
