- Instrumented JavaScript is smaller, so a bundler has less to parse: the
  probes' bindings have short names, a guard records its false outcome
  without a call frame, and statement probes merge across statements that
  always complete. Excalidraw's Vite build went from 1.27x to 1.25x plain.
  The answers are the same.
