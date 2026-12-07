- Python: a run with `--metric lines` probes no decision, condition,
  short-circuit, loop, `try` or `match` outcome, only statements and functions,
  which each test reaches exactly as in a run of every kind. Measured on GitHub
  Actions, five rounds each: pallets/jinja 3.1.4 went from 2.99x of plain to
  1.95x (4.66–4.85 s to 3.04–3.12 s), pallets/click 8.1.7 from 2.72x to 1.93x
  (2.51–2.67 s to 1.77–1.82 s).
