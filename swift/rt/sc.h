// Supercov's Swift trial: what the probes call.
#pragma once
#include <stdbool.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

/// Where hits go: the running test's bytes, or null while tests run in parallel.
extern uint8_t *__sc_region;
/// The number of the mutant that is on, or 0.
extern uint32_t __sc_active;
/// The bytes of the test that the current task belongs to.
uint8_t *__sc_find(void);

/// For the test target's part: a test starts or ends, tests run in parallel.
void __sc_test_begin(const char *name);
void __sc_test_end(void);
int32_t __sc_test_index(const char *name);
void __sc_resolve_with(int32_t (*resolver)(void));

#define SC_INLINE static inline __attribute__((always_inline))
SC_INLINE uint8_t *__sc_here(void) {
  uint8_t *region = __sc_region;
  return __builtin_expect(region != 0, 1) ? region : __sc_find();
}
/// Code was reached.
SC_INLINE void __sc_h(uint32_t at) { __sc_here()[at] = 1; }
/// A condition came out as `value`.
SC_INLINE bool __sc_c(uint32_t at, bool value) { __sc_here()[at + value] = 1; return value; }
/// The same with the test's bytes at hand: a body looks for them once.
SC_INLINE uintptr_t __sc_run(void) { return (uintptr_t)__sc_here(); }
SC_INLINE void __sc_hr(uintptr_t run, uint32_t at) { ((uint8_t *)run)[at] = 1; }
SC_INLINE bool __sc_cr(uintptr_t run, uint32_t at, bool value) { ((uint8_t *)run)[at + value] = 1; return value; }
/// A mutant was reached; whether it is on.
SC_INLINE bool __sc_m(uint32_t at) { __sc_here()[at] = 1; return __builtin_expect(__sc_active == at, 0); }
/// The same for `count` mutants of one piece of code.
SC_INLINE bool __sc_r(uint32_t at, uint32_t count) { __sc_here()[at] = 1; return __builtin_expect(__sc_active - at < count, 0); }
SC_INLINE bool __sc_is(uint32_t at) { return __sc_active == at; }
#ifdef __cplusplus
}
#endif
