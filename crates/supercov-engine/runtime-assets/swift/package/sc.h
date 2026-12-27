// What the probes of rewritten Swift sources call.
#pragma once
#include <stdbool.h>
#include <stdint.h>
// Linux links a direct reference into a shared library only when the symbol is the library's own. On the Mac that is
// not needed, and Swift's build would hide the symbol from the other modules.
#ifdef __APPLE__
#define SC_OWN
#else
#define SC_OWN __attribute__((visibility("hidden")))
#endif
#ifdef __cplusplus
extern "C" {
#endif

/// Where hits go: the running test's bytes, or null while tests run in parallel.
extern SC_OWN uint8_t *_Nullable __sc_region;
/// The number of the mutant that is on, or 0.
extern SC_OWN uint32_t __sc_active;
/// The bytes of the test that the current task belongs to.
uint8_t *_Nonnull __sc_find(void);

/// For the test target's part: a test starts or ends, tests run in parallel.
void __sc_test_begin(const char *_Nonnull name);
void __sc_test_end(uint8_t how, double seconds);
int32_t __sc_test_index(const char *_Nonnull name);
void __sc_resolve_with(int32_t (*_Nonnull resolver)(void));
/// One more condition of a decision was seen: `seen` has those before it, and `ways` what each is on every way through.
void __sc_way(uint8_t *_Nonnull probes, uint64_t *_Nonnull seen, int32_t condition, int32_t count, const uint8_t *_Nonnull ways, bool value);
/// Foundation's own way to stop a run loop.
uint64_t __sc_now(void);
void __sc_stop_loop(void *_Nonnull loop);

#define SC_INLINE static inline __attribute__((always_inline))

// No call that the compiler sees: a function that had none keeps its small frame, which is most of what a probe
// costs in debug code. Only while tests run in parallel does a probe jump away, and that code keeps every register.
#if defined(__APPLE__) && defined(__arm64__)
#if __has_include("sc_library.h")
// The region is another library's.
#define SC_LOAD(r) "adrp " r ", ___sc_region@GOTPAGE\n\tldr " r ", [" r ", ___sc_region@GOTPAGEOFF]\n\tldr " r ", [" r "]\n\t"
#else
#define SC_LOAD(r) "adrp " r ", ___sc_region@PAGE\n\tldr " r ", [" r ", ___sc_region@PAGEOFF]\n\t"
#endif
#define SC_FAST SC_LOAD("x16") "cbnz x16, 1f\n\tadr x17, 1f\n\tb ___sc_find_keep\n1:\t"
#define SC_ASM(text) __asm__ volatile(text : : : "x16", "x17", "cc", "memory")
// A run of bytes starts at an address that ends in 0x40, so the address is a mark by itself.
#define SC_LOW(n) SC_INLINE void __sc_h##n(void) { SC_ASM(SC_FAST "strb w16, [x16, #" #n "]"); }
#define SC_HIGH(n) SC_INLINE void __sc_h##n(void) { SC_ASM(SC_FAST "add x16, x16, #(" #n " >> 12), lsl #12\n\tstrb w16, [x16, #(" #n " & 4095)]"); }
#elif defined(__x86_64__) && defined(__linux__)
// The way through `__sc_find_keep` lies in a section of its own, so the usual way has no jump that is taken.
#define SC_ASIDE(text) "\n\t.pushsection .text.supercov,\"ax\",@progbits\n2:\t" text "\n\t.popsection"
#define SC_LOW(n) SC_INLINE void __sc_h##n(void) { __asm__ volatile("movq __sc_region(%%rip), %%r11\n\ttestq %%r11, %%r11\n\tjz 2f\n1:\tmovb $1, " #n "(%%r11)" SC_ASIDE("leaq 1b(%%rip), %%r10\n\tjmp __sc_find_keep") : : : "r10", "r11", "cc", "memory"); }
#define SC_HIGH(n) SC_LOW(n)
#else
#define SC_LOW(n) SC_INLINE void __sc_h##n(void) { __sc_here()[n] = 1; }
#define SC_HIGH(n) SC_LOW(n)
#endif

/// The running test's bytes.
SC_INLINE uint8_t *_Nonnull __sc_here(void) {
  uint8_t *_Nonnull run;
#if defined(__APPLE__) && defined(__arm64__)
  __asm__(SC_LOAD("%0") "cbnz %0, 2f\n\tadr x17, 1f\n\tb ___sc_find_keep\n1:\tmov %0, x16\n2:" : "=&r"(run) : : "x16", "x17", "cc", "memory");
#elif defined(__x86_64__) && defined(__linux__)
  __asm__("movq __sc_region(%%rip), %0\n\ttestq %0, %0\n\tjz 2f\n1:" SC_ASIDE("leaq 3f(%%rip), %%r10\n\tjmp __sc_find_keep\n3:\tmovq %%r11, %0\n\tjmp 1b") : "=&r"(run) : : "r10", "r11", "cc", "memory");
#else
  uint8_t *region = __sc_region;
  run = region ? region : __sc_find();
#endif
  return run;
}
/// Code was reached: `__sc_h0()`, `__sc_h1()` and so on, a function for each number, so that the number is part of the code.
#include "sc_hits.h"
/// Whether a mutant is on, or one of `count`.
SC_INLINE bool __sc_is(intptr_t at) { return __sc_active == (uint32_t)at; }
SC_INLINE bool __sc_some(intptr_t at, intptr_t count) { return __sc_active - (uint32_t)at < (uint32_t)count; }
#ifdef __cplusplus
}
#endif
