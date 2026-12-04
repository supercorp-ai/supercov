- A JavaScript run spends less time before and after its tests: a copy
  restored from the instrumentation cache is restored and checked on every
  core, the run's sources are read back and fingerprinted on every core, the
  evidence goes from the trash while the run is published, and publication
  no longer reads the archive back for its source manifest or summarises
  each file by scanning the whole run. The answers are the same.
