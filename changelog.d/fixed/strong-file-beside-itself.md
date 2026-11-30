- JavaScript strong pass (node:test, Jest, Mocha, AVA, tap, bun:test): a test
  file that can't run beside a copy of itself, such as one that starts a server
  on a fixed port, could have its tests reach another job's server, which was
  running a different mutant or none. That gave false kills and survivors. Each
  file's first baseline now runs as two copies at once. Where they end
  differently, that file's jobs run one at a time, and the pass names it.
