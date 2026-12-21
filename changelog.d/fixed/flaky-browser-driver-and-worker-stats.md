- A Rust WebAssembly browser run whose ChromeDriver stopped answering starts
  the next one while the silent one still holds its port, so the new driver
  never gets the same address. On the same address, a second request that
  had seen the old driver go silent took the new one for it and started a
  third.
- `mutants test` under Vitest waits for the worker spawner's answer before
  reporting how many workers it started ahead and used: a one-second wait
  left those counts out of the pass profile on a busy machine.
