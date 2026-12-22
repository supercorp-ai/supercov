- Ruby, Java, Kotlin and Go runs, and servers measured under browser tests,
  finish sooner: publishing a run no longer reads its whole evidence archive
  back to find the source record it has just written, as JavaScript and Python
  runs already did not. Publication took 200 ms on Shopify's liquid and now
  takes 89 ms; on gson 255 ms and now 148 ms. What each run records is
  unchanged.
