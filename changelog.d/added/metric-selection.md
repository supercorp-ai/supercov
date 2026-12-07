- `--metric <kind>`, repeated, picks the coverage kinds a run measures:
  `supercov --metric lines -- npm test`. Lines, statements and functions are
  always measured; a run that leaves branches or MC/DC out says so on its first
  line and in its summary, and reads them as not measured, never 0%.
  A kind left out is no obligation in any view or export, and `merge` combines
  runs that measured different kinds kind by kind. The pull-request Action
  takes a `metric` input, one kind a line.
  In JavaScript and TypeScript a run without branches places no branch probe,
  so its tests and builds run with less overhead; the probes that stay record
  as in a run of every kind. Measured against a run of every kind (CPU × a run
  without Supercov): Excalidraw's Vitest suite 1.23x → 1.12x and its Vite build
  1.29x → 1.19x, Bulletproof's unit suite 1.17x → 1.15x, Rallly's Playwright
  suite 1.13x → 1.11x (instructions).
