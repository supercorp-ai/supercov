- JavaScript mutation runs stop starting files once a test catches the
  mutant. After an edit, they can try the file that caught it last time
  first. Rust can start a previously slow mutant in isolation. Both check
  the mutant again against current tests.
