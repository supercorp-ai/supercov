- A git worktree inside the project (`git worktree add`, such as an agent's
  `.claude/worktrees`) is no longer copied into the instrumented workspace.
  With twenty of them, their build outputs included, the copy took 96 GB and
  about twenty minutes. A submodule is still copied.
