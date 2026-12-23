- Ruby: from the third run in a checkout on, the files Ruby loads (the
  project's, its tests' and its gems') are loaded as an earlier run compiled
  them, as Bootsnap does for a Rails app, instead of being compiled in every
  process. On Shopify's liquid a measured run went from 477 ms to 421 ms,
  against 465 ms with SimpleCov, with byte-identical evidence. A file is
  compiled again when its text, its probes, the Ruby or its options change,
  and one Ruby warns about each time. They are kept in
  `.supercov/cache/ruby-compiled`.
