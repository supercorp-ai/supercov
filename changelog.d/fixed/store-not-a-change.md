- A stale run's list of files changed since it leaves out Supercov's own
  `.supercov` store, which Git lists where the store came without its
  `.gitignore`, such as a downloaded CI artifact.
