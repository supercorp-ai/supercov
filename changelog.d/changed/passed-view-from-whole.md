- Reading a run whose skipped tests recorded nothing is faster: the passed
  view is the whole view without those tests, rather than built again. On
  Excalidraw's Vitest run Supercov's own CPU after the tests went from about
  30 s to 23 s.
