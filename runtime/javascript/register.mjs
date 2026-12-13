// Timing experiment. Vitest's own worker bootstrap runs before its setup
// file. Measure how much starting that bootstrap with the full module,
// source and capability hooks costs. Keep one collector in both stages.
import Module from "node:module";
const entry = (process.argv[1] ?? "").replaceAll("\\", "/");
const isolated = process.env.SUPERCOV_DIRECT_INSTRUMENTATION === "1"
    && process.env.SUPERCOV_GENERATED_VITEST_CONFIG
    && !process.env.SUPERCOV_STRONG_PLAN
    && (entry.endsWith("/vitest/dist/workers/forks.js") || entry.endsWith("/tinypool/dist/entry/process.js"));
if (isolated && process.env.SPEED_BOOT_STAGE !== "new")
    globalThis.__scBootStage = process.env.SPEED_BOOT_STAGE;
if (!isolated || process.env.SPEED_BOOT_STAGE !== "new") {
    await import("./registerFull.mjs");
} else {
    if ((process.env.NODE_OPTIONS ?? "").split(/\s+/).filter((option) => option === "--enable-source-maps").length === 1 &&
        !process.execArgv.includes("--enable-source-maps") &&
        typeof Module.setSourceMapsSupport === "function")
        Module.setSourceMapsSupport(true, { nodeModules: false, generatedCode: true });
    const { installLaunchSupervisor, wrapImportedCapability } = await import("./launchSupervisor.mjs");
    installLaunchSupervisor();
    const { __supercovBindCapabilityWrapper } = await import("./capability.mjs");
    __supercovBindCapabilityWrapper(wrapImportedCapability);
    globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= await import("./runtime.mjs");
    process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    globalThis.__supercovRuntime ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    const initial = globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    globalThis.__SUPERCOV_VITEST_SETUP__ = async (hooks, runtime) => {
        await import("./registerFull.mjs");
        if (runtime !== initial || globalThis.__SUPERCOV_DIRECT_RUNTIME__ !== initial)
            throw new Error("Worker setup lost the initial collector");
        console.error("[worker diagnostic] setup reached");
        const { setupVitest } = await import("./vitestWorker.mjs");
        setupVitest(hooks, runtime);
    };
}
