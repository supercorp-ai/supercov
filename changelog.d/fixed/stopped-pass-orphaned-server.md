- A command Supercov stops (a pass at its budget, a command past
  `SUPERCOV_COMMAND_TIMEOUT_MS`, Ctrl-C) no longer now and then leaves its
  web server running. Stopped as it was starting Playwright's `webServer`,
  the runner could start the server and die by the signal straight after,
  skipping the exit handler that ends it; the server, in a process group of
  its own and no longer under the command, kept its port, and the next pass's
  server could not start. Every process a command starts now carries a mark
  of that command, and what still carries it is ended with the command,
  including a process that moves to a process group of its own only after
  the command has ended.
