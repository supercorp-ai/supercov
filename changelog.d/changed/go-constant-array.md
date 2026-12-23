- Go: a run after an edit compiles faster. A probe is a store into an array of a
  constant size, with no bounds check to compile: on cobra such a run went from
  1.37 to 1.25 times `go test -cover`, on gin from 1.26 to 1.16.
