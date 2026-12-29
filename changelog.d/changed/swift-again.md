- Swift: a repeated `swift test` starts sooner. Where nothing changed since a
  run that passed, Supercov starts the same test processes again without
  SwiftPM, which compiles the manifest and looks through the build each time.
  SwiftPM still runs after an edit, after a failure, with options that choose
  tests, and for packages with build plugins or manifests that read other files.
