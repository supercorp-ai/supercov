- On Linux with glibc older than 2.43 (Ubuntu 24.04 ships 2.39), a run could
  stop with "failed to join thread: Invalid argument" or crash. Supercov let
  short worker threads go without waiting for them, and glibc's
  `pthread_detach` racing a thread's exit (glibc bug 19951) could mark
  another thread as detached. Every thread Supercov starts is now waited for.
