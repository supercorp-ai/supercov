- Building a run's view is faster: about 8% on a whole run and 10% on a
  merged run of Excalidraw's suite, 7% on an LCOV report. Each test's
  decisions are kept by their place in the manifest, and each vector by
  value, instead of in maps keyed by text made for every one. The output is
  the same byte for byte.
