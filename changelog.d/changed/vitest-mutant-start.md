- `supercov mutants` is faster on Vitest 4 and later. Each worker finds
  Vitest's own modules where the first worker found them, which was a large
  part of starting one: cookie-es went from 50.5 s to 38.6 s and ufo from
  103 s to 81 s on the same machine.
