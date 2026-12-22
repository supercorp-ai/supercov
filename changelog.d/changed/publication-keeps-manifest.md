- Ruby, Java, Kotlin and Go runs, and servers measured under browser tests,
  finish sooner. Publishing a run no longer reads its whole evidence archive
  back to find the source record it has just written, as JavaScript and Python
  runs already did not; and a Ruby run writes each test's record on all
  cores. On Shopify's liquid, the time after the tests went from 630 ms to
  400 ms; on gson, publication went from 255 ms to 148 ms. What each run
  records is unchanged.
