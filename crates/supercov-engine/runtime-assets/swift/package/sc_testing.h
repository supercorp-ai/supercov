// The test observer needs only these declarations. Importing the probes
// would make it rebuild when the number of probes changes.
#pragma once
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

/// For the test target's part: a test starts or ends, tests run in parallel.
void __sc_test_begin(const char *_Nonnull name);
void __sc_test_end(uint8_t how, double seconds);
int32_t __sc_test_index(const char *_Nonnull name);
void __sc_resolve_with(int32_t (*_Nonnull resolver)(void));
/// Foundation's own way to stop a run loop.
uint64_t __sc_now(void);
void __sc_stop_loop(void *_Nonnull loop);

#ifdef __cplusplus
}
#endif
