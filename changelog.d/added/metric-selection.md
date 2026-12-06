- `--metric <kind>`, repeated, picks the coverage kinds a run measures:
  `supercov --metric lines -- npm test`. Lines, statements and functions are
  always measured; a run that leaves branches or MC/DC out says so on its first
  line and in its summary, and reads them as not measured, never 0%.
