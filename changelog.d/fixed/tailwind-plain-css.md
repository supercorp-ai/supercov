- Tailwind CSS v4 in a run's workspace builds the same CSS as without
  Supercov. Its automatic source scan read the workspace's own `.supercov`
  folder (Supercov's runtime and cache), and added rules for words found
  there; on Rallly that was four extra rules. The folder is now ignored by
  such scans, as the project's own `.supercov` is.
