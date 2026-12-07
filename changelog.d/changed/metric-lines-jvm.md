- Java and Kotlin: a run with `--metric lines` wraps no `if`, loop or
  `&&`/`||` condition and records no for-each entry, only statements and
  functions, which each test reaches exactly as in a run of every kind.
  Measured on GitHub Actions, five rounds each: google/gson 2.11.0 went from
  2.56x of plain to 2.38x (13.05–13.78 s to 12.58–12.92 s),
  apache/commons-cli 1.9.0 from 1.126x to 1.096x (8.98–9.38 s to
  8.74–8.92 s).
