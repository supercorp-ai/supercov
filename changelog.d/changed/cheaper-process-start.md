- A Node process of a JavaScript run starts faster: it no longer looks at
  every measured file when it starts. The lengths of the files' text, which a
  `vm` call needs, are worked out once per run by the first process and read
  by the rest from one file. Every Vitest test file in a jsdom environment
  paid a stat and two path joins per measured file: Rallly's Vitest run went
  from 1.077x to 1.044x the instructions of a plain run. The answers are the
  same.
