- `--metric <kind>`, repeated, picks the coverage kinds a run measures:
  `supercov --metric lines -- npm test`. Lines, statements and functions are
  always measured; a kind left out is reported as not measured, never 0%, in
  every view and export, and `merge` combines runs kind by kind. The pull
  request Action takes a `metric` input. In JavaScript and TypeScript a run
  without branches places no branch probe: Excalidraw's Vitest suite went
  from 1.23x to 1.12x a run without Supercov, its Vite build from 1.29x to
  1.19x.
