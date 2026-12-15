- Rust coverage runs store smaller archives by referring to each recorded
  hit and decision vector by number. Large `cargo nextest run` suites also
  read coverage from completed test attempts in parallel.
