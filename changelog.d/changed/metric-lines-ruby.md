- Ruby: a run with `--metric lines` places no decision, short-circuit, loop,
  `&.` or unmatched-`case` probe, only statements and functions, which each
  test reaches exactly as in a run of every kind. A decision or loop whose
  outcome proves a modifier statement (`x if a && b`, `x while c`) keeps its
  probe. Measured on GitHub Actions, five rounds each: rack/rack 3.1.8 went
  from 2.30x of plain to 1.91x (7.89–8.33 s to 6.48–6.87 s).
