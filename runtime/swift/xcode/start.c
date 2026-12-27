// In the library that only Xcode's bundles of tests link: it starts itself, and leaves a note of what the bundle ran in.
#include "sc_config.h"
#include <dlfcn.h>
#include <mach-o/dyld.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

extern void __sc_install(void);

__attribute__((constructor)) static void start(void) {
  if (getenv("SUPERCOV_SWIFT_MUTANT")) return;
  char path[4096], program[4096] = "", here[4096] = "";
  uint32_t size = sizeof program;
  int length = snprintf(path, sizeof path, "%s/%d.host", SC_FOLDER, getpid());
  FILE *note = length > 0 && (size_t)length < sizeof path ? fopen(path, "w") : 0;
  if (note) {
    _NSGetExecutablePath(program, &size);
    fprintf(note, "%s\n", program);
    const char *names[] = {"SIMULATOR_UDID", "SIMULATOR_DEVICE_NAME", "SIMULATOR_RUNTIME_VERSION"};
    for (int i = 0; i < 3; i++) fprintf(note, "%s%s", i ? "\t" : "", getenv(names[i]) ? getenv(names[i]) : "");
    fprintf(note, "\n%s\n", getcwd(here, sizeof here) ? here : "/");
    for (uint32_t i = 0; i < _dyld_image_count(); i++) {
      const char *name = _dyld_get_image_name(i);
      if (name && strstr(name, ".xctest/")) fprintf(note, "%s\n", name);
    }
    fclose(note);
  }
  __sc_install();
}
