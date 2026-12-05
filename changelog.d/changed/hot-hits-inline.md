- A probe's hit stays small enough for V8 to inline where code runs hot: its
  rare first-hit path is called apart. Excalidraw's Vitest run went from
  1.23x to 1.22x the instructions of a plain run, its slowest test file
  from about 7.2 s to 5.1 s. The answers are the same.
