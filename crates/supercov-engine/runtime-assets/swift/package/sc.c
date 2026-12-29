// What a process of tests leaves: one file, mapped, so that a crash or an `exit` in the middle of a test loses nothing.
//
// Each test has a run of SC_SLOTS bytes, one for each probe, and what ran outside of every test has the first. They lie in
// blocks of SC_BLOCK tests, each SC_SPAN bytes long and with its runs 64 bytes from its start. Names and results go to a
// text file beside it: `S<number>\t<name>` and `E<number>\t<how it ended>\t<seconds>`.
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

#define SC_BLOCK 1024
#define SC_BLOCKS 4096
#define SC_SPAN ((size_t)SC_BLOCK * SC_SLOTS + 65536)

static uint8_t nowhere[SC_SLOTS + 1];
SC_OWN uint8_t *__sc_region = nowhere;
SC_OWN uint32_t __sc_active = 0;
#define SC_MUTANT "SUPERCOV_SWIFT_MUTANT"
static uint8_t *_Atomic blocks[SC_BLOCKS];
static char **_Atomic labels[SC_BLOCKS];
static pthread_mutex_t adding = PTHREAD_MUTEX_INITIALIZER;
static int hits = -1, names = -1;
static int32_t tests = 0;
static _Atomic int32_t current = 0;
static int32_t (*resolver)(void) = 0;

struct header { uint32_t magic, slots, block, span; };

static uint8_t *run(int32_t test) { return blocks[test / SC_BLOCK] + 64 + (size_t)(test % SC_BLOCK) * SC_SLOTS; }

static bool add_block(int32_t at) {
  if (at >= SC_BLOCKS || ftruncate(hits, (off_t)(SC_SPAN * (size_t)(at + 1))) != 0) return false;
  uint8_t *map = mmap(0, SC_SPAN, PROT_READ | PROT_WRITE, MAP_SHARED, hits, (off_t)(SC_SPAN * (size_t)at));
  if (map == MAP_FAILED) return false;
  labels[at] = calloc(SC_BLOCK, sizeof(char *));
  if (!labels[at]) return false;
  blocks[at] = map;
  return true;
}

int32_t __sc_test_index(const char *name) {
  if (names < 0) return 0;
  char *kept = strdup(name);
  if (!kept) return 0;
  for (char *at = kept; *at; at++) if (*at == '\n' || *at == '\r') *at = ' ';
  pthread_mutex_lock(&adding);
  int32_t test = tests + 1;
  if (test % SC_BLOCK == 0 && !blocks[test / SC_BLOCK] && !add_block(test / SC_BLOCK)) test = 0;
  if (test) {
    tests = test;
    labels[test / SC_BLOCK][test % SC_BLOCK] = kept;
    dprintf(names, "S%d\t%s\n", test, kept);
  }
  pthread_mutex_unlock(&adding);
  return test;
}

void __sc_test_begin(const char *name) {
  if (names < 0) return;
  current = __sc_test_index(name);
  __sc_region = run(current);
}
void __sc_test_end(uint8_t how, double seconds) {
  if (names < 0) return;
  dprintf(names, "E%d\t%c\t%.6f\n", current, how, seconds);
  current = 0;
  __sc_region = resolver ? 0 : run(0);
}
void __sc_resolve_with(int32_t (*with)(void)) { if (names >= 0) { resolver = with; __sc_region = 0; } }

void __sc_way(uint8_t *probes, uint64_t *seen, int32_t condition, int32_t count, const uint8_t *ways, bool value) {
  // Two bits for each condition: whether it was seen, and as what. The first one begins anew.
  if (condition == 0) *seen = 0;
  *seen |= (uint64_t)(value ? 3 : 1) << (2 * condition);
  for (int32_t way = 0; ways[way * count]; way++) {
    uint64_t whole = 0;
    for (int32_t at = 0; at < count; at++) {
      uint8_t is = ways[way * count + at];
      if (is != '-') whole |= (uint64_t)(is == '1' ? 3 : 1) << (2 * at);
    }
    if (whole == *seen) { probes[way] = 1; return; }
  }
}

uint64_t __sc_now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec; }
void __sc_stop_loop(void *loop) {
#ifdef __linux__
  typedef __attribute__((swiftcall)) void stopper(__attribute__((swift_context)) void *);
  static stopper *_Atomic real = 0;
  stopper *known = real;
  if (!known) real = known = (stopper *)dlsym(RTLD_NEXT, "$s10Foundation7RunLoopC5_stopyyF");
  if (known) known(loop);
#else
  (void)loop;
#endif
}

// The Swift runtime's: which task runs on this thread.
#if __has_attribute(swiftcall)
#define SWIFTCC __attribute__((swiftcall))
#else
#define SWIFTCC
#endif
extern SWIFTCC void *swift_task_getCurrent(void) __attribute__((weak));

static __thread struct { void *task; int32_t test; uint32_t id; } known;

/// The test that this code runs for.
static int32_t whose(void) {
  if (__sc_region || !resolver) return current;
  void *task = &swift_task_getCurrent != 0 ? swift_task_getCurrent() : 0;
  if (!task) return 0;
  // A task's number tells it from an earlier one at the same address.
  uint32_t id = *(uint32_t *)((char *)task + 36);
  if (__builtin_expect(task != known.task || id != known.id, 0)) {
    known.test = resolver();
    known.task = task;
    known.id = id;
  }
  return known.test;
}
uint8_t *__sc_find(void) { return run(whose()); }

// What a probe jumps to while tests run in parallel: keeps every register but the answer's, and leaves the
// 128 bytes below the stack pointer alone, which a function without calls may use.
#if defined(__APPLE__) && defined(__arm64__)
__asm__(".text\n.globl ___sc_find_keep\n.p2align 2\n___sc_find_keep:\n"
        "sub sp, sp, #816\n"
        "stp x0, x1, [sp, #0]\nstp x2, x3, [sp, #16]\nstp x4, x5, [sp, #32]\nstp x6, x7, [sp, #48]\nstp x8, x9, [sp, #64]\nstp x10, x11, [sp, #80]\nstp x12, x13, [sp, #96]\nstp x14, x15, [sp, #112]\nstp x17, x30, [sp, #128]\n"
        "stp q0, q1, [sp, #144]\nstp q2, q3, [sp, #176]\nstp q4, q5, [sp, #208]\nstp q6, q7, [sp, #240]\nstp q16, q17, [sp, #272]\nstp q18, q19, [sp, #304]\nstp q20, q21, [sp, #336]\nstp q22, q23, [sp, #368]\nstp q24, q25, [sp, #400]\nstp q26, q27, [sp, #432]\nstp q28, q29, [sp, #464]\nstp q30, q31, [sp, #496]\nstp q8, q9, [sp, #528]\nstp q10, q11, [sp, #560]\nstp q12, q13, [sp, #592]\nstp q14, q15, [sp, #624]\n"
        "bl ___sc_find\nmov x16, x0\n"
        "ldp q0, q1, [sp, #144]\nldp q2, q3, [sp, #176]\nldp q4, q5, [sp, #208]\nldp q6, q7, [sp, #240]\nldp q16, q17, [sp, #272]\nldp q18, q19, [sp, #304]\nldp q20, q21, [sp, #336]\nldp q22, q23, [sp, #368]\nldp q24, q25, [sp, #400]\nldp q26, q27, [sp, #432]\nldp q28, q29, [sp, #464]\nldp q30, q31, [sp, #496]\nldp q8, q9, [sp, #528]\nldp q10, q11, [sp, #560]\nldp q12, q13, [sp, #592]\nldp q14, q15, [sp, #624]\n"
        "ldp x0, x1, [sp, #0]\nldp x2, x3, [sp, #16]\nldp x4, x5, [sp, #32]\nldp x6, x7, [sp, #48]\nldp x8, x9, [sp, #64]\nldp x10, x11, [sp, #80]\nldp x12, x13, [sp, #96]\nldp x14, x15, [sp, #112]\nldp x17, x30, [sp, #128]\n"
        "add sp, sp, #816\nbr x17\n");
#elif defined(__x86_64__) && defined(__linux__)
__asm__(".text\n.globl __sc_find_keep\n.hidden __sc_find_keep\n.type __sc_find_keep, @function\n.p2align 4\n__sc_find_keep:\n"
        "leaq -128(%rsp), %rsp\npushq %rbp\nmovq %rsp, %rbp\npushq %rax\npushq %rcx\npushq %rdx\npushq %rsi\npushq %rdi\npushq %r8\npushq %r9\npushq %r10\n"
        "subq $256, %rsp\nandq $-16, %rsp\n"
        "movups %xmm0, 0(%rsp)\nmovups %xmm1, 16(%rsp)\nmovups %xmm2, 32(%rsp)\nmovups %xmm3, 48(%rsp)\nmovups %xmm4, 64(%rsp)\nmovups %xmm5, 80(%rsp)\nmovups %xmm6, 96(%rsp)\nmovups %xmm7, 112(%rsp)\n"
        "movups %xmm8, 128(%rsp)\nmovups %xmm9, 144(%rsp)\nmovups %xmm10, 160(%rsp)\nmovups %xmm11, 176(%rsp)\nmovups %xmm12, 192(%rsp)\nmovups %xmm13, 208(%rsp)\nmovups %xmm14, 224(%rsp)\nmovups %xmm15, 240(%rsp)\n"
        "callq __sc_find@PLT\nmovq %rax, %r11\n"
        "movups 0(%rsp), %xmm0\nmovups 16(%rsp), %xmm1\nmovups 32(%rsp), %xmm2\nmovups 48(%rsp), %xmm3\nmovups 64(%rsp), %xmm4\nmovups 80(%rsp), %xmm5\nmovups 96(%rsp), %xmm6\nmovups 112(%rsp), %xmm7\n"
        "movups 128(%rsp), %xmm8\nmovups 144(%rsp), %xmm9\nmovups 160(%rsp), %xmm10\nmovups 176(%rsp), %xmm11\nmovups 192(%rsp), %xmm12\nmovups 208(%rsp), %xmm13\nmovups 224(%rsp), %xmm14\nmovups 240(%rsp), %xmm15\n"
        "leaq -64(%rbp), %rsp\npopq %r10\npopq %r9\npopq %r8\npopq %rdi\npopq %rsi\npopq %rdx\npopq %rcx\npopq %rax\npopq %rbp\nleaq 128(%rsp), %rsp\njmpq *%r10\n");
#endif

#if __has_include("include/sc_library.h")
// The library for the tests, which Xcode links only into bundles of them, starts itself.
static void install(void) {}
#elif defined(__APPLE__)
#include <mach-o/dyld.h>
static void hook(void) {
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
static void install(void) { hook(); }
#else
extern void __sc_install(void) __attribute__((weak));
static void install(void) { if (__sc_install) __sc_install(); }
#endif

// A variable that a build's tools set themselves: these alone are written down.
static bool is_of_the_build(const char *text) {
  static const char *const known[] = {"CPATH=", "DYLD_", "LD_LIBRARY_PATH=", "LIBRARY_PATH=", "LLVM_PROFILE_FILE=", "MANPATH=", "NO_COLOR=", "SDKROOT=", "SUPERCOV_SWIFT_", "SWIFT_TESTING_", "XCTest", "_="};
  for (size_t at = 0; at < sizeof known / sizeof *known; at++) if (strncmp(text, known[at], strlen(known[at])) == 0) return true;
  return false;
}

// Writes down how SwiftPM started this process, for the next run to do the same (`swift_again.rs`): only where it is the
// one that Supercov started, and gave this process every variable as it was given it.
static void say_started(char *path, size_t length, int count, char **words, char **given) {
  char asked[4096], text[32] = "", directory[4096];
  int whole = snprintf(asked, sizeof asked, "%s/%d.given", SC_FOLDER, getppid());
  int from = whole > 0 && (size_t)whole < sizeof asked ? open(asked, O_RDONLY | O_CLOEXEC) : -1;
  if (from < 0) return;
  ssize_t read_of = read(from, text, sizeof text - 1);
  close(from);
  uint64_t sum = 0;
  for (char **at = given; *at; at++) {
    if (is_of_the_build(*at)) continue;
    uint64_t one = 0xcbf29ce484222325;
    for (const char *letter = *at; *letter; letter++) one = (one ^ (uint8_t)*letter) * 0x100000001b3;
    sum += one;
  }
  if (read_of <= 0 || strtoull(text, 0, 10) != sum || !getcwd(directory, sizeof directory)) return;
  strcpy(path + length, ".start");
  FILE *to = fopen(path, "we");
  if (!to) return;
  fprintf(to, "%s%c%d%c", directory, 0, count, 0);
  for (int at = 0; at < count; at++) fprintf(to, "%s%c", words[at], 0);
  for (char **at = given; *at; at++) if (is_of_the_build(*at)) fprintf(to, "%s%c", *at, 0);
  fclose(to);
}

__attribute__((constructor)) static void start(int count, char **words, char **given) {
  const char *mutant = getenv(SC_MUTANT);
  if (mutant) {
    // Whether its tests pass is all that is asked of it.
    __sc_active = (uint32_t)strtoul(mutant, 0, 10);
    return;
  }
  // A program that is started again after the run finds nobody who waits for what it did.
  if (access(SC_FOLDER, W_OK) != 0) return;
  struct timespec now;
  clock_gettime(CLOCK_REALTIME, &now);
  char path[4096];
  int length = snprintf(path, sizeof path, "%s/%d-%lld%09ld", SC_FOLDER, getpid(), (long long)now.tv_sec, now.tv_nsec);
  if (length <= 0 || (size_t)length + 8 > sizeof path) return;
  strcpy(path + length, ".hits");
  hits = open(path, O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC, 0644);
  if (hits < 0 || !add_block(0)) return;
  *(struct header *)(void *)blocks[0] = (struct header){0x53435732, SC_SLOTS, SC_BLOCK, (uint32_t)SC_SPAN};
  strcpy(path + length, ".names");
  names = open(path, O_CREAT | O_EXCL | O_WRONLY | O_APPEND | O_CLOEXEC, 0644);
  if (names < 0) return;
  __sc_region = run(0);
  // A program that a test started works for that test.
  const char *parent = getenv("SUPERCOV_SWIFT_TEST");
  if (parent && *parent) { current = __sc_test_index(parent); __sc_region = run(current); return; }
  say_started(path, (size_t)length, count, words, given);
  install();
}

#ifdef __linux__
// A program that a test starts gets the test's name and the mutant that is on, also where it is given none of the rest.
typedef int spawner(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const *, char *const *);

static int spawn(const char *which, pid_t *pid, const char *path, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *how, char *const *words, char *const *given) {
  static const char *const marks[2] = {"SUPERCOV_SWIFT_TEST=", SC_MUTANT "="};
  spawner *real = (spawner *)dlsym(RTLD_NEXT, which);
  int32_t test = names < 0 ? 0 : whose();
  const char *values[2] = {test ? labels[test / SC_BLOCK][test % SC_BLOCK] : 0, getenv(SC_MUTANT)};
  size_t count = 0, used = 0;
  while (given && given[count]) count++;
  char **all = values[0] || values[1] ? calloc(count + 3, sizeof *all) : 0, *texts[2] = {0, 0};
  for (int i = 0; i < 2 && all; i++) {
    if (!values[i]) continue;
    texts[i] = malloc(strlen(marks[i]) + strlen(values[i]) + 1);
    if (texts[i]) { strcpy(stpcpy(texts[i], marks[i]), values[i]); all[used++] = texts[i]; }
  }
  for (size_t i = 0; i < count && all; i++) {
    bool ours = false;
    for (int j = 0; j < 2; j++) ours |= texts[j] && strncmp(given[i], marks[j], strlen(marks[j])) == 0;
    if (!ours) all[used++] = given[i];
  }
  int answer = real(pid, path, actions, how, words, all ? all : given);
  free(texts[0]);
  free(texts[1]);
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
