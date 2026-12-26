// Supercov's Swift trial: one file per process, mapped, so that a crash or an
// `exit` in the middle of a test loses nothing.
//
// Layout: 64 bytes of header, then one run of SC_SLOTS bytes per test. Run 0
// belongs to no test. Names go to a text file beside it.
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "include/sc.h"
#include "sc_config.h"
#include <dlfcn.h>
#include <fcntl.h>
#include <pthread.h>
#include <spawn.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

static uint8_t nowhere[SC_SLOTS + 1];
uint8_t *__sc_region = nowhere;
uint32_t __sc_active = 0;
static uint8_t *runs = 0;
static int names = -1;
static atomic_int tests = 0;
static int32_t (*resolver)(void) = 0;
static char *labels[SC_TESTS + 1];

struct header { uint32_t magic, slots, tests, pid; };

static uint8_t *run(int32_t test) { return runs + (size_t)test * SC_SLOTS; }

int32_t __sc_test_index(const char *name) {
  int32_t test = atomic_fetch_add(&tests, 1) + 1;
  if (test > SC_TESTS || names < 0) return 0;
  labels[test] = strdup(name);
  char line[4096];
  int length = snprintf(line, sizeof line, "%d\t%s\n", test, name);
  if (length > 0) { ssize_t done = write(names, line, (size_t)length < sizeof line ? (size_t)length : sizeof line - 1); (void)done; }
  return test;
}

void __sc_test_begin(const char *name) { if (runs) __sc_region = run(__sc_test_index(name)); }
void __sc_test_end(void) { if (runs) __sc_region = resolver ? 0 : runs; }
void __sc_resolve_with(int32_t (*with)(void)) { if (runs) { resolver = with; __sc_region = 0; } }

// The Swift runtime's: which task runs on this thread.
#if __has_attribute(swiftcall)
#define SWIFTCC __attribute__((swiftcall))
#else
#define SWIFTCC
#endif
extern SWIFTCC void *swift_task_getCurrent(void) __attribute__((weak));

static __thread void *known_task = 0;
static __thread uint32_t known_id = 0;
static __thread uint8_t *known_run = 0;

uint8_t *__sc_find(void) {
  void *task = &swift_task_getCurrent != 0 ? swift_task_getCurrent() : 0;
  if (!task) return runs;
  // A task's number tells it from an earlier one at the same address.
  uint32_t id = *(uint32_t *)((char *)task + 36);
  if (task == known_task && id == known_id) return known_run;
  int32_t test = resolver ? resolver() : 0;
  known_task = task; known_id = id; known_run = run(test);
  return known_run;
}

#ifdef __APPLE__
#include <mach-o/dyld.h>
static void install(void) {
  void (*with)(void) = (void (*)(void))dlsym(RTLD_SELF, "__sc_install");
  // Xcode's test bundle is there already, but came before this library.
  for (uint32_t i = _dyld_image_count(); !with && i-- > 0;) {
    const char *name = _dyld_get_image_name(i);
    if (!name || !strstr(name, ".xctest/")) continue;
    void *image = dlopen(name, RTLD_LAZY | RTLD_NOLOAD);
    if (image) { with = (void (*)(void))dlsym(image, "__sc_install"); dlclose(image); }
  }
  if (with) with();
}
#else
extern void __sc_install(void) __attribute__((weak));
static void install(void) { if (__sc_install) __sc_install(); }
#endif

__attribute__((constructor)) static void start(void) {
  const char *mutant = getenv("SUPERCOV_MUTANT"), *folder = getenv("SUPERCOV_OUT");
  if (mutant) __sc_active = (uint32_t)strtoul(mutant, 0, 10);
  if (!folder) return;
  struct timespec now; clock_gettime(CLOCK_REALTIME, &now);
  char path[4096];
  int length = snprintf(path, sizeof path, "%s/%d-%lld%09ld", folder, getpid(), (long long)now.tv_sec, now.tv_nsec);
  if (length <= 0 || (size_t)length + 8 > sizeof path) return;
  strcpy(path + length, ".hits");
  int file = open(path, O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC, 0644);
  if (file < 0) return;
  size_t size = 64 + (size_t)SC_SLOTS * (SC_TESTS + 1);
  if (ftruncate(file, (off_t)size) != 0) { close(file); return; }
  uint8_t *map = mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
  close(file);
  if (map == MAP_FAILED) return;
  *(struct header *)map = (struct header){0x53435631, SC_SLOTS, SC_TESTS, (uint32_t)getpid()};
  strcpy(path + length, ".names");
  names = open(path, O_CREAT | O_EXCL | O_WRONLY | O_APPEND | O_CLOEXEC, 0644);
  runs = map + 64;
  __sc_region = runs;
  // A program that a test started works for that test.
  const char *parent = getenv("SUPERCOV_TEST");
  if (parent && *parent) { __sc_region = run(__sc_test_index(parent)); return; }
  install();
}

#ifdef __linux__
// A program that a test starts gets the test's name, and what it needs to report.
typedef int spawner(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const *, char *const *);

static int spawn(const char *which, pid_t *pid, const char *path, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *how, char *const *words, char *const *given) {
  spawner *real = (spawner *)dlsym(RTLD_NEXT, which);
  if (!runs || !given) return real(pid, path, actions, how, words, given);
  size_t test = (size_t)(__sc_here() - runs) / SC_SLOTS, count = 0;
  while (given[count]) count++;
  char **all = calloc(count + 4, sizeof *all), text[3][4200];
  if (!all) return real(pid, path, actions, how, words, given);
  size_t used = 0, extra = 0;
  static const char *const wanted[3] = {"SUPERCOV_TEST", "SUPERCOV_OUT", "SUPERCOV_MUTANT"};
  for (size_t i = 0; i < count; i++) if (strncmp(given[i], "SUPERCOV_", 9) != 0) all[used++] = given[i];
  for (size_t i = 0; i < 3; i++) {
    const char *value = i ? getenv(wanted[i]) : test > 0 && test <= SC_TESTS ? labels[test] : getenv(wanted[i]);
    if (!value) continue;
    snprintf(text[extra], sizeof text[extra], "%s=%s", wanted[i], value);
    all[used++] = text[extra++];
  }
  int answer = real(pid, path, actions, how, words, all);
  free(all);
  return answer;
}

__attribute__((visibility("default"))) int posix_spawn(pid_t *pid, const char *path, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *how, char *const words[], char *const given[]) {
  return spawn("posix_spawn", pid, path, actions, how, words, given);
}
__attribute__((visibility("default"))) int posix_spawnp(pid_t *pid, const char *path, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *how, char *const words[], char *const given[]) {
  return spawn("posix_spawnp", pid, path, actions, how, words, given);
}
#endif
