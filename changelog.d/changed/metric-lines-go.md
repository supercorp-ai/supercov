- Go: a run with `--metric lines` wraps no `if`, `for` or `&&`/`||` condition
  and records no range-loop or `switch` outcome, only statements and
  functions, which each test reaches exactly as in a run of every kind.
  Measured on GitHub Actions, five rounds each: spf13/cobra 1.8.1 went from
  2.27x of plain to 2.00x (1.00–1.03 s to 0.88–0.91 s), gin-gonic/gin 1.10.0
  from 1.83x to 1.68x (1.19–1.24 s to 1.09–1.13 s).
