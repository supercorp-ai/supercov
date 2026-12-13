import { afterAll, afterEach, beforeEach } from "vitest";
// Only the runner's API must come from this file's Vitest module graph.
// Let the preload load the adapter in the same realm as the collector. In a
// separate VM, under Bun, or without the preload, use this graph throughout.
const hooks = { beforeEach, afterEach, afterAll };
const runtime = globalThis.__SUPERCOV_DIRECT_RUNTIME__;
const setup = globalThis.__SUPERCOV_VITEST_SETUP__;
if (runtime && setup)
    await setup(hooks, runtime);
else {
    const { setupVitest } = await import("./vitestWorker.mjs");
    setupVitest(hooks, runtime ?? await import("./runtime.mjs"));
}
