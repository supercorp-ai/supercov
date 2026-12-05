- A run in a shallow clone, as most CI checkouts are, sets up its workspace
  faster: the workspace's repository borrows the project's Git objects
  instead of packing a copy of them. On Excalidraw the workspace step went
  from about 0.55 s to 0.09 s a run, and its build from 1.30x to 1.27x the
  instructions of a plain build.
