- A Node process of a JavaScript run starts faster: it no longer looks at
  every measured file when it starts. The lengths of the files' text, which
  only a `vm` call needs, are worked out once per run by the first process
  that needs them and read by the rest. jsdom makes such a call in every
  window, so every Vitest test file in a jsdom environment paid a stat and two
  path joins per measured file. The answers are the same.
