- Ruby, Java, Kotlin and Go runs, and servers measured under browser tests,
  finish sooner. Publishing a run no longer reads its whole evidence archive
  back to find the source record it has just written, as JavaScript and Python
  runs already did not. A Ruby run now records each test phase once, as
  Python does, rather than once per line and decision it ran. Python, Ruby
  and server runs write each test's record on all cores. On Shopify's liquid
  the evidence shrank from 148 MB to 38 MB, and the time after the tests went
  from 630 ms to 310 ms. On jinja the evidence step went from 350 ms to
  290 ms, and on gson publication went from 255 ms to 148 ms. Every coverage
  figure, test and phase answer is unchanged.
