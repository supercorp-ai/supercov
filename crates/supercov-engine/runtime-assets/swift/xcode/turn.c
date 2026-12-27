// In the library with the probes: which mutant is on, and an app that is started to run its tests with mutants.
#include "include/sc.h"
#include <CoreFoundation/CoreFoundation.h>
#include <dispatch/dispatch.h>
#include <dlfcn.h>
#include <mach-o/dyld.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

void __sc_turn(uint32_t mutant) { __sc_active = mutant; }

static void host(void *nothing) {
  (void)nothing;
  // The bundle is in the app: where the system has put that, the app itself knows best.
  char path[8192];
  uint32_t size = 4096;
  if (_NSGetExecutablePath(path, &size) != 0) _exit(71);
  char *end = strstr(path, ".app/");
  if (!end) _exit(71);
  strlcpy(end + 5, getenv("SUPERCOV_SWIFT_HOST"), 4096);
  void *bundle = dlopen(path, RTLD_NOW);
  void (*go)(void) = bundle ? (void (*)(void))dlsym(bundle, "__sc_host") : 0;
  if (!go) { fprintf(stderr, "supercov: %s\n", dlerror()); _exit(71); }
  go();
}

static void launched(CFNotificationCenterRef center, void *observer, CFStringRef name, const void *object, CFDictionaryRef more) {
  (void)center; (void)observer; (void)name; (void)object; (void)more;
  static dispatch_once_t once;
  dispatch_once(&once, ^{ dispatch_async_f(dispatch_get_main_queue(), 0, host); });
}

__attribute__((constructor)) static void start(void) {
  if (!getenv("SUPERCOV_SWIFT_HOST")) return;
  static int me;
  CFStringRef names[] = {CFSTR("UIApplicationDidFinishLaunchingNotification"), CFSTR("NSApplicationDidFinishLaunchingNotification")};
  for (int i = 0; i < 2; i++) CFNotificationCenterAddObserver(CFNotificationCenterGetLocalCenter(), &me, launched, names[i], 0, CFNotificationSuspensionBehaviorDeliverImmediately);
}
