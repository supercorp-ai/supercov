- On Node 22, test workers can share TypeScript translation for ES modules.
  Each worker checks that the file it loaded still matches before using
  the translation. Tests keep their own processes and coverage records.
