// The runner's own hooks have to be installed anew in each test file.
// Use the index Vitest puts in this realm before any setup. A VM with no
// preload uses its own module graph for the adapter and the collector.
const hooks = globalThis.__vitest_index__ ?? await import("vitest");
const runtime = globalThis.__SUPERCOV_DIRECT_RUNTIME__;
const setup = globalThis.__SUPERCOV_VITEST_SETUP__;
if (runtime && setup)
    setup(hooks, runtime);
else {
    const { setupVitest } = await import("./vitestWorker.mjs");
    setupVitest(hooks, runtime ?? await import("./runtime.mjs"));
}
