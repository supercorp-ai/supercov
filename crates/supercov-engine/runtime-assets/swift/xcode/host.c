// Runs a bundle of tests that no app hosts, in a simulator.
#include <CoreFoundation/CoreFoundation.h>
#include <dlfcn.h>
#include <stdio.h>

int main(int count, char **words) {
  void *bundle = count > 1 ? dlopen(words[1], RTLD_NOW) : 0;
  void (*go)(void) = bundle ? (void (*)(void))dlsym(bundle, "__sc_host") : 0;
  if (!go) { fprintf(stderr, "supercov: %s\n", dlerror()); return 71; }
  go();
  CFRunLoopRun();
  return 72;
}
