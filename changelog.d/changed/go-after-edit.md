- A Go run after an edit is faster: cobra's `go test` step went from 1.65 s to
  1.48 s and gin's from 2.54 s to 2.26 s (with `-coverprofile` 1.43 and 2.34).
  Supercov keeps links and vets for a repeat only once nothing has changed since
  the last run, and compiles the project without the debug information that
  `go test` leaves out of a test binary anyway. A command that keeps the binary,
  takes a profile or sets `-gcflags` or `-ldflags` is compiled as before.
