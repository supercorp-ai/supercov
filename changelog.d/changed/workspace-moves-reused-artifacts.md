- A run that reuses what the last one built prepares its copy sooner. The
  build output it reuses, such as a Maven `target` or the instrumented
  JavaScript, is now moved out of the last copy, which is discarded anyway,
  instead of being copied file by file. Each file keeps its bytes and its
  time. If the preparation fails, the last copy gets its output back. On
  gson, preparing the copy went from 545 ms to 370 ms.
