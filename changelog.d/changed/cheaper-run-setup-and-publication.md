- A JavaScript run spends less time after its tests: publication summarises
  each file once instead of scanning the whole run for it, takes the source
  manifest from the run instead of reading the archive back, reads the
  sources back on every core, and empties the trash while it publishes. A
  copy restored from the instrumentation cache is checked and restored on
  every core. The answers are the same. Measured with Speed: publication of
  Rallly's Vitest run went from about 320 ms to 205 ms and its evidence from
  170 ms to 132 ms, and Bulletproof's Vitest run from 1.19x to 1.18x the time
  of a plain run (1.15x to 1.12x the CPU time).
